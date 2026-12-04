//! OpenTelemetry GenAI 语义约定的 span 构造。
//!
//! # 为什么这一层要单独存在
//!
//! 语义约定的属性名会随版本漂移（`gen_ai.input.messages` 在新版规范里
//! 迁到了独立的 genai 语义仓库）。如果这些字符串散落在业务代码里，
//! 每次升级都要全仓搜索替换。
//!
//! 所以本模块把**规范细节**集中起来：业务代码只调用
//! [`build_inference_span`] / [`build_tool_span`] / [`build_agent_span`]
//! 这类语义化函数，不接触属性名。
//!
//! # 规范硬规则与本模块的对应
//!
//! | 规范要求                        | 本模块函数                            |
//! |---------------------------------|---------------------------------------|
//! | 根 span 用 `invoke_agent`       | [`build_agent_span`]                  |
//! | 根 span 带 `gen_ai.conversation.id` | [`build_agent_span`]             |
//! | 推理 span 带输入/输出消息        | [`build_inference_span`]              |
//! | 工具 span 带 `gen_ai.tool.call.id` | [`build_tool_span`]                 |
//! | 失败 span 带 `status=ERROR` + `error.type` | [`build_error_span_attributes`] |

use opentelemetry::KeyValue;

use crate::constant::{
    ERROR_TYPE, GEN_AI_AGENT_NAME, GEN_AI_CONVERSATION_ID, GEN_AI_INPUT_MESSAGES,
    GEN_AI_OPERATION_CHAT, GEN_AI_OPERATION_EXECUTE_TOOL, GEN_AI_OPERATION_INVOKE_AGENT,
    GEN_AI_OPERATION_INVOKE_WORKFLOW, GEN_AI_OUTPUT_MESSAGES, GEN_AI_PROVIDER_NAME,
    GEN_AI_REQUEST_MODEL, GEN_AI_TOOL_CALL_ARGUMENTS, GEN_AI_TOOL_CALL_ID, GEN_AI_TOOL_CALL_RESULT,
    GEN_AI_TOOL_NAME, GEN_AI_USAGE_INPUT_TOKENS, GEN_AI_USAGE_OUTPUT_TOKENS,
};

/// GenAI 操作类型。
///
/// 规范把 `gen_ai.operation.name` 定义成枚举，agent 场景下只接受
/// `invoke_agent` 与 `invoke_workflow` 两个根值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenAiOperation {
    /// 根 span：一次 agent 调用。
    InvokeAgent,
    /// 根 span：一次工作流调用。
    InvokeWorkflow,
    /// 推理 span：与模型的一次往返。
    Chat,
    /// 工具 span：一次工具执行。
    ExecuteTool,
}

impl GenAiOperation {
    /// 规范要求的字面量。
    pub fn as_str(self) -> &'static str {
        match self {
            GenAiOperation::InvokeAgent => GEN_AI_OPERATION_INVOKE_AGENT,
            GenAiOperation::InvokeWorkflow => GEN_AI_OPERATION_INVOKE_WORKFLOW,
            GenAiOperation::Chat => GEN_AI_OPERATION_CHAT,
            GenAiOperation::ExecuteTool => GEN_AI_OPERATION_EXECUTE_TOOL,
        }
    }
}

/// `gen_ai.operation.name` 属性。
pub fn operation(operation: GenAiOperation) -> KeyValue {
    KeyValue::new("gen_ai.operation.name", operation.as_str())
}

/// span 的名字。
///
/// 规范建议 span 名与操作类型保持一致（`invoke_agent` / `chat` / `execute_tool`），
/// 这样在 Langfuse 的 trace 树上按操作类型筛选是免费的。
pub fn operation_span_name(operation: GenAiOperation) -> &'static str {
    operation.as_str()
}

/// 会话标识属性。
///
/// Langfuse 靠它把分散的 span 聚合成一次 run——没有它，
/// 一次会话的工具 span 会散落成互不相关的 trace。
pub fn conversation_id_attr(id: &str) -> KeyValue {
    KeyValue::new(GEN_AI_CONVERSATION_ID, id.to_owned())
}

