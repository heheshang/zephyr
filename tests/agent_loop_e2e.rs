//! Agent 主循环的端到端测试：真实的 HTTP 往返 + 工具执行 + 转移 + 流式。
//!
//! # 为什么需要这个文件
//!
//! 前面所有测试都绕开了「模型」——`prepare_llm_request` 之后就直接断言请求。
//! 但主循环真正的价值在**多步协作**：
//!
//! ```text
//!   用户消息 → 模型返回 tool_call → 执行工具 → 把结果发回模型 → 模型回答
//!            → （或）transfer_to_agent → 子 agent 接手
//!            → （或）final_answer → 结构化输出
//! ```
//!
//! 这条链上的任何一环断了，单元测试都发现不了：`act` 可能没写结果、
//! 第二次请求可能没带工具结果、转移后可能没有换 agent。
//!
//! 这里起一个本地 OpenAI 兼容 mock（axum），把 `OPENAI_BASE_URL` 指过去，
//! 让 `Agent::run` 真实走一遍 HTTP → SSE / JSON → 工具 → 终态的完整路径。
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
    http::header,
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use zephyr::{
    agent::{
        context::ExecutionContext,
        model::{Agent, AgentResult, AgentStatus},
        runtime::push_user_message,
    },
    execution::{Cancellation, SharedTokenSink, TokenSink},
    session::model::Session,
    tool::{ToolBox, calculator::CalculatorTool, final_answer::FinalAnswerTool},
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
    fn point_at(base_url: &str) -> Self {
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
            // mock 的失败路径不需要真的重试——否则每个回退用例要等 1.5s。
            std::env::set_var("ZEPHYR_LLM_MAX_ATTEMPTS", "1");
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

enum Mode {
    /// 按顺序返回若干条完整响应。
    Json(VecDeque<Value>),
    /// 固定返回一段 SSE 流。
    Sse(Vec<Value>),
    /// 流式请求失败（HTTP 500），一次性请求返回给定响应。
    ///
    /// 用来验证「还没吐字就失败 → 安全回退到非流式」。
    StreamFailsThenJson(Value),
    /// 所有请求都返回 HTTP 500，用来验证重试次数确实是配置值。
    AlwaysError,
}

struct MockState {
    mode: Mutex<Mode>,
    requests: Mutex<Vec<Value>>,
    served: AtomicUsize,
}

struct MockServer {
    state: Arc<MockState>,
    handle: tokio::task::JoinHandle<()>,
    _env: EnvGuard,
}

impl MockServer {
    async fn start(mode: Mode) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let address: SocketAddr = listener.local_addr().expect("mock addr");

        let state = Arc::new(MockState {
            mode: Mutex::new(mode),
            requests: Mutex::new(Vec::new()),
            served: AtomicUsize::new(0),
        });

        let router = Router::new()
            .route("/v1/chat/completions", post(completions))
            .with_state(state.clone());
        let handle = tokio::spawn(async move {
            axum::serve(listener, router).await.expect("mock server");
        });

        let env = EnvGuard::point_at(&format!("http://{address}/v1"));

        Self {
            state,
            handle,
            _env: env,
        }
    }

    async fn start_json(responses: Vec<Value>) -> Self {
        Self::start(Mode::Json(VecDeque::from(responses))).await
    }

    async fn start_sse(chunks: Vec<Value>) -> Self {
        Self::start(Mode::Sse(chunks)).await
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
    let is_stream = request
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    state.requests.lock().unwrap().push(request);
    state.served.fetch_add(1, Ordering::SeqCst);

    let mut mode = state.mode.lock().unwrap();
    match &mut *mode {
        Mode::Json(queue) => match queue.pop_front() {
            Some(response) => axum::Json(response).into_response(),
            None => (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "mock has no more responses",
            )
                .into_response(),
        },
        Mode::Sse(chunks) => {
            let mut body = String::new();
            for chunk in chunks.iter() {
                body.push_str("data: ");
                body.push_str(&chunk.to_string());
                body.push_str("\n\n");
            }
            body.push_str("data: [DONE]\n\n");
            ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
        }
        Mode::StreamFailsThenJson(response) => {
            if is_stream {
                (
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    "streaming is not supported by this mock",
                )
                    .into_response()
            } else {
                axum::Json(response.clone()).into_response()
            }
        }
        Mode::AlwaysError => (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "mock server error",
        )
            .into_response(),
    }
}

// ---------------------------------------------------------------------------
// 响应构造
// ---------------------------------------------------------------------------

fn tool_call_response(id: &str, name: &str, arguments: Value) -> Value {
    json!({
        "id": "chatcmpl-tool",
        "object": "chat.completion",
        "created": 1,
        "model": "test-model",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": Value::Null,
                "tool_calls": [{
                    "id": id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": arguments.to_string(),
                    }
                }]
            },
            "finish_reason": "tool_calls"
        }],
        "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
    })
}

