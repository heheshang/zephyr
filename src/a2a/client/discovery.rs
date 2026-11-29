//! Agent Card 发现。
//!
//! 规范 8.2 节规定客户端通过 `/.well-known/agent-card.json` 发现远端
//! agent 的自描述清单；拿到卡片后，把卡片里的**首选接口地址**作为后续
//! JSON-RPC 调用的端点。
//!
//! ```text
//!   base_url ──► GET {base_url}/.well-known/agent-card.json
//!                      │
//!                      ├── 200 + AgentCard ──► endpoint = card.supportedInterfaces[0].url
//!                      └── 失败            ──► 返回错误（不构造半成品客户端）
//! ```
//!
//! # 鉴权
//!
//! Agent Card 通常公开，但有些部署会把发现端点也纳入保护。三个入口
//! （[`A2AClient::discover`]、[`A2AClient::discover_with_auth`]、
//! [`A2AClient::discover_with_headers`]）的差别只在于发现请求带什么头。

use std::collections::HashMap;

use super::A2AClient;
use crate::a2a::{card::AgentCard, types::WELL_KNOWN_AGENT_CARD_PATH};

impl A2AClient {
    /// 从远端 agent 的**基础地址**创建客户端并执行发现。
    ///
    /// `base_url` 形如 `http://127.0.0.1:8080`；发现会请求
    /// `{base_url}/.well-known/agent-card.json`，成功后把卡片里的首选接口
    /// 地址写入 `endpoint`。
    ///
    /// # 鉴权
    ///
    /// 本方法**不带**任何凭据。若远端开启了鉴权，
    /// 请改用 [`A2AClient::discover_with_auth`]。
    pub async fn discover(base_url: impl Into<String>) -> anyhow::Result<Self> {
        Self::discover_with_headers(base_url, &HashMap::new()).await
    }

    /// 发现远端 agent，并附带鉴权凭据。
    ///
    /// 开启鉴权的服务端会保护 `/rpc`，但 **Agent Card 本身通常仍然公开**
    /// （否则客户端拿不到卡片就不知道该用什么凭据）。
    ///
    /// 这里仍然允许带上凭据：有些部署会把卡片也纳入保护，
    /// 或者客户端拿到的卡片里声明了需要鉴权的扩展接口。
    pub async fn discover_with_auth(
        base_url: impl Into<String>,
        token: impl Into<String>,
    ) -> anyhow::Result<Self> {
        let mut headers = HashMap::new();
        headers.insert(
            "Authorization".to_owned(),
            format!("Bearer {}", token.into()),
        );
        Self::discover_with_headers(base_url, &headers).await
    }

    /// 发现远端 agent，附带自定义请求头。
    pub async fn discover_with_headers(
        base_url: impl Into<String>,
        headers: &HashMap<String, String>,
    ) -> anyhow::Result<Self> {
        let base_url = base_url.into();
        let card_url = format!(
            "{}{}",
            base_url.trim_end_matches('/'),
            WELL_KNOWN_AGENT_CARD_PATH
        );

        let mut builder = reqwest::Client::new().get(&card_url);
        for (name, value) in headers {
            builder = builder.header(name, value);
        }

        let card: AgentCard = builder.send().await?.error_for_status()?.json().await?;

        let endpoint = card
            .primary_url()
            .ok_or_else(|| anyhow::anyhow!("agent card at {card_url} has no supported interfaces"))?
            .to_owned();

        Ok(Self {
            http: reqwest::Client::new(),
            card: Some(card),
            endpoint,
            next_id: std::sync::atomic::AtomicU64::new(1),
            extra_headers: headers.clone(),
            context_id: std::sync::Mutex::new(None),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn discover_rejects_an_unreachable_endpoint() {
        // 用一个不可达的地址，确认错误是可预期的，而不是 panic。
        let error = A2AClient::discover("http://127.0.0.1:1").await;
        assert!(error.is_err());
    }
}
