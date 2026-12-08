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
/// - 429（限流）：退避后配额会释放；
/// - 5xx（服务端错误）：退避后可能成功；
/// - 参数错误、鉴权失败、内容拒绝：重试不会改变结果。
///
/// # 为什么 5xx 按**状态码**判断
///
/// async-openai 在解析 5xx 响应时**不读** body 里的 `type` 字段——
/// 它认为服务端错误不保证是 JSON，于是把整个 body 当成 message，
/// `api_error.type` 恒为 `None`。
///
/// 只看 `type` 的话，真实的 5xx 永远判成"不可重试"：
/// 网关一次抖动就终结整个 agent 回合。
/// 因此 5xx 必须按**状态码**识别。
///
/// # 为什么 4xx 一律不可重试
///
/// 4xx 是**请求本身**的问题（参数错、鉴权错、内容被拒）。
/// 重发同一个请求结果不会变。
/// 即使 body 里的 `type` 写着 `server_error`（网关的脏分类），
/// 状态码才是权威信号——否则一次 400 会被重试 3 次，
/// 每次都必然失败，只是白白多花时间。
pub fn is_retryable(error: &OpenAIError) -> bool {
    match error {
        OpenAIError::Reqwest(_) => true,
        OpenAIError::ApiError(api) => {
            // 5xx：服务端临时故障。
            if api.status_code.is_server_error() {
                return true;
            }
            // 429：限流。退避后配额会释放——虽然它是 4xx，
            // 但它是**暂时性**的，值得再试。
            if api.status_code == reqwest::StatusCode::TOO_MANY_REQUESTS {
                return true;
            }
            // 其余 4xx：请求本身的问题，重发结果不会变。
            if api.status_code.is_client_error() {
                return false;
            }
            matches!(api.api_error.r#type.as_deref(), Some("rate_limit_exceeded"))
        }
        _ => false,
    }
}

/// 第 `attempt` 次失败后的退避时间（`attempt` 从 0 开始）。
pub fn backoff(attempt: usize) -> Duration {
    let factor = 1u64.checked_shl(attempt.min(8) as u32).unwrap_or(u64::MAX);
    let millis = BASE_BACKOFF_MS.saturating_mul(factor).min(MAX_BACKOFF_MS);
    Duration::from_millis(millis)
}

/// 退避**序号**：第几次失败该等多久。
///
/// # 为什么单独抽出来
///
/// 流式与一次性两条重试路径必须退避一致。
/// 两条路径若各自维护 `attempt` 计数器，一条在退避**前**自增、
/// 一条在退避**后**自增——首次失败时流式等 1000ms、一次性等 500ms。
/// 同一故障在两条路径上表现不同，排查时很容易误判成"流式更慢"。
///
/// 这里把「第几次失败」与「等多久」绑在一起，
/// 调用点不可能再把两个计数器写反。
pub fn backoff_for_failure(failures: usize) -> Duration {
    backoff(failures)
}

#[cfg(test)]
mod tests {
    use super::*;

    use async_openai::error::{ApiError, ApiErrorResponse};

    /// 造一个 API 错误响应。
    ///
    /// `status_code` 与 `api_error.r#type` 一起构造，才能复现真实网关的形态：
    /// 百炼这类 OpenAI 兼容网关既回 HTTP 状态码，也在 body 的 `type` 字段
    /// 里放机器可读的错误类别。重试判定读的是后者，所以只设状态码是不够的。
    fn api_error(status: u16, error_type: Option<&str>) -> OpenAIError {
        OpenAIError::ApiError(ApiErrorResponse {
            status_code: reqwest::StatusCode::from_u16(status).expect("测试用的状态码必须是合法的"),
            api_error: ApiError {
                message: "boom".to_owned(),
                r#type: error_type.map(str::to_owned),
                param: None,
                code: None,
                misalignment: None,
            },
        })
    }

    /// 造一个传输层错误。
    ///
    /// `reqwest::Error` 没有公开构造器，只能通过一次**真实的**请求失败来生成。
    /// 这里打一个必定连不上的地址（保留端口，不发起 DNS 查询），
    /// 拿到的是连接层错误而不是 HTTP 层错误——正是 `Reqwest` 分支要覆盖的场景。
    ///
    /// 必须 `async`：真实的网络请求本身就是异步的，同步版本内部会另起线程。
    async fn transport_error() -> OpenAIError {
        // `127.0.0.1:1` 在本机通常是关闭的端口，连接会被立刻拒绝，
        // 于是产生 `reqwest::Error`（Kind::Request），与 HTTP 状态码无关。
        let client = reqwest::Client::new();
        let error = client
            .get("http://127.0.0.1:1/")
            .send()
            .await
            .expect_err("向关闭端口发请求必然失败");

        OpenAIError::Reqwest(error)
    }

    #[tokio::test]
    async fn transport_failures_are_retryable() {
        // 网络抖动 / 连接被重置属于一次性故障，退避后大概率能成功。
        // 若这里判成不可重试，一次网络抖动就会直接终结整个 agent 回合。
        assert!(is_retryable(&transport_error().await));
    }

    #[test]
    fn rate_limit_is_retryable() {
        // 429：限流。退避后配额会释放，是最典型的可重试错误。
        assert!(is_retryable(&api_error(429, Some("rate_limit_exceeded"))));
    }

    #[test]
    fn server_errors_are_retryable() {
        // 5xx：服务端临时故障。重试不会改变请求内容，因此值得一试。
        assert!(is_retryable(&api_error(500, Some("server_error"))));
        assert!(is_retryable(&api_error(503, Some("server_error"))));
    }

    #[test]
    fn a_rate_limit_without_a_type_is_retryable() {
        // 429 本身就是限流信号，不该依赖 body 里的 `type`。
        // 某些网关只回状态码，不回结构化错误体。
        assert!(is_retryable(&api_error(429, None)));
    }

    #[test]
    fn authentication_failures_are_not_retryable() {
        // 鉴权失败：重试多少次都是同一个结果，只会白白耗尽 attempt 预算
        // 并把真正的错误信号淹没在退避里。
        assert!(!is_retryable(&api_error(401, Some("invalid_api_key"))));
    }

    #[test]
    fn other_api_errors_are_not_retryable() {
        // 参数错误、内容策略拒绝等：重试不会改变结果。
        assert!(!is_retryable(&api_error(
            400,
            Some("invalid_request_error")
        )));
        assert!(!is_retryable(&api_error(404, Some("model_not_found"))));
    }

    #[test]
    fn a_client_error_without_a_type_is_not_retryable() {
        // 4xx 且缺少 `type` 字段时无法判定类别，按"不可重试"处理。
        // 这是保守选择：误判成可重试会让每次请求都白等一轮退避。
        assert!(!is_retryable(&api_error(400, None)));
    }

    #[test]
    fn a_server_error_is_retryable_even_without_a_type() {
        // 回归：async-openai 解析 5xx 时**不读** body 里的 `type`——
        // 它把整个 body 当成 message，`type` 恒为 `None`。
        // 只看 `type` 的话，真实的 5xx 永远判成不可重试，
        // 网关一次抖动就终结整个 agent 回合。
        assert!(is_retryable(&api_error(500, None)));
        assert!(is_retryable(&api_error(502, None)));
        assert!(is_retryable(&api_error(503, None)));
    }

    #[test]
    fn a_client_error_is_not_retryable_even_with_a_server_error_type() {
        // 状态码优先于 `type`：4xx 是请求本身的问题，重发无用。
        assert!(!is_retryable(&api_error(400, Some("server_error"))));
    }

    #[test]
    fn client_side_errors_are_not_retryable() {
        // 客户端构造参数错误：本地问题，重试多少次都一样。
        assert!(!is_retryable(&OpenAIError::InvalidArgument(
            "bad request".to_owned()
        )));
    }

    #[test]
    fn a_deserialization_failure_is_not_retryable() {
        // 响应体解析失败通常意味着网关返回了非预期格式，
        // 同一个请求重发大概率还是同样的响应。
        let json_error = serde_json::from_str::<serde_json::Value>("{not json")
            .expect_err("这段字符串不是合法 JSON");
        assert!(!is_retryable(&OpenAIError::JSONDeserialize(
            json_error,
            "{not json".to_owned()
        )));
    }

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

    #[test]
    fn the_first_failure_always_waits_the_base_backoff() {
        // 回归：流式路径曾在退避**前**自增计数器，导致首次失败等 1000ms，
        // 而一次性路径等 500ms。同一故障在两条路径上表现不同，
        // 排查时会被误判成"流式更慢"。
        //
        // 两条路径都调用 `backoff_for_failure`，因此这里断言的是
        // 它们共用的那条语义。
        assert_eq!(backoff_for_failure(0), Duration::from_millis(500));
        assert_eq!(backoff_for_failure(1), Duration::from_millis(1_000));
        assert_eq!(backoff_for_failure(2), Duration::from_millis(2_000));
    }

    #[test]
    fn backoff_is_monotonic_and_capped() {
        let mut previous = Duration::ZERO;
        for failures in 0..12 {
            let current = backoff_for_failure(failures);
            assert!(current >= previous, "退避不能变短");
            assert!(current <= Duration::from_millis(MAX_BACKOFF_MS));
            previous = current;
        }
    }
}
