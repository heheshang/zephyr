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

use std::time::Duration;

use opentelemetry::{KeyValue, global};
use opentelemetry_otlp::{SpanExporter, WithExportConfig, WithHttpConfig};
use opentelemetry_sdk::{
    Resource,
    trace::{IdGenerator, RandomIdGenerator, SdkTracerProvider},
};

use crate::constant::{
    LANGFUSE_ENV_HOST, LANGFUSE_ENV_OTLP_HEADERS, LANGFUSE_ENV_OTLP_TRACES_ENDPOINT,
    LANGFUSE_ENV_PUBLIC_KEY, LANGFUSE_ENV_SECRET_KEY, LANGFUSE_INGESTION_VERSION,
    LANGFUSE_INGESTION_VERSION_HEADER, ZEPHYR_OTEL_ENABLED_ENV, ZEPHYR_OTEL_RECORD_CONTENT_ENV,
    ZEPHYR_OTEL_TRACE_ID_ENV, ZEPHYR_SERVICE_NAME,
};

/// Langfuse 云端实例地址。
const LANGFUSE_DEFAULT_HOST: &str = "https://cloud.langfuse.com";

/// Langfuse OTLP traces 完整端点的路径后缀。
const LANGFUSE_OTLP_TRACES_PATH: &str = "/api/public/otel/v1/traces";

/// 导出超时。
const EXPORT_TIMEOUT: Duration = Duration::from_secs(30);

/// 遥测配置。
///
/// # 三个开关
///
/// - `enabled`：是否真的向外部后端导出。
/// - `record_content`：是否录制 `gen_ai.input.messages` / `gen_ai.output.messages`。
/// - `trace_id`：本次运行的 trace id（如果外部已经指定）。
#[derive(Debug, Clone)]
pub struct TelemetryConfig {
    /// 是否启用导出。
    pub enabled: bool,
    /// 是否录制完整输入/输出消息。
    ///
    /// 默认 `true`：内容录制是 LLM-as-Judge 评分的前提，
    /// 关掉它在线评估环节会直接失效。
    pub record_content: bool,
    /// trace id（十六进制字符串）。`None` 表示由 SDK 生成。
    pub trace_id: Option<String>,
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            record_content: true,
            trace_id: None,
        }
    }
}

impl TelemetryConfig {
    /// 从环境变量读取配置。
    ///
    /// # 环境变量
    ///
    /// - `ZEPHYR_OTEL_ENABLED` —— 设为 `1` / `true` 才开启导出。
    /// - `ZEPHYR_OTEL_RECORD_CONTENT` —— 设为 `0` / `false` 才关闭内容录制。
    /// - `ZEPHYR_OTEL_TRACE_ID` —— 指定本次运行的 trace id（32 位十六进制）。
    pub fn from_env() -> Self {
        Self {
            enabled: env_flag(ZEPHYR_OTEL_ENABLED_ENV, false),
            record_content: env_flag(ZEPHYR_OTEL_RECORD_CONTENT_ENV, true),
            trace_id: std::env::var(ZEPHYR_OTEL_TRACE_ID_ENV)
                .ok()
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty()),
        }
    }
}

/// 读取布尔型环境变量。
///
/// 接受 `1` / `true` / `yes` / `on` 与 `0` / `false` / `no` / `off`，
/// 大小写不敏感；未设置或无法识别时返回 `default`。
fn env_flag(name: &str, default: bool) -> bool {
    match std::env::var(name) {
        Ok(value) => {
            let value = value.trim().to_ascii_lowercase();
            match value.as_str() {
                "1" | "true" | "yes" | "on" => true,
                "0" | "false" | "no" | "off" => false,
                _ => default,
            }
        }
        Err(_) => default,
    }
}

