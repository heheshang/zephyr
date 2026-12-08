//! GAIA 评测链路的端到端测试。
//!
//! # 为什么需要这个文件
//!
//! GAIA 此前只有**单元测试**：测了答案比对的空白/大小写规则、
//! 测了 HuggingFace 返回格式的字段映射。但整条链路
//!
//! ```text
//!   GaiaRow → solver → LLM(结构化输出) → 解析 → 判分 → GaiaEvalResult
//! ```
//!
//! 从来没有端到端跑过。单元测试发现不了的问题恰恰是这条链上最容易出错的：
//! - solver 请求里的 `response_format` 与 schema 不匹配，模型返回的内容解析不了；
//! - 模型返回的 JSON 字段名对不上 `GaiaOutput`，整个评测批次静默变成空结果；
//! - 判分时把执行失败算成「答对」；
//! - 带工具的路径上 `final_answer` 的结构化输出没被正确提取。
//!
//! 这里起一个本地 OpenAI 兼容 mock（axum），把 `OPENAI_BASE_URL` 指过去，
//! 让 GAIA 真实走一遍 HTTP → JSON → 判分 → 汇总的完整路径。
//! 不需要 HuggingFace 凭据，不花 token。
//!
//! # 环境变量串行
//!
//! `OPENAI_BASE_URL` / `OPENAI_API_KEY` 是进程级的。所有用例共用一把锁，
//! 并在守卫析构时恢复原值——测试失败也不会污染后续用例。

use std::{
    collections::VecDeque,
    net::SocketAddr,
    sync::{Arc, Mutex, MutexGuard, atomic::AtomicUsize, atomic::Ordering},
};

