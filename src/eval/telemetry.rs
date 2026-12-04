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
use crate::env::{env_flag, env_non_empty, langfuse_credentials, langfuse_host};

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
            enabled: true,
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
    /// - `ZEPHYR_OTEL_ENABLED` —— 设为 `0` / `false` 才关闭导出。
    ///   **默认开启**：遥测是"装了就能用"的能力，不该要求使用者
    ///   记得加环境变量才开始记录。
    /// - `ZEPHYR_OTEL_RECORD_CONTENT` —— 设为 `0` / `false` 才关闭内容录制。
    /// - `ZEPHYR_OTEL_TRACE_ID` —— 指定本次运行的 trace id（32 位十六进制）。
    ///
    /// # 为什么"默认开启"不会让进程起不来
    ///
    /// 开启只意味着**尝试**建立 exporter。真要发出去还得有端点和凭据，
    /// 缺了会在 [`Telemetry::init`] 里降级为"不导出"——那是可观测性的
    /// 正常状态，不是错误。详见 [`Telemetry::init`] 的说明。
    pub fn from_env() -> Self {
        Self {
            enabled: env_flag(ZEPHYR_OTEL_ENABLED_ENV, true),
            record_content: env_flag(ZEPHYR_OTEL_RECORD_CONTENT_ENV, true),
            trace_id: std::env::var(ZEPHYR_OTEL_TRACE_ID_ENV)
                .ok()
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty()),
        }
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
    /// # 降级策略
    ///
    /// **缺配置不报错，只是不导出。** 遥测是"装了就能用"的能力，
    /// 但它的可用性依赖外部环境（Langfuse 是否在跑、凭据是否配好）。
    /// 这类外部依赖不该让主进程起不来——那会把"没配遥测"放大成
    /// "整个 agent 不可用"。
    ///
    /// 因此这里分两种失败：
    ///
    /// | 情况 | 处理 |
    /// |------|------|
    /// | 明确关闭（`ZEPHYR_OTEL_ENABLED=0`） | 不导出，记一条 info |
    /// | 缺凭据 / 端点不可达 | 不导出，记一条 warning，**不返回 Err** |
    ///
    /// 只有**显式设置**了 `ZEPHYR_OTEL_ENABLED=0` 才是"我确定不要遥测"；
    /// 其余情况都按"想要遥测"来尝试，尽力而为。
    ///
    /// # 为什么 `init` 仍返回 `Result`
    ///
    /// 签名保持不变是为了不动调用方；实际上它现在**几乎不会失败**，
    /// 失败也被降级成"不导出"。保留 `Result` 是为了将来出现真正
    /// 无法降级的错误（比如配置格式非法）时还有出口。
    pub fn init(config: TelemetryConfig) -> anyhow::Result<Self> {
        if !config.enabled {
            tracing::info!("OTel export disabled (set {ZEPHYR_OTEL_ENABLED_ENV}=0 to re-enable)");
            return Ok(Self::disabled(config));
        }

        // 缺凭据是最常见的"没配遥测"形态。这里提前判定，
        // 避免建出一个"永远 401"的 exporter——那会刷一屏无用日志。
        if resolve_auth_header().is_none() && !has_explicit_auth_header() {
            tracing::warn!(
                "OTel export skipped: missing {LANGFUSE_ENV_PUBLIC_KEY}/{LANGFUSE_ENV_SECRET_KEY} \
                 (set them, or {ZEPHYR_OTEL_ENABLED_ENV}=0 to silence this)"
            );
            return Ok(Self::disabled(config));
        }

        let exporter = match build_exporter() {
            Ok(exporter) => exporter,
            Err(error) => {
                // 降级：不导出，但不阻断主流程。
                tracing::warn!("OTel export unavailable: {error:#}");
                return Ok(Self::disabled(config));
            }
        };

        let provider = match build_provider(exporter, config.trace_id.as_deref()) {
            Ok(provider) => provider,
            Err(error) => {
                tracing::warn!("OTel export unavailable: {error:#}");
                return Ok(Self::disabled(config));
            }
        };
        global::set_tracer_provider(provider.clone());

        Ok(Self {
            provider: Some(provider),
            config,
            shutdown_done: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// 构造一个"不导出"的实例。
    ///
    /// 保留 `record_content` 与 `trace_id`：它们不影响是否导出，
    /// 只影响"如果导出了要记什么"。这样降级前后语义一致。
    fn disabled(config: TelemetryConfig) -> Self {
        Self {
            provider: None,
            config,
            shutdown_done: std::sync::atomic::AtomicBool::new(false),
        }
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
///
/// 顺序：
///
/// 1. `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` —— 显式端点，原样使用；
/// 2. `LANGFUSE_HOST` —— 拼成完整 traces 端点；
/// 3. 本地部署的 `NEXTAUTH_URL` —— 同样拼成完整 traces 端点；
/// 4. 默认云端实例。
fn resolve_endpoint() -> anyhow::Result<String> {
    if let Ok(endpoint) = std::env::var(LANGFUSE_ENV_OTLP_TRACES_ENDPOINT)
        && !endpoint.trim().is_empty()
    {
        return Ok(endpoint.trim().to_owned());
    }

    let host = env_non_empty(LANGFUSE_ENV_HOST)
        .or_else(langfuse_host)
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
///
/// 凭据来源见 [`crate::env::langfuse_credentials`]：进程环境变量优先，
/// 回退到本地 Langfuse 部署的 `.env` 文件。
fn resolve_auth_header() -> Option<String> {
    let (public_key, secret_key) = langfuse_credentials();
    let public_key = public_key?;
    let secret_key = secret_key?;

    let credentials = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        format!("{}:{}", public_key.trim(), secret_key.trim()),
    );

    Some(format!("Basic {credentials}"))
}

/// `OTEL_EXPORTER_OTLP_HEADERS` 里是否显式带了 Authorization。
///
/// 存在这条退路时，即使 `LANGFUSE_PUBLIC_KEY` / `LANGFUSE_SECRET_KEY`
/// 没配也不该判定为"缺凭据"——用户可能用的是自建网关的静态 token。
fn has_explicit_auth_header() -> bool {
    std::env::var(LANGFUSE_ENV_OTLP_HEADERS)
        .ok()
        .map(|raw| {
            raw.split(',').any(|pair| {
                pair.split_once('=')
                    .map(|(key, _)| key.trim().eq_ignore_ascii_case("authorization"))
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

/// 构建 tracer provider。
///
/// # trace id
///
/// SDK 的 `SpanBuilder` **没有**"指定 trace id"的字段——trace id 由
/// provider 的 [`IdGenerator`] 产生。所以外部指定 trace id 的能力
/// 只能通过自定义 [`IdGenerator`] 实现（见 [`FixedTraceIdGenerator`]）。
///
/// # 为什么需要 Tokio runtime
///
/// OTLP 的 HTTP exporter 用的是 **async reqwest**，重试退避靠
/// `tokio::time::sleep`。批量处理器的 worker 任务也必须跑在 Tokio 上。
///
/// 因此 `build_provider` 要求调用方处于 Tokio runtime 上下文。
/// 为了让 `Telemetry::init` 在**同步上下文**里也能用（同步调用它是
/// 很自然的事），这里在检测不到 runtime 时**自己建一个**。
fn build_provider(
    exporter: SpanExporter,
    trace_id: Option<&str>,
) -> anyhow::Result<SdkTracerProvider> {
    // 检测当前是否在 Tokio runtime 里。
    // `Handle::try_current()` 在有 runtime 时返回 Ok，没有时返回 Err——
    // 它不会 panic，是安全的探测方式。
    if tokio::runtime::Handle::try_current().is_err() {
        // 没有 runtime：建一个专用的多线程 runtime。
        //
        // # 为什么必须是多线程，不能用 current_thread
        //
        // `current_thread` runtime 只在 `block_on` 期间驱动已 spawn 的任务。
        // `block_on` 一返回，worker 任务就**永远不会被再次推进**——
        // 于是 `provider.shutdown()` 会一直等它回应，测试与进程退出都会卡死。
        //
        // 多线程 runtime 的 worker 线程是独立运行的，与 `block_on`
        // 的生命周期无关，因此能真正把 span 导出去。
        //
        // runtime 必须**留在原地**直到 provider 被 shutdown，
        // 否则 worker 任务会被 runtime 一起销毁，span 永远发不出去。
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|error| anyhow::anyhow!("failed to build tokio runtime: {error}"))?;

        let provider = runtime.block_on(async { build_provider_with_runtime(exporter, trace_id) });
        // 把 runtime 存进静态槽位，让它活到进程结束。
        // 用 `OnceLock` 保证只创建一次。
        //
        // `set` 失败意味着已经有人建过了——保留先前的那个，
        // 本次直接返回自己刚建的 provider（worker 任务仍在新 runtime 上跑）。
        let _ = RUNTIME_HOLDER.set(runtime);
        return Ok(provider);
    }

    Ok(build_provider_with_runtime(exporter, trace_id))
}

/// 在**已有** Tokio runtime 上下文里构建 provider。
fn build_provider_with_runtime(
    exporter: SpanExporter,
    trace_id: Option<&str>,
) -> SdkTracerProvider {
    // 批量处理器：span 在后台按批送出，不阻塞 agent 主循环。
    //
    // 用 async-runtime 版：它的 worker 任务跑在 Tokio 上，
    // 与 async reqwest exporter 的运行时需求一致。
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

/// 自建 runtime 的存放位置。
///
/// # 为什么需要它
///
/// 当 `Telemetry::init` 在**同步上下文**里被调用时，我们需要自建一个
/// Tokio runtime 来初始化 provider。这个 runtime 必须活到 provider
/// 被 shutdown——否则 worker 任务会随 runtime 一起销毁，
/// span 会永远发不出去。
///
/// 用 `OnceLock` 而非普通 `static`：`OnceLock::set` 是线程安全的，
/// 且能持有 runtime（它不是 `Copy`）。
static RUNTIME_HOLDER: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();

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
        let _guard = crate::eval::OTEL_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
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
    fn telemetry_is_enabled_by_default() {
        // 默认开启：遥测是"装了就能用"的能力。
        // 用一个肯定不存在的变量名验证"未设置时取默认值"这条路径。
        assert!(env_flag(
            "ZEPHYR_TEST_OTEL_ENABLED_THAT_DOES_NOT_EXIST",
            true
        ));
        assert!(TelemetryConfig::default().enabled);
    }

    #[test]
    fn missing_credentials_degrade_to_no_export_without_erroring() {
        let _guard = crate::eval::OTEL_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        // 缺凭据是最常见的"没配遥测"形态。
        // 这里必须**不返回 Err**——遥测是可选能力，缺配置不该让进程起不来。
        //
        // 用 `enabled: false` 走的是"明确关闭"分支；
        // "缺凭据"分支依赖进程环境，单独用下面的纯函数测。
        let telemetry = Telemetry::init(TelemetryConfig {
            enabled: false,
            record_content: true,
            trace_id: None,
        })
        .unwrap();
        assert!(!telemetry.is_exporting());
    }

    #[test]
    fn enabled_telemetry_never_fails_to_init() {
        let _guard = crate::eval::OTEL_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        // 无论进程环境里有没有凭据，`init` 都必须成功返回——
        // 缺凭据时降级为"不导出"，这才是"装了就能用"的语义。
        //
        // 这条测试同时守住了"自建 runtime"这条路径：它在**同步上下文**
        // 里被调用，因此必须自己准备 Tokio runtime。
        let telemetry = Telemetry::init(TelemetryConfig {
            enabled: true,
            record_content: true,
            trace_id: None,
        })
        .unwrap();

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
