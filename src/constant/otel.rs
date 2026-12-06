//! OTel GenAI 语义约定与 Langfuse 摄入契约。
//!
//! 这些常量属于 OpenTelemetry GenAI 语义约定与外部评估框架的数据契约。
//! 集中管理有两个原因：
//!
//! 1. **语义约定的属性名会漂移**（例如 `gen_ai.input.messages` 在新版本里
//!    迁移到了独立的 genai 语义仓库）。业务代码不应该记住这些字符串。
//! 2. **外部框架要求精确匹配**。Langfuse / DeepEval 按字面量解析这些字段，
//!    改一个字符就会静默丢数据。

/// GenAI 操作类型：调用一个 agent。
///
/// 规范要求 agent 场景的根 span 使用 `invoke_agent` 或 `invoke_workflow`。
pub const GEN_AI_OPERATION_INVOKE_AGENT: &str = "invoke_agent";

/// GenAI 操作类型：执行一次工作流。
pub const GEN_AI_OPERATION_INVOKE_WORKFLOW: &str = "invoke_workflow";

/// GenAI 操作类型：与模型的一次推理往返。
pub const GEN_AI_OPERATION_CHAT: &str = "chat";

/// GenAI 操作类型：执行一个工具。
pub const GEN_AI_OPERATION_EXECUTE_TOOL: &str = "execute_tool";

/// 会话标识。Langfuse 靠它把分散的 span 聚合成一次 run。
pub const GEN_AI_CONVERSATION_ID: &str = "gen_ai.conversation.id";

/// 发给模型的完整上下文。**这是 LLM-as-Judge 能评分的前提**：
/// 只记 token 数和延迟的 span 无法支撑语义评判。
pub const GEN_AI_INPUT_MESSAGES: &str = "gen_ai.input.messages";

/// 模型的完整响应。同样是 Judge 评分的前提。
pub const GEN_AI_OUTPUT_MESSAGES: &str = "gen_ai.output.messages";

/// 工具调用标识。必须与对应的 `tool_call` / `tool_call_response` 匹配。
pub const GEN_AI_TOOL_CALL_ID: &str = "gen_ai.tool.call.id";

/// 工具名称。
pub const GEN_AI_TOOL_NAME: &str = "gen_ai.tool.name";

/// 工具入参（JSON 字符串）。
pub const GEN_AI_TOOL_CALL_ARGUMENTS: &str = "gen_ai.tool.call.arguments";

/// 工具返回值（JSON 字符串）。
pub const GEN_AI_TOOL_CALL_RESULT: &str = "gen_ai.tool.call.result";

/// 请求使用的模型名。
pub const GEN_AI_REQUEST_MODEL: &str = "gen_ai.request.model";

/// 输入 token 数。
pub const GEN_AI_USAGE_INPUT_TOKENS: &str = "gen_ai.usage.input_tokens";

/// 输出 token 数。
pub const GEN_AI_USAGE_OUTPUT_TOKENS: &str = "gen_ai.usage.output_tokens";

/// 供应商名。百炼走 OpenAI 兼容网关，标成 `openai` 最贴近实际链路。
pub const GEN_AI_PROVIDER_NAME: &str = "gen_ai.provider.name";

/// 错误类型。失败 span 必须带它，外部框架据此区分"正常完成"和"异常终止"。
pub const ERROR_TYPE: &str = "error.type";

/// agent 名称。
pub const GEN_AI_AGENT_NAME: &str = "gen_ai.agent.name";

/// 追踪器名称。
pub const ZEPHYR_TRACER_NAME: &str = "zephyr";

/// Resource 上的服务名。
pub const ZEPHYR_SERVICE_NAME: &str = "zephyr";

/// Langfuse 实时摄入版本头。
///
/// **必须携带**：缺这个头时，直接摄入的 OTLP 数据在 Langfuse 侧可能延迟
/// 长达 10 分钟，实时评分与 Badcase 发现的时效性会严重受损。
pub const LANGFUSE_INGESTION_VERSION_HEADER: &str = "x-langfuse-ingestion-version";

/// Langfuse 实时摄入版本值。
pub const LANGFUSE_INGESTION_VERSION: &str = "4";

/// Langfuse 公钥的环境变量名。
pub const LANGFUSE_ENV_PUBLIC_KEY: &str = "LANGFUSE_PUBLIC_KEY";

/// Langfuse 私钥的环境变量名。
pub const LANGFUSE_ENV_SECRET_KEY: &str = "LANGFUSE_SECRET_KEY";

/// Langfuse 实例地址的环境变量名。
pub const LANGFUSE_ENV_HOST: &str = "LANGFUSE_HOST";

/// Langfuse OTLP traces 端点的环境变量名。
pub const LANGFUSE_ENV_OTLP_TRACES_ENDPOINT: &str = "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT";

/// Langfuse OTLP 请求头的环境变量名。
pub const LANGFUSE_ENV_OTLP_HEADERS: &str = "OTEL_EXPORTER_OTLP_HEADERS";

/// 本地 Langfuse 部署的配置文件（相对工作目录）。
///
/// 仓库自带一套可直接运行的 Langfuse（见 `docker/langfuse/`），
/// 它的密钥在 `docker/langfuse/.env` 里。该文件**不入 git**。
///
/// 遥测默认开启后，如果进程环境里没有 `LANGFUSE_PUBLIC_KEY` /
/// `LANGFUSE_SECRET_KEY`，会回退到这里读取——这样"默认开启"才
/// 真的开得了，而不是每次都要手工 export 一串变量。
pub const LANGFUSE_LOCAL_ENV_FILE: &str = "docker/langfuse/.env";

/// 启用 OTel 导出的环境变量名。
///
/// **默认开启**：遥测是"装了就能用"的能力，不该要求使用者记得加
/// 环境变量才开始记录。设为 `0` / `false` 才关闭。
pub const ZEPHYR_OTEL_ENABLED_ENV: &str = "ZEPHYR_OTEL_ENABLED";

/// 启用 JSONL 轨迹落盘的环境变量名。
///
/// **默认开启**。设为 `0` / `false` 才关闭。
pub const ZEPHYR_EVAL_TRACE_ENABLED_ENV: &str = "ZEPHYR_EVAL_TRACE_ENABLED";

/// 记录 `gen_ai.input.messages` / `gen_ai.output.messages` 的开关环境变量。
///
/// **默认开启**：内容录制是 LLM-as-Judge 评分的前提，关掉它，
/// 在线评估环节会直接失效。
pub const ZEPHYR_OTEL_RECORD_CONTENT_ENV: &str = "ZEPHYR_OTEL_RECORD_CONTENT";

/// 指定 trace id 的环境变量名。
///
/// 用于把本次运行的 span 挂到一条**已存在的**上游 trace 上
/// （例如由网关或上游服务发起的那条 trace）。
///
/// 值必须是 32 位十六进制；非法值会被忽略并回退到随机生成。
pub const ZEPHYR_OTEL_TRACE_ID_ENV: &str = "ZEPHYR_OTEL_TRACE_ID";
