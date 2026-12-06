//! Transcript（完整轨迹）模型。
//!
//! # Transcript 是什么
//!
//! Anthropic 的评估框架把 Transcript 定义为"一次 trial 的完整记录，
//! 包括输出、工具调用、推理和中间结果"。这是**唯一的失败归因证据**：
//! 评分看终态（Outcome），调试读轨迹（Transcript）。
//!
//! 因此这里的翻译规则是**保真**优先：宁可多留信息，也不丢。
//!
//! # 与语义约定的格式对齐
//!
//! `gen_ai.input.messages` / `gen_ai.output.messages` 使用 GenAI 规范里的
//! `parts` 数组格式：
//!
//! ```json
//! [
//!   { "role": "user", "parts": [ { "type": "text", "content": "..." } ] },
//!   { "role": "assistant", "parts": [ { "type": "tool_call", "id": "call_1",
//!                                       "name": "calculator",
//!                                       "arguments": { "expr": "1+1" } } ] },
//!   { "role": "tool", "parts": [ { "type": "tool_call_response", "id": "call_1",
//!                                  "result": "2" } ] }
//! ]
//! ```
//!
//! 三种 part 类型分别对应规范里的 `text` / `tool_call` / `tool_call_response`。
//! `tool_call` 的 `id` 与 `tool_call_response` 的 `id` 相同——这正是
//! `gen_ai.tool.call.id` 的匹配基础。

use serde::{Deserialize, Serialize};

use crate::conversation::{ContentItem, Message, ToolCall, ToolResult, ToolResultStatus};

/// Transcript 中的一条消息。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TranscriptMessage {
    /// 角色：`user` / `assistant` / `system` / `tool`。
    pub role: String,
    /// 内容片段。
    pub parts: Vec<TranscriptPart>,
}

/// Transcript 中的一个内容片段。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TranscriptPart {
    /// 纯文本。
    Text {
        /// 文本内容。
        content: String,
    },
    /// 模型发起的工具调用。
    ToolCall {
        /// 调用 id。与响应的 `id` 配对。
        id: String,
        /// 工具名。
        name: String,
        /// 入参。
        arguments: serde_json::Value,
    },
    /// 工具执行结果。
    ToolCallResponse {
        /// 对应的调用 id。
        id: String,
        /// 返回内容。
        result: String,
        /// 是否成功。
        #[serde(default)]
        success: bool,
    },
}

/// 完整轨迹。
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Transcript {
    /// 消息序列，按发生顺序。
    pub messages: Vec<TranscriptMessage>,
}

impl Transcript {
    /// 把内部消息转成 transcript 消息。
    fn from_message(message: &Message) -> TranscriptMessage {
        TranscriptMessage {
            role: message.role.clone(),
            parts: vec![TranscriptPart::Text {
                content: message.content.clone(),
            }],
        }
    }

    /// 把工具调用转成 transcript 消息。
    ///
    /// 工具调用挂在 assistant 角色下：它本来就是模型的决定。
    fn from_tool_call(call: &ToolCall) -> TranscriptMessage {
        TranscriptMessage {
            role: "assistant".to_owned(),
            parts: vec![TranscriptPart::ToolCall {
                id: call.tool_call_id.clone(),
                name: call.name.clone(),
                arguments: call.arguments.clone(),
            }],
        }
    }

    /// 把工具结果转成 transcript 消息。
    fn from_tool_result(result: &ToolResult) -> TranscriptMessage {
        TranscriptMessage {
            role: "tool".to_owned(),
            parts: vec![TranscriptPart::ToolCallResponse {
                id: result.tool_call_id.clone(),
                result: result.content.clone(),
                success: matches!(result.status, ToolResultStatus::Success),
            }],
        }
    }

