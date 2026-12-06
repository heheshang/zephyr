//! 根 span 的输入/输出消息属性。

use opentelemetry::KeyValue;

use crate::eval::genai;

/// 构造根 span 的输入/输出消息属性。
///
/// # 内容来源
///
/// 直接从**会话事件流**重建，而不是从子 span 里"拼"：
/// 事件流是唯一的事实来源，且它已经包含了工具调用与结果，
/// 用它重建出来的 Transcript 与 JSONL 轨迹完全一致——
/// 这样 OTLP 与 JSONL 两个投影不会出现"说法不一"。
///
/// # 为什么失败时也要回填
///
/// 失败 trace 是 Badcase 回流的入口。如果失败时不记录已发生的
/// 对话，Badcase 里就只剩一个错误消息，**没有任何可供归因的证据**。
pub fn root_span_content_attributes(
    context: &crate::execution::ExecutionContext,
    output: Option<&serde_json::Value>,
    failed: bool,
) -> Vec<KeyValue> {
    let transcript =
        crate::eval::transcript::TranscriptBuilder::from_events(&context.session.events);

    let input_json = serde_json::to_string(
        &transcript
            .messages
            .iter()
            .filter(|message| message.role == "user")
            .collect::<Vec<_>>(),
    )
    .unwrap_or_else(|_| "[]".to_owned());

    // 输出优先取最终答案；失败时退回到最后一条 assistant 消息，
    // 保证"跑了一半"的轨迹也能看出 agent 当时在做什么。
    let output_messages = match output {
        Some(value) => {
            let text = match value {
                serde_json::Value::String(text) => text.clone(),
                other => serde_json::to_string(other).unwrap_or_default(),
            };
            vec![serde_json::json!({
                "role": "assistant",
                "parts": [{ "type": "text", "content": text }]
            })]
        }
        None => {
            if failed {
                transcript
                    .messages
                    .iter()
                    .rev()
                    .find(|message| message.role == "assistant")
                    .map(|message| {
                        vec![serde_json::to_value(message).unwrap_or(serde_json::Value::Null)]
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            }
        }
    };

    let output_json = serde_json::to_string(&output_messages).unwrap_or_else(|_| "[]".to_owned());

    genai::build_agent_content(Some(&input_json), Some(&output_json))
}
