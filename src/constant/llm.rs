//! LLM 与成本相关的常量：凭据环境变量、模型名、超时与重试。
//!
//! 模型名**不带厂商前缀**——百炼的 OpenAI 兼容网关只接受
//! `qwen-plus` / `qwen-max` / `text-embedding-v3` 这类裸名，
//! 写成 `provider/model` 会返回 `Model not exist` 或 404。

/// OpenAI 兼容网关的 API Key 环境变量名。
pub const OPENAI_API_KEY: &str = "OPENAI_API_KEY";

/// OpenAI 兼容网关的基地址环境变量名。
pub const OPENAI_BASE_URL: &str = "OPENAI_BASE_URL";

/// HuggingFace token 的环境变量名。
pub const HUGGING_FACE_TOKEN_NAME: &str = "HF_TOKEN";

/// Tavily 搜索 API Key 的环境变量名。
pub const TAVILY_API_KEY_NAME: &str = "TAVILY_API_KEY";

/// 默认对话模型。
pub const GPT_6_LUNA_PRO_MODEL: &str = "qwen-plus";

/// 默认 embedding 模型。
///
/// ⚠️ `sqlite-vec` 的 `vec0` 建表时**固定向量维度**，
/// 换 embedding 模型必须重建知识库。
pub const TEXT_EMBEDDING_3_SMALL_MODEL: &str = "text-embedding-v3";

/// embedding 模型的环境变量覆盖。
///
/// 本地 embedding 服务（Ollama / TEI / vLLM）的模型名通常与百炼不同，
/// 例如 `nomic-embed-text`。没有覆盖项时只能改常量并重新编译。
pub const ZEPHYR_EMBEDDING_MODEL_ENV: &str = "ZEPHYR_EMBEDDING_MODEL";

/// embedding 维度的环境变量覆盖。
///
/// 必须与所用模型的实际输出维度一致：知识库的 `vec0` 表在创建时固定维度，
/// 换维度后必须重建知识库（删除 `.zephyr/knowledge.db`）。
pub const ZEPHYR_EMBEDDING_DIM_ENV: &str = "ZEPHYR_EMBEDDING_DIM";

/// 单次 LLM 请求的超时时间（秒）。
///
/// 主 agent 循环、辅助 `ask()` 共用。没有超时时，接口挂起会把整个
/// 回合无限期卡住。
pub const LLM_REQUEST_TIMEOUT_SECS_ENV: &str = "ZEPHYR_LLM_REQUEST_TIMEOUT_SECS";

/// LLM 请求的最大尝试次数（含首次）。
///
/// 只对可重试错误生效：网络错误、429、5xx。
pub const LLM_MAX_ATTEMPTS_ENV: &str = "ZEPHYR_LLM_MAX_ATTEMPTS";

/// 各 agent 的模型覆盖项。
///
/// 默认都使用 [`GPT_6_LUNA_PRO_MODEL`]；设置这些变量可以做简单的成本路由
/// （例如把 `math` 换成更便宜的小模型），而不必改代码。
pub const MODEL_ASSISTANT_ENV: &str = "ZEPHYR_MODEL_ASSISTANT";
pub const MODEL_RESEARCHER_ENV: &str = "ZEPHYR_MODEL_RESEARCHER";
pub const MODEL_MATH_ENV: &str = "ZEPHYR_MODEL_MATH";
pub const MODEL_CODER_ENV: &str = "ZEPHYR_MODEL_CODER";

/// 成本估算单价（每百万 token，美元）。
///
/// 两个变量都设置时，轨迹里才写 `estimated_cost_usd`；不设则保持 `null`，
/// 避免用臆造的价格误导成本分析。
pub const PRICE_INPUT_PER_MTOK_ENV: &str = "ZEPHYR_PRICE_INPUT_PER_MTOK";
pub const PRICE_OUTPUT_PER_MTOK_ENV: &str = "ZEPHYR_PRICE_OUTPUT_PER_MTOK";

/// 单次回复的最大 token 数。
///
/// 默认 2048；长文任务可通过环境变量调高（上限在运行时夹到 32768）。
pub const LLM_MAX_TOKENS_ENV: &str = "ZEPHYR_LLM_MAX_TOKENS";

/// 是否启用终端流式输出。
///
/// 默认开启。流式输出直接打印模型增量，**不做 Markdown 后处理**；
/// 需要 termimad 完整渲染时设为 `0`。
pub const ZEPHYR_STREAMING_ENABLED_ENV: &str = "ZEPHYR_STREAMING";
