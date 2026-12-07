pub mod ask;
pub mod llm_answer;
pub mod llm_request;
pub mod retry;
pub mod semaphore;

use async_openai::{Client, config::OpenAIConfig};

/// 构造 OpenAI 兼容客户端，并**关闭 async-openai 自带的内部重试**。
///
/// # 为什么不能直接用 `Client::new()`
///
/// async-openai 0.42 的默认客户端内置了一层 `OpenAIRetryLayer`（默认 3 次
/// 额外重试）。本项目的 [`retry`] 模块也按 `ZEPHYR_LLM_MAX_ATTEMPTS`
/// 重试——两层叠在一起，实际尝试次数是**乘积**：
/// 配置 3 次会变成 12 次请求，指数退避也会重复叠加。
/// 配置项于是不再是它字面上的意思。
///
/// 这里用不带重试的 [`ReqwestService`] 替换默认执行器，让重试策略只剩
/// [`retry`] 这一处（超时、可重试判断、退避都在那里）。
///
/// [`ReqwestService`]: async_openai::middleware::ReqwestService
pub fn client() -> Client<OpenAIConfig> {
    Client::with_config(OpenAIConfig::default()).with_http_service(
        async_openai::middleware::ReqwestService::new(reqwest::Client::new()),
    )
}
