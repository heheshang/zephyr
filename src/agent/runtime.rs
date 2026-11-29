use serde::de::DeserializeOwned;

use crate::agent::{
    context::ExecutionContext,
    event::{AgentEvent, ContentItem, Message},
    model::{Agent, AgentResult, AgentStatus},
    runtime::step::StepResult,
    tool_confirmation::ToolConfirmation,
};
use opentelemetry::trace::{Span, TraceContextExt, Tracer};

pub mod act;
pub mod step;
pub mod think;

/// 一次执行中允许的最大转移次数，防止 agent 之间无限来回转移。
const MAX_TRANSFERS: usize = 8;

/// 从会话 id 派生一个本地 trace id。
///
/// # 什么时候用
///
/// 未启用 OTel 导出时，global tracer 是 no-op，它的 trace id 是全零的
/// 无效值。把它写进 JSONL 会让 `trace_id` 看起来像真的，却永远对不上
/// 任何上游 trace——**对账时反而更误导**。
///
/// 所以这时退回到一个由会话 id 派生的本地 id：
/// 它同样能唯一标识一次运行，只是不再声称"这是 OTel 的 trace id"。
///
/// 派生方式用 FNV-1a 而不是哈希库——它只需要稳定、不需要抗碰撞，
/// 而依赖越少越好。
fn local_trace_id(session_id: &str) -> String {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

    let mut hash = FNV_OFFSET;
    for byte in session_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }

    format!("local-{hash:016x}")
}

impl Agent {
    /// 在已有的上下文上运行循环。工作流内部会调用它。
    ///
    /// # 埋点：根 span
    ///
    /// 这是整棵 span 树的根。规范要求根 span：
    ///
    /// - `gen_ai.operation.name = invoke_agent`；
    /// - `gen_ai.conversation.id` —— 没有它，Langfuse 无法把分散的
    ///   span 聚合成一次 run。
    ///
    /// 转移给子 agent 时不会重复建根 span，而是在当前 span 之下
    /// 挂一个子 `invoke_agent` span，形成一棵真正的调用树。
    pub async fn run_in_context(
        &self,
        mut context: ExecutionContext,
    ) -> anyhow::Result<AgentResult<serde_json::Value>> {
        let tracer = opentelemetry::global::tracer(crate::constant::ZEPHYR_TRACER_NAME);

        // 根 span 的父节点取自上下文里已有的 OTel 上下文：
        // 顶层调用是空的（成为 trace 的根），被转移调用时则是上层的 span。
        let parent = context.otel_context.clone();
        let mut span = tracer.start_with_context(
            crate::eval::genai::operation_span_name(
                crate::eval::genai::GenAiOperation::InvokeAgent,
            ),
            &parent,
        );

        span.set_attributes(crate::eval::genai::build_agent_span(
            &context.session.session_id,
            &self.name,
        ));

        // 把新 span 放进上下文，后续子 span 以它为父。
        //
        // `BoxedSpan` 不是 `Clone`，所以这里先把 span 移进上下文，
        // 之后再用上下文里取引用来设置状态。
        let span_context = span.span_context().clone();
        context.otel_context = parent.with_span(span);
        if context.trace_id.is_empty() {
            // 未启用 OTel 导出时，global tracer 是 no-op，
            // 它的 trace id 是**全零的无效值**。
            //
            // 写进 JSONL 会让"trace_id"看起来像真的，但永远对不上任何
            // 上游 trace——对账时反而更误导。所以这里判一下有效性，
            // 无效就退回到会话 id 派生的本地 id。
            let trace_id = span_context.trace_id();
            if trace_id == opentelemetry::trace::TraceId::INVALID {
                context.set_trace_id(local_trace_id(&context.session.session_id));
            } else {
                context.set_trace_id(trace_id.to_string());
            }
        }

        let result = self.run_loop(&mut context).await;

        // 通过上下文里的 span 引用设置状态并结束。
        let span = context.otel_context.span();
        match &result {
            Ok(agent_result) => {
                if matches!(agent_result.status, AgentStatus::Complete) {
                    span.set_status(opentelemetry::trace::Status::Ok);
                }
            }
            Err(error) => {
                // 失败 span：status = ERROR + error.type。
                span.set_status(opentelemetry::trace::Status::Error {
                    description: format!("{error:#}").into(),
                });
                span.set_attributes(crate::eval::genai::build_error_span_attributes(error));
            }
        }

        // 回填根 span 的输入/输出内容。
        //
        // # 为什么必须在这里回填
        //
        // 根 span 建立时，本次运行还没有发生——用户输入已经在会话里，
        // 但最终输出要等整个循环跑完才知道。而 Langfuse 的 trace 列表
        // 和 trace 详情页展示的 input/output，取的正是**根 span** 的
        // `gen_ai.input.messages` / `gen_ai.output.messages`。
        //
        // 子 span（`chat` / `execute_tool`）带了内容也不能替代它：
        // 那些是"单次调用的输入"，而 trace 级别要的是
        // "这次运行的输入与产出"。缺了根 span 的内容，
        // trace 在 UI 里就是一条只有标题的空行。
        span.set_attributes(self.root_span_content_attributes(&context, &result));

        span.end();

        result
    }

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
    fn root_span_content_attributes(
        &self,
        context: &ExecutionContext,
        result: &anyhow::Result<AgentResult<serde_json::Value>>,
    ) -> Vec<opentelemetry::KeyValue> {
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
        let output_messages = match result {
            Ok(agent_result) => agent_result
                .output
                .as_ref()
                .map(|value| {
                    let text = match value {
                        serde_json::Value::String(text) => text.clone(),
                        other => serde_json::to_string(other).unwrap_or_default(),
                    };
                    vec![serde_json::json!({
                        "role": "assistant",
                        "parts": [{ "type": "text", "content": text }]
                    })]
                })
                .unwrap_or_default(),
            Err(_) => transcript
                .messages
                .iter()
                .rev()
                .find(|message| message.role == "assistant")
                .map(|message| {
                    vec![serde_json::to_value(message).unwrap_or(serde_json::Value::Null)]
                })
                .unwrap_or_default(),
        };

        let output_json = serde_json::to_string(&output_messages).unwrap_or_else(|_| "[]".to_owned());

        crate::eval::genai::build_agent_span_with_content(
            &context.session.session_id,
            &self.name,
            Some(&input_json),
            Some(&output_json),
        )
    }