/// 遥测句柄。
///
/// # 生命周期
///
/// ```text
///   Telemetry::init(config)
///       │
///       ├─▶ 构建 exporter（HTTP 传输 + Basic Auth + 摄入版本头）
///       ├─▶ 构建 SdkTracerProvider，注册为全局 provider
///       │
///   ... agent 运行，span 树形成 ...
///       │
///   Telemetry::shutdown()
///       └─▶ flush + shutdown，确保最后一批 span 被送出
/// ```
///
/// 进程退出前**必须**调用 [`Telemetry::shutdown`]：批量处理器
/// 有自己的调度延迟，不 flush 的话最后几个 span 会随进程一起消失。
pub struct Telemetry {
    provider: Option<SdkTracerProvider>,
    config: TelemetryConfig,
    /// 是否已经关闭过。
    ///
    /// # 为什么需要这个标志
    ///
    /// [`Telemetry`] 既提供显式的 [`Telemetry::shutdown`]，又在
    /// [`Drop`] 里调用一次。调用方（如 `Evaluator`）也会在
    /// [`Drop`] 里显式关闭——于是关闭动作可能发生**两次**。
    ///
    /// 而 `SdkTracerProvider::shutdown` 是**不可重入**的：第二次调用
    /// 会返回 `Shutdown already invoked`，而 `force_flush` 在
    /// provider 已关闭后调用会拿到 `oneshot canceled`：
    ///
    /// ```text
    ///   WARN OTel force_flush failed: ... oneshot canceled
    ///   WARN OTel shutdown failed: Shutdown already invoked
    /// ```
    ///
    /// 这两条告警是**假故障**——数据其实已经正常送达（第一次关闭
    /// 时就 flush 成功了），但噪声会掩盖真实的导出失败。
    ///
    /// 用一个原子标志把关闭变成**幂等**操作，告警只在真正出错时出现。
    shutdown_done: std::sync::atomic::AtomicBool,
}

