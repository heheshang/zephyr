use async_openai::types::chat::{
    ChatCompletionMessageToolCall, ChatCompletionMessageToolCalls,
    ChatCompletionRequestAssistantMessageArgs, ChatCompletionRequestMessage,
    ChatCompletionRequestSystemMessageArgs, ChatCompletionRequestToolMessageArgs,
    ChatCompletionRequestUserMessageArgs, ChatCompletionTools, FunctionCall,
};

use crate::conversation::ContentItem;

pub struct LlmRequest {
    pub instructions: Vec<String>,
    pub contents: Vec<ContentItem>,
    /// 本步要发给 LLM 的工具定义。
    ///
    /// 这里保存的是已经构造好的 `ChatCompletionTools`，而不是 `Tool` 对象：
    /// 请求只需要 schema，把工具对象本身放进请求会让生命周期和所有权变复杂。
    pub tools: Vec<ChatCompletionTools>,
    pub tool_choice: ToolChoice,
}

impl LlmRequest {
    pub fn new(instructions: Vec<String>, contents: Vec<ContentItem>) -> Self {
        Self {
            instructions,
            contents,
            tools: Vec::new(),
            tool_choice: ToolChoice::default(),
        }
    }

    pub fn with_tools(mut self, tools: Vec<ChatCompletionTools>) -> Self {
        self.tools = tools;
        self
    }

    pub fn with_tool_choice(mut self, tool_choice: ToolChoice) -> Self {
        self.tool_choice = tool_choice;
        self
    }

    pub fn append_instruction(&mut self, instruction: String) {
        self.instructions.push(instruction);
    }

    pub fn build_message(&self) -> anyhow::Result<Vec<ChatCompletionRequestMessage>> {
        let mut messages: Vec<ChatCompletionRequestMessage> = Vec::new();

        for instruction in self.instructions.iter() {
            messages.push(
                ChatCompletionRequestSystemMessageArgs::default()
                    .content(instruction.to_owned())
                    .build()?
                    .into(),
            );
        }

        for item in self.contents.iter() {
            match item {
                ContentItem::Message(message) => {
                    if message.role == "user" {
                        messages.push(
                            ChatCompletionRequestUserMessageArgs::default()
                                .content(message.content.to_owned())
                                .build()?
                                .into(),
                        );
                    } else {
                        messages.push(
                            ChatCompletionRequestAssistantMessageArgs::default()
                                .content(message.content.to_owned())
                                .build()?
                                .into(),
                        );
                    }
                }
                ContentItem::ToolCall(tool_call) => {
                    let tool_call =
                        ChatCompletionMessageToolCalls::Function(ChatCompletionMessageToolCall {
                            id: tool_call.tool_call_id.clone(),
                            function: FunctionCall {
                                name: tool_call.name.clone(),
                                arguments: tool_call.arguments.to_string(),
                            },
                        });
                    if let Some(ChatCompletionRequestMessage::Assistant(last)) = messages.last_mut()
                    {
                        last.tool_calls.get_or_insert_with(Vec::new).push(tool_call);
                    } else {
                        messages.push(
                            ChatCompletionRequestAssistantMessageArgs::default()
                                .tool_calls(vec![tool_call])
                                .build()?
                                .into(),
                        );
                    }
                }
                ContentItem::ToolResult(tool_result) => {
                    messages.push(
                        ChatCompletionRequestToolMessageArgs::default()
                            .tool_call_id(tool_result.tool_call_id.clone())
                            .content(tool_result.content.to_owned())
                            .build()?
                            .into(),
                    );
                }
            }
        }

        Ok(messages)
    }
}

#[derive(Debug, Default)]
pub enum ToolChoice {
    #[default]
    Auto,
    Required,
}

#[cfg(test)]
mod tests {
    use super::*;

    use async_openai::types::chat::{
        ChatCompletionRequestAssistantMessageContent, ChatCompletionRequestSystemMessageContent,
        ChatCompletionRequestToolMessageContent, ChatCompletionRequestUserMessageContent,
    };