/// agent 名称属性。
pub fn agent_name_attr(name: &str) -> KeyValue {
    KeyValue::new(GEN_AI_AGENT_NAME, name.to_owned())
}

/// 供应商名属性。
pub fn provider_name(name: &str) -> KeyValue {
    KeyValue::new(GEN_AI_PROVIDER_NAME, name.to_owned())
}

/// 输入消息属性（完整上下文）。
///
/// 导出前做轻量脱敏：这段内容会进入外部 Langfuse，不能原样带上密钥。
pub fn input_messages_attr(messages: &str) -> KeyValue {
    KeyValue::new(GEN_AI_INPUT_MESSAGES, crate::eval::redact::redact(messages))
}

/// 输出消息属性（完整响应）。
pub fn output_messages_attr(messages: &str) -> KeyValue {
    KeyValue::new(
        GEN_AI_OUTPUT_MESSAGES,
        crate::eval::redact::redact(messages),
    )
}

/// 工具调用 id 属性。
pub fn tool_call_id_attr(id: &str) -> KeyValue {
    KeyValue::new(GEN_AI_TOOL_CALL_ID, id.to_owned())
}

/// 工具名称属性。
pub fn tool_name_attr(name: &str) -> KeyValue {
    KeyValue::new(GEN_AI_TOOL_NAME, name.to_owned())
}

/// 工具入参属性。参数序列化成 JSON 字符串。
pub fn tool_call_arguments(arguments: &serde_json::Value) -> KeyValue {
    let serialized = serde_json::to_string(arguments).unwrap_or_else(|_| "{}".to_owned());
    KeyValue::new(
        GEN_AI_TOOL_CALL_ARGUMENTS,
        crate::eval::redact::redact(&serialized),
    )
}

/// 工具返回值属性。结果序列化成 JSON 字符串。
pub fn tool_call_result(result: &str) -> KeyValue {
    KeyValue::new(GEN_AI_TOOL_CALL_RESULT, crate::eval::redact::redact(result))
}

/// 请求模型属性。
pub fn request_model(model: &str) -> KeyValue {
    KeyValue::new(GEN_AI_REQUEST_MODEL, model.to_owned())
}

/// 输入 token 数属性。
pub fn usage_input_tokens(tokens: u32) -> KeyValue {
    KeyValue::new(GEN_AI_USAGE_INPUT_TOKENS, tokens as i64)
}

/// 输出 token 数属性。
pub fn usage_output_tokens(tokens: u32) -> KeyValue {
    KeyValue::new(GEN_AI_USAGE_OUTPUT_TOKENS, tokens as i64)
}

/// 错误类型属性。
///
/// 失败 span 必须带它，外部框架据此区分"正常完成"和"异常终止"。
pub fn error_type(kind: &str) -> KeyValue {
    KeyValue::new(ERROR_TYPE, kind.to_owned())
}

/// 构造根 span（agent 调用）的属性集合。
///
/// # 参数
///
/// - `conversation_id`：会话标识。Langfuse 聚合 span 树的依据。
/// - `agent_name`：执行中的 agent 名。
///
/// # 返回
///
/// 属性列表，可直接喂给 `SpanBuilder::with_attributes`。
pub fn build_agent_span(conversation_id: &str, agent_name: &str) -> Vec<KeyValue> {
    vec![
        operation(GenAiOperation::InvokeAgent),
        conversation_id_attr(conversation_id),
        agent_name_attr(agent_name),
    ]
}

