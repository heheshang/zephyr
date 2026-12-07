//! 向量化与向量检索的离线端到端测试。
//!
//! # 为什么需要这个文件
//!
//! `search::embedding` 与 `search::vector_search` 原有测试直接调用真实
//! embedding 接口，因此标准测试命令必须 `--skip` 掉它们——这条链路实际上
//! 长期没有门禁。这里起一个本地 OpenAI 兼容 `/v1/embeddings` mock，
//! 把线上会遇到的形状都跑一遍：
//!
//! ```text
//!   单批 ≤ 10 → 多批拼接 → 批内 index 排序 → 向量检索排序
//!   → KnowledgeBaseManager 通过 ApiEmbedder 走同一条路径
//! ```
//!
//! mock 特意把 `data` 倒序返回：真实网关不保证顺序，调用方必须按
//! `index` 还原，否则跨批顺序会静默错乱。

use std::sync::{
    Arc, Mutex, MutexGuard,
    atomic::{AtomicUsize, Ordering},
};

use axum::{Router, extract::State, response::IntoResponse, routing::post};
use serde_json::{Value, json};
use zephyr::{
    constant::TEXT_EMBEDDING_3_SMALL_MODEL,
    knowledge::{embedder::ApiEmbedder, knowledge_base::KnowledgeBaseManager},
    search::{
        embedding::{EMBEDDING_BATCH_SIZE, embed_text, embed_texts},
        vector_search::vector_search,
    },
};

// ---------------------------------------------------------------------------
// 环境变量守卫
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

// ---------------------------------------------------------------------------
// 确定性向量
// ---------------------------------------------------------------------------

/// 把文本映射到二维语义空间。
///
/// 维度虽少，但足以让排序、阈值和跨批顺序都可断言。
fn vector_for(text: &str) -> Vec<f32> {
    // 分批顺序用例：把句子序号编码进第一维。
    if let Some(index) = embedded_index(text) {
        return vec![index as f32, 1.0];
    }

    if text.contains("Artificial Intelligence") {
        vec![1.0, 0.0]
    } else if text.contains("Deep learning") {
        vec![0.9, 0.1]
    } else if text.contains("Machine learning") {
        vec![0.7, 0.3]
    } else if text.contains("Python is") {
        vec![0.4, 0.6]
    } else if text.contains("Cats") {
        vec![0.0, 1.0]
    } else if text.contains('圆') {
        vec![1.0, 0.0]
    } else {
        vec![0.5, 0.5]
    }
}