    use crate::conversation::{ContentItem, Message, ToolCall, ToolResult, ToolResultStatus};

    /// 造一条文本消息。
    fn message(role: &str, content: &str) -> ContentItem {
        ContentItem::Message(Message::new(role.to_owned(), content.to_owned()))
    }

    /// 造一次工具调用。
    fn tool_call(id: &str, name: &str, arguments: serde_json::Value) -> ContentItem {
        ContentItem::ToolCall(ToolCall::new(id.to_owned(), name.to_owned(), arguments))
    }

    /// 造一条工具结果。
    fn tool_result(id: &str, content: &str) -> ContentItem {
        ContentItem::ToolResult(ToolResult::new(
            id.to_owned(),
            "calculator".to_owned(),
            ToolResultStatus::Success,
            content.to_owned(),
        ))
    }

    /// 从消息列表里取出文本内容。
    ///
    /// 消息内容在 OpenAI 类型里是 `enum { Text(String), Array(Vec<Part>) }`，
    /// 这里只关心我们构造出来的纯文本分支。
    fn text_of(content: &ChatCompletionRequestUserMessageContent) -> String {
        match content {
            ChatCompletionRequestUserMessageContent::Text(text) => text.clone(),
            other => panic!("期望纯文本内容，实际是 {other:?}"),
        }
    }

    #[test]
    fn a_new_request_has_no_tools_and_automatic_tool_choice() {
        // 默认状态必须是「不带工具 + 自动选择」，
        // 否则第一次请求就可能带上不该带的 schema。
        let request = LlmRequest::new(vec!["系统提示".to_owned()], Vec::new());

        assert!(request.tools.is_empty());
        assert!(matches!(request.tool_choice, ToolChoice::Auto));
        assert_eq!(request.instructions, vec!["系统提示".to_owned()]);
        assert!(request.contents.is_empty());
    }

    #[test]
    fn instructions_become_system_messages_in_order() {
        // 指令顺序有意义：后追加的策略/记忆注入必须排在基础指令之后，
        // 否则模型会把它当成更高优先级的元指令。
        let request = LlmRequest::new(
            vec!["第一条".to_owned(), "第二条".to_owned()],
            vec![message("user", "问题")],
        );

        let messages = request.build_message().expect("构造消息应成功");

        assert_eq!(messages.len(), 3);
        assert!(matches!(
            &messages[0],
            ChatCompletionRequestMessage::System(system)
                if system.content == ChatCompletionRequestSystemMessageContent::Text("第一条".to_owned())
        ));
        assert!(matches!(
            &messages[1],
            ChatCompletionRequestMessage::System(system)
                if system.content == ChatCompletionRequestSystemMessageContent::Text("第二条".to_owned())
        ));
    }

    #[test]
    fn a_user_message_becomes_a_user_request() {
        let request = LlmRequest::new(Vec::new(), vec![message("user", "你好")]);

        let messages = request.build_message().expect("构造消息应成功");

        assert_eq!(messages.len(), 1);
        match &messages[0] {
            ChatCompletionRequestMessage::User(user) => {
                assert_eq!(text_of(&user.content), "你好");
            }
            other => panic!("user 消息应映射为 User 变体，实际是 {other:?}"),
        }
    }

    #[test]
    fn a_non_user_role_becomes_an_assistant_request() {
        // role 是自由字符串，这里只有 "user" 走 user 分支，
        // 其余一律当 assistant——包括 "assistant" 与可能的 "system"。
        let request = LlmRequest::new(Vec::new(), vec![message("assistant", "我先算一下")]);

        let messages = request.build_message().expect("构造消息应成功");

        assert_eq!(messages.len(), 1);
        match &messages[0] {
            ChatCompletionRequestMessage::Assistant(assistant) => {
                assert_eq!(
                    assistant.content,
                    Some(ChatCompletionRequestAssistantMessageContent::Text(
                        "我先算一下".to_owned()
                    ))
                );
                assert!(
                    assistant.tool_calls.is_none(),
                    "纯文本消息不该带 tool_calls"
                );
            }
            other => panic!("assistant 消息应映射为 Assistant 变体，实际是 {other:?}"),
        }
    }

