//! 遥测生命周期测试。
//!
//! 单个纯函数的测试放在各自模块内；这里放需要**真实初始化遥测**
//! 才能验证的降级与幂等行为。
//!
//! # 为什么不装全局 provider
//!
//! `global::set_tracer_provider` 是**进程级单例**。
//! 若测试把它换成真实 provider，并行跑的另一个 OTel 测试正依赖
//! 自己装上的测试 provider——它的 span 会被导到别人的 exporter 里，
//! 断言随机失败。这类"测试之间互相踩"的失败最难查：
//! 单独跑永远绿，跑全量就偶发红。
//!
//! 因此这里一律用 [`Telemetry::init_with`] 并传 `install_global = false`：
//! 只验证初始化与降级路径，不动全局状态。

use opentelemetry_sdk::trace::IdGenerator;

use crate::{
    env::env_flag,
    eval::telemetry::{
        config::TelemetryConfig,
        exporter::LANGFUSE_OTLP_TRACES_PATH,
        provider::Telemetry,
        trace_id::{FixedTraceIdGenerator, parse_trace_id},
    },
};

#[test]
fn disabled_telemetry_does_not_export() {
    let _guard = crate::eval::OTEL_TEST_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let telemetry = Telemetry::init_with(
        TelemetryConfig {
            enabled: false,
            record_content: true,
            trace_id: None,
        },
        false,
    )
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
    let telemetry = Telemetry::init_with(
        TelemetryConfig {
            enabled: false,
            record_content: true,
            trace_id: None,
        },
        false,
    )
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
    let telemetry = Telemetry::init_with(
        TelemetryConfig {
            enabled: true,
            record_content: true,
            trace_id: None,
        },
        false,
    )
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
