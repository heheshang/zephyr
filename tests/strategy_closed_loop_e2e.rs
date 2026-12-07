//! 策略规则闭环的端到端测试。
//!
//! # 为什么需要这个文件
//!
//! 策略记忆此前只测到 `StrategyRuleStore`（生效规则、被取代规则、TTL、上限）。
//! 真正决定行为的是 `StrategyRuleManager::distill` 这条链：
//!
//! ```text
//!   执行历史 → LLM 蒸馏 StrategyRule → embedding
//!            → 找相似旧规则（阈值 0.7）→ LLM 判优 Add/Skip/Update/Delete
//!            → 落库 → instructions_for() 注入
//! ```
//!
//! 这条链最危险的地方是**冲突**：新旧规则矛盾时直接追加，
//! prompt 里会同时出现「用 v1」和「用 v2」。这里用确定性 embedding
//! 与本地 OpenAI mock 把四个判优分支都真实跑一遍。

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
    knowledge::embedder::Embedder,
    memory::{prompt::STRATEGY_INJECTION_HEADER, strategy_manager::StrategyRuleManager},
};

// ---------------------------------------------------------------------------
// 确定性向量化器
// ---------------------------------------------------------------------------

/// 所有文本都映射到同一向量：只要库里有规则，就一定会成为冲突候选。
struct ConstantEmbedder;

#[async_trait]
impl Embedder for ConstantEmbedder {
    async fn embed(&self, texts: &[String]) -> anyhow::Result<Vec<Vec<f32>>> {
        Ok(texts.iter().map(|_| vec![1.0, 0.0]).collect())
    }

    fn embedding_dim(&self) -> usize {
        2
    }
}

/// 按主题分桶：带「接口」的进第一维，其余进第二维。
///
/// 用来验证「相似度低于阈值时不调用 LLM 判优」。
struct TopicEmbedder;

