//! MCP 子进程链路（stdio 协议）的端到端测试。
//!
//! # 为什么需要这个文件
//!
//! `McpClient` / `McpTool` 此前没有任何测试：真实路径要 `cargo run` 拉起
//! 一个子进程，测试里再嵌一层 cargo 会和构建锁打架。这里改用 Cargo 为
//! 集成测试提供的 `CARGO_BIN_EXE_wikipedia_mcp_server`，直接启动已构建
//! 的二进制；服务端支持 `WIKIPEDIA_API_URL` 覆盖，因此 Wikipedia 也能
//! 用本地 mock 顶替。
//!
//! 覆盖的链路：
//!
//! ```text
//!   子进程启动 → MCP initialize → list_tools（schema 透传）
//!            → call_tool → rmcp 适配器 → 本地 Wikipedia mock
//!            → 文本结果 / 404 文本 / 500 错误 / 参数错误
//! ```

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::Path,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::json;
use zephyr::{
    execution::ExecutionContext,
    tool::{
        Tool,
        mcp::{client::McpClient, mcp_tool::McpTool},
    },
};

/// 启动一个假的 Wikipedia REST 端点。
async fn start_wikipedia_mock() -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind wikipedia mock");
    let address = listener.local_addr().expect("mock addr");
    let router = Router::new().route("/wiki/{*rest}", get(summary));
    let handle = tokio::spawn(async move {
        axum::serve(listener, router).await.expect("wikipedia mock");
    });
    (format!("http://{address}/wiki/"), handle)
}

async fn summary(Path(rest): Path<String>) -> Response {
    let lower = rest.to_lowercase();
    if lower.contains("missing") {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"title": rest, "detail": "No matching page."})),
        )
            .into_response();
    }
    if lower.contains("boom") {
        return (StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response();
    }

    Json(json!({
        "titles": {"display": "Rust (programming language)"},
        "description": "General-purpose programming language",
        "extract": "Rust is a general-purpose programming language emphasizing performance and safety.",
        "thumbnail": {"source": "https://example.test/rust.png"},
        "content_urls": {"desktop": {"page": "https://en.wikipedia.org/wiki/Rust_(programming_language)"}}
    }))
    .into_response()
}

fn server_command(base_url: &str) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_wikipedia_mcp_server"));
    command.env("WIKIPEDIA_API_URL", base_url);
    command
}

async fn connect(base_url: &str) -> anyhow::Result<Arc<McpClient>> {
    Ok(Arc::new(
        McpClient::connect_command(server_command(base_url)).await?,
    ))
}

// ---------------------------------------------------------------------------
// list_tools：工具描述与 schema 透传
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_tools_exposes_the_wikipedia_summary_tool() -> anyhow::Result<()> {
    let (base_url, _handle) = start_wikipedia_mock().await;
    let client = connect(&base_url).await?;

    let tools = client.list_tools().await?;
    let tool = tools
        .iter()
        .find(|tool| tool.name.as_ref() == "wiki_summary")
        .unwrap_or_else(|| panic!("missing wiki_summary, got {:?}", tools))
        .clone();

    let adapter = McpTool::new(client.clone(), tool);
    assert_eq!(adapter.name(), "wiki_summary");
    assert!(!adapter.description().is_empty(), "工具描述不能丢");

    let parameters = adapter.parameters();
    assert_eq!(parameters["type"], "object");
    assert_eq!(parameters["properties"]["title"]["type"], "string");
    assert_eq!(parameters["required"], json!(["title"]));
    Ok(())
}

// ---------------------------------------------------------------------------
// call_tool：真实 stdio 往返
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_tool_call_round_trips_through_stdio_and_the_mock_api() -> anyhow::Result<()> {
    let (base_url, _handle) = start_wikipedia_mock().await;
    let client = connect(&base_url).await?;
    let tool = client
        .list_tools()
        .await?
        .into_iter()
        .find(|tool| tool.name.as_ref() == "wiki_summary")
        .expect("wiki_summary");
    let adapter = McpTool::new(client, tool);

    let output = adapter
        .execute(
            r#"{"title":"Rust (programming language)"}"#,
            &ExecutionContext::default(),
        )
        .await?;

    assert!(output.contains("# Rust (programming language)"), "{output}");
    assert!(
        output.contains("General-purpose programming language"),
        "{output}"
    );
    assert!(
        output.contains("Rust is a general-purpose programming language"),
        "{output}"
    );
    assert!(output.contains("Thumbnail:"), "{output}");
    assert!(output.contains("Source:"), "{output}");
    Ok(())
}

#[tokio::test]
async fn a_missing_page_is_returned_as_text_not_an_error() -> anyhow::Result<()> {
    let (base_url, _handle) = start_wikipedia_mock().await;
    let client = connect(&base_url).await?;
    let tool = client
        .list_tools()
        .await?
        .into_iter()
        .find(|tool| tool.name.as_ref() == "wiki_summary")
        .expect("wiki_summary");
    let adapter = McpTool::new(client, tool);

    let output = adapter
        .execute(r#"{"title":"Missing page"}"#, &ExecutionContext::default())
        .await?;

    assert!(output.contains("No Wikipedia page found"), "{output}");
    assert!(output.contains("No matching page."), "{output}");
    Ok(())
}

#[tokio::test]
async fn a_server_error_propagates_as_an_mcp_error() -> anyhow::Result<()> {
    let (base_url, _handle) = start_wikipedia_mock().await;
    let client = connect(&base_url).await?;
    let tool = client
        .list_tools()
        .await?
        .into_iter()
        .find(|tool| tool.name.as_ref() == "wiki_summary")
        .expect("wiki_summary");
    let adapter = McpTool::new(client, tool);

    let error = adapter
        .execute(r#"{"title":"boom"}"#, &ExecutionContext::default())
        .await
        .expect_err("上游 500 必须作为工具错误返回");

    assert!(
        error.to_string().contains("500"),
        "错误里应带上游状态码：{error}"
    );
    Ok(())
}

#[tokio::test]
async fn invalid_arguments_are_rejected_by_the_mcp_server() -> anyhow::Result<()> {
    let (base_url, _handle) = start_wikipedia_mock().await;
    let client = connect(&base_url).await?;
    let tool = client
        .list_tools()
        .await?
        .into_iter()
        .find(|tool| tool.name.as_ref() == "wiki_summary")
        .expect("wiki_summary");
    let adapter = McpTool::new(client, tool);

    let error = adapter
        .execute(r#"{"wrong":true}"#, &ExecutionContext::default())
        .await
        .expect_err("缺少 title 必须失败");

    let message = error.to_string();
    assert!(
        message.contains("missing field `title`"),
        "错误应保留服务端的参数校验信息：{message}"
    );
    assert!(
        message.contains("wiki_summary"),
        "错误应指出是哪个 MCP 工具失败：{message}"
    );
    Ok(())
}
