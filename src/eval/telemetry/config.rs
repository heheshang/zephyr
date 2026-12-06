//! 遥测配置：三个开关与环境变量读取。

use crate::{
    constant::{ZEPHYR_OTEL_ENABLED_ENV, ZEPHYR_OTEL_RECORD_CONTENT_ENV, ZEPHYR_OTEL_TRACE_ID_ENV},
    env::env_flag,
};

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
    /// 缺了会在 [`super::Telemetry::init`] 里降级为"不导出"——那是可观测性的
    /// 正常状态，不是错误。详见该方法的说明。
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