/// 从「第 N 句话」里取出 N。
fn embedded_index(text: &str) -> Option<u32> {
    let rest = text.split("第 ").nth(1)?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

// ---------------------------------------------------------------------------
// 本地 embeddings mock
// ---------------------------------------------------------------------------

enum Mode {
    /// 正常响应，但把 data 倒序返回，强制调用方按 index 还原。
    Normal,
    /// 返回比输入少一条向量，用来验证数量校验。
    Short,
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
        let address = listener.local_addr().expect("mock addr");

        let state = Arc::new(MockState {
            mode: Mutex::new(mode),
            requests: Mutex::new(Vec::new()),
            served: AtomicUsize::new(0),
        });
        let router = Router::new()
            .route("/v1/embeddings", post(embeddings))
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

async fn embeddings(State(state): State<Arc<MockState>>, body: String) -> axum::response::Response {
    let request: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    state.requests.lock().unwrap().push(request.clone());
    state.served.fetch_add(1, Ordering::SeqCst);

    // `input` 可能是字符串，也可能是字符串数组。
    let inputs: Vec<String> = match &request["input"] {
        Value::String(text) => vec![text.clone()],
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    };

    let short = matches!(&*state.mode.lock().unwrap(), Mode::Short);
    let mut data: Vec<Value> = inputs
        .iter()
        .enumerate()
        .map(|(index, text)| {
            json!({
                "index": index,
                "object": "embedding",
                "embedding": vector_for(text),
            })
        })
        .collect();

    if short && !data.is_empty() {
        data.pop();
    }
    // 倒序返回：真实网关不保证 data 顺序。
    data.reverse();

    let response = json!({
        "object": "list",
        "model": TEXT_EMBEDDING_3_SMALL_MODEL,
        "data": data,
        "usage": {"prompt_tokens": 1, "total_tokens": 1}
    });
    axum::Json(response).into_response()
}

// ---------------------------------------------------------------------------
// 分批与顺序
// ---------------------------------------------------------------------------

#[tokio::test]
async fn embeddings_are_batched_and_order_is_preserved_across_batches() -> anyhow::Result<()> {
    let mock = MockServer::start(Mode::Normal).await;

    // 23 条跨过单批上限 10：应为 10 + 10 + 3 三批。
    let texts: Vec<String> = (0..23)
        .map(|index| format!("第 {index} 句话，用来验证分批顺序。"))
        .collect();

    let embeddings = embed_texts(&texts, "text-embedding-v3").await?;

    assert_eq!(embeddings.len(), texts.len());
    for (index, embedding) in embeddings.iter().enumerate() {
        assert_eq!(
            embedding[0], index as f32,
            "第 {index} 条向量取错了——跨批顺序被打乱"
        );
    }

    let requests = mock.requests();
    assert_eq!(requests.len(), 3, "23 条应拆成 3 批");
    let sizes: Vec<usize> = requests
        .iter()
        .map(|request| request["input"].as_array().expect("批输入是数组").len())
        .collect();
    assert_eq!(sizes, vec![10, 10, 3]);
    assert!(
        sizes.iter().all(|size| *size <= EMBEDDING_BATCH_SIZE),
        "单批不得超过 {EMBEDDING_BATCH_SIZE}：{sizes:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_single_text_is_sent_as_a_one_item_batch() -> anyhow::Result<()> {
    let mock = MockServer::start(Mode::Normal).await;

    let embedding = embed_text("Artificial Intelligence", "text-embedding-v3").await?;

    assert_eq!(embedding, vec![1.0, 0.0]);
    assert_eq!(
        mock.requests()[0]["input"],
        json!(["Artificial Intelligence"]),
        "单条文本也会走数组输入（embed_text 复用 embed_texts）"
    );
    assert_eq!(mock.served(), 1);
    Ok(())
}

#[tokio::test]
async fn an_empty_input_makes_no_request() -> anyhow::Result<()> {
    let mock = MockServer::start(Mode::Normal).await;

    let embeddings = embed_texts(&[], "text-embedding-v3").await?;

    assert!(embeddings.is_empty());
    assert_eq!(mock.served(), 0, "空输入不该产生网络请求");
    Ok(())
}

#[tokio::test]
async fn a_response_with_the_wrong_vector_count_is_an_error() -> anyhow::Result<()> {
    let _mock = MockServer::start(Mode::Short).await;

    let error = embed_texts(
        &["第一条".to_owned(), "第二条".to_owned()],
        "text-embedding-v3",
    )
    .await
    .expect_err("向量数量不足必须报错，不能静默错位");

    assert!(
        error
            .to_string()
            .contains("returned 1 vectors for a batch of 2"),
        "{error}"
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// 向量检索
// ---------------------------------------------------------------------------

#[tokio::test]
async fn vector_search_ranks_documents_by_cosine_similarity() -> anyhow::Result<()> {
    let mock = MockServer::start(Mode::Normal).await;

    let documents: Vec<String> = [
        "Python is a programming language",
        "Machine learning uses Python extensively",
        "Cats are popular pets",
        "Deep learning is a subset of machine learning",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();

    let results = vector_search("Artificial Intelligence", &documents, 4).await?;

    let ranked: Vec<&str> = results.iter().map(|hit| hit.text.as_str()).collect();
    let expected: Vec<&str> = [3, 1, 0, 2]
        .iter()
        .map(|&index| documents[index].as_str())
        .collect();
    assert_eq!(ranked, expected);
    // 相似度必须降序。
    for pair in results.windows(2) {
        assert!(pair[0].similarity >= pair[1].similarity);
    }

    // 一次查询 + 一次候选批量。
    assert_eq!(mock.served(), 2);
    let requests = mock.requests();
    assert_eq!(requests[0]["input"], json!(["Artificial Intelligence"]));
    assert_eq!(
        requests[1]["input"].as_array().map(Vec::len),
        Some(documents.len())
    );
    Ok(())
}

#[tokio::test]
async fn vector_search_truncates_to_top_k() -> anyhow::Result<()> {
    let _mock = MockServer::start(Mode::Normal).await;
    let documents: Vec<String> = ["Python is a programming language", "Cats are popular pets"]
        .into_iter()
        .map(str::to_owned)
        .collect();

    let results = vector_search("Python is a language", &documents, 1).await?;

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].text, documents[0]);
    Ok(())
}

// ---------------------------------------------------------------------------
// KnowledgeBaseManager 的真实 ApiEmbedder 路径
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_knowledge_base_works_through_the_api_embedder() -> anyhow::Result<()> {
    // `ApiEmbedder` 默认 1024 维；vec0 建表后不可改维度，这里显式指定 2 维
    // 与 mock 对齐。它证明知识库最终走的也是 embed_texts 这条路径。
    let _mock = MockServer::start(Mode::Normal).await;
    let embedder = ApiEmbedder::new(TEXT_EMBEDDING_3_SMALL_MODEL).with_dim(2);
    let manager = KnowledgeBaseManager::with_embedder(":memory:", Box::new(embedder))?
        .with_chunking(60, 10)
        .with_min_similarity(0.0);

    manager
        .add_document("圆的面积", "test://math", "圆的面积等于 π 乘以半径的平方。")
        .await?;

    let result = manager.search_default("圆的面积").await?;

    assert!(!result.hits.is_empty(), "应命中已入库文档");
    assert!(result.hits[0].text.contains("半径"));
    assert_eq!(manager.list_documents()?.len(), 1);
    Ok(())
}