    /// agent 主循环。
    ///
    /// 根 span 的建立放在 [`Agent::run_in_context`]，这里只管循环逻辑，
    /// 转移时也走这里——因此转移不会产生新的根 span。
    async fn run_loop(
        &self,
        context: &mut ExecutionContext,
    ) -> anyhow::Result<AgentResult<serde_json::Value>> {
        let client = async_openai::Client::new();
        loop {
            if context.current_step >= self.max_steps {
                anyhow::bail!(
                    "Agent exceeded the maximum of {} steps without a final answer",
                    self.max_steps
                );
            }

            match self.step(&client, context).await? {
                StepResult::Continue => {
                    context.increment_step();

                    // 审批优先于转移：如果同一步里既请求了危险工具又请求了
                    // transfer，当前 agent 必须先处理审批，否则 pending 会
                    // 留在错误的 agent 上。
                    if !context.session.pending_tool_calls.is_empty() {
                        self.session_manager.save(context.session.clone()).await?;
                        return Ok(AgentResult::new(
                            None,
                            context.clone(),
                            AgentStatus::PendingConfirmation,
                        ));
                    }

                    // 一步结束后检查转移请求。此时 transfer_to_agent 的
                    // tool_call/tool_result 已经写入 conversation，接手的
                    // agent 会在下一次 LLM 请求中看到完整的交接过程。
                    if let Some(target_name) = context.transfer_to.take() {
                        if context.transfer_count >= MAX_TRANSFERS {
                            anyhow::bail!(
                                "agent transfer exceeded the maximum of {MAX_TRANSFERS} handoffs"
                            );
                        }

                        let next_agent =
                            self.find_transfer_target(&target_name).ok_or_else(|| {
                                anyhow::anyhow!(
                                    "agent '{}' cannot transfer to '{}'; allowed targets: {:?}",
                                    self.name,
                                    target_name,
                                    self.transfer_targets()
                                        .iter()
                                        .map(|agent| agent.name.clone())
                                        .collect::<Vec<_>>()
                                )
                            })?;

                        // 每个 agent 有自己的步数预算；会话/事件则完全共享。
                        context.current_step = 0;
                        context.transfer_count += 1;
                        context
                            .transfer_history
                            .push(format!("{} -> {}", self.name, next_agent.name));

                        tracing::info!(
                            "Transferring control: {} -> {} (handoff #{})",
                            self.name,
                            next_agent.name,
                            context.transfer_count
                        );

                        // 交接前保存一次，避免接手的 agent 中途失败时丢失会话。
                        self.session_manager.save(context.session.clone()).await?;

                        // 转移是一个**子调用**：在当前 span 之下开一个新的
                        // `invoke_agent` span，让 trace 树如实反映调用关系。
                        let tracer =
                            opentelemetry::global::tracer(crate::constant::ZEPHYR_TRACER_NAME);
                        let parent = context.otel_context.clone();
                        let mut span = tracer.start_with_context(
                            crate::eval::genai::operation_span_name(
                                crate::eval::genai::GenAiOperation::InvokeAgent,
                            ),
                            &parent,
                        );
                        span.set_attributes(crate::eval::genai::build_agent_span(
                            &context.session.session_id,
                            &next_agent.name,
                        ));

                        let mut child_context = context.clone();
                        child_context.otel_context = parent.with_span(span);

                        // 递归调用会产生无限大小的 Future，必须装箱。
                        // 返回下一个 agent 的结果，意味着控制权已经彻底交给它，
                        // 原 agent 不再回复用户。
                        let result = Box::pin(next_agent.run_loop(&mut child_context)).await;

                        let span = child_context.otel_context.span();
                        match &result {
                            Ok(_) => span.set_status(opentelemetry::trace::Status::Ok),
                            Err(error) => {
                                span.set_status(opentelemetry::trace::Status::Error {
                                    description: format!("{error:#}").into(),
                                });
                                span.set_attributes(
                                    crate::eval::genai::build_error_span_attributes(error),
                                );
                            }
                        }
                        span.end();

                        return result;
                    }
                }
                StepResult::Final(final_result) => {
                    let value = if self.has_final_answer_tool() {
                        serde_json::from_str::<serde_json::Value>(&final_result)?
                    } else {
                        serde_json::Value::String(final_result)
                    };
                    self.session_manager.save(context.session.clone()).await?;
                    return Ok(AgentResult::new(
                        Some(value),
                        context.clone(),
                        AgentStatus::Complete,
                    ));
                }
            }
        }
    }

