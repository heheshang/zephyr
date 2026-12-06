//! `OtelObserver`：`AgentObserver` 的 OpenTelemetry 实现。
//!
//! # 职责
//!
//! 这是**整个项目里唯一知道 `opentelemetry` 细节的编排相关模块**。
//! `src/agent/` 里的代码只认识 [`AgentObserver`] 契约。
//!
//! # span 树形状
//!
//! ```text
//!   invoke_agent（根 span，或转移时的子 span）
//!     ├── chat（推理 span）
//!     ├── execute_tool（工具 span）
//!     └── invoke_agent（转移给子 agent 时，仍是子节点）
//! ```
//!
//! `chat` 与 `execute_tool` 是**兄弟**（都挂在当前 agent span 之下），
//! 这与重构前的形状完全一致。
//!
//! # 父子关系怎么保证
//!
//! OTel 的父子关系默认走**线程局部**的"当前 span"。本项目的 agent 循环是
//! `async` 的——线程在 await 点被调度走之后，"当前 span"就不再指向正确的
//! 父节点。症状是 trace 树碎成一片平铺的 span，而**没有任何报错**。
//!
//! 所以这里**显式**传递父上下文：每次建 span 时都从 [`ObserverContext`] 里
//! 取出父上下文，建好之后把新上下文写回去。
//!
//! # span 的持有方式
//!
//! 建好 span 之后，span 被塞进 `opentelemetry::Context`（`with_span`）。
//! `Context` 是 `Clone` 的，内部是 `Arc`，所以**上下文和 sink 拿到的是同一个 span**：
//! sink 通过 `Context::span()` 拿到 `SpanRef`，随时可以补属性 / 设状态 / 结束。
//!
//! # 子模块
//!
//! ```text
//!   eval/observer/otel.rs      ── 模块门面：文档 + re-export
//!   eval/observer/otel/
//!   ├── observer.rs    ── OtelObserver：AgentObserver 实现
//!   ├── sink.rs        ── OtelSpanSink：ScopeSink 实现
//!   ├── content.rs     ── 根 span 的输入/输出消息属性
//!   └── tests.rs       ── span 树与属性测试
//! ```

pub mod content;
pub mod observer;
pub mod sink;

#[cfg(test)]
mod tests;

pub use content::root_span_content_attributes;
pub use observer::OtelObserver;
pub use sink::OtelSpanSink;
