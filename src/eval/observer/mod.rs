//! 观测器实现：把 agent 运行时事件翻译成具体后端的记录。
//!
//! # 分层
//!
//! ```text
//!   src/agent/observer.rs     ── trait + scope + ObserverContext + NullObserver
//!        ▲
//!        │ 实现 trait
//!   src/eval/observer/otel.rs ── OtelObserver（唯一知道 opentelemetry 的地方）
//! ```
//!
//! 依赖方向是「后端 → agent」：`agent` 模块对 `opentelemetry` **零编译期依赖**。

pub mod otel;

pub use otel::OtelObserver;
