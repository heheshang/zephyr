//! LLM 请求的超时、重试与退避策略。
//!
//! # 为什么集中在这里
//!
//! 主 agent 循环、记忆提取、改进提案都走同一个 LLM 网关。如果各写一份
//! "什么错误该重试 / 退避多久 / 超时多少"，同一次故障在不同路径上的
//! 表现就会不一致——最糟的是某条路径忘了超时，把进程无限期挂住。
//!
//! 这里只放**策略**，不放请求构造。

use std::time::Duration;

use async_openai::error::OpenAIError;

use crate::{
    constant::{LLM_MAX_ATTEMPTS_ENV, LLM_REQUEST_TIMEOUT_SECS_ENV},
    env::{env_u64, env_usize},
};

/// 单次请求的默认超时：120 秒。
///
/// 足够覆盖一次长推理，又能在网关无响应时及时失败。
const DEFAULT_TIMEOUT_SECS: u64 = 120;

/// 默认最大尝试次数（含首次）。
const DEFAULT_MAX_ATTEMPTS: usize = 3;

/// 首次退避 500ms，之后指数增长，最高 8s。
const BASE_BACKOFF_MS: u64 = 500;
const MAX_BACKOFF_MS: u64 = 8_000;

/// 当前配置的单次请求超时。
pub fn request_timeout() -> Duration {
    Duration::from_secs(env_u64(LLM_REQUEST_TIMEOUT_SECS_ENV, DEFAULT_TIMEOUT_SECS).max(1))
}

/// 当前配置的最大尝试次数（至少 1）。
pub fn max_attempts() -> usize {
    env_usize(LLM_MAX_ATTEMPTS_ENV, DEFAULT_MAX_ATTEMPTS).max(1)
}

/// 这个错误是否值得重试。
///
/// - 网络/传输错误：通常是一次性抖动；
/// - 429（限流）与 5xx（服务端错误）：退避后可能成功；
/// - 参数错误、鉴权失败、内容拒绝：重试不会改变结果。
pub fn is_retryable(error: &OpenAIError) -> bool {
    match error {
        OpenAIError::Reqwest(_) => true,
        OpenAIError::ApiError(api) => matches!(
            api.api_error.r#type.as_deref(),
            Some("rate_limit_exceeded" | "server_error")
        ),
        _ => false,
    }
}

/// 第 `attempt` 次失败后的退避时间（`attempt` 从 0 开始）。
pub fn backoff(attempt: usize) -> Duration {
    let factor = 1u64.checked_shl(attempt.min(8) as u32).unwrap_or(u64::MAX);
    let millis = BASE_BACKOFF_MS.saturating_mul(factor).min(MAX_BACKOFF_MS);
    Duration::from_millis(millis)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(backoff(0), Duration::from_millis(500));
        assert_eq!(backoff(1), Duration::from_millis(1_000));
        assert_eq!(backoff(2), Duration::from_millis(2_000));
        assert_eq!(backoff(10), Duration::from_millis(MAX_BACKOFF_MS));
    }

    #[test]
    fn request_timeout_and_attempts_have_safe_defaults() {
        // 环境变量可能被外部设置；只断言结果落在合理范围。
        assert!(request_timeout() >= Duration::from_secs(1));
        assert!(max_attempts() >= 1);
    }
}