use axum::{
    Router,
    extract::State,
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use zephyr::{
    constant::FINAL_ANSWER_TOOL_NAME,
    gaia::{
        evaluator::{GAIA_PROMPT, evaluate_gaia_single, evaluate_gaia_single_with_tools},
        model::{GaiaOutput, GaiaRow},
        report::{GaiaOutcome, summarize},
    },
    tool::{ToolBox, final_answer::FinalAnswerTool},
};

// ---------------------------------------------------------------------------
// 环境变量守卫
// ---------------------------------------------------------------------------

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvGuard {
    _guard: MutexGuard<'static, ()>,
    previous_base: Option<String>,
    previous_key: Option<String>,
    previous_attempts: Option<String>,
}

impl EnvGuard {
    /// 指定 LLM 的最大尝试次数。
    ///
    /// 默认给 **1**：绝大多数用例只关心"一次往返发生了什么"，
    /// 让失败路径也重试 3 次只会把用例拖慢好几秒
    /// （3 次尝试 × 500ms/1s/2s 退避）。
    /// 需要验证重试行为的用例显式给更大的值。
    fn point_at(base_url: &str, attempts: usize) -> Self {
        let guard = ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let previous_base = std::env::var("OPENAI_BASE_URL").ok();
        let previous_key = std::env::var("OPENAI_API_KEY").ok();
        let previous_attempts = std::env::var("ZEPHYR_LLM_MAX_ATTEMPTS").ok();
        // SAFETY: 进程级环境变量，所有写它的测试都持有 ENV_LOCK。
        unsafe {
            std::env::set_var("OPENAI_BASE_URL", base_url);
            std::env::set_var("OPENAI_API_KEY", "test-key");
            std::env::set_var("ZEPHYR_LLM_MAX_ATTEMPTS", attempts.to_string());
        }
        Self {
            _guard: guard,
            previous_base,
            previous_key,
            previous_attempts,
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match self.previous_base.take() {
            Some(value) => unsafe { std::env::set_var("OPENAI_BASE_URL", value) },
            None => unsafe { std::env::remove_var("OPENAI_BASE_URL") },
        }
        match self.previous_key.take() {
            Some(value) => unsafe { std::env::set_var("OPENAI_API_KEY", value) },
            None => unsafe { std::env::remove_var("OPENAI_API_KEY") },
        }
        match self.previous_attempts.take() {
            Some(value) => unsafe { std::env::set_var("ZEPHYR_LLM_MAX_ATTEMPTS", value) },
            None => unsafe { std::env::remove_var("ZEPHYR_LLM_MAX_ATTEMPTS") },
        }
    }
}

// ---------------------------------------------------------------------------
// 本地 OpenAI 兼容 mock
// ---------------------------------------------------------------------------

struct MockState {
    responses: Mutex<VecDeque<Value>>,
    requests: Mutex<Vec<Value>>,
    served: AtomicUsize,
}

struct MockServer {
    state: Arc<MockState>,
    handle: tokio::task::JoinHandle<()>,
    _env: EnvGuard,
}

impl MockServer {
    async fn start(responses: Vec<Value>) -> Self {
        Self::start_with_attempts(responses, 1).await
    }

    /// 指定 LLM 的最大尝试次数（见 [`EnvGuard::point_at_with_attempts`]）。
    async fn start_with_attempts(responses: Vec<Value>, attempts: usize) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let address: SocketAddr = listener.local_addr().expect("mock addr");

        let state = Arc::new(MockState {
            responses: Mutex::new(VecDeque::from(responses)),
            requests: Mutex::new(Vec::new()),
            served: AtomicUsize::new(0),
        });
        let router = Router::new()
            .route("/v1/chat/completions", post(completions))
            .with_state(state.clone());
        let handle = tokio::spawn(async move {
            axum::serve(listener, router).await.expect("mock server");
        });

        let env = EnvGuard::point_at(&format!("http://{address}/v1"), attempts);

        Self {
            state,
            handle,
            _env: env,
        }
    }

    fn requests(&self) -> Vec<Value> {
        self.state.requests.lock().unwrap().clone()
    }

    fn served(&self) -> usize {
        self.state.served.load(Ordering::SeqCst)
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn completions(State(state): State<Arc<MockState>>, body: String) -> Response {
    let request: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    state.requests.lock().unwrap().push(request);
    state.served.fetch_add(1, Ordering::SeqCst);

    let response = state.responses.lock().unwrap().pop_front();
    match response {
        Some(response) => axum::Json(response).into_response(),
        // 必须返回**规范的 OpenAI 错误体**：只有带 `error.type` 的 JSON
        // 才会被解析成 `ApiError`，进而被判定为「可重试」。
        // 若只回一段纯文本，同一个 500 会被当成解析失败（不可重试），
        // 于是「5xx 该重试」这条规则在测试里根本验证不到。
        None => (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(json!({
                "error": {
                    "message": "mock has no more responses",
                    "type": "server_error",
                    "param": Value::Null,
                    "code": Value::Null,
                }
            })),
        )
            .into_response(),
    }
}

// ---------------------------------------------------------------------------
// 响应构造
// ---------------------------------------------------------------------------

/// 一条纯文本回复。
fn assistant_text(content: &str) -> Value {
    json!({
        "id": "chatcmpl-gaia",
        "object": "chat.completion",
        "created": 1,
        "model": "test-model",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": content},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
    })
}

/// 一条携带结构化结论的回复（内容就是 `GaiaOutput` 的 JSON）。
fn assistant_verdict(verdict: &GaiaOutput) -> Value {
    assistant_text(&serde_json::to_string(verdict).expect("verdict is serializable"))
}

/// 一次 `final_answer` 工具调用。
fn final_answer_call(arguments: &GaiaOutput) -> Value {
    json!({
        "id": "chatcmpl-gaia",
        "object": "chat.completion",
        "created": 1,
        "model": "test-model",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": Value::Null,
                "tool_calls": [{
                    "id": "call-1",
                    "type": "function",
                    "function": {
                        "name": FINAL_ANSWER_TOOL_NAME,
                        "arguments": serde_json::to_string(arguments)
                            .expect("verdict is serializable"),
                    }
                }]
            },
            "finish_reason": "tool_calls"
        }],
        "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
    })
}

/// 造一道题目。
fn row(answer: &str) -> GaiaRow {
    GaiaRow {
        task_id: "task-1".to_owned(),
        question: "1+1 等于几".to_owned(),
        level: "1".to_owned(),
        final_answer: answer.to_owned(),
        file_name: None,
        file_path: None,
    }
}

/// 造一道带附件的题目。
fn row_with_attachment(answer: &str) -> GaiaRow {
    GaiaRow {
        task_id: "task-attach".to_owned(),
        question: "附件里写了什么".to_owned(),
        level: "2".to_owned(),
        final_answer: answer.to_owned(),
        file_name: Some("context.txt".to_owned()),
        file_path: Some("2023/validation/context.txt".to_owned()),
    }
}

