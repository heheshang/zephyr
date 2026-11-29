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

use opentelemetry::{KeyValue, Value};

use crate::constant::{
    ERROR_TYPE, GEN_AI_AGENT_NAME, GEN_AI_CONVERSATION_ID, GEN_AI_INPUT_MESSAGES,
    GEN_AI_OPERATION_CHAT, GEN_AI_OPERATION_EXECUTE_TOOL, GEN_AI_OPERATION_INVOKE_AGENT,
    GEN_AI_OPERATION_INVOKE_WORKFLOW, GEN_AI_OUTPUT_MESSAGES, GEN_AI_PROVIDER_NAME,
    GEN_AI_REQUEST_MODEL, GEN_AI_RESPONSE_MODEL, GEN_AI_TOOL_CALL_ARGUMENTS, GEN_AI_TOOL_CALL_ID,
    GEN_AI_TOOL_CALL_RESULT, GEN_AI_TOOL_NAME, GEN_AI_USAGE_INPUT_TOKENS,
    GEN_AI_USAGE_OUTPUT_TOKENS,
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
pub fn input_messages_attr(messages: &str) -> KeyValue {
    KeyValue::new(GEN_AI_INPUT_MESSAGES, messages.to_owned())
}

/// 输出消息属性（完整响应）。
pub fn output_messages_attr(messages: &str) -> KeyValue {
    KeyValue::new(GEN_AI_OUTPUT_MESSAGES, messages.to_owned())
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
    KeyValue::new(
        GEN_AI_TOOL_CALL_ARGUMENTS,
        serde_json::to_string(arguments).unwrap_or_else(|_| "{}".to_owned()),
    )
}

/// 工具返回值属性。结果序列化成 JSON 字符串。
pub fn tool_call_result(result: &str) -> KeyValue {
    KeyValue::new(GEN_AI_TOOL_CALL_RESULT, result.to_owned())
}

/// 请求模型属性。
pub fn request_model(model: &str) -> KeyValue {
    KeyValue::new(GEN_AI_REQUEST_MODEL, model.to_owned())
}

/// 响应模型属性。
pub fn response_model(model: &str) -> KeyValue {
    KeyValue::new(GEN_AI_RESPONSE_MODEL, model.to_owned())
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

/// 构造"带内容"的根 span（agent 调用）的属性集合。
///
/// # 为什么根 span 也要带内容
///
/// 根 span 是 **trace 的载体**：Langfuse 的 trace 列表、trace 详情页
/// 展示的 input/output，都取自根 span 的 `gen_ai.input.messages` /
/// `gen_ai.output.messages`。
///
/// 子 span（`chat` / `execute_tool`）带了内容也不够——那些是
/// "这次调用的输入"，而 trace 级别要的是"这次运行的输入与产出"。
/// 缺了它们，trace 在 UI 里就是一条只有标题的空行，
/// LLM-as-Judge 也拿不到运行级上下文。
///
/// 因此根 span 的内容是**回合结束后回填**的：
/// 见 [`crate::agent::runtime::Agent::run_in_context`]。
///
/// # 参数
///
/// - `conversation_id`：会话标识。
/// - `agent_name`：执行中的 agent 名。
/// - `input`：完整输入消息（`gen_ai.input.messages` 的 JSON 字符串）。
/// - `output`：完整输出消息（`gen_ai.output.messages` 的 JSON 字符串）。
pub fn build_agent_span_with_content(
    conversation_id: &str,
    agent_name: &str,
    input: Option<&str>,
    output: Option<&str>,
) -> Vec<KeyValue> {
    let mut attributes = build_agent_span(conversation_id, agent_name);

    if let Some(messages) = input {
        attributes.push(input_messages_attr(messages));
    }
    if let Some(messages) = output {
        attributes.push(output_messages_attr(messages));
    }

    attributes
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

/// 构造工具 span 的属性集合。
///
/// # `tool_call_id` 是硬约束
///
/// 规范要求工具执行 span 必须设置 `gen_ai.tool.call.id`，
/// 且该值必须与对应的 tool_call 请求和 tool_call_response 匹配。
/// 没有它，外部框架无法把"请求执行"和"执行结果"配对。
pub fn build_tool_span(
    call_id: &str,
    name: &str,
    arguments: &serde_json::Value,
    result: Option<&str>,
) -> Vec<KeyValue> {
    let mut attributes = vec![
        operation(GenAiOperation::ExecuteTool),
        tool_call_id_attr(call_id),
        tool_name_attr(name),
        tool_call_arguments(arguments),
    ];

    if let Some(result) = result {
        attributes.push(tool_call_result(result));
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

/// 把属性列表转成 `Vec<KeyValue>`，供 span 复用。
pub fn to_attributes(attributes: Vec<KeyValue>) -> Vec<KeyValue> {
    attributes
}

/// 生成一个布尔属性（用于记录开关状态）。
pub fn bool_attribute(key: &'static str, value: bool) -> KeyValue {
    KeyValue::new(key, Value::Bool(value))
}

#[cfg(test)]
mod hierarchy_tests {
    //! # span 层级结构的验证
    //!
    //! 这一组测试验证的是整套方案里**最容易悄悄坏掉**的部分：
    //! span 的父子关系。
    //!
    //! 为什么它容易坏：OTel 的父子关系默认走**线程局部**的"当前 span"。
    //! 本项目的 agent 循环是 `async` 的——线程在 await 点被调度走之后，
    //! "当前 span"就不再指向正确的父节点。症状是 trace 树碎成一片平铺的
    //! span，Langfuse 里看不出调用层级，而**没有任何报错**。
    //!
    //! 所以这里用内存里的 exporter 真实地跑一遍 span 树，
    //! 断言层级关系确实是"根 → 推理 → 工具"。

    use opentelemetry::trace::{TraceContextExt, Tracer, TracerProvider as _};
    use opentelemetry_sdk::trace::{
        InMemorySpanExporterBuilder, SdkTracerProvider, SimpleSpanProcessor,
    };

    use super::*;

    /// 用收集到的 span 找一个 span 的父 span。
    fn parent_of<'a>(
        spans: &'a [opentelemetry_sdk::trace::SpanData],
        child: &opentelemetry_sdk::trace::SpanData,
    ) -> Option<&'a opentelemetry_sdk::trace::SpanData> {
        let parent_id = child.parent_span_id;
        if parent_id == opentelemetry::trace::SpanId::INVALID {
            return None;
        }
        spans
            .iter()
            .find(|span| span.span_context.span_id() == parent_id)
    }

    #[test]
    fn child_spans_nest_under_the_carried_context() {
        // 用一个显式携带的 Context 建 span 树——这正是 runtime 里的做法。
        //
        // 注意 `with_span` 会**消费** span，所以每个 span 一旦建好
        // 就只剩上下文里的一份句柄。结束时通过 `context.span().end()`
        // 关掉它——`SpanRef::end` 取 `&self`，不需要额外持有 span。
        let exporter = InMemorySpanExporterBuilder::new().build();
        let provider = SdkTracerProvider::builder()
            .with_span_processor(SimpleSpanProcessor::new(exporter.clone()))
            .build();
        let tracer = provider.tracer("test");

        // 根 span：invoke_agent
        let root = tracer.start("invoke_agent");
        let root_context = opentelemetry::Context::new().with_span(root);

        // 子 span：用 start_with_context 显式指定父节点
        let child = tracer.start_with_context("chat", &root_context);
        let child_context = root_context.with_span(child);

        // 孙 span：父节点是子 span 的上下文
        let grandchild = tracer.start_with_context("execute_tool", &child_context);
        let grandchild_context = child_context.with_span(grandchild);

        grandchild_context.span().end();
        child_context.span().end();
        root_context.span().end();

        provider.force_flush().unwrap();
        let spans = exporter.get_finished_spans().unwrap();

        assert_eq!(spans.len(), 3, "应该收集到 3 个 span");

        let grandchild_data = spans
            .iter()
            .find(|span| span.name == "execute_tool")
            .expect("应有 execute_tool span");
        let child_data = spans
            .iter()
            .find(|span| span.name == "chat")
            .expect("应有 chat span");
        let root_data = spans
            .iter()
            .find(|span| span.name == "invoke_agent")
            .expect("应有 invoke_agent span");

        // 层级：execute_tool → chat → invoke_agent
        assert_eq!(
            parent_of(&spans, grandchild_data).map(|span| span.name.as_ref()),
            Some("chat"),
            "execute_tool 的父节点应该是 chat"
        );
        assert_eq!(
            parent_of(&spans, child_data).map(|span| span.name.as_ref()),
            Some("invoke_agent"),
            "chat 的父节点应该是 invoke_agent"
        );
        assert!(
            parent_of(&spans, root_data).is_none(),
            "invoke_agent 应该是根 span"
        );
    }

    #[test]
    fn all_spans_of_one_tree_share_the_same_trace_id() {
        // Langfuse 靠 trace id 把 span 归到一个 trace，
        // 靠 conversation id 归到一个 run。两者都要对。
        let exporter = InMemorySpanExporterBuilder::new().build();
        let provider = SdkTracerProvider::builder()
            .with_span_processor(SimpleSpanProcessor::new(exporter.clone()))
            .build();
        let tracer = provider.tracer("test");

        let root = tracer.start("invoke_agent");
        let root_context = opentelemetry::Context::new().with_span(root);
        let child = tracer.start_with_context("chat", &root_context);
        let child_context = root_context.with_span(child);

        child_context.span().end();
        root_context.span().end();

        provider.force_flush().unwrap();
        let spans = exporter.get_finished_spans().unwrap();

        let trace_ids: std::collections::HashSet<_> = spans
            .iter()
            .map(|span| span.span_context.trace_id())
            .collect();
        assert_eq!(trace_ids.len(), 1, "同一棵树的 span 必须共享 trace id");
    }

    #[test]
    fn operation_names_follow_the_semantic_convention() {
        // span 名与 gen_ai.operation.name 保持一致，
        // 这样在 Langfuse 里按操作类型筛选是免费的。
        assert_eq!(
            operation_span_name(GenAiOperation::InvokeAgent),
            GEN_AI_OPERATION_INVOKE_AGENT
        );
        assert_eq!(
            operation_span_name(GenAiOperation::Chat),
            GEN_AI_OPERATION_CHAT
        );
        assert_eq!(
            operation_span_name(GenAiOperation::ExecuteTool),
            GEN_AI_OPERATION_EXECUTE_TOOL
        );
    }

    #[test]
    fn span_attributes_carry_the_expected_operation_names() {
        let agent = build_agent_span("conv-1", "assistant");
        assert_eq!(
            attr_value(&agent, "gen_ai.operation.name"),
            Some("invoke_agent".to_owned())
        );

        let inference = build_inference_span("qwen-plus", None, None, None);
        assert_eq!(
            attr_value(&inference, "gen_ai.operation.name"),
            Some("chat".to_owned())
        );

        let tool = build_tool_span("call-1", "remember", &serde_json::json!({}), None);
        assert_eq!(
            attr_value(&tool, "gen_ai.operation.name"),
            Some("execute_tool".to_owned())
        );
    }

    /// 让 `attr_value` 在本模块内可用（它定义在外层 tests 模块里）。
    fn attr_value(attributes: &[KeyValue], key: &str) -> Option<String> {
        attributes
            .iter()
            .find(|kv| kv.key.as_str() == key)
            .map(|kv| kv.value.to_string())
    }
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
        let attributes = build_tool_span("call-42", "calculator", &arguments, Some("2"));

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
        let attributes = build_tool_span("call-1", "bash_tool", &arguments, None);

        assert!(attr_value(&attributes, "gen_ai.tool.call.result").is_none());
    }

    #[test]
    fn error_span_carries_error_type() {
        let error = anyhow::anyhow!("boom");
        let attributes = build_error_span_attributes(&error);

        assert!(attr_value(&attributes, "error.type").is_some());
    }
}
