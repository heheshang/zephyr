//! A2A 协议的真实 HTTP 端到端测试。
//!
//! # 为什么需要这个文件
//!
//! `src/a2a/` 下的单元测试覆盖了卡片构造、JSON-RPC 编解码、方法分派和
//! 鉴权函数，但它们**都没有经过 HTTP 绑定层**。`handlers.rs` 里最容易
//! 静默出错的恰恰是绑定层：
//!
//! ```text
//!   GET /.well-known/agent-card.json  ── 公开、带 ETag / Cache-Control
//!   POST /rpc                         ── 鉴权 → 解析 → 版本协商 → 分派
//!   POST /a2a/rpc                     ── 子路径别名
//! ```
//!
//! 这里真的起一个 axum 服务、用 reqwest 发请求，断言状态码与响应体，
//! 覆盖「中间件顺序」「错误码 → HTTP 状态」这些只有过一遍网络才会暴露的行为。
//!
//! 所有用例都不调用 LLM：只测发现、鉴权、错误路径与任务查询。

use std::sync::Arc;

use reqwest::StatusCode;
use serde_json::{Value, json};
use zephyr::{
    a2a::{
        auth::BearerTokenAuthenticator,
        card::AgentCard,
        server::{A2AServer, A2AServerState},
        task_store::InMemoryTaskStore,
    },
    agent::model::Agent,
    tool::{ToolBox, calculator::CalculatorTool},
};

/// 一个已启动的测试服务端。
struct RunningServer {
    base_url: String,
    _handle: tokio::task::JoinHandle<()>,
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        // 测试结束时立刻释放端口，避免并行测试互相影响。
        self._handle.abort();
    }
}

/// 起一个监听随机端口、可选 Bearer Token 鉴权的服务端。
async fn spawn_server(token: Option<&str>) -> RunningServer {
    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(CalculatorTool));

    let agent = Arc::new(
        Agent::new(
            "test-model".to_owned(),
            vec!["You are a test agent.".to_owned()],
            Arc::new(toolbox),
        )
        .with_name("tester".to_owned())
        .with_description("A test agent".to_owned()),
    );

    // 先绑定端口，才能把真实地址写进 Agent Card。
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let address = listener.local_addr().expect("local addr");
    let base_url = format!("http://{address}");
    let rpc_url = format!("{base_url}/rpc");

    let card = AgentCard::from_agent(&agent, &rpc_url, "0.1.0").with_streaming(true);
    let mut state = A2AServerState::new(
        agent.clone(),
        card,
        Arc::new(InMemoryTaskStore::new()),
        agent.session_manager().clone(),
    );
    if let Some(token) = token {
        state = state.with_authenticator(Arc::new(BearerTokenAuthenticator::new(token)));
    }

    let router = A2AServer::new(Arc::new(state)).router();
    let handle = tokio::spawn(async move {
        axum::serve(listener, router).await.expect("a2a server");
    });

    RunningServer {
        base_url,
        _handle: handle,
    }
}

async fn post_rpc(
    client: &reqwest::Client,
    url: &str,
    body: &str,
    authorization: Option<&str>,
) -> reqwest::Response {
    let mut request = client
        .post(format!("{url}/rpc"))
        .header("Content-Type", "application/json")
        .body(body.to_owned());
    if let Some(authorization) = authorization {
        request = request.header("Authorization", authorization);
    }
    request.send().await.expect("rpc request")
}

fn rpc(method: &str, params: Value) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": "req-1",
        "method": method,
        "params": params,
    })
    .to_string()
}