// ---------------------------------------------------------------------------
// 无工具路径：solver → 判分
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_correct_answer_is_scored_correct() -> anyhow::Result<()> {
    let mock = MockServer::start(vec![assistant_verdict(&GaiaOutput {
        is_solvable: true,
        unsolvable_reason: String::new(),
        final_answer: "2".to_owned(),
    })])
    .await;

    let result = evaluate_gaia_single(row("2"), "test-model").await;

    assert!(result.correct, "结果: {result:?}");
    assert_eq!(result.prediction.as_deref(), Some("2"));
    assert_eq!(result.answer, "2");
    assert_eq!(result.is_solvable, Some(true));
    assert!(result.error.is_none());
    assert_eq!(mock.served(), 1);
    Ok(())
}

#[tokio::test]
async fn the_solver_sends_the_gaia_prompt_and_the_question() -> anyhow::Result<()> {
    // 回归：solver 少发系统提示词或问题，模型就只能瞎猜，
    // 表现为准确率极低却没有任何报错。
    let mock = MockServer::start(vec![assistant_verdict(&GaiaOutput {
        is_solvable: true,
        unsolvable_reason: String::new(),
        final_answer: "2".to_owned(),
    })])
    .await;

    evaluate_gaia_single(row("2"), "test-model").await;

    let requests = mock.requests();
    let messages = requests[0]["messages"].as_array().expect("messages");
    let system = messages
        .iter()
        .find(|message| message["role"] == "system")
        .expect("必须有系统提示词");
    let system_content = system["content"].as_str().expect("system content");
    assert!(
        system_content.contains("is_solvable"),
        "系统提示词应包含 GAIA 约定: {system_content}"
    );
    assert_eq!(system_content, GAIA_PROMPT);

    let user = messages
        .iter()
        .find(|message| message["role"] == "user")
        .expect("必须有用户问题");
    assert_eq!(
        user["content"].as_str(),
        Some("1+1 等于几"),
        "问题必须原样送达"
    );
    Ok(())
}