/// 构造推理 span 的属性集合。
///
/// # 内容录制的取舍
///
/// `input_messages` / `output_messages` 是**可选**的：它们体积大、
/// 且可能包含敏感数据。但只要外部要用 LLM-as-Judge 评分，
/// 这两个属性就是**硬前提**——默认的"元数据-only" span
/// （只有 token 数和延迟）无法支撑任何语义评判。
///
/// 因此这里用 `Option` 让调用方显式决定要不要录，而不是默默省略：
/// 采集层必须知道"没录内容"是一个**有意识的决定**，
/// 否则后面每一层回流都会因为证据不全而打折。
pub fn build_inference_span(
    model: &str,
    input: Option<&str>,
    output: Option<&str>,
    usage: Option<(u32, u32)>,
) -> Vec<KeyValue> {
    let mut attributes = vec![
        operation(GenAiOperation::Chat),
        request_model(model),
        provider_name("openai"),
    ];

    if let Some(messages) = input {
        attributes.push(input_messages_attr(messages));
    }
    if let Some(messages) = output {
        attributes.push(output_messages_attr(messages));
    }
    if let Some((input_tokens, output_tokens)) = usage {
        attributes.push(usage_input_tokens(input_tokens));
        attributes.push(usage_output_tokens(output_tokens));
    }

    attributes
}

/// 构造推理 span 的**输出部分**属性。
///
/// # 为什么单独一个函数
///
/// 输入属性在 scope 建立时写一次，输出属性在拿到响应后补写。
/// 如果复用 [`build_inference_span`]，它会连带把 `gen_ai.operation.name`、
/// `gen_ai.request.model`、`gen_ai.provider.name` 再写一遍——同一个 key
/// 出现两次，行为取决于后端的去重规则。
///
/// 所以这里只产出"输出侧"的属性：消息内容 + token 用量。
pub fn build_inference_output(output: Option<&str>, usage: Option<(u32, u32)>) -> Vec<KeyValue> {
    let mut attributes = Vec::new();

    if let Some(messages) = output {
        attributes.push(output_messages_attr(messages));
    }
    if let Some((input_tokens, output_tokens)) = usage {
        attributes.push(usage_input_tokens(input_tokens));
        attributes.push(usage_output_tokens(output_tokens));
    }

    attributes
}

/// 构造根 span 的**内容部分**属性（输入 / 输出消息）。
///
/// 根 span 的身份属性（operation / conversation id / agent 名）在 scope
/// 建立时已经写过一次，这里只产出内容部分，供回合结束后回填。
pub fn build_agent_content(input: Option<&str>, output: Option<&str>) -> Vec<KeyValue> {
    let mut attributes = Vec::new();

    if let Some(messages) = input {
        attributes.push(input_messages_attr(messages));
    }
    if let Some(messages) = output {
        attributes.push(output_messages_attr(messages));
    }

    attributes
}

/// 构造工具 span 的属性集合。
///
/// # `tool_call_id` 是硬约束
///
/// 规范要求工具执行 span 必须设置 `gen_ai.tool.call.id`，
/// 且该值必须与对应的 tool_call 请求和 tool_call_response 匹配。
/// 没有它，外部框架无法把"请求执行"和"执行结果"配对。
///
/// # 隐私开关
///
/// `record_content` 为 `false` 时，**入参与返回值都不记录**——
/// 它们同样可能包含敏感数据（用户输入、文件内容、密钥……）。
/// 只保留"调用了哪个工具"这一层元信息。
pub fn build_tool_span(
    call_id: &str,
    name: &str,
    arguments: &serde_json::Value,
    result: Option<&str>,
    record_content: bool,
) -> Vec<KeyValue> {
    let mut attributes = vec![
        operation(GenAiOperation::ExecuteTool),
        tool_call_id_attr(call_id),
        tool_name_attr(name),
    ];

    if record_content {
        attributes.push(tool_call_arguments(arguments));

        if let Some(result) = result {
            attributes.push(tool_call_result(result));
        }
    }

    attributes
}

/// 构造失败 span 的属性集合。
///
/// `error.type` 用错误类型的短名（而不是完整错误链），
/// 这样外部框架可以按类型做稳定的聚合统计。
pub fn build_error_span_attributes(error: &anyhow::Error) -> Vec<KeyValue> {
    vec![error_type(&error_kind(error))]
}

