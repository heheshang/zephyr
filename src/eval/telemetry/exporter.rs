//! OTLP exporter 装配：端点解析、认证头、传输协议。

use std::time::Duration;

use opentelemetry_otlp::{SpanExporter, WithExportConfig, WithHttpConfig};

use crate::{
    constant::{
        LANGFUSE_ENV_HOST, LANGFUSE_ENV_OTLP_HEADERS, LANGFUSE_ENV_OTLP_TRACES_ENDPOINT,
        LANGFUSE_INGESTION_VERSION, LANGFUSE_INGESTION_VERSION_HEADER,
    },
    env::{env_non_empty, langfuse_credentials, langfuse_host},
};

/// Langfuse 云端实例地址。
pub const LANGFUSE_DEFAULT_HOST: &str = "https://cloud.langfuse.com";

/// Langfuse OTLP traces 完整端点的路径后缀。
pub const LANGFUSE_OTLP_TRACES_PATH: &str = "/api/public/otel/v1/traces";

/// 导出超时。
pub const EXPORT_TIMEOUT: Duration = Duration::from_secs(30);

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
pub fn build_exporter() -> anyhow::Result<SpanExporter> {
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
pub fn resolve_endpoint() -> anyhow::Result<String> {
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
pub fn resolve_auth_header() -> Option<String> {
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
pub fn has_explicit_auth_header() -> bool {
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