#[tokio::test]
async fn the_solver_asks_for_a_structured_verdict() -> anyhow::Result<()> {
    // `response_format` 缺失时，模型会返回带解释文字的自然语言，
    // `serde_json::from_str` 直接失败——整批题目静默变成全错。
    let mock = MockServer::start(vec![assistant_verdict(&GaiaOutput {
        is_solvable: true,
        unsolvable_reason: String::new(),
        final_answer: "2".to_owned(),
    })])
    .await;

    evaluate_gaia_single(row("2"), "test-model").await;

    let requests = mock.requests();
    let response_format = &requests[0]["response_format"];
    assert_eq!(
        response_format["type"], "json_schema",
        "必须用 json_schema 约束输出: {response_format}"
    );
    let schema = &response_format["json_schema"]["schema"];
    assert_eq!(schema["type"], "object", "{schema}");
    let properties = schema["properties"]
        .as_object()
        .expect("schema 必须声明字段");
    for field in ["is_solvable", "unsolvable_reason", "final_answer"] {
        assert!(
            properties.contains_key(field),
            "schema 缺少字段 {field}: {schema}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_unparsable_verdict_is_recorded_as_an_error() -> anyhow::Result<()> {
    // 模型返回了不是 JSON 的内容——必须是「执行失败」，
    // 而不是被当成答错（后者会把模型的问题算到题目头上）。
    let mock = MockServer::start(vec![assistant_text("我觉得答案是 2 吧")]).await;

    let result = evaluate_gaia_single(row("2"), "test-model").await;

    assert!(!result.correct);
    assert!(result.error.is_some(), "解析失败必须记成错误: {result:?}");
    assert_eq!(result.prediction, None);
    assert_eq!(result.is_solvable, None);
    assert_eq!(mock.served(), 1);
    Ok(())
}

#[tokio::test]
async fn a_server_error_is_recorded_as_an_error() -> anyhow::Result<()> {
    // mock 没有更多响应 → HTTP 500。
    // 尝试次数给 3：5xx 是可重试错误，solver 应该真的重试过，
    // 最后仍然失败——结果必须带着错误信息。
    let mock = MockServer::start_with_attempts(Vec::new(), 3).await;

    let result = evaluate_gaia_single(row("2"), "test-model").await;

    assert!(!result.correct);
    assert!(result.error.is_some(), "网关失败必须记成错误: {result:?}");
    assert_eq!(mock.served(), 3, "5xx 是可重试错误，应当尝试满配置的次数");
    Ok(())
}

#[tokio::test]
async fn a_parse_failure_is_not_retried() -> anyhow::Result<()> {
    // 回归：早期实现对**所有**错误一律重试，
    // 于是模型返回一次格式错误就变成 3 次请求 + 数秒退避。
    // 解析失败重发同一个 prompt 只会拿到同一份坏内容。
    let mock = MockServer::start_with_attempts(vec![assistant_text("我觉得答案是 2 吧")], 3).await;

    let result = evaluate_gaia_single(row("2"), "test-model").await;

    assert!(!result.correct);
    assert!(result.error.is_some(), "解析失败必须记成错误: {result:?}");
    assert_eq!(
        mock.served(),
        1,
        "解析失败不该重试：重发同一个 prompt 只会拿到同一份坏内容"
    );
    Ok(())
}

#[tokio::test]
async fn an_unsolvable_verdict_is_preserved_and_not_counted_as_correct() -> anyhow::Result<()> {
    let mock = MockServer::start(vec![assistant_verdict(&GaiaOutput {
        is_solvable: false,
        unsolvable_reason: "缺少附件".to_owned(),
        final_answer: String::new(),
    })])
    .await;

    let result = evaluate_gaia_single(row("42"), "test-model").await;

    assert!(!result.correct);
    assert_eq!(result.is_solvable, Some(false));
    assert_eq!(result.unsolvable_reason.as_deref(), Some("缺少附件"));
    assert!(result.error.is_none());
    assert_eq!(mock.served(), 1);
    Ok(())
}

#[tokio::test]
async fn a_blank_prediction_is_never_counted_as_correct() -> anyhow::Result<()> {
    // 回归：模型什么都没答出来时，预测是空串。
    // 空串与空答案相等，早期实现会把它算成答对。
    let mock = MockServer::start(vec![assistant_verdict(&GaiaOutput {
        is_solvable: true,
        unsolvable_reason: String::new(),
        final_answer: "   ".to_owned(),
    })])
    .await;

    let result = evaluate_gaia_single(row(""), "test-model").await;

    assert!(!result.correct, "空白预测不能算答对: {result:?}");
    assert_eq!(mock.served(), 1);
    Ok(())
}

// ---------------------------------------------------------------------------
// 带工具路径：agent → final_answer → 判分
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_tool_path_extracts_a_structured_final_answer() -> anyhow::Result<()> {
    let mock = MockServer::start(vec![final_answer_call(&GaiaOutput {
        is_solvable: true,
        unsolvable_reason: String::new(),
        final_answer: "2".to_owned(),
    })])
    .await;

    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(FinalAnswerTool::<GaiaOutput>::new()));

    let result = evaluate_gaia_single_with_tools(row("2"), "test-model", Arc::new(toolbox)).await;

    assert!(result.correct, "结果: {result:?}");
    assert_eq!(result.prediction.as_deref(), Some("2"));
    assert!(result.error.is_none());
    assert_eq!(mock.served(), 1);
    Ok(())
}

#[tokio::test]
async fn the_tool_path_asks_the_model_to_use_the_final_answer_tool() -> anyhow::Result<()> {
    // 带工具时请求里必须带 `final_answer` 的 schema，
    // 否则模型无从知道该返回什么结构。
    let mock = MockServer::start(vec![final_answer_call(&GaiaOutput {
        is_solvable: true,
        unsolvable_reason: String::new(),
        final_answer: "2".to_owned(),
    })])
    .await;

    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(FinalAnswerTool::<GaiaOutput>::new()));

    evaluate_gaia_single_with_tools(row("2"), "test-model", Arc::new(toolbox)).await;

    let requests = mock.requests();
    let tools = requests[0]["tools"].as_array().expect("tools");
    let has_final_answer = tools
        .iter()
        .any(|tool| tool["function"]["name"].as_str() == Some(FINAL_ANSWER_TOOL_NAME));
    assert!(
        has_final_answer,
        "请求里必须带 final_answer 工具: {requests:#?}"
    );
    Ok(())
}