    /// 序列化成规范格式的 JSON 字符串。
    ///
    /// 失败时退回空数组字符串——采集层不应该因为序列化失败而
    /// 让整个 agent 运行崩溃。
    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.messages).unwrap_or_else(|_| "[]".to_owned())
    }

    /// 用户输入（第一条 user 消息的内容）。
    pub fn first_user_input(&self) -> Option<String> {
        self.messages
            .iter()
            .find(|message| message.role == "user")
            .and_then(|message| {
                message.parts.iter().find_map(|part| match part {
                    TranscriptPart::Text { content } => Some(content.clone()),
                    _ => None,
                })
            })
    }

    /// 最后一条 assistant 的纯文本输出。
    pub fn final_output(&self) -> Option<String> {
        self.messages
            .iter()
            .rev()
            .filter(|message| message.role == "assistant")
            .find_map(|message| {
                message.parts.iter().find_map(|part| match part {
                    TranscriptPart::Text { content } => Some(content.clone()),
                    _ => None,
                })
            })
    }

    /// 按发生顺序列出所有工具调用（名字 + 参数）。
    pub fn tool_calls(&self) -> Vec<(String, serde_json::Value)> {
        let mut calls = Vec::new();
        for message in &self.messages {
            for part in &message.parts {
                if let TranscriptPart::ToolCall {
                    name, arguments, ..
                } = part
                {
                    calls.push((name.clone(), arguments.clone()));
                }
            }
        }
        calls
    }
}

/// Transcript 构造器。
///
/// # 为什么是构造器而不是直接构造
///
/// Transcript 的来源是**会话事件**（`AgentEvent`），而事件是
/// agent 运行过程中逐步追加的。构造器负责把事件流压平成消息序列，
/// 并处理"同一条 assistant 消息里既有文本又有工具调用"的情况。
pub struct TranscriptBuilder {
    messages: Vec<TranscriptMessage>,
}

impl Default for TranscriptBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl TranscriptBuilder {
    /// 新建一个空的构造器。
    pub fn new() -> Self {
        Self {
            messages: Vec::new(),
        }
    }

    /// 从一批会话事件构造 Transcript。
    pub fn from_events(events: &[crate::conversation::AgentEvent]) -> Transcript {
        let mut builder = TranscriptBuilder::new();
        for event in events {
            for item in &event.content {
                match item {
                    ContentItem::Message(message) => builder.push_message(message),
                    ContentItem::ToolCall(call) => builder.push_tool_call(call),
                    ContentItem::ToolResult(result) => builder.push_tool_result(result),
                }
            }
        }
        builder.build()
    }

    /// 从**借用的**事件列表构造 Transcript。
    ///
    /// 与 [`Self::from_events`] 的区别只在于入参是 `&AgentEvent`。
    /// 需要按回合过滤时，调用方拿到的往往是 `Vec<&AgentEvent>`
    /// （见 [`crate::execution::ExecutionContext::turn_events`]），
    /// 拷贝一份事件只为构造轨迹是浪费。
    pub fn from_event_refs(events: &[&crate::conversation::AgentEvent]) -> Transcript {
        let mut builder = TranscriptBuilder::new();
        for event in events {
            for item in &event.content {
                match item {
                    ContentItem::Message(message) => builder.push_message(message),
                    ContentItem::ToolCall(call) => builder.push_tool_call(call),
                    ContentItem::ToolResult(result) => builder.push_tool_result(result),
                }
            }
        }
        builder.build()
    }

    /// 追加一条普通消息。
    pub fn push_message(&mut self, message: &Message) {
        self.messages.push(Transcript::from_message(message));
    }

    /// 追加一次工具调用。
    pub fn push_tool_call(&mut self, call: &ToolCall) {
        self.messages.push(Transcript::from_tool_call(call));
    }

    /// 追加一条工具结果。
    pub fn push_tool_result(&mut self, result: &ToolResult) {
        self.messages.push(Transcript::from_tool_result(result));
    }