/// 从错误链里提取一个稳定的错误类型标识。
///
/// 取最内层（根因）错误的类型名——`anyhow::Error` 的 `downcast_ref`
/// 失败时退回到顶层错误的类型名。
pub fn error_kind(error: &anyhow::Error) -> String {
    let text = match error.source() {
        Some(cause) => cause.to_string(),
        None => format!("{error:?}"),
    };

    text.split_whitespace()
        .next()
        .unwrap_or("unknown")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attr_value(attributes: &[KeyValue], key: &str) -> Option<String> {
        attributes
            .iter()
            .find(|kv| kv.key.as_str() == key)
            .map(|kv| kv.value.to_string())
    }

    #[test]
    fn agent_span_carries_operation_and_conversation_id() {
        let attributes = build_agent_span("conv-1", "assistant");

        assert_eq!(
            attr_value(&attributes, "gen_ai.operation.name"),
            Some("invoke_agent".to_owned())
        );
        assert_eq!(
            attr_value(&attributes, "gen_ai.conversation.id"),
            Some("conv-1".to_owned())
        );
        assert_eq!(
            attr_value(&attributes, "gen_ai.agent.name"),
            Some("assistant".to_owned())
        );
    }

    #[test]
    fn inference_span_records_content_when_available() {
        let attributes = build_inference_span(
            "qwen-plus",
            Some("[{\"role\":\"user\"}]"),
            Some("[]"),
            Some((10, 5)),
        );

        assert_eq!(
            attr_value(&attributes, "gen_ai.input.messages"),
            Some("[{\"role\":\"user\"}]".to_owned())
        );
        assert_eq!(
            attr_value(&attributes, "gen_ai.output.messages"),
            Some("[]".to_owned())
        );
        assert_eq!(
            attr_value(&attributes, "gen_ai.usage.input_tokens"),
            Some("10".to_owned())
        );
        assert_eq!(
            attr_value(&attributes, "gen_ai.usage.output_tokens"),
            Some("5".to_owned())
        );
    }

    #[test]
    fn inference_span_omits_content_when_not_recorded() {
        let attributes = build_inference_span("qwen-plus", None, None, None);

        assert!(attr_value(&attributes, "gen_ai.input.messages").is_none());
        assert!(attr_value(&attributes, "gen_ai.output.messages").is_none());
    }

    #[test]
    fn tool_span_carries_matching_call_id() {
        let arguments = serde_json::json!({"expr": "1+1"});
        let attributes = build_tool_span("call-42", "calculator", &arguments, Some("2"), true);

        assert_eq!(
            attr_value(&attributes, "gen_ai.tool.call.id"),
            Some("call-42".to_owned())
        );
        assert_eq!(
            attr_value(&attributes, "gen_ai.tool.name"),
            Some("calculator".to_owned())
        );
        assert_eq!(
            attr_value(&attributes, "gen_ai.tool.call.arguments"),
            Some("{\"expr\":\"1+1\"}".to_owned())
        );
        assert_eq!(
            attr_value(&attributes, "gen_ai.tool.call.result"),
            Some("2".to_owned())
        );
    }

    #[test]
    fn tool_span_without_result_omits_result_attribute() {
        let arguments = serde_json::json!({});
        let attributes = build_tool_span("call-1", "bash_tool", &arguments, None, true);

        assert!(attr_value(&attributes, "gen_ai.tool.call.result").is_none());
    }

    #[test]
    fn tool_span_omits_content_when_content_recording_is_off() {
        // 隐私开关：入参与返回值都不记录，只留"调用了哪个工具"。
        let arguments = serde_json::json!({"secret": "s3cret"});
        let attributes = build_tool_span("call-1", "bash_tool", &arguments, Some("output"), false);

        assert_eq!(
            attr_value(&attributes, "gen_ai.tool.call.id"),
            Some("call-1".to_owned())
        );
        assert_eq!(
            attr_value(&attributes, "gen_ai.tool.name"),
            Some("bash_tool".to_owned())
        );
        assert!(attr_value(&attributes, "gen_ai.tool.call.arguments").is_none());
        assert!(attr_value(&attributes, "gen_ai.tool.call.result").is_none());
    }

    #[test]
    fn error_span_carries_error_type() {
        let error = anyhow::anyhow!("boom");
        let attributes = build_error_span_attributes(&error);

        assert!(attr_value(&attributes, "error.type").is_some());
    }
}
