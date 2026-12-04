//! 兼容路径：工具审批已下沉到 [`crate::session::tool_confirmation`]。
//!
//! 审批结果是**会话状态**的一部分，读写函数直接操作 `Session`；
//! 把它留在 `agent` 会让 `session` 反向依赖编排层。现在类型的归属
//! 与它操作的数据一致，`agent` 只消费审批结果。
//!
//! 这里只保留 re-export，既有路径继续可用。

pub use crate::session::tool_confirmation::{
    PendingToolCall, TOOL_CONFIRMATIONS_KEY, ToolArguments, ToolConfirmation,
    has_tool_confirmations, set_tool_confirmations, take_tool_confirmations,
};
