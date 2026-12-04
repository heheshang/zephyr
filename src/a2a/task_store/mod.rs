//! A2A 任务存储。
//!
//! # 为什么需要单独的存储层
//!
//! A2A 的 `Task` 是**跨请求、跨进程**的生命周期实体：客户端发一条消息创建任务，
//! 之后可以用 `GetTask` 查状态、用 `CancelTask` 取消它。而项目里
//! [`crate::session::model::Session`] 是"一次对话的上下文"，语义相近但不完全一致：
//!
//! - Session 的 `events` 是内部的 `AgentEvent`，包含工具调用等内部细节；
//! - A2A 的 `Task` 对外暴露 `history`（消息序列）和 `artifacts`（产物）。
//!
//! 所以这里做一层**桥接**：A2A 的 `contextId` 直接复用 `Session` 的
//! `session_id`，任务状态与历史保存在 [`TaskStore`] 里，而 agent 的实际运行
//! 上下文（工具调用、审批状态）保存在 Session 里。两者用同一个 id 关联。
//!
//! # 生命周期
//!
//! ```text
//!   SendMessage
//!       │
//!       ├──▶ 查 store：消息指定的 taskId / contextId 对应的任务存在？
//!       │        │
//!       │        ├── 是 ──▶ 追加消息到 history，继续同一个任务
//!       │        └── 否 ──▶ 创建新 Task（TASK_STATE_SUBMITTED）
//!       │
//!       ├──▶ 交给 Agent 执行（后台或阻塞）
//!       │
//!       └──▶ 结果写回：状态 + artifacts + history
//! ```
//!
//! # 模块结构
//!
//! ```text
//!   task_store/mod.rs        ── TaskStore trait + 对外 re-export
//!   task_store/lifecycle.rs  ── 任务状态机与历史裁剪等纯函数
//!   task_store/memory.rs     ── InMemoryTaskStore（进程内 HashMap）
//!   task_store/sqlite.rs     ── SqliteTaskStore（持久化实现）
//!   task_store/session.rs    ── SessionTaskStore（复用 SessionManager 持久化）
//! ```
//!
//! # 存储实现
//!
//! - [`InMemoryTaskStore`]：进程内 `HashMap`，重启即丢，适合开发与测试；
//! - [`SqliteTaskStore`]：任务 JSON 落 SQLite，进程重启后仍可查询/续接；
//! - [`SessionTaskStore`]：把任务状态存进 `Session.state`，复用 `SessionManager`
//!   的持久化能力（会话管理器换成 SQLite 后同样持久化）。

pub mod lifecycle;
mod memory;
mod session;
mod sqlite;

use crate::a2a::types::Task;

pub use lifecycle::{
    TaskLifecycle, artifacts_to_text, ensure_cancelable, merge_or_create_task, truncate_history,
};
pub use memory::InMemoryTaskStore;
pub use session::SessionTaskStore;
pub use sqlite::SqliteTaskStore;

/// 任务存储的抽象。
///
/// 规范 3.1 节定义的核心操作是 `GetTask` / `ListTasks` / `CancelTask`，
/// 这里把它们抽象成 trait，方便替换后端。
#[async_trait::async_trait]
pub trait TaskStore: Send + Sync {
    /// 按任务 id 取任务。
    async fn get(&self, task_id: &str) -> Option<Task>;

    /// 按上下文 id 列出任务。
    async fn list_by_context(&self, context_id: &str) -> Vec<Task>;

    /// 保存（新建或覆盖）任务。
    async fn save(&self, task: Task) -> anyhow::Result<()>;

    /// 列出全部任务。
    async fn list_all(&self) -> Vec<Task>;

    /// 删除任务。
    async fn remove(&self, task_id: &str) -> anyhow::Result<()>;
}
