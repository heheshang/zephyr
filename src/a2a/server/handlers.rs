//! A2A 服务端的 HTTP 端点。
//!
//! 本文件只关心 **HTTP 绑定**：路由到处理器、读取头与请求体、鉴权、
//! 把结果写回 HTTP 响应。协议层的解析与业务分派分别属于
//! [`jsonrpc`](crate::a2a::jsonrpc) 与 [`dispatch`]。
//!
//! ```text
//!   GET /.well-known/agent-card.json ──► agent_card_handler ──► AgentCard + ETag
//!
//!   POST /rpc ──► rpc_handler
//!                   ├─ 鉴权失败 ──────────────► 401 + JSON-RPC error
//!                   ├─ JSON 解析失败 ─────────► 400 + JSON-RPC error
//!                   ├─ 流式方法 ──────────────► streaming::streaming_response（SSE）
//!                   └─ 其他方法 ──────────────► dispatch::dispatch（JSON）
//! ```

use std::sync::Arc;

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};

use crate::a2a::{
    error::A2AError,
    jsonrpc::{JsonRpcRequest, JsonRpcResponse, parse_service_params},
    server::{A2AServerState, dispatch, streaming},
};

/// `GET /.well-known/agent-card.json` 的处理器。
///
/// Agent Card 是公开信息，规范 8.6 节建议用 ETag / Cache-Control 控制缓存。
pub(crate) async fn agent_card_handler(
    State(state): State<Arc<A2AServerState>>,
) -> impl IntoResponse {
    let etag = format!("W/\"{}\"", crate::a2a::types::A2A_PROTOCOL_VERSION);

    (
        StatusCode::OK,
        [(axum::http::header::CACHE_CONTROL, "public, max-age=300")],
        Json(state.card.clone()),
    )
        .into_response()
        .with_etag(etag)
}

/// 便捷方法：给响应加 ETag。
trait WithEtag {
    fn with_etag(self, etag: String) -> Response;
}

impl WithEtag for Response {
    fn with_etag(self, etag: String) -> Response {
        let mut response = self;
        if let Ok(value) = etag.parse() {
            response
                .headers_mut()
                .insert(axum::http::header::ETAG, value);
        }
        response
    }
}

/// `POST /rpc` 的处理器。
///
/// 先按方法分流：流式方法返回 SSE，其余返回普通 JSON。
pub(crate) async fn rpc_handler(
    State(state): State<Arc<A2AServerState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    // 鉴权：先于任何业务处理。
    //
    // 失败时返回 HTTP 401 + JSON-RPC 错误——客户端既能看出是鉴权问题
    // （状态码），也能按 JSON-RPC 惯例解析错误体。
    if let Some(authenticator) = &state.authenticator
        && let Err(error) =
            authenticator.authenticate(crate::a2a::auth::authorization_header(&headers))
    {
        let failure =
            JsonRpcResponse::failure(None, A2AError::AuthenticationFailed(error.message()));
        return dispatch::json_response(failure, StatusCode::UNAUTHORIZED);
    }

    let request: JsonRpcRequest = match serde_json::from_str(&body) {
        Ok(request) => request,
        Err(error) => {
            let failure = JsonRpcResponse::failure(
                None,
                A2AError::InvalidRequest(format!("malformed JSON: {error}")),
            );
            return dispatch::json_response(failure, StatusCode::BAD_REQUEST);
        }
    };

    // 服务参数：客户端通过 HTTP 头传递 A2A-Version / A2A-Extensions。
    let header_map: std::collections::HashMap<String, String> = headers
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.as_str().to_owned(), value.to_owned()))
        })
        .collect();
    let service_params = parse_service_params(&header_map);

    // 流式方法走 SSE。
    if streaming::is_streaming_method(&request.method) {
        return streaming::streaming_response(state, request, service_params);
    }

    let response = dispatch::dispatch(&state, request, service_params).await;

    let status = match &response {
        JsonRpcResponse::Success(_) => StatusCode::OK,
        JsonRpcResponse::Failure(error) => {
            if error.error.code == -32601 || error.error.code == -32600 {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::OK
            }
        }
    };

    dispatch::json_response(response, status)
}
