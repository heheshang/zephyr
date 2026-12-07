//! 长期记忆闭环的端到端测试。
//!
//! # 为什么需要这个文件
//!
//! 记忆模块此前只能测到存储层（事实写入 / 排序 / 策略规则）——
//! `TaskMemoryManager::save/search` 直接调用 embedding 与 LLM，
//! 离线测试无法进入。于是最容易出错的一段链路没有 e2e：
//!
//! ```text
//!   执行历史 → LLM 提取 TaskMemory → embedding → 近邻查重
//!            → （Skip / 存储）→ 检索 → 注入 instructions / recall_memory
//! ```
//!
//! 现在 `TaskMemoryManager` 接受注入的 [`Embedder`]，这里用确定性假实现
//! 替代 embedding 接口，再用本地 OpenAI 兼容 mock 提供提取与查重响应，
//! 真实跑完整个闭环（不需要网络、不花 token）。

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicUsize, Ordering},
    },
};

use async_trait::async_trait;
use axum::{Router, extract::State, response::IntoResponse, routing::post};
use serde_json::{Value, json};
use zephyr::{
    agent::{
        callback::before_llm_callback::{
            BeforeLlmCallback, memory_injection::MemoryInjectionCallback,
        },
        event::{AgentEvent, ContentItem, Message},
    },
    knowledge::embedder::Embedder,
    llm::llm_request::LlmRequest,
    memory::memory_manager::TaskMemoryManager,
    session::model::Session,
    tool::{Tool, memory_tool::RecallMemoryTool},
};

// ---------------------------------------------------------------------------
// 确定性向量化器
// ---------------------------------------------------------------------------

/// 文本里带"圆"就映射到第一维，其余到第二维。
///
/// 这样查询与记忆的 embedding 文本只要命中同一个关键词，
/// 余弦相似度就是 1.0——排序、查重阈值都变得可断言。
struct KeywordEmbedder;

#[async_trait]
impl Embedder for KeywordEmbedder {
    async fn embed(&self, texts: &[String]) -> anyhow::Result<Vec<Vec<f32>>> {
        Ok(texts
            .iter()
            .map(|text| {
                if text.contains('圆') {
                    vec![1.0, 0.0]
                } else {
                    vec![0.0, 1.0]
                }
            })
            .collect())
    }

    fn embedding_dim(&self) -> usize {
        2
    }
}

/// 永远失败的向量化器，用来验证"记忆是辅助功能"的降级。
struct FailingEmbedder;

#[async_trait]
impl Embedder for FailingEmbedder {
    async fn embed(&self, _texts: &[String]) -> anyhow::Result<Vec<Vec<f32>>> {
        anyhow::bail!("embedding service unavailable")
    }

    fn embedding_dim(&self) -> usize {
        2
    }
}

// ---------------------------------------------------------------------------
// 本地 OpenAI 兼容 mock
// ---------------------------------------------------------------------------

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvGuard {
    _guard: MutexGuard<'static, ()>,
    previous_base: Option<String>,
    previous_key: Option<String>,
}

impl EnvGuard {
    fn point_at(base_url: &str) -> Self {
        let guard = ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let previous_base = std::env::var("OPENAI_BASE_URL").ok();
        let previous_key = std::env::var("OPENAI_API_KEY").ok();
        // SAFETY: 进程级环境变量，所有写它的测试都持有 ENV_LOCK。
        unsafe {
            std::env::set_var("OPENAI_BASE_URL", base_url);
            std::env::set_var("OPENAI_API_KEY", "test-key");
        }
        Self {
            _guard: guard,
            previous_base,
            previous_key,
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
    }
}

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
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let address = listener.local_addr().expect("mock addr");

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

