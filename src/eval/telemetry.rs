//! OTel Tracer 生命周期与导出器装配。
//!
//! # 传输协议：只用 HTTP，不用 gRPC
//!
//! Langfuse **不支持 gRPC**，只接受 OTLP over HTTP（protobuf 或 JSON）。
//! 如果沿用 `opentelemetry-otlp` 的默认传输选择，exporter 会因为
//! feature 决定的优先级落到 gRPC 上，表现为连接失败或 404。
//! 这里显式走 `with_http()`，把这件事固定下来。
//!
//! # 实时摄入头
//!
//! `x-langfuse-ingestion-version: 4` **必须携带**。缺这个头时，
//! 直接摄入的 OTLP 数据在 Langfuse 侧可能延迟长达 10 分钟——
//! 实时评分和 Badcase 发现的时效性会严重受损。
//!
//! # 端点拼接
//!
//! `opentelemetry-otlp` 的行为是：
//!
//! - 显式设置的 endpoint **原样使用**，不追加路径；
//! - `OTEL_EXPORTER_OTLP_ENDPOINT` 会被自动追加 `/v1/traces`；
//! - `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` 也原样使用。
//!
//! 因此显式设置时必须写**完整**的 traces 端点
//! （`/api/public/otel/v1/traces`），不能只写 base。
//!
//! # 子模块
//!
//! ```text
//!   eval/telemetry.rs        ── 模块门面：文档 + re-export
//!   eval/telemetry/
//!   ├── config.rs        ── TelemetryConfig：三个开关与环境变量读取
//!   ├── exporter.rs      ── OTLP exporter 装配：端点 / 认证头 / 协议
//!   ├── provider.rs      ── tracer provider 构建与 Tokio runtime 处理
//!   ├── trace_id.rs      ── 固定 trace id 生成器
//!   └── tests.rs         ── 遥测生命周期测试
//! ```

pub mod config;
pub mod exporter;
pub mod provider;
pub mod trace_id;

#[cfg(test)]
mod tests;

pub use config::TelemetryConfig;
pub use provider::Telemetry;
pub use trace_id::FixedTraceIdGenerator;