// ---------------------------------------------------------------------------
// Agent Card 发现
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_agent_card_is_public_and_cacheable() -> anyhow::Result<()> {
    let server = spawn_server(None).await;
    let client = reqwest::Client::new();

    let response = client
        .get(format!("{}/.well-known/agent-card.json", server.base_url))
        .send()
        .await?;

    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response.headers().contains_key(reqwest::header::ETAG),
        "卡片应带 ETag，方便客户端缓存"
    );
    assert_eq!(
        response
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("public, max-age=300")
    );

    let card: Value = response.json().await?;
    assert_eq!(card["name"], "tester");
    assert_eq!(card["description"], "A test agent");
    assert_eq!(card["version"], "0.1.0");
    assert_eq!(card["capabilities"]["streaming"], true);
    assert_eq!(
        card["supportedInterfaces"][0]["url"],
        format!("{}/rpc", server.base_url),
        "卡片里的调用地址必须是可直接请求的 JSON-RPC 端点"
    );
    // 工具箱里的 calculator 应映射成一条 skill。
    assert!(
        card["skills"]
            .as_array()
            .is_some_and(|skills| skills.iter().any(|skill| skill["id"]
                .as_str()
                .is_some_and(|id| id.contains("calculator")))),
        "工具应暴露成 skill：{}",
        card["skills"]
    );
    Ok(())
}

#[tokio::test]
async fn the_card_endpoint_never_requires_authentication() -> anyhow::Result<()> {
    // 客户端要先拿到卡片才知道该发什么凭据；卡片若也要鉴权就成死结。
    let server = spawn_server(Some("secret")).await;
    let client = reqwest::Client::new();

    let response = client
        .get(format!("{}/.well-known/agent-card.json", server.base_url))
        .send()
        .await?;

    assert_eq!(response.status(), StatusCode::OK);
    Ok(())
}

// ---------------------------------------------------------------------------
// JSON-RPC 绑定：错误路径
// ---------------------------------------------------------------------------

#[tokio::test]
async fn malformed_json_is_an_invalid_request_with_http_400() -> anyhow::Result<()> {
    let server = spawn_server(None).await;
    let client = reqwest::Client::new();

    let response = post_rpc(&client, &server.base_url, "{not json", None).await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body: Value = response.json().await?;
    assert_eq!(body["jsonrpc"], "2.0");
    assert_eq!(body["error"]["code"], -32600);
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("malformed JSON")),
        "{body}"
    );
    Ok(())
}

#[tokio::test]
async fn an_unknown_method_is_method_not_found_with_http_400() -> anyhow::Result<()> {
    let server = spawn_server(None).await;
    let client = reqwest::Client::new();

    let response = post_rpc(
        &client,
        &server.base_url,
        &rpc("NoSuchMethod", json!({})),
        None,
    )
    .await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body: Value = response.json().await?;
    assert_eq!(body["error"]["code"], -32601);
    assert_eq!(body["id"], "req-1", "错误响应必须回带请求 id");
    Ok(())
}

#[tokio::test]
async fn an_incompatible_a2a_version_is_rejected() -> anyhow::Result<()> {
    let server = spawn_server(None).await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("{}/rpc", server.base_url))
        .header("Content-Type", "application/json")
        .header("A2A-Version", "9.0")
        .body(rpc("GetTask", json!({"id": "missing"})))
        .send()
        .await?;

    let body: Value = response.json().await?;
    assert_eq!(
        body["error"]["code"], -32009,
        "主版本不兼容必须返回 VersionNotSupported：{body}"
    );
    Ok(())
}

#[tokio::test]
async fn a_compatible_a2a_version_header_is_accepted() -> anyhow::Result<()> {
    let server = spawn_server(None).await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("{}/rpc", server.base_url))
        .header("Content-Type", "application/json")
        .header("A2A-Version", "1.0")
        .body(rpc("ListTasks", json!({})))
        .send()
        .await?;

    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await?;
    assert_eq!(body["result"], json!([]), "空任务列表是合法结果：{body}");
    Ok(())
}

// ---------------------------------------------------------------------------
// 任务查询
// ---------------------------------------------------------------------------