#[async_trait]
impl Embedder for TopicEmbedder {
    async fn embed(&self, texts: &[String]) -> anyhow::Result<Vec<Vec<f32>>> {
        Ok(texts
            .iter()
            .map(|text| {
                if text.contains("接口") {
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

    match state.responses.lock().unwrap().pop_front() {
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
        "id": "chatcmpl-strategy",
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
        "id": "chatcmpl-strategy",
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

fn extraction(rule: &str, scope: &str) -> Value {
    assistant_json(&json!({"rule": rule, "scope": scope}))
}

fn verdict(decision: &str) -> Value {
    assistant_json(&json!({"decision": decision, "reason": "test verdict"}))
}

fn manager(embedder: Box<dyn Embedder>) -> anyhow::Result<StrategyRuleManager> {
    StrategyRuleManager::with_embedder(":memory:", "test-model", embedder)
}

fn history() -> &'static str {
    "[user]: 多位数乘法怎么算\n[assistant]: 先做竖式验算"
}

// ---------------------------------------------------------------------------
// 基本链路：蒸馏 → 注入
// ---------------------------------------------------------------------------

#[tokio::test]
async fn distill_stores_a_rule_and_renders_it_as_an_instruction() -> anyhow::Result<()> {
    let mock = MockServer::start(vec![extraction("多位数乘法先验算", "多步算术")]).await;
    let manager = manager(Box::new(ConstantEmbedder))?;

    let id = manager
        .distill("math", history())
        .await?
        .expect("第一条规则应保存");
    assert!(!id.is_empty());

    let instructions = manager
        .instructions_for("math")?
        .expect("规则应渲染成 instructions");
    assert!(
        instructions.starts_with(STRATEGY_INJECTION_HEADER),
        "{instructions}"
    );
    assert!(instructions.contains("多位数乘法先验算"), "{instructions}");

    // 空库没有冲突候选，不该多调一次判优。
    assert_eq!(mock.served(), 1);
    let requests = mock.requests();
    let prompt = requests[0]["messages"][0]["content"]
        .as_str()
        .expect("extraction prompt");
    assert!(prompt.contains("[user]: 多位数乘法怎么算"), "{prompt}");
    Ok(())
}

#[tokio::test]
async fn rules_are_scoped_to_the_agent_that_learned_them() -> anyhow::Result<()> {
    let _mock = MockServer::start(vec![extraction("先验算", "多步算术")]).await;
    let manager = manager(Box::new(ConstantEmbedder))?;
    manager.distill("math", history()).await?;

    assert!(manager.instructions_for("math")?.is_some());
    assert!(
        manager.instructions_for("coder")?.is_none(),
        "数学 agent 的经验不该进 coder 的提示词"
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// 四种判优分支
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_duplicate_rule_is_skipped() -> anyhow::Result<()> {
    let mock = MockServer::start(vec![
        extraction("多位数乘法先验算", "多步算术"),
        extraction("多位数乘法先验算", "多步算术"),
        verdict("SKIP"),
    ])
    .await;
    let manager = manager(Box::new(ConstantEmbedder))?;

    assert!(manager.distill("math", history()).await?.is_some());
    assert!(
        manager.distill("math", history()).await?.is_none(),
        "完全相同的规则应跳过"
    );
    assert_eq!(manager.active_rules("math")?.len(), 1);
    assert_eq!(mock.served(), 3, "提取×2 + 判优×1");
    Ok(())
}

#[tokio::test]
async fn an_update_supersedes_the_old_rule() -> anyhow::Result<()> {
    let _mock = MockServer::start(vec![
        extraction("用 v1 接口", "接口调用"),
        extraction("用 v2 接口", "接口调用"),
        verdict("UPDATE"),
    ])
    .await;
    let manager = manager(Box::new(ConstantEmbedder))?;

    let old_id = manager.distill("coder", history()).await?.expect("旧规则");
    let new_id = manager
        .distill("coder", history())
        .await?
        .expect("新规则应保存");

    assert_ne!(old_id, new_id);
    let active = manager.active_rules("coder")?;
    assert_eq!(active.len(), 1, "被取代的旧规则不应再生效");
    assert_eq!(active[0].rule, "用 v2 接口");
    assert_eq!(
        active[0].supersedes.as_deref(),
        Some(old_id.as_str()),
        "新规则要记录它取代了谁"
    );

    let instructions = manager.instructions_for("coder")?.expect("instructions");
    assert!(instructions.contains("用 v2 接口"));
    assert!(!instructions.contains("用 v1 接口"), "旧规则不能再注入");
    Ok(())
}

#[tokio::test]
async fn a_delete_removes_the_outdated_rule() -> anyhow::Result<()> {
    let _mock = MockServer::start(vec![
        extraction("旧方案仍可用", "接口调用"),
        extraction("旧方案已废弃", "接口调用"),
        verdict("DELETE"),
    ])
    .await;
    let manager = manager(Box::new(ConstantEmbedder))?;

    manager.distill("coder", history()).await?;
    manager.distill("coder", history()).await?;

    let active = manager.active_rules("coder")?;
    assert_eq!(active.len(), 1, "过时规则应被移除而不是并存");
    assert_eq!(active[0].rule, "旧方案已废弃");
    Ok(())
}

#[tokio::test]
async fn an_add_keeps_both_rules() -> anyhow::Result<()> {
    let _mock = MockServer::start(vec![
        extraction("先写测试", "接口开发"),
        extraction("先读接口定义", "接口开发"),
        verdict("ADD"),
    ])
    .await;
    let manager = manager(Box::new(ConstantEmbedder))?;

    manager.distill("coder", history()).await?;
    manager.distill("coder", history()).await?;

    let active = manager.active_rules("coder")?;
    assert_eq!(active.len(), 2, "不冲突的规则应并存");
    Ok(())
}

// ---------------------------------------------------------------------------
// 阈值门：不相似的旧规则不交给 LLM
// ---------------------------------------------------------------------------

#[tokio::test]
async fn dissimilar_rules_never_reach_the_llm_judge() -> anyhow::Result<()> {
    // 第一条规则讲接口，第二条讲多步算术：embedding 落在不同维度，
    // 相似度 0 < 0.7，因此不该出现第三次（判优）请求。
    let mock = MockServer::start(vec![
        extraction("先读接口定义", "接口调用"),
        extraction("先做竖式验算", "多步算术"),
    ])
    .await;
    let manager = manager(Box::new(TopicEmbedder))?;

    manager.distill("coder", history()).await?;
    manager
        .distill("coder", history())
        .await?
        .expect("不冲突的规则应直接新增");

    assert_eq!(manager.active_rules("coder")?.len(), 2);
    assert_eq!(mock.served(), 2, "只有两次提取；相似度不足时不应调用判优");
    Ok(())
}

// ---------------------------------------------------------------------------
// 失败降级
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_extraction_failure_returns_none() -> anyhow::Result<()> {
    let mock = MockServer::start(vec![assistant_text("not json")]).await;
    let manager = manager(Box::new(ConstantEmbedder))?;

    assert!(manager.distill("math", history()).await?.is_none());
    assert_eq!(mock.served(), 1);
    assert!(manager.active_rules("math")?.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_empty_rule_is_treated_as_nothing_to_learn() -> anyhow::Result<()> {
    let mock = MockServer::start(vec![extraction("   ", "多步算术")]).await;
    let manager = manager(Box::new(ConstantEmbedder))?;

    assert!(manager.distill("math", history()).await?.is_none());
    assert_eq!(mock.served(), 1);
    assert!(manager.active_rules("math")?.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_embedding_failure_skips_the_rule() -> anyhow::Result<()> {
    let mock = MockServer::start(vec![extraction("先验算", "多步算术")]).await;
    let manager = manager(Box::new(FailingEmbedder))?;

    assert!(manager.distill("math", history()).await?.is_none());
    assert_eq!(mock.served(), 1, "只调用了提取");
    assert!(manager.active_rules("math")?.is_empty());
    Ok(())
}
