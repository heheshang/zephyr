//! 兼容路径：事件模型已下沉到 [`crate::conversation`]。
//!
//! `agent` 不再是这些共享类型的定义者——`llm` / `session` / `eval` / `memory`
//! 都会用到它们，若定义在这里就会形成"基础类型反向依赖编排层"的分层违规。
//! 这里只保留 re-export，既有代码与公开 API 仍然可用。

pub use crate::conversation::{
    AgentEvent, ContentItem, Message, ToolCall, ToolResult, ToolResultStatus,
};
