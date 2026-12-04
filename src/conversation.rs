//! 会话事件模型：一次运行"发生了什么"的共享语言。
//!
//! # 为什么是独立的中立层
//!
//! `AgentEvent` / `ContentItem` / `Message` / `ToolCall` / `ToolResult`
//! 会被 `llm`（构造请求）、`session`（保存历史）、`eval`（重建 Transcript）、
//! `memory`（提取记忆）同时使用。它们曾经定义在 `agent::event`，导致
//! 这些模块全部反向依赖编排层。
//!
//! 本模块只依赖 `serde` / `chrono` / `uuid`，不依赖任何项目内上层模块。
//! `agent::event` 保留为 re-export 兼容路径。

use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct AgentEvent {
    pub id: String,
    pub execution_id: String,
    pub timestamp: chrono::DateTime<Utc>,
    pub author: String,
    pub content: Vec<ContentItem>,
}

impl AgentEvent {
    pub fn new(
        execution_id: impl Into<String>,
        author: impl Into<String>,
        content: Vec<ContentItem>,
    ) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            execution_id: execution_id.into(),
            timestamp: chrono::Utc::now(),
            author: author.into(),
            content,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentItem {
    Message(Message),

    ToolCall(ToolCall),

    ToolResult(ToolResult),
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Message {
    pub role: String,
    pub content: String,
}

impl Message {
    pub fn new(role: String, content: String) -> Self {
        Self { role, content }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ToolCall {
    pub tool_call_id: String,
    pub name: String,
    pub arguments: serde_json::Value,
}

impl ToolCall {
    pub fn new(tool_call_id: String, name: String, arguments: serde_json::Value) -> Self {
        Self {
            tool_call_id,
            name,
            arguments,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ToolResult {
    pub tool_call_id: String,
    pub name: String,
    pub status: ToolResultStatus,
    pub content: String,
}

impl ToolResult {
    pub fn new(
        tool_call_id: String,
        name: String,
        status: ToolResultStatus,
        content: String,
    ) -> Self {
        Self {
            tool_call_id,
            name,
            status,
            content,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "snake_case")]
pub enum ToolResultStatus {
    Success,
    Error,
}