    /// 原来的 run 现在是薄包装：创建上下文 → 加入用户消息 → 调用 run_in_context。
    pub async fn run<T: DeserializeOwned>(
        &self,
        user_prompt: &str,
        session_id: &str,
        tool_confirmations: Option<Vec<ToolConfirmation>>,
    ) -> anyhow::Result<AgentResult<T>> {
        let session = self.session_manager.get_or_create(session_id, None).await?;
        let mut context = ExecutionContext::new(session);

        push_user_message(&mut context, user_prompt);

        if let Some(confirmations) = tool_confirmations {
            let value = serde_json::to_value(&confirmations)?;
            context
                .session
                .state
                .insert("tool_confirmations".to_string(), value);
        }

        println!("You> {user_prompt}");

        let result = self.run_in_context(context).await?;

        let output = match result.output {
            Some(value) => serde_json::from_value::<Option<T>>(value)?,
            None => None,
        };

        Ok(AgentResult::new(output, result.context, result.status))
    }
}

/// 把用户消息加入上下文。空字符串会被忽略。
pub fn push_user_message(context: &mut ExecutionContext, text: &str) {
    if !text.is_empty() {
        let user_event = AgentEvent::new(
            context.execution_id.clone(),
            "user",
            vec![ContentItem::Message(Message::new(
                "user".to_owned(),
                text.to_owned(),
            ))],
        );
        context.session.add_event(user_event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_trace_id_is_stable_for_the_same_session() {
        // 稳定性：同一个会话 id 每次派生出的 id 必须一样，
        // 否则 JSONL 里同一次运行的多行会看起来是不同的事。
        assert_eq!(local_trace_id("chat-abc"), local_trace_id("chat-abc"),);
    }

    #[test]
    fn local_trace_id_differs_between_sessions() {
        assert_ne!(local_trace_id("chat-abc"), local_trace_id("chat-xyz"));
    }

    #[test]
    fn local_trace_id_is_marked_as_local() {
        // 前缀是刻意的：读 JSONL 的人一眼能看出
        // "这不是 OTel 的 trace id"，不会拿去跟 Langfuse 对账。
        let id = local_trace_id("chat-abc");
        assert!(id.starts_with("local-"), "实际是 {id}");
        assert_eq!(id.len(), "local-".len() + 16);
    }
}
