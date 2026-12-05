//! 执行结果的终态。

/// 执行结果的终态。
///
/// 定义在基础层而不是 `agent`：观测契约（[`crate::observation`]）与
/// 采集层都要读取它，若留在 `agent` 会让契约层反向依赖编排层。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentStatus {
    Complete,
    PendingConfirmation,
    Error,
}