#[tokio::test]
async fn get_task_for_an_unknown_id_is_task_not_found() -> anyhow::Result<()> {
    let server = spawn_server(None).await;
    let client = reqwest::Client::new();

    let response = post_rpc(
        &client,
        &server.base_url,
        &rpc("GetTask", json!({"id": "missing"})),
        None,
    )
    .await;

    assert_eq!(
        response.status(),
        StatusCode::OK,
        "业务错误用 JSON-RPC 表达"
    );
    let body: Value = response.json().await?;
    assert_eq!(body["error"]["code"], -32001, "{body}");
    Ok(())
}

#[tokio::test]
async fn get_extended_agent_card_returns_the_same_card() -> anyhow::Result<()> {
    let server = spawn_server(None).await;
    let client = reqwest::Client::new();

    let response = post_rpc(
        &client,
        &server.base_url,
        &rpc("GetExtendedAgentCard", json!({})),
        None,
    )
    .await;

    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await?;
    assert_eq!(body["result"]["name"], "tester");
    Ok(())
}

#[tokio::test]
async fn subscribe_to_task_is_explicitly_unsupported() -> anyhow::Result<()> {
    let server = spawn_server(None).await;
    let client = reqwest::Client::new();

    let response = post_rpc(
        &client,
        &server.base_url,
        &rpc("SubscribeToTask", json!({"id": "missing"})),
        None,
    )
    .await;

    let body: Value = response.json().await?;
    assert_eq!(body["error"]["code"], -32004, "{body}");
    Ok(())
}

#[tokio::test]
async fn the_subpath_alias_also_dispatches_rpc() -> anyhow::Result<()> {
    let server = spawn_server(None).await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("{}/a2a/rpc", server.base_url))
        .header("Content-Type", "application/json")
        .body(rpc("ListTasks", json!({})))
        .send()
        .await?;

    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await?;
    assert_eq!(body["result"], json!([]));
    Ok(())
}

// ---------------------------------------------------------------------------
// 鉴权
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rpc_requests_are_rejected_without_a_token() -> anyhow::Result<()> {
    let server = spawn_server(Some("secret")).await;
    let client = reqwest::Client::new();

    let response = post_rpc(
        &client,
        &server.base_url,
        &rpc("ListTasks", json!({})),
        None,
    )
    .await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body: Value = response.json().await?;
    assert_eq!(body["error"]["code"], -32010, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("Missing authorization")),
        "{body}"
    );
    Ok(())
}

#[tokio::test]
async fn a_wrong_token_is_rejected() -> anyhow::Result<()> {
    let server = spawn_server(Some("secret")).await;
    let client = reqwest::Client::new();

    let response = post_rpc(
        &client,
        &server.base_url,
        &rpc("ListTasks", json!({})),
        Some("Bearer wrong"),
    )
    .await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body: Value = response.json().await?;
    assert_eq!(body["error"]["code"], -32010);
    Ok(())
}

#[tokio::test]
async fn the_correct_token_passes_authentication() -> anyhow::Result<()> {
    let server = spawn_server(Some("secret")).await;
    let client = reqwest::Client::new();

    let response = post_rpc(
        &client,
        &server.base_url,
        &rpc("ListTasks", json!({})),
        Some("Bearer secret"),
    )
    .await;

    // 鉴权通过后进入业务分派：ListTasks 成功。若仍返回 401 就说明
    // "鉴权成功"这条路径没走通。
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await?;
    assert_eq!(body["result"], json!([]), "{body}");
    Ok(())
}

#[tokio::test]
async fn a_malformed_authorization_header_is_rejected() -> anyhow::Result<()> {
    let server = spawn_server(Some("secret")).await;
    let client = reqwest::Client::new();

    let response = post_rpc(
        &client,
        &server.base_url,
        &rpc("ListTasks", json!({})),
        Some("secret"),
    )
    .await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body: Value = response.json().await?;
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("Malformed")),
        "{body}"
    );
    Ok(())
}