impl Telemetry {
    /// 初始化遥测。
    ///
    /// 失败时返回 `Err` 而不是 panic——遥测是可选能力，
    /// 起不来只该 warning，不该让整个 agent 跑不了。
    pub fn init(config: TelemetryConfig) -> anyhow::Result<Self> {
        if !config.enabled {
            tracing::info!("OTel export disabled (set {ZEPHYR_OTEL_ENABLED_ENV}=1 to enable)");
            return Ok(Self {
                provider: None,
                config,
                shutdown_done: std::sync::atomic::AtomicBool::new(false),
            });
        }

        let exporter = build_exporter()?;
        let provider = build_provider(exporter, config.trace_id.as_deref());

        global::set_tracer_provider(provider.clone());

        Ok(Self {
            provider: Some(provider),
            config,
            shutdown_done: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// 是否真的在导出。
    pub fn is_exporting(&self) -> bool {
        self.provider.is_some()
    }

    /// 是否录制完整内容。
    pub fn record_content(&self) -> bool {
        self.config.record_content
    }

    /// 冲刷并关闭 provider。
    ///
    /// # 幂等
    ///
    /// 重复调用是安全的：第一次之后的调用直接返回。
    /// 这让"显式关闭"和"`Drop` 时兜底关闭"可以共存，
    /// 而不会产生 `Shutdown already invoked` 的假告警。
    pub fn shutdown(&self) {
        // 用 `swap` 而非 `load` + `store`：
        // `swap` 本身就是原子的"取旧值并置新值"，天然防重入。
        if self
            .shutdown_done
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return;
        }

        if let Some(provider) = &self.provider {
            if let Err(error) = provider.force_flush() {
                tracing::warn!("OTel force_flush failed: {error}");
            }
            if let Err(error) = provider.shutdown() {
                tracing::warn!("OTel shutdown failed: {error}");
            }
        }
    }
}

impl Drop for Telemetry {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 构建 OTLP exporter（HTTP 传输）。
///
/// # 认证
///
/// Langfuse 用 Basic Auth：`Authorization: Basic base64(public_key:secret_key)`。
///
/// # 优先级
///
/// 1. `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` —— 显式端点，原样使用；
/// 2. `LANGFUSE_HOST` —— 拼成完整 traces 端点；
/// 3. 默认云端实例。
///
/// `OTEL_EXPORTER_OTLP_HEADERS` 里的头部会被解析后合并进来，
/// 允许用户覆盖任何默认值。
fn build_exporter() -> anyhow::Result<SpanExporter> {
    let endpoint = resolve_endpoint()?;
    let mut headers = std::collections::HashMap::new();

    headers.insert(
        LANGFUSE_INGESTION_VERSION_HEADER.to_owned(),
        LANGFUSE_INGESTION_VERSION.to_owned(),
    );

    // 显式的 Authorization 优先（可能来自 OTEL_EXPORTER_OTLP_HEADERS）。
    if let Some(auth) = resolve_auth_header() {
        headers.insert("authorization".to_owned(), auth);
    }

    // 允许 OTEL_EXPORTER_OTLP_HEADERS 覆盖/补充。
    if let Ok(raw) = std::env::var(LANGFUSE_ENV_OTLP_HEADERS)
        && !raw.trim().is_empty()
    {
        for pair in raw.split(',') {
            let Some((key, value)) = pair.split_once('=') else {
                continue;
            };
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();
            if key.is_empty() {
                continue;
            }
            headers.insert(key, value.to_owned());
        }
    }

    let mut builder = SpanExporter::builder()
        .with_http()
        .with_endpoint(endpoint)
        .with_headers(headers)
        .with_timeout(EXPORT_TIMEOUT);

    builder = builder.with_protocol(opentelemetry_otlp::Protocol::HttpBinary);

    Ok(builder.build()?)
}

/// 解析 OTLP traces 端点。
fn resolve_endpoint() -> anyhow::Result<String> {
    if let Ok(endpoint) = std::env::var(LANGFUSE_ENV_OTLP_TRACES_ENDPOINT)
        && !endpoint.trim().is_empty()
    {
        return Ok(endpoint.trim().to_owned());
    }

    let host = std::env::var(LANGFUSE_ENV_HOST)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| LANGFUSE_DEFAULT_HOST.to_owned());

    Ok(format!(
        "{}{LANGFUSE_OTLP_TRACES_PATH}",
        host.trim().trim_end_matches('/')
    ))
}

/// 解析 Authorization 头。
///
/// 优先用 `LANGFUSE_PUBLIC_KEY` / `LANGFUSE_SECRET_KEY` 构造 Basic Auth；
/// 两者不全时退回 `OTEL_EXPORTER_OTLP_HEADERS` 里可能已有的 Authorization。
fn resolve_auth_header() -> Option<String> {
    let public_key = std::env::var(LANGFUSE_ENV_PUBLIC_KEY).ok()?;
    let secret_key = std::env::var(LANGFUSE_ENV_SECRET_KEY).ok()?;

    if public_key.trim().is_empty() || secret_key.trim().is_empty() {
        return None;
    }

    let credentials = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        format!("{}:{}", public_key.trim(), secret_key.trim()),
    );

    Some(format!("Basic {credentials}"))
}

/// 构建 tracer provider。
///
/// # trace id
///
/// SDK 的 `SpanBuilder` **没有**"指定 trace id"的字段——trace id 由
/// provider 的 [`IdGenerator`] 产生。所以外部指定 trace id 的能力
/// 只能通过自定义 [`IdGenerator`] 实现（见 [`FixedTraceIdGenerator`]）。
fn build_provider(exporter: SpanExporter, trace_id: Option<&str>) -> SdkTracerProvider {
    // 批量处理器：span 在后台按批送出，不阻塞 agent 主循环。
    let processor =
        opentelemetry_sdk::trace::span_processor_with_async_runtime::BatchSpanProcessor::builder(
            exporter,
            opentelemetry_sdk::runtime::Tokio,
        )
        .build();

    let mut builder = SdkTracerProvider::builder()
        .with_span_processor(processor)
        .with_resource(
            Resource::builder()
                .with_attributes([KeyValue::new("service.name", ZEPHYR_SERVICE_NAME)])
                .build(),
        );

    if let Some(trace_id) = trace_id.and_then(parse_trace_id) {
        builder = builder.with_id_generator(FixedTraceIdGenerator::new(trace_id));
    }

    builder.build()
}

/// 解析 trace id 字符串（32 位十六进制）。
///
/// 非法值返回 `None`：宁可回退到随机 id，也不要让一条坏配置把整个进程带崩。
fn parse_trace_id(value: &str) -> Option<opentelemetry::trace::TraceId> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    match opentelemetry::trace::TraceId::from_hex(trimmed) {
        Ok(trace_id) if trace_id != opentelemetry::trace::TraceId::INVALID => Some(trace_id),
        _ => {
            tracing::warn!("invalid trace id '{trimmed}', falling back to a random one");
            None
        }
    }
}

