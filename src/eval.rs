//! 采集层（Collection Layer）：只负责**忠实产出** Transcript 与 Outcome。
//!
//! # 架构原则
//!
//! ```text
//!   Rust 采集层                    外部评估框架
//!   ───────────                    ────────────
//!   Transcript（完整轨迹）  ──OTLP──▶  Langfuse：线上 Judge / Badcase 固化
//!   Outcome（环境终态）    ──JSONL─▶  DeepEval：CI 确定性门禁 / pass^k
//! ```
//!
//! 采集层**不理解"什么算好"**。评分、门禁、数据集管理全部交给外部框架。
//! 这条边界是整套方案能稳定演进的根本原因：采集层保持薄而稳定，
//! 评判侧的智能可以随时替换而不动业务代码。
//!
//! 更进一步：**采集层连"怎么记录"也不决定**——它只实现
//! [`crate::observation::AgentObserver`] 契约，记录策略全部在
//! [`observer`] 模块里。`src/agent/` 编排层对 `opentelemetry`
//! **零编译期依赖**。
//!
//! # 子模块
//!
//! ```text
//!   eval.rs            ── 模块门面：文档与总览
//!   eval/
//!   ├── telemetry.rs   ── OTel Tracer 生命周期与导出器装配
//!   ├── genai.rs       ── GenAI 语义约定的 span 构造
//!   ├── redact.rs      ── 遥测内容脱敏（不碰本地 JSONL）
//!   ├── transcript.rs  ── Transcript 模型：把会话事件翻译成规范格式
//!   ├── jsonl.rs       ── JSONL 轨迹落盘（DeepEval 的输入契约）
//!   ├── outcome.rs     ── Outcome（环境终态）快照采集
//!   └── observer/      ── 观测器实现（记录策略在这里）
//!       ├── mod.rs
//!       └── otel.rs    ── OtelObserver：唯一的真后端
//! ```
//!
//! # 与 OTel 语义约定的对应关系
//!
//! | 规范要求                        | 本模块实现位置                     |
//! |---------------------------------|------------------------------------|
//! | 规范要求                        | 本模块实现位置                     |
//! |---------------------------------|------------------------------------|
//! | `gen_ai.operation.name`         | [`genai::operation`]                |
//! | `gen_ai.conversation.id`        | [`genai::conversation_id_attr`]     |
//! | `gen_ai.input.messages`         | [`genai::input_messages_attr`]      |
//! | `gen_ai.output.messages`        | [`genai::output_messages_attr`]     |
//! | `gen_ai.tool.call.id`           | [`genai::tool_call_id_attr`]        |
//! | `status = ERROR` + `error.type` | [`genai::build_error_span_attributes`] |
//!
//! # 依赖方向
//!
//! ```text
//!   src/agent/observer.rs  ← 契约（trait + scope + ObserverContext）
//!          ▲
//!          │ 实现
//!   src/eval/observer/     ← 后端（唯一知道 opentelemetry 的地方）
//! ```
//!
//! 属性的**字符串常量**统一放在 [`crate::constant`]，避免在业务代码里硬编码
//! 易漂移的字符串。

pub mod cost;
pub mod genai;
pub mod jsonl;
pub mod observer;
pub mod outcome;
pub mod redact;
pub mod telemetry;
pub mod transcript;

pub use genai::{
    GenAiOperation, build_agent_span, build_error_span_attributes, build_inference_span,
    build_tool_span, conversation_id_attr, error_type, input_messages_attr, operation_span_name,
    output_messages_attr, tool_call_id_attr,
};
pub use jsonl::{JsonlTraceWriter, TraceRecord};
pub use outcome::{OutcomeSnapshot, OutcomeSource};
pub use telemetry::{Telemetry, TelemetryConfig};
pub use transcript::{Transcript, TranscriptBuilder};

/// 进程级 OTel 全局 provider 的测试锁。
///
/// `global::set_tracer_provider` 是进程级单例；并行测试会互相覆盖。
/// 所有会安装全局 provider 的测试共用这一把锁。
#[cfg(test)]
pub(crate) static OTEL_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
