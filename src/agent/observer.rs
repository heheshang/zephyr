//! 兼容路径：观测契约已下沉到 [`crate::observation`]。
//!
//! `AgentObserver` 是 `agent` 与 `eval` 之间的**中立契约**：`agent` 使用它，
//! 采集后端实现它，两者都不依赖对方。定义留在 `agent` 会让采集层
//! 反向依赖编排层——正是本次分层重构要消除的。
//!
//! 这里只保留 re-export，既有路径继续可用。

pub use crate::execution::ObserverContext;
pub use crate::observation::{
    AgentObserver, AgentOutcome, AgentScope, ChatScope, NullObserver, ScopeSink, SharedObserver,
    ToolScope, local_trace_id,
};