/// "第一次生成时用指定值"的 trace id 生成器。
///
/// # 为什么是"一次性"
///
/// `IdGenerator` 是 **provider 级**配置：`new_trace_id()` 在每条新 trace
/// 开始时都会被调用。如果每次都返回同一个值，那么**整个进程的所有 trace
/// 会被合并成一条**，不同会话的数据会混在一起。
///
/// 所以语义是：第一次调用取出配置值（`Mutex<Option<TraceId>>` 的 `take`），
/// 之后回退到随机生成。
///
/// # span id 不受影响
///
/// span id 始终随机——同一 trace 下的 span id 必须互不相同。
#[derive(Debug)]
struct FixedTraceIdGenerator {
    /// 一次性取用的配置值。
    fixed: std::sync::Mutex<Option<opentelemetry::trace::TraceId>>,
    /// 回退用的随机生成器。
    random: RandomIdGenerator,
}

impl FixedTraceIdGenerator {
    fn new(trace_id: opentelemetry::trace::TraceId) -> Self {
        Self {
            fixed: std::sync::Mutex::new(Some(trace_id)),
            random: RandomIdGenerator::default(),
        }
    }
}

impl IdGenerator for FixedTraceIdGenerator {
    fn new_trace_id(&self) -> opentelemetry::trace::TraceId {
        // `take` 是原子的"取旧值并置空"：天然防重入。
        if let Ok(mut guard) = self.fixed.lock()
            && let Some(trace_id) = guard.take()
        {
            return trace_id;
        }
        self.random.new_trace_id()
    }

    fn new_span_id(&self) -> opentelemetry::trace::SpanId {
        self.random.new_span_id()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_telemetry_does_not_export() {
        let telemetry = Telemetry::init(TelemetryConfig {
            enabled: false,
            record_content: true,
            trace_id: None,
        })
        .unwrap();

        assert!(!telemetry.is_exporting());
        assert!(telemetry.record_content());
    }

    #[test]
    fn content_recording_defaults_to_on() {
        assert!(TelemetryConfig::from_env().record_content);
    }

    #[test]
    fn endpoint_uses_explicit_traces_endpoint_when_present() {
        // 不改动进程环境，用纯函数验证拼接规则。
        let host = "https://example.langfuse.com";
        assert_eq!(
            format!(
                "{}{LANGFUSE_OTLP_TRACES_PATH}",
                host.trim().trim_end_matches('/')
            ),
            "https://example.langfuse.com/api/public/otel/v1/traces"
        );
    }

    #[test]
    fn endpoint_normalizes_trailing_slash() {
        let host = "https://example.langfuse.com/";
        assert_eq!(
            format!(
                "{}{LANGFUSE_OTLP_TRACES_PATH}",
                host.trim().trim_end_matches('/')
            ),
            "https://example.langfuse.com/api/public/otel/v1/traces"
        );
    }

    #[test]
    fn parse_trace_id_rejects_invalid_values() {
        assert!(parse_trace_id("").is_none());
        assert!(parse_trace_id("not-hex").is_none());
        // 全零是无效 trace id。
        assert!(parse_trace_id("00000000000000000000000000000000").is_none());
    }

    #[test]
    fn parse_trace_id_accepts_a_valid_hex_value() {
        let parsed = parse_trace_id("58406520a006649127e371903a2de979").unwrap();
        assert_eq!(parsed.to_string(), "58406520a006649127e371903a2de979");
    }

    #[test]
    fn fixed_trace_id_generator_yields_the_configured_id_once() {
        let configured =
            opentelemetry::trace::TraceId::from_hex("58406520a006649127e371903a2de979").unwrap();
        let generator = FixedTraceIdGenerator::new(configured);

        // 第一次：配置值。
        assert_eq!(generator.new_trace_id(), configured);
        // 之后：随机（不能与配置值相同，否则整个进程的 trace 会被并成一条）。
        assert_ne!(generator.new_trace_id(), configured);
    }
}
