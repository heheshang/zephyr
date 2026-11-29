//! 任务查询与生命周期操作：`GetTask` / `ListTasks` / `CancelTask` /
//! `GetExtendedAgentCard`。
//!
//! 这些方法都遵循同一个形状：
//!
//! ```text
//!   JSON-RPC 方法 + params ──► call_parsed::<T> ──► T
//!                                   │
//!                                   └─ 远端 A2A 错误 / 传输层错误都会转成 anyhow
//! ```
//!
//! 因此这里不再重复 `match` 信封，只保留每个方法自己的参数形状。

use serde_json::Value;

use super::A2AClient;
use crate::a2a::{card::AgentCard, jsonrpc::method, types::Task};

impl A2AClient {
    /// 查询任务状态。
    pub async fn get_task(&self, task_id: &str) -> anyhow::Result<Task> {
        self.call_parsed(method::GET_TASK, serde_json::json!({ "id": task_id }))
            .await
    }

    /// 列出任务，可按上下文过滤。
    pub async fn list_tasks(&self, context_id: Option<&str>) -> anyhow::Result<Vec<Task>> {
        let mut params = serde_json::Map::new();
        if let Some(context) = context_id {
            params.insert("contextId".to_owned(), Value::String(context.to_owned()));
        }

        self.call_parsed(method::LIST_TASKS, Value::Object(params))
            .await
    }

    /// 取消任务。
    pub async fn cancel_task(&self, task_id: &str) -> anyhow::Result<Task> {
        self.call_parsed(method::CANCEL_TASK, serde_json::json!({ "id": task_id }))
            .await
    }

    /// 获取扩展版 Agent Card。
    pub async fn extended_agent_card(&self) -> anyhow::Result<AgentCard> {
        self.call_parsed(method::GET_EXTENDED_AGENT_CARD, Value::Null)
            .await
    }
}
