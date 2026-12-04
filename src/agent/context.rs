//! 兼容路径：执行上下文已下沉到 [`crate::execution`]。
//!
//! `ExecutionContext` 是工具、LLM、采集层共同读取的运行状态，
//! 不属于 `agent` 编排层私有。定义放在中立层，`agent`、`tool`、`eval`
//! 都单向依赖它，不再形成 `agent <-> tool` 的环。
//!
//! 这里只保留 re-export，既有路径 `crate::agent::context::ExecutionContext`
//! 继续可用。

pub use crate::execution::{ExecutionContext, MAX_REPLANS};