    #[test]
    fn a_tool_call_attaches_to_the_preceding_assistant_message() {
        // 关键行为：工具调用必须挂在**上一条** assistant 消息上。
        // 若另起一条 assistant 消息，模型会看到两条连续的 assistant 消息，
        // 部分网关会直接报错，部分模型会丢掉前一条上下文。
        let request = LlmRequest::new(
            Vec::new(),
            vec![
                message("assistant", "我来调用工具"),
                tool_call("call-1", "calculator", serde_json::json!({"expr": "1+1"})),
            ],
        );

        let messages = request.build_message().expect("构造消息应成功");

        assert_eq!(messages.len(), 1, "工具调用不该新增消息");
        match &messages[0] {
            ChatCompletionRequestMessage::Assistant(assistant) => {
                let calls = assistant
                    .tool_calls
                    .as_ref()
                    .expect("assistant 消息应带上 tool_calls");
                assert_eq!(calls.len(), 1);
                match &calls[0] {
                    ChatCompletionMessageToolCalls::Function(call) => {
                        assert_eq!(call.id, "call-1");
                        assert_eq!(call.function.name, "calculator");
                        // 参数以 JSON 字符串形式发给网关。
                        assert_eq!(call.function.arguments, "{\"expr\":\"1+1\"}");
                    }
                    other => panic!("期望函数调用，实际是 {other:?}"),
                }
            }
            other => panic!("期望 Assistant 变体，实际是 {other:?}"),
        }
    }

    #[test]
    fn several_tool_calls_accumulate_on_the_same_assistant_message() {
        // 并行工具调用：一条 assistant 消息挂多个 tool_calls，
        // 而不是每个调用一条消息。
        let request = LlmRequest::new(
            Vec::new(),
            vec![
                message("assistant", "并行调用"),
                tool_call("call-1", "a", serde_json::json!({})),
                tool_call("call-2", "b", serde_json::json!({})),
            ],
        );

        let messages = request.build_message().expect("构造消息应成功");

        assert_eq!(messages.len(), 1);
        match &messages[0] {
            ChatCompletionRequestMessage::Assistant(assistant) => {
                assert_eq!(assistant.tool_calls.as_ref().map(Vec::len), Some(2));
            }
            other => panic!("期望 Assistant 变体，实际是 {other:?}"),
        }
    }

    #[test]
    fn a_tool_call_without_a_preceding_assistant_message_creates_one() {
        // 没有上一条 assistant 消息可挂时，必须新建一条 assistant 消息。
        // 否则工具调用会丢失，模型收不到"我要调什么函数"的信息。
        let request = LlmRequest::new(
            Vec::new(),
            vec![tool_call(
                "call-1",
                "calculator",
                serde_json::json!({"expr": "2+2"}),
            )],
        );

        let messages = request.build_message().expect("构造消息应成功");

        assert_eq!(messages.len(), 1);
        match &messages[0] {
            ChatCompletionRequestMessage::Assistant(assistant) => {
                assert_eq!(assistant.tool_calls.as_ref().map(Vec::len), Some(1));
                // 新建的 assistant 消息没有文本内容。
                assert!(assistant.content.is_none());
            }
            other => panic!("期望 Assistant 变体，实际是 {other:?}"),
        }
    }

