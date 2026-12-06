//! 观测器契约：让编排层**只说"发生了什么"**，不决定"怎么记录"。
//!
//! # 为什么要这一层
//!
//! `ep17` 之后，评测/可观测性能力曾被直接写进 agent 运行时，造成三处耦合：
//!
//! 1. `runtime.rs` 里躺着几十行纯评测逻辑（事件流 → Transcript → span 属性）；
//! 2. `ExecutionContext` 直接持有 `opentelemetry::Context`，`agent` 模块
//!    因此对具体遥测后端有编译期依赖；
//! 3. span 生命周期散落在 `runtime.rs` / `think.rs` / `act.rs` 三处，
//!    早退路径（`?` 提前返回、before-callback 短路）很容易漏掉 `end()`。
//!
//! 本模块把契约抽成**中立层**：`agent` 只负责"开始/结束作用域"，
//! `eval` 只负责"怎么记录"。两者都依赖契约，互不依赖：
//!
//! ```text
//!   src/observation.rs        ← 契约（AgentObserver / Scope / AgentOutcome）
//!        ▲              ▲
//!        │ 使用          │ 实现
//!   src/agent/      src/eval/observer/otel.rs
//!                          （唯一知道 opentelemetry 的地方）
//! ```
//!
//! # 为什么不用 callback 机制
//!
//! 项目已有 `BeforeToolCallback` / `AfterToolCallback` / `BeforeLlmCallback`，
//! 但它们承载不了 span 语义，三个硬限制：
//!
//! | 限制 | 说明 |
//! |------|------|
//! | 单时刻 | callback 是"事件发生后的一个点"，span 需要"开始"与"结束"两个时刻配对 |
//! | 无法包裹 | `Option<String>` 的返回值不能表达"包住这段调用"，测耗时/异常路径结束 span 必须能包住 |
//! | 无状态 | `&self` 拿不到调用开始时的快照 |
//!
//! 一句话：span 需要的是**作用域（scope）**语义，不是**拦截点（hook）**语义。
//!
//! # 模块组成
//!
//! ```text
//!   observation/
//!   ├── contract.rs    ── AgentObserver / ScopeSink 契约
//!   ├── scope.rs       ── AgentScope / ChatScope / ToolScope（RAII）
//!   ├── outcome.rs     ── AgentOutcome：finish() 的输入摘要
//!   ├── null.rs        ── NullObserver：默认空实现
//!   └── trace_id.rs    ── local_trace_id：未启用遥测时的本地 trace id
//! ```

pub mod contract;
pub mod null;
pub mod outcome;
pub mod scope;
pub mod trace_id;

#[cfg(test)]
mod tests;

pub use contract::{AgentObserver, ScopeSink};
pub use null::NullObserver;
pub use outcome::AgentOutcome;
pub use scope::{AgentScope, ChatScope, ToolScope};
pub use trace_id::local_trace_id;

/// 供 `Agent` 字段与 builder 使用的共享观测器。
pub type SharedObserver = std::sync::Arc<dyn AgentObserver>;

/// 观测上下文的定义在 [`crate::execution`]——它是执行上下文的一个字段，
/// 放回契约层会形成 `execution <-> observation` 环。这里 re-export，
/// 既保持 `crate::observation::ObserverContext` 可用，也不改变依赖方向。
pub use crate::execution::ObserverContext;