    /// 产出自持的 Transcript。
    pub fn build(self) -> Transcript {
        Transcript {
            messages: self.messages,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::AgentEvent;

    fn sample_events() -> Vec<AgentEvent> {
        vec![
            AgentEvent::new(
                "exec-1",
                "user",
                vec![ContentItem::Message(Message::new(
                    "user".to_owned(),
                    "1+1 等于几".to_owned(),
                ))],
            ),
            AgentEvent::new(
                "exec-1",
                "assistant",
                vec![ContentItem::ToolCall(ToolCall::new(
                    "call-1".to_owned(),
                    "calculator".to_owned(),
                    serde_json::json!({"expr": "1+1"}),
                ))],
            ),
            AgentEvent::new(
                "exec-1",
                "assistant",
                vec![ContentItem::ToolResult(ToolResult::new(
                    "call-1".to_owned(),
                    "calculator".to_owned(),
                    ToolResultStatus::Success,
                    "2".to_owned(),
                ))],
            ),
            AgentEvent::new(
                "exec-1",
                "assistant",
                vec![ContentItem::Message(Message::new(
                    "assistant".to_owned(),
                    "答案是 2".to_owned(),
                ))],
            ),
        ]
    }

    #[test]
    fn transcript_preserves_event_order() {
        let transcript = TranscriptBuilder::from_events(&sample_events());

        assert_eq!(transcript.messages.len(), 4);
        assert_eq!(transcript.messages[0].role, "user");
        assert_eq!(transcript.messages[1].role, "assistant");
        assert_eq!(transcript.messages[2].role, "tool");
        assert_eq!(transcript.messages[3].role, "assistant");
    }

    #[test]
    fn tool_call_and_response_share_the_same_id() {
        let transcript = TranscriptBuilder::from_events(&sample_events());

        let call_id = match &transcript.messages[1].parts[0] {
            TranscriptPart::ToolCall { id, .. } => id.clone(),
            _ => panic!("expected a tool call"),
        };
        let response_id = match &transcript.messages[2].parts[0] {
            TranscriptPart::ToolCallResponse { id, .. } => id.clone(),
            _ => panic!("expected a tool call response"),
        };

        assert_eq!(call_id, "call-1");
        assert_eq!(call_id, response_id);
    }

    #[test]
    fn json_uses_the_genai_parts_shape() {
        let transcript = TranscriptBuilder::from_events(&sample_events());
        let parsed: serde_json::Value = serde_json::from_str(&transcript.to_json()).unwrap();

        assert_eq!(parsed[0]["role"], "user");
        assert_eq!(parsed[0]["parts"][0]["type"], "text");
        assert_eq!(parsed[1]["parts"][0]["type"], "tool_call");
        assert_eq!(parsed[1]["parts"][0]["name"], "calculator");
        assert_eq!(parsed[2]["parts"][0]["type"], "tool_call_response");
        assert_eq!(parsed[2]["parts"][0]["id"], "call-1");
    }

    #[test]
    fn extracts_user_input_final_output_and_tool_calls() {
        let transcript = TranscriptBuilder::from_events(&sample_events());

        assert_eq!(transcript.first_user_input(), Some("1+1 等于几".to_owned()));
        assert_eq!(transcript.final_output(), Some("答案是 2".to_owned()));
        assert_eq!(transcript.tool_calls().len(), 1);
        assert_eq!(transcript.tool_calls()[0].0, "calculator");
    }

    #[test]
    fn failed_tool_result_is_marked_unsuccessful() {
        let events = vec![AgentEvent::new(
            "exec-1",
            "assistant",
            vec![ContentItem::ToolResult(ToolResult::new(
                "call-9".to_owned(),
                "calculator".to_owned(),
                ToolResultStatus::Error,
                "boom".to_owned(),
            ))],
        )];

        let transcript = TranscriptBuilder::from_events(&events);
        match &transcript.messages[0].parts[0] {
            TranscriptPart::ToolCallResponse {
                success, result, ..
            } => {
                assert!(!success);
                assert_eq!(result, "boom");
            }
            _ => panic!("expected a tool call response"),
        }
    }
}
