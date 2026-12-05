//! A2A 客户端：发现远端 agent 并与之通信。
//!
//! # 规范依据
//!
//! - 规范 8.2 节：通过 `/.well-known/agent-card.json` 发现 Agent Card；
//! - 规范 9.3 节：JSON-RPC 2.0 请求格式；
//! - 规范 9.2 节：服务参数通过 HTTP 头传递。
//!
//! # 调用流程
//!
//! ```text
//!   A2AClient::discover(url)
//!        │
//!        ├──► GET {url}/.well-known/agent-card.json
//!        │        └──► AgentCard（拿到能力、skill、首选接口）
//!
//!   client.send_text("你好")
//!        │
//!        ├──► POST {接口地址}   Content-Type: application/json
//!        │      A2A-Version: 1.0
//!        │      {jsonrpc, id, method: "SendMessage", params: {message}}
//!        │
//!        └──► SendMessageResponse（Task 或 Message）
//! ```
//!
//! # 模块结构
//!
//! ```text
//!   client/mod.rs        ── A2AClient 本体：连接配置、JSON-RPC 调用、上下文记忆
//!   client/discovery.rs  ── Agent Card 发现（普通 / 鉴权 / 自定义头）
//!   client/messaging.rs  ── SendMessage 与 SendStreamingMessage
//!   client/tasks.rs      ── GetTask / ListTasks / CancelTask / GetExtendedAgentCard
//! ```
//!
//! 所有子模块都通过 `impl A2AClient` 扩展方法，对外仍然是**同一个类型**——
//! 拆分只影响源码组织，不改变 [`crate::a2a::client::A2AClient`] 的使用方式。

mod discovery;
mod messaging;
mod tasks;

use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::a2a::{
    card::AgentCard,
    error::A2AError,
    jsonrpc::{JsonRpcRequest, JsonRpcResponse, service_param},
    types::A2A_PROTOCOL_VERSION,
};

/// A2A 客户端。
pub struct A2AClient {
    http: reqwest::Client,
    /// 远端 agent 的卡片（`discover` 之后可用）。
    card: Option<AgentCard>,
    /// JSON-RPC 端点地址。
    endpoint: String,
    /// 请求 id 计数器。
    next_id: AtomicU64,
    /// 额外请求头。
    extra_headers: HashMap<String, String>,
    /// 当前会话的 `contextId`，由服务端分配，客户端自动记住以便多轮对话。
    context_id: Mutex<Option<String>>,
}

impl A2AClient {
    /// 用给定端点创建客户端。
    ///
    /// `endpoint` 是 JSON-RPC 的完整地址，例如
    /// `http://127.0.0.1:8080/rpc`。
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self {
            http: reqwest::Client::new(),
            card: None,
            endpoint: endpoint.into(),
            next_id: AtomicU64::new(1),
            extra_headers: HashMap::new(),
            context_id: Mutex::new(None),
        }
    }

    /// 已发现的 agent 卡片。
    pub fn card(&self) -> Option<&AgentCard> {
        self.card.as_ref()
    }

    /// JSON-RPC 端点地址。
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// 设置请求时附带的额外头（例如 `Authorization`）。
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_headers.insert(name.into(), value.into());
        self
    }

    /// 生成下一个请求 id。
    fn next_request_id(&self) -> String {
        self.next_id.fetch_add(1, Ordering::Relaxed).to_string()
    }

    /// 当前记住的上下文标识。
    ///
    /// 返回克隆值而不是锁守卫：后续的异步调用会跨 `await`，
    /// 不能让 `MutexGuard` 活到下一个 await 点。
    fn current_context_id(&self) -> Option<String> {
        self.context_id
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// 记住服务端分配的上下文标识。
    fn remember_context_id(&self, context_id: Option<&str>) {
        if let Some(context_id) = context_id {
            *self
                .context_id
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(context_id.to_owned());
        }
    }

    /// 构造一个带好服务参数与额外头的 POST 请求。
    fn post_builder(&self) -> reqwest::RequestBuilder {
        let mut builder = self
            .http
            .post(&self.endpoint)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(service_param::VERSION, A2A_PROTOCOL_VERSION);

        for (name, value) in &self.extra_headers {
            builder = builder.header(name, value);
        }

        builder
    }

    /// 发送一个 JSON-RPC 请求并解析响应。
    ///
    /// 返回值分两层：`Ok(Ok(result))` 表示远端成功，`Ok(Err(error))` 表示
    /// 远端返回了 A2A 错误（错误码按规范映射保留），`Err(_)` 表示传输层
    /// 失败（网络、HTTP 状态码、JSON 解析失败）。
    async fn call(
        &self,
        method_name: &str,
        params: Value,
    ) -> Result<Result<Value, A2AError>, anyhow::Error> {
        let request = JsonRpcRequest::new(self.next_request_id(), method_name, params);

        let response = self
            .post_builder()
            .json(&request)
            .send()
            .await?
            .error_for_status()?;

        let envelope: JsonRpcResponse = response.json().await?;

        Ok(match envelope {
            JsonRpcResponse::Success(success) => Ok(success.result),
            JsonRpcResponse::Failure(failure) => Err(A2AError::from_rpc(
                failure.error.code,
                failure.error.message,
            )),
        })
    }

    /// 调用一个远端方法，并把结果反序列化成 `T`。
    ///
    /// 把"远端错误 → anyhow、JSON 形状不匹配 → anyhow"这两步收敛到一处，
    /// 避免每个业务方法都重复一遍 `match`。远端返回的 [`A2AError`] 经
    /// `?` 转成 `anyhow::Error` 时仍保留错误链，调用方仍可 downcast 还原。
    async fn call_parsed<T: DeserializeOwned>(
        &self,
        method_name: &str,
        params: Value,
    ) -> anyhow::Result<T> {
        let result = self.call(method_name, params).await?;
        Ok(serde_json::from_value(result?)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_keeps_the_given_endpoint() {
        let client = A2AClient::new("http://127.0.0.1:8080/rpc");
        assert_eq!(client.endpoint(), "http://127.0.0.1:8080/rpc");
        assert!(client.card().is_none());
    }

    #[test]
    fn request_ids_increase_monotonically() {
        let client = A2AClient::new("http://x/rpc");
        let first = client.next_request_id();
        let second = client.next_request_id();
        assert_ne!(first, second);
        assert_eq!(
            first.parse::<u64>().unwrap() + 1,
            second.parse::<u64>().unwrap()
        );
    }

    #[test]
    fn extra_headers_are_stored() {
        let client = A2AClient::new("http://x/rpc").with_header("Authorization", "Bearer t");
        assert_eq!(
            client
                .extra_headers
                .get("Authorization")
                .map(String::as_str),
            Some("Bearer t")
        );
    }

    #[test]
    fn context_id_is_remembered_after_first_assignment() {
        let client = A2AClient::new("http://x/rpc");
        assert!(client.current_context_id().is_none());

        client.remember_context_id(Some("ctx-1"));
        assert_eq!(client.current_context_id().as_deref(), Some("ctx-1"));

        // 后续没有新 contextId 时不应把已有值清空。
        client.remember_context_id(None);
        assert_eq!(client.current_context_id().as_deref(), Some("ctx-1"));
    }
}