fn text_response(content: &str) -> Value {
    json!({
        "id": "chatcmpl-text",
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

fn calculator_toolbox() -> ToolBox {
    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(CalculatorTool));
    toolbox
}

// ---------------------------------------------------------------------------
// 多步：工具调用 → 工具结果 → 最终回答
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_tool_call_is_executed_and_its_result_is_sent_back() -> anyhow::Result<()> {
    let mock = MockServer::start_json(vec![
        tool_call_response(
            "call-1",
            "calculator",
            json!({"operator": "+", "first_number": 1, "second_number": 1}),
        ),
        text_response("答案是 2"),
    ])
    .await;

    let agent = Agent::new(
        "test-model".to_owned(),
        vec!["you are a test agent".to_owned()],
        Arc::new(calculator_toolbox()),
    );

    let result = agent.run::<Value>("1+1 等于几", "loop-test", None).await?;

    assert_eq!(result.status, AgentStatus::Complete);
    assert_eq!(result.output, Some(Value::String("答案是 2".to_owned())));
    assert_eq!(mock.served(), 2, "一次工具调用需要两次模型往返");

    // 第一轮请求：用户消息，没有工具结果。
    let requests = mock.requests();
    let first = &requests[0];
    let first_messages = first["messages"].as_array().expect("messages");
    assert!(
        first_messages
            .iter()
            .any(|message| message["role"] == "user"),
        "{first}"
    );
    assert!(
        !first_messages
            .iter()
            .any(|message| message["role"] == "tool"),
        "第一轮不该凭空有工具结果：{first}"
    );

    // 第二轮请求：必须带上工具结果，并且内容来自真实执行（1+1=2）。
    let second = &requests[1];
    let second_messages = second["messages"].as_array().expect("messages");
    let tool_message = second_messages
        .iter()
        .find(|message| message["role"] == "tool")
        .unwrap_or_else(|| panic!("第二轮必须带工具结果：{second}"));
    let content = tool_message["content"]
        .as_str()
        .expect("tool content is a string");
    assert!(content.contains('2'), "工具结果里应有计算结果：{content}");
    assert!(
        content.contains("<tool_output"),
        "外部工具结果应标记为不可信数据：{content}"
    );

    // 事件流里四类内容都在：用户、工具调用、工具结果、助手回答。
    let items: Vec<String> = result
        .context
        .session
        .events
        .iter()
        .flat_map(|event| event.content.iter())
        .map(|item| format!("{item:?}"))
        .collect();
    assert!(items.iter().any(|item| item.contains("1+1 等于几")));
    assert!(items.iter().any(|item| item.contains("calculator")));
    assert!(items.iter().any(|item| item.contains("答案是 2")));
    Ok(())
}

// ---------------------------------------------------------------------------
// final_answer：结构化终态
// ---------------------------------------------------------------------------

#[derive(Debug, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
struct Answer {
    value: i32,
}

#[tokio::test]
async fn final_answer_tool_produces_a_typed_result() -> anyhow::Result<()> {
    let mock = MockServer::start_json(vec![tool_call_response(
        "call-1",
        zephyr::constant::FINAL_ANSWER_TOOL_NAME,
        json!({"value": 42}),
    )])
    .await;

    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(FinalAnswerTool::<Answer>::new()));
    let agent = Agent::new("test-model".to_owned(), vec![], Arc::new(toolbox));

    let result = agent
        .run::<Answer>("给我答案", "final-answer-test", None)
        .await?;

    assert_eq!(result.status, AgentStatus::Complete);
    let output = result.output.expect("structured output");
    assert_eq!(output.value, 42);
    assert_eq!(mock.served(), 1, "final_answer 一步就结束");
    Ok(())
}

// ---------------------------------------------------------------------------
// 转移：root → math
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_transfer_hands_the_conversation_to_the_target_agent() -> anyhow::Result<()> {
    let mock = MockServer::start_json(vec![
        tool_call_response(
            "call-1",
            zephyr::constant::TRANSFER_TOOL_NAME,
            json!({"agent_name": "math"}),
        ),
        text_response("数学答案"),
    ])
    .await;

    let math = Arc::new(
        Agent::new(
            "test-model".to_owned(),
            vec!["you are math".to_owned()],
            Arc::new(ToolBox::new()),
        )
        .with_name("math".to_owned()),
    );
    let root = Arc::new(
        Agent::new(
            "test-model".to_owned(),
            vec!["you are the router".to_owned()],
            Arc::new(ToolBox::new()),
        )
        .with_name("assistant".to_owned()),
    );
    root.set_sub_agents(vec![math.clone()])?;

    let result = root.run::<Value>("算一下", "transfer-test", None).await?;

    assert_eq!(result.status, AgentStatus::Complete);
    assert_eq!(
        result.output,
        Some(Value::String("数学答案".to_owned())),
        "答案必须来自接手的子 agent"
    );
    assert_eq!(
        result.context.transfer_history,
        vec!["assistant -> math".to_owned()]
    );
    assert_eq!(result.context.last_transfer_target(), Some("math"));
    assert_eq!(mock.served(), 2, "转移后子 agent 需要自己的模型往返");
    Ok(())
}

// ---------------------------------------------------------------------------
// 步数上限
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_step_budget_stops_a_model_that_never_finishes() -> anyhow::Result<()> {
    let endless: Vec<Value> = (0..3)
        .map(|index| {
            tool_call_response(
                &format!("call-{index}"),
                "calculator",
                json!({"operator": "+", "first_number": 1, "second_number": 1}),
            )
        })
        .collect();
    let _mock = MockServer::start_json(endless).await;

    let agent = Agent::new(
        "test-model".to_owned(),
        vec![],
        Arc::new(calculator_toolbox()),
    )
    .with_max_steps(2);

    let error = agent
        .run::<Value>("永远算不完", "steps-test", None)
        .await
        .expect_err("超过步数上限必须报错");

    assert!(
        error.to_string().contains("maximum of 2 steps"),
        "实际错误: {error}"
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// 取消
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_pre_cancelled_context_never_calls_the_model() -> anyhow::Result<()> {
    let mock = MockServer::start_json(vec![text_response("不该被调用")]).await;

    let agent = Agent::new("test-model".to_owned(), vec![], Arc::new(ToolBox::new()));
    let cancellation = Arc::new(Cancellation::new());
    cancellation.cancel();

    let mut context = ExecutionContext::new(Session::new("cancel-test".to_owned(), None));
    context.begin_turn();
    context.cancellation = Some(cancellation);
    push_user_message(&mut context, "你好");

    let error = agent
        .run_in_context(context)
        .await
        .expect_err("已取消的运行必须失败");
    assert!(error.to_string().contains("cancelled"), "实际错误: {error}");
    assert_eq!(mock.served(), 0, "取消后不应发起任何模型请求");
    Ok(())
}

// ---------------------------------------------------------------------------
// 流式
// ---------------------------------------------------------------------------

#[derive(Default)]
struct RecordingSink {
    tokens: Mutex<Vec<String>>,
    emitted: AtomicUsize,
}

impl TokenSink for RecordingSink {
    fn on_token(&self, delta: &str) {
        self.tokens.lock().unwrap().push(delta.to_owned());
        self.emitted.fetch_add(1, Ordering::SeqCst);
    }

    fn has_emitted(&self) -> bool {
        self.emitted.load(Ordering::SeqCst) > 0
    }
}

fn stream_chunk(content: Option<&str>, finish_reason: Option<&str>) -> Value {
    json!({
        "id": "chatcmpl-stream",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "test-model",
        "choices": [{
            "index": 0,
            "delta": match content {
                Some(content) => json!({"role": "assistant", "content": content}),
                None => json!({}),
            },
            "finish_reason": finish_reason,
        }]
    })
}

#[tokio::test]
async fn streaming_deltas_reach_the_sink_and_are_assembled() -> anyhow::Result<()> {
    let mock = MockServer::start_sse(vec![
        stream_chunk(Some("你"), None),
        stream_chunk(Some("好"), None),
        stream_chunk(None, Some("stop")),
        json!({
            "id": "chatcmpl-stream",
            "object": "chat.completion.chunk",
            "created": 1,
            "model": "test-model",
            "choices": [],
            "usage": {"prompt_tokens": 5, "completion_tokens": 2, "total_tokens": 7}
        }),
    ])
    .await;

    let agent = Agent::new("test-model".to_owned(), vec![], Arc::new(ToolBox::new()));
    let sink = Arc::new(RecordingSink::default());

    let mut context = ExecutionContext::new(Session::new("stream-test".to_owned(), None));
    context.begin_turn();
    context.token_sink = Some(SharedTokenSink::new(sink.clone()));
    push_user_message(&mut context, "打个招呼");

    let result: AgentResult<Value> = agent.run_in_context(context).await?;

    assert_eq!(result.status, AgentStatus::Complete);
    assert_eq!(
        result.output,
        Some(Value::String("你好".to_owned())),
        "流式增量必须被拼回完整回答"
    );
    assert_eq!(
        *sink.tokens.lock().unwrap(),
        vec!["你".to_owned(), "好".to_owned()]
    );
    assert_eq!(result.context.input_tokens, 5, "流式路径也要记录 usage");
    assert_eq!(result.context.output_tokens, 2);
    assert_eq!(mock.served(), 1);
    Ok(())
}

#[tokio::test]
async fn a_stream_that_fails_before_emitting_falls_back_to_a_json_request() -> anyhow::Result<()> {
    // 网关可能不支持流式。只要还没吐字，回退到一次性请求是安全的；
    // 已经吐过字再回退会让终端出现重复内容。
    let mock = MockServer::start(Mode::StreamFailsThenJson(text_response("回退成功"))).await;

    let agent = Agent::new("test-model".to_owned(), vec![], Arc::new(ToolBox::new()));
    let sink = Arc::new(RecordingSink::default());

    let mut context = ExecutionContext::new(Session::new("fallback-test".to_owned(), None));
    context.begin_turn();
    context.token_sink = Some(SharedTokenSink::new(sink.clone()));
    push_user_message(&mut context, "你好");

    let result: AgentResult<Value> = agent.run_in_context(context).await?;

    assert_eq!(result.status, AgentStatus::Complete);
    assert_eq!(
        result.output,
        Some(Value::String("回退成功".to_owned())),
        "流式失败后应回退并拿到完整回答"
    );
    assert!(
        sink.tokens.lock().unwrap().is_empty(),
        "失败发生在吐字之前，sink 不该收到任何增量"
    );
    assert_eq!(
        mock.served(),
        2,
        "一次流式尝试 + 一次非流式回退；实际请求：{:?}",
        mock.requests()
    );
    let requests = mock.requests();
    assert_eq!(requests[0]["stream"], true);
    assert_ne!(requests[1]["stream"], true, "回退请求必须是非流式");
    Ok(())
}

#[tokio::test]
async fn the_configured_attempt_limit_is_the_real_request_count() -> anyhow::Result<()> {
    // async-openai 0.42 的默认客户端内部还有一层 3 次重试。两层叠加时，
    // `ZEPHYR_LLM_MAX_ATTEMPTS=1` 实际会发出 4 次请求——配置项名不副实，
    // 流式回退也会被内部重试拖慢。`llm::client()` 关掉了内部那层。
    let mock = MockServer::start(Mode::AlwaysError).await;

    let agent = Agent::new("test-model".to_owned(), vec![], Arc::new(ToolBox::new()));
    let error = agent
        .run::<Value>("你好", "attempt-limit-test", None)
        .await
        .expect_err("服务端 500 必须失败");

    assert!(!error.to_string().is_empty());
    assert_eq!(
        mock.served(),
        1,
        "配置 1 次尝试就必须只发 1 个请求；实际请求：{:?}",
        mock.requests()
    );
    Ok(())
}
