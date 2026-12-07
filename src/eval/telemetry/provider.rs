//! tracer provider 构建与 Tokio runtime 处理。

use opentelemetry::{KeyValue, global};
use opentelemetry_otlp::SpanExporter;
use opentelemetry_sdk::{Resource, trace::SdkTracerProvider};

use crate::{
    constant::{ZEPHYR_OTEL_ENABLED_ENV, ZEPHYR_SERVICE_NAME},
    eval::telemetry::{
        config::TelemetryConfig,
        exporter::{build_exporter, has_explicit_auth_header, resolve_auth_header},
        trace_id::{FixedTraceIdGenerator, parse_trace_id},
    },
};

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
        Self::init_with(config, true)
    }

    /// 初始化遥测，并决定是否把 provider 注册为**全局** provider。
    ///
    /// # 为什么要能跳过全局注册
    ///
    /// `global::set_tracer_provider` 是**进程级单例**。
    /// 测试里若在持有 `OTEL_TEST_LOCK` 的临界区内调用 [`Self::init`]，
    /// 它会把全局 provider 换成真实 provider；
    /// 而并行跑的另一个 OTel 测试正依赖自己装上的测试 provider——
    /// 它的 span 会被导到别人的 exporter 里，断言随机失败。
    ///
    /// 这类"测试之间互相踩"的失败最难查：单独跑永远绿，
    /// 跑全量就偶发红。因此测试用 [`Self::init_with`] 传 `false`，
    /// 只验证初始化路径，不动全局状态。
    ///
    /// 生产路径一律走 [`Self::init`]（等价于 `install_global = true`）。
    pub fn init_with(config: TelemetryConfig, install_global: bool) -> anyhow::Result<Self> {
        if !config.enabled {
            tracing::info!("OTel export disabled (set {ZEPHYR_OTEL_ENABLED_ENV}=0 to re-enable)");
            return Ok(Self::disabled(config));
        }

        // 缺凭据是最常见的"没配遥测"形态。这里提前判定，
        // 避免建出一个"永远 401"的 exporter——那会刷一屏无用日志。
        if resolve_auth_header().is_none() && !has_explicit_auth_header() {
            tracing::warn!(
                "OTel export skipped: missing {} / {} \
                 (set them, or {ZEPHYR_OTEL_ENABLED_ENV}=0 to silence this)",
                crate::constant::LANGFUSE_ENV_PUBLIC_KEY,
                crate::constant::LANGFUSE_ENV_SECRET_KEY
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
        if install_global {
            global::set_tracer_provider(provider.clone());
        }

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

/// 构建 tracer provider。
///
/// # trace id
///
/// SDK 的 `SpanBuilder` **没有**"指定 trace id"的字段——trace id 由
/// provider 的 [`opentelemetry::trace::IdGenerator`] 产生。所以外部指定
/// trace id 的能力只能通过自定义 [`FixedTraceIdGenerator`] 实现。
///
/// # 为什么总是自建 runtime
///
/// OTLP 的 HTTP exporter 用的是 **async reqwest**，重试退避靠
/// `tokio::time::sleep`。批量处理器的 worker 任务也必须跑在 Tokio 上。
///
/// 关键在于 worker 任务**必须由独立线程驱动**：
///
/// - `current_thread` runtime 只在 `block_on` 期间驱动已 spawn 的任务。
///   `block_on` 一返回，worker 任务就**永远不会被再次推进**——
///   于是 `provider.shutdown()` 会一直等它回应，测试与进程退出都会卡死。
/// - 多线程 runtime 的 worker 线程独立运行，与调用方的 `block_on`
///   生命周期无关，因此能真正把 span 导出去。
///
/// 所以这里**不看**调用方在什么 runtime 里，一律自建多线程 runtime。
/// 否则调用方恰好在 `current_thread` runtime 里（`#[tokio::test]` 就是）
/// 就会死锁——而这与"调用方是否在 runtime 里"无关，是 provider 自己的
/// 生命周期要求。
///
/// runtime 必须**留在原地**直到 provider 被 shutdown，
/// 否则 worker 任务会被 runtime 一起销毁，span 永远发不出去。
pub fn build_provider(
    exporter: SpanExporter,
    trace_id: Option<&str>,
) -> anyhow::Result<SdkTracerProvider> {
    // `block_on` 不能在 runtime 上下文里调用——Tokio 会直接 panic
    // （"Cannot start a runtime from within a runtime"）。
    // 调用方可能在任何 runtime 里（`#[tokio::test]` 就是 current_thread），
    // 所以这里**换到一个干净的线程**上构建。
    //
    // 新线程没有 runtime 上下文，`block_on` 与 `build_provider_with_runtime`
    // 都在那里安全执行；构建完把 runtime 交给静态槽位保管。
    //
    // `trace_id` 传 owned 值：它要跨线程边界活着。
    let trace_id = trace_id.map(str::to_owned);
    std::thread::Builder::new()
        .name("zephyr-otel-init".to_owned())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .map_err(|error| anyhow::anyhow!("failed to build tokio runtime: {error}"))?;

            let provider = runtime
                .block_on(async { build_provider_with_runtime(exporter, trace_id.as_deref()) });
            // 把 runtime 存进静态槽位，让它活到进程结束。
            // 用 `OnceLock` 保证只创建一次。
            //
            // `set` 失败意味着已经有人建过了——保留先前的那个，
            // 本次直接返回自己刚建的 provider（worker 任务仍在新 runtime 上跑）。
            let _ = RUNTIME_HOLDER.set(runtime);
            Ok(provider)
        })
        .map_err(|error| anyhow::anyhow!("failed to spawn otel init thread: {error}"))?
        .join()
        .map_err(|_| anyhow::anyhow!("otel init thread panicked"))?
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