        let env = EnvGuard::point_at(&format!("http://{address}/v1"));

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

async fn completions(
    State(state): State<Arc<MockState>>,
    body: String,
) -> axum::response::Response {
    let request: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    state.requests.lock().unwrap().push(request);
    state.served.fetch_add(1, Ordering::SeqCst);

    let response = state.responses.lock().unwrap().pop_front();
    match response {
        Some(response) => axum::Json(response).into_response(),
        None => (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "mock has no more responses",
        )
            .into_response(),
    }
}

fn assistant_json(value: &Value) -> Value {
    json!({
        "id": "chatcmpl-memory",
        "object": "chat.completion",
        "created": 1,
        "model": "test-model",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": value.to_string()},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
    })
}

fn assistant_text(content: &str) -> Value {
    json!({
        "id": "chatcmpl-memory",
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

fn extracted_memory() -> Value {
    json!({
        "task_summary": "圆的面积怎么算",
        "approach": "π 乘以半径的平方",
        "final_answer": "78.5",
        "is_correct": true,
        "error_analysis": null
    })
}

fn manager() -> anyhow::Result<Arc<TaskMemoryManager>> {
    Ok(Arc::new(TaskMemoryManager::with_embedder(
        ":memory:",
        "test-model",
        Box::new(KeywordEmbedder),
    )?))
}

fn execution_history() -> Vec<AgentEvent> {
    vec![
        AgentEvent::new(
            "exec-1",
            "user",
            vec![ContentItem::Message(Message::new(
                "user".to_owned(),
                "圆的面积怎么算？".to_owned(),
            ))],
        ),
        AgentEvent::new(
            "exec-1",
            "assistant",
            vec![ContentItem::Message(Message::new(
                "assistant".to_owned(),
                "半径 5 时面积是 78.5".to_owned(),
            ))],
        ),
    ]
}

// ---------------------------------------------------------------------------
// 保存 → 检索 → 工具召回
// ---------------------------------------------------------------------------

#[tokio::test]
async fn save_extracts_an_explicit_memory_and_makes_it_searchable() -> anyhow::Result<()> {
    let mock = MockServer::start(vec![assistant_json(&extracted_memory())]).await;
    let manager = manager()?;

    let id = manager
        .save(&execution_history())
        .await?
        .expect("第一次保存应成功");
    assert!(!id.is_empty());

    // 执行历史必须真的进了提取 prompt；否则模型拿不到上下文。
    let requests = mock.requests();
    let prompt = requests[0]["messages"][0]["content"]
        .as_str()
        .expect("prompt is a string");
    assert!(prompt.contains("[user]: 圆的面积怎么算？"), "{prompt}");
    assert!(
        prompt.contains("[assistant]: 半径 5 时面积是 78.5"),
        "{prompt}"
    );

    let memories = manager.search("圆的面积", 3).await?;
    assert_eq!(memories.len(), 1);
    assert_eq!(memories[0].task_summary, "圆的面积怎么算");
    assert_eq!(memories[0].final_answer, "78.5");

    // 工具侧召回：模型看到的是编号 + 正确/错误结论。
    let tool = RecallMemoryTool::new(manager.clone());
    let output = tool
        .execute(
            r#"{"query":"圆的面积"}"#,
            &zephyr::execution::ExecutionContext::default(),
        )
        .await?;
    assert!(output.contains("[记录 1]"), "{output}");
    assert!(output.contains("圆的面积怎么算"), "{output}");
    assert!(output.contains("结果: 正确"), "{output}");
    Ok(())
}

#[tokio::test]
async fn a_duplicate_memory_is_skipped_after_llm_adjudication() -> anyhow::Result<()> {
    let mock = MockServer::start(vec![
        assistant_json(&extracted_memory()),
        assistant_json(&extracted_memory()),
        assistant_json(&json!({"decision": "SKIP", "reason": "same task and answer"})),
    ])
    .await;
    let manager = manager()?;

    assert!(manager.save(&execution_history()).await?.is_some());
    let second = manager.save(&execution_history()).await?;

    assert!(second.is_none(), "重复记忆必须被跳过");
    assert_eq!(
        manager.search("圆的面积", 3).await?.len(),
        1,
        "库里只应有一条"
    );
    assert_eq!(mock.served(), 3, "提取×2 + 查重×1");
    Ok(())
}

#[tokio::test]
async fn a_failed_duplicate_check_stores_the_memory_anyway() -> anyhow::Result<()> {
    // 查重是优化，不是正确性前提：LLM 出错时应继续存储，
    // 而不是把一条可能有用的经验丢掉。
    let mock = MockServer::start(vec![
        assistant_json(&extracted_memory()),
        assistant_json(&extracted_memory()),
        assistant_text("this is not valid json"),
    ])
    .await;
    let manager = manager()?;

    assert!(manager.save(&execution_history()).await?.is_some());
    assert!(
        manager.save(&execution_history()).await?.is_some(),
        "查重失败时应继续存储"
    );
    assert_eq!(mock.served(), 3);
    Ok(())
}

// ---------------------------------------------------------------------------
// 失败降级
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_extraction_failure_does_not_break_the_session() -> anyhow::Result<()> {
    let mock = MockServer::start(vec![assistant_text("not json")]).await;
    let manager = manager()?;

    assert!(
        manager.save(&execution_history()).await?.is_none(),
        "提取失败应返回 None，而不是把错误抛给调用方"
    );
    assert_eq!(mock.served(), 1);
    Ok(())
}

#[tokio::test]
async fn an_embedding_failure_skips_the_save() -> anyhow::Result<()> {
    let mock = MockServer::start(vec![assistant_json(&extracted_memory())]).await;
    let manager = Arc::new(TaskMemoryManager::with_embedder(
        ":memory:",
        "test-model",
        Box::new(FailingEmbedder),
    )?);

    assert!(
        manager.save(&execution_history()).await?.is_none(),
        "embedding 失败时跳过存储，不中断会话"
    );
    assert_eq!(mock.served(), 1, "只调用了提取，没有走到查重");
    Ok(())
}

// ---------------------------------------------------------------------------
// 自动注入
// ---------------------------------------------------------------------------

#[tokio::test]
async fn memory_injection_wraps_recalled_experiences_in_instructions() -> anyhow::Result<()> {
    let _mock = MockServer::start(vec![assistant_json(&extracted_memory())]).await;
    let manager = manager()?;
    manager.save(&execution_history()).await?;

    let callback = MemoryInjectionCallback::new(manager);
    let mut request = LlmRequest::new(
        Vec::new(),
        vec![ContentItem::Message(Message::new(
            "user".to_owned(),
            "圆的面积怎么算".to_owned(),
        ))],
    );
    let mut session = Session::new("s1".to_owned(), None);

    callback.before_llm_call(&mut session, &mut request).await;

    assert_eq!(request.instructions.len(), 1, "应注入一条参考片段");
    let injected = &request.instructions[0];
    assert!(injected.contains("<PAST_EXPERIENCES>"), "{injected}");
    assert!(injected.contains("圆的面积怎么算"), "{injected}");
    assert!(injected.contains("78.5"), "{injected}");
    Ok(())
}

#[tokio::test]
async fn memory_injection_adds_nothing_when_nothing_is_recalled() -> anyhow::Result<()> {
    let _mock = MockServer::start(Vec::new()).await;
    let manager = manager()?;

    let callback = MemoryInjectionCallback::new(manager);
    let mut request = LlmRequest::new(
        Vec::new(),
        vec![ContentItem::Message(Message::new(
            "user".to_owned(),
            "一个完全无关的问题".to_owned(),
        ))],
    );
    let mut session = Session::new("s1".to_owned(), None);

    callback.before_llm_call(&mut session, &mut request).await;

    assert!(request.instructions.is_empty());
    // 空库检索不需要 LLM；mock 也不该被调用。
    Ok(())
}

// ---------------------------------------------------------------------------
// 存储层的错误结论也要保留（与成功经验同等重要）
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_incorrect_memory_keeps_its_error_analysis() -> anyhow::Result<()> {
    let _mock = MockServer::start(vec![assistant_json(&json!({
        "task_summary": "圆面积计算",
        "approach": "把直径当半径",
        "final_answer": "314",
        "is_correct": false,
        "error_analysis": "混淆了半径与直径"
    }))])
    .await;
    let manager = manager()?;
    manager.save(&execution_history()).await?;

    let memories = manager.search("圆面积计算", 3).await?;
    assert_eq!(memories.len(), 1);
    assert!(!memories[0].is_correct);

    let tool = RecallMemoryTool::new(manager);
    let output = tool
        .execute(
            r#"{"query":"圆面积计算"}"#,
            &zephyr::execution::ExecutionContext::default(),
        )
        .await?;
    assert!(output.contains("结果: 错误"), "{output}");
    assert!(output.contains("错误分析: 混淆了半径与直径"), "{output}");
    Ok(())
}