#[tokio::test]
async fn the_tool_path_tells_the_model_where_the_attachment_lives() -> anyhow::Result<()> {
    // 附件路径必须出现在提示词里，否则模型根本看不到附件。
    let mock = MockServer::start(vec![final_answer_call(&GaiaOutput {
        is_solvable: true,
        unsolvable_reason: String::new(),
        final_answer: "42".to_owned(),
    })])
    .await;

    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(FinalAnswerTool::<GaiaOutput>::new()));

    evaluate_gaia_single_with_tools(row_with_attachment("42"), "test-model", Arc::new(toolbox))
        .await;

    let requests = mock.requests();
    let messages = requests[0]["messages"].as_array().expect("messages");
    let user = messages
        .iter()
        .find(|message| message["role"] == "user")
        .expect("必须有用户问题");
    let content = user["content"].as_str().expect("user content");
    assert!(
        content.contains("The attached file is located at:"),
        "附件提示缺失: {content}"
    );
    assert!(content.contains("context.txt"), "附件文件名缺失: {content}");
    Ok(())
}

#[tokio::test]
async fn the_tool_path_reports_a_failure_when_the_agent_never_answers() -> anyhow::Result<()> {
    // agent 有 `final_answer` 工具，因此模型只回文本时**不会结束回合**——
    // 它会一直问下去，直到步数预算耗尽。
    //
    // 这条路径必须**响亮地失败**：不能悄悄返回一个空答案，
    // 更不能被算成答对。给足 10 条文本回复，让步数预算自然耗尽。
    let responses: Vec<Value> = (0..10).map(|_| assistant_text("我想想")).collect();
    let mock = MockServer::start(responses).await;

    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(FinalAnswerTool::<GaiaOutput>::new()));

    let result = evaluate_gaia_single_with_tools(row("42"), "test-model", Arc::new(toolbox)).await;

    assert!(!result.correct, "没有答案不能算答对: {result:?}");
    assert_eq!(result.prediction, None, "没有产出就不该有预测值");
    assert!(
        result.error.is_some(),
        "没给出答案必须记成失败，而不是悄悄返回空答案: {result:?}"
    );
    assert!(
        result.error.as_deref().is_some_and(|e| e.contains("steps")),
        "错误应说明步数耗尽: {result:?}"
    );
    assert_eq!(mock.served(), 10, "应当问满步数预算");
    Ok(())
}

// ---------------------------------------------------------------------------
// 汇总：准确率口径
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_summary_counts_execution_failures_against_the_score() -> anyhow::Result<()> {
    // 端到端地验证口径：1 道答对、2 道执行失败 → 准确率 1/3，
    // 而不是「只算成功的」那种虚高的 100%。
    let mock = MockServer::start(vec![assistant_verdict(&GaiaOutput {
        is_solvable: true,
        unsolvable_reason: String::new(),
        final_answer: "2".to_owned(),
    })])
    .await;

    let correct = evaluate_gaia_single(row("2"), "test-model").await;
    // 同一个 mock 只准备了一条响应，后两次必然失败。
    let failed_one = evaluate_gaia_single(row("2"), "test-model").await;
    let failed_two = evaluate_gaia_single(row("2"), "test-model").await;

    let outcomes = vec![
        GaiaOutcome::Evaluated(correct),
        GaiaOutcome::Failed,
        GaiaOutcome::Failed,
    ];
    let summary = summarize(&outcomes);

    assert_eq!(summary.total, 3);
    assert_eq!(summary.correct, 1);
    assert_eq!(summary.errored, 2);
    assert_eq!(summary.failed(), 2);
    assert!(
        (summary.accuracy() - 1.0 / 3.0).abs() < f64::EPSILON,
        "准确率: {}",
        summary.accuracy()
    );

    // 两次失败确实落到了「有 error」这一侧。
    assert!(failed_one.error.is_some(), "{failed_one:?}");
    assert!(failed_two.error.is_some(), "{failed_two:?}");
    assert_eq!(mock.served(), 3);
    Ok(())
}
