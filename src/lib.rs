//! Zephyr 的分层结构。
//!
//! ```text
//!   入口层        main.rs / src/bin/*
//!       │
//!   应用层        app/（组装、命令、回合、渲染）
//!       │
//!   编排层        agent / evolution / a2a / multi_agent / gaia
//!       │
//!   能力层        tool / knowledge / memory / llm / eval / planning / sandbox / search / skill
//!       │
//!   共享内核      observation → execution → conversation / session
//!                 constant / env
//! ```
//!
//! # 依赖规则
//!
//! 1. **箭头只能向下**：下层不得 `use` 上层。`eval` 实现观测契约，
//!    它依赖 `/observation`，不再依赖 `/agent`。
//! 2. **共享模型不在编排层**：事件模型在 [`conversation`]，执行上下文在
//!    [`execution`]，观测契约在 [`observation`]，会话与审批在 [`session`]。
//!    `agent` 只是这些类型的使用者。
//! 3. **兼容路径只做 re-export**：`agent::{event, context, tool_confirmation,
//!    observer}` 仍可用，新代码应直接引用中立层，避免重新制造反向依赖。
//!
//! # 为什么这样分
//!
//! 重构前，`llm` / `session` / `tool` / `memory` / `eval` 都反向引用
//! `agent` 里的基础类型，形成四个模块环。基础类型一旦放在编排层，
//! "谁能用"就只能靠约定，编译期无法约束。
//!
//! 现在内核层零上层依赖：
//!
//! - `conversation`：事件与消息模型（LLM、会话、采集、记忆共用）；
//! - `execution`：执行上下文、终态、观测上下文载体；
//! - `observation`：`AgentObserver` 契约（agent 使用，eval 实现）；
//! - `session`：会话存储与工具审批状态。

pub mod a2a;
pub mod agent;
pub mod app;
pub mod constant;
pub mod conversation;
pub mod env;
pub mod eval;
pub mod evolution;
pub mod execution;
pub mod gaia;
pub mod knowledge;
pub mod llm;
pub mod memory;
pub mod multi_agent;
pub mod observation;
pub mod planning;
pub mod sandbox;
pub mod search;
pub mod session;
pub mod skill;
pub mod tool;
