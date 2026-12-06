//! 一次 agent 调用的结果摘要（agent 层语义）。
//!
//! # 为什么不让后端直接看 `AgentResult`
//!
//! `finish()` 需要知道"这次运行成功还是失败、输出是什么"。这些信息 agent 层
//! 一定有，但**格式是 agent 语义**（`AgentResult<serde_json::Value>` +
//! `ExecutionContext`），后端不认。所以这里把答案压成一个与后端无关的摘要。
//!
//! # 字段
//!
//! - `context`：执行结束后的上下文。后端从这里取会话事件重建 Transcript。
//! - `output`：最终输出。`None` 表示没有产出（失败或未完成）。
//! - `error`：失败原因。`Some` 表示异常终止。
//! - `status`：本次运行的状态。后端据此决定 span 的 status。

use crate::execution::{AgentStatus, ExecutionContext};

pub struct AgentOutcome<'a> {
    /// 执行上下文（提供会话事件，用于重建 Transcript）。
    pub context: &'a ExecutionContext,
    /// 最终输出。`None` 表示没有产出（失败或未完成）。
    pub output: Option<&'a serde_json::Value>,
    /// 失败原因。`Some` 表示异常终止。
    pub error: Option<&'a anyhow::Error>,
    /// 本次运行的状态。
    pub status: AgentStatus,
}