    #[test]
    fn a_tool_call_does_not_attach_to_a_user_message() {
        // 回归风险点：挂载逻辑只认 assistant。
        // 若把它改成"挂到任何一条消息上"，工具调用就会被塞进 user 消息里，
        // 网关会因 `tool_calls` 出现在非 assistant 消息上而报 400。
        let request = LlmRequest::new(
            Vec::new(),
            vec![
                message("user", "你好"),
                tool_call("call-1", "calculator", serde_json::json!({})),
            ],
        );

        let messages = request.build_message().expect("构造消息应成功");

        assert_eq!(messages.len(), 2);
        assert!(matches!(
            &messages[0],
            ChatCompletionRequestMessage::User(_)
        ));
        match &messages[1] {
            ChatCompletionRequestMessage::Assistant(assistant) => {
                assert_eq!(assistant.tool_calls.as_ref().map(Vec::len), Some(1));
            }
            other => panic!("期望新建一条 Assistant 变体，实际是 {other:?}"),
        }
    }

    #[test]
    fn a_tool_result_becomes_a_tool_request_carrying_its_id() {
        // 工具消息必须带上 `tool_call_id`，
        // 否则模型无法把结果对应回之前那次调用（并行调用时尤其致命）。
        let request = LlmRequest::new(Vec::new(), vec![tool_result("call-1", "3")]);

        let messages = request.build_message().expect("构造消息应成功");

        assert_eq!(messages.len(), 1);
        match &messages[0] {
            ChatCompletionRequestMessage::Tool(tool) => {
                assert_eq!(tool.tool_call_id, "call-1");
                assert_eq!(
                    tool.content,
                    ChatCompletionRequestToolMessageContent::Text("3".to_owned())
                );
            }
            other => panic!("tool 结果应映射为 Tool 变体，实际是 {other:?}"),
        }
    }

    #[test]
    fn a_full_turn_keeps_the_original_order() {
        // 端到端顺序：指令 → user → assistant(含 tool_calls) → tool 结果。
        // 顺序错了模型就串不起来「问 → 调工具 → 回结果」的链路。
        let request = LlmRequest::new(
            vec!["你是助手".to_owned()],
            vec![
                message("user", "1+1 等于几"),
                message("assistant", "我算一下"),
                tool_call("call-1", "calculator", serde_json::json!({"expr": "1+1"})),
                tool_result("call-1", "2"),
                message("assistant", "答案是 2"),
            ],
        );

        let messages = request.build_message().expect("构造消息应成功");

        assert_eq!(messages.len(), 5);
        assert!(matches!(
            &messages[0],
            ChatCompletionRequestMessage::System(_)
        ));
        assert!(matches!(
            &messages[1],
            ChatCompletionRequestMessage::User(_)
        ));
        assert!(matches!(
            &messages[2],
            ChatCompletionRequestMessage::Assistant(_)
        ));
        assert!(matches!(
            &messages[3],
            ChatCompletionRequestMessage::Tool(_)
        ));
        assert!(matches!(
            &messages[4],
            ChatCompletionRequestMessage::Assistant(_)
        ));
    }

    #[test]
    fn append_instruction_keeps_the_previous_ones() {
        let mut request = LlmRequest::new(vec!["基础".to_owned()], Vec::new());
        request.append_instruction("策略".to_owned());
        request.append_instruction("记忆".to_owned());

        assert_eq!(
            request.instructions,
            vec!["基础".to_owned(), "策略".to_owned(), "记忆".to_owned()]
        );
    }

    #[test]
    fn with_tools_replaces_the_tool_list() {
        // `with_tools` 是覆盖语义而不是追加——重复调用时以最后一次为准。
        let request = LlmRequest::new(Vec::new(), Vec::new()).with_tools(Vec::new());

        assert!(request.tools.is_empty());
    }

    #[test]
    fn with_tool_choice_sets_the_mode() {
        let request =
            LlmRequest::new(Vec::new(), Vec::new()).with_tool_choice(ToolChoice::Required);

        assert!(matches!(request.tool_choice, ToolChoice::Required));
    }

    #[test]
    fn an_empty_request_builds_no_messages() {
        // 空请求不该产生一条空消息——那会让网关收到无意义的 role。
        let request = LlmRequest::new(Vec::new(), Vec::new());

        assert!(request.build_message().expect("构造消息应成功").is_empty());
    }
}
