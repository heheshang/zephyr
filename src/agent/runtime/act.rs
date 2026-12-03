use async_openai::types::chat::{ChatCompletionMessageToolCall, ChatCompletionMessageToolCalls};

use crate::{
    agent::{
        context::ExecutionContext,
        event::{AgentEvent, ContentItem, ToolCall, ToolResult, ToolResultStatus},
        model::Agent,
        tool_confirmation::PendingToolCall,
    },
    constant::{REFLECTION_TOOL_NAME, TRANSFER_TOOL_NAME},
    tool::{TransferTool, reflection::ReflectionArgs},
};

impl Agent {
    pub async fn act_all(
        &self,
        tool_calls: &[ChatCompletionMessageToolCalls],
        context: &mut ExecutionContext,
    ) -> anyhow::Result<()> {
        for tool_call in tool_calls {
            match tool_call {
                ChatCompletionMessageToolCalls::Function(tool_call) => {
                    // 转移工具不属于普通 toolbox，需要先拦截：
                    // 它不执行外部操作，只把目标写入 context.transfer_to。
                    if tool_call.function.name == TRANSFER_TOOL_NAME {
                        self.act_transfer(tool_call, context).await?;
                        continue;
                    }

                    // 反思工具同样需要拦截——但**不是**因为它不属于 toolbox，
                    // 而是因为它的 `need_replan` 参数带**控制流含义**：
                    // 工具本身只返回一句文本，副作用必须由运行时写入 context。
                    //
                    // 这与 `transfer_to_agent` 是同一个模式：
                    // `Tool::execute` 收到的是只读上下文，
                    // 「修改执行状态」这件事集中到运行时里做。
                    if tool_call.function.name == REFLECTION_TOOL_NAME {
                        self.act_reflection(tool_call, context).await?;
                        continue;
                    }

                    if let Some(tool) = self.toolbox().get(&tool_call.function.name)
                        && tool.requires_confirmation()
                    {
                        let arguments = serde_json::from_str(&tool_call.function.arguments)
                            .unwrap_or(serde_json::Value::Null);
                        context.session.add_event(AgentEvent::new(
                            context.execution_id.clone(),
                            self.name().to_owned(),
                            vec![ContentItem::ToolCall(ToolCall::new(
                                tool_call.id.clone(),
                                tool_call.function.name.clone(),
                                arguments.clone(),
                            ))],
                        ));
                        context.session.add_pending_tool_call(PendingToolCall::new(
                            tool_call.clone(),
                            tool.get_confirmation_message(&arguments),
                        ));
                        continue;
                    }
                    self.act(tool_call, context).await?;
                }
                ChatCompletionMessageToolCalls::Custom(custom_tool_call) => {
                    tracing::info!("Custom tool call not implemented");
                    context.session.add_event(AgentEvent::new(
                        context.execution_id.clone(),
                        self.name().to_owned(),
                        vec![ContentItem::ToolResult(ToolResult::new(
                            custom_tool_call.id.clone(),
                            custom_tool_call.custom_tool.name.clone(),
                            ToolResultStatus::Error,
                            "Custom tool call not implemented".to_owned(),
                        ))],
                    ));
                }
            }
        }

        Ok(())
    }

    /// 处理 `transfer_to_agent` 调用。
    ///
    /// 只记录一次转移请求并写入上下文；真正的 `run_in_context` 交接发生在本步
    /// 结束之后。这样同一条 assistant 消息里的其它工具调用仍然能正常执行，
    /// 不会产生“有 tool_call 却没有 tool_result”的非法消息序列。
    async fn act_transfer(
        &self,
        tool_call: &ChatCompletionMessageToolCall,
        context: &mut ExecutionContext,
    ) -> anyhow::Result<()> {
        let tool_call_id = tool_call.id.clone();
        let args_json = tool_call.function.arguments.clone();
        let arguments = serde_json::from_str(&args_json).unwrap_or(serde_json::Value::Null);

        context.session.add_event(AgentEvent::new(
            context.execution_id.clone(),
            self.name().to_owned(),
            vec![ContentItem::ToolCall(ToolCall::new(
                tool_call_id.clone(),
                TRANSFER_TOOL_NAME.to_owned(),
                arguments,
            ))],
        ));

        tracing::info!(
            "Transfer request ({tool_call_id}) from {}: {args_json}",
            self.name()
        );

        // 每次调用都根据当前 agent 树生成工具，确保 parent/sibling 关系
        // 在树组装完成后是最新的。
        let transfer_tool = TransferTool::new(self.transfer_targets());
        let (content, status) = match transfer_tool.resolve(&args_json) {
            Ok(target) => {
                // 与书中一致：一次执行中只接受第一个转移请求，避免同一步里
                // 多个工具调用互相覆盖目标。
                if let Some(existing) = &context.transfer_to {
                    (
                        format!("Transfer already requested to {existing}; ignoring this request."),
                        ToolResultStatus::Success,
                    )
                } else {
                    tracing::info!("Transfer accepted: {} -> {}", self.name(), target.name());
                    context.transfer_to = Some(target.name().to_owned());
                    (
                        format!("Transferring to {}...", target.name()),
                        ToolResultStatus::Success,
                    )
                }
            }
            Err(err) => (format!("Transfer failed: {err}"), ToolResultStatus::Error),
        };

        context.session.add_event(AgentEvent::new(
            context.execution_id.clone(),
            self.name().to_owned(),
            vec![ContentItem::ToolResult(ToolResult::new(
                tool_call_id,
                TRANSFER_TOOL_NAME.to_owned(),
                status,
                content,
            ))],
        ));

        Ok(())
    }

    /// 处理 `reflection` 调用。
    ///
    /// # 为什么单独处理
    ///
    /// `ReflectionTool` 本身**只返回一句文本**——它没有副作用，
    /// 所以以前 `need_replan` 只是一个被解析出来、从不被消费的字段。
    ///
    /// 现在它带**控制流含义**：模型说"需要重新规划"，
    /// 运行时就真的会安排一次重规划。
    ///
    /// # 与 `act_transfer` 的对照
    ///
    /// 两者是同一个模式——工具负责"表达意图"，运行时负责"落实意图"：
    ///
    /// ```text
    ///   工具（只读 context）──▶ 解析参数 ──▶ 运行时写 context
    /// ```
    ///
    /// # 解析失败怎么办
    ///
    /// 参数解析失败时**照常记录这次调用**（工具调用/结果都进事件流），
    /// 但不请求重规划。理由：一个坏参数不该触发控制流突变——
    /// 那会让一次格式错误变成一次行为改写。
    async fn act_reflection(
        &self,
        tool_call: &ChatCompletionMessageToolCall,
        context: &mut ExecutionContext,
    ) -> anyhow::Result<()> {
        let tool_call_id = tool_call.id.clone();
        let args_json = tool_call.function.arguments.clone();
        let arguments = serde_json::from_str(&args_json).unwrap_or(serde_json::Value::Null);

        context.session.add_event(AgentEvent::new(
            context.execution_id.clone(),
            self.name().to_owned(),
            vec![ContentItem::ToolCall(ToolCall::new(
                tool_call_id.clone(),
                REFLECTION_TOOL_NAME.to_owned(),
                arguments.clone(),
            ))],
        ));

        // 解析 `need_replan`——用工具自己的解析规则，保证只有一份。
        let need_replan = ReflectionArgs::needs_replan(&args_json);
        let analysis = ReflectionArgs::analysis_or_placeholder(&args_json);

        let accepted = if need_replan {
            context.request_replan()
        } else {
            false
        };

        let content = if need_replan && accepted {
            tracing::info!(
                "Replan requested by {} (replan #{})",
                self.name(),
                context.replan_count
            );
            format!(
                "Reflection recorded (REPLAN NEEDED): {analysis}. The plan will be reconsidered."
            )
        } else if need_replan {
            format!(
                "Reflection recorded (REPLAN NEEDED): {analysis}. Replan limit reached; \
                 continuing with the current plan."
            )
        } else {
            format!("Reflection recorded: {analysis}")
        };

        context.session.add_event(AgentEvent::new(
            context.execution_id.clone(),
            self.name().to_owned(),
            vec![ContentItem::ToolResult(ToolResult::new(
                tool_call_id,
                REFLECTION_TOOL_NAME.to_owned(),
                ToolResultStatus::Success,
                content,
            ))],
        ));

        Ok(())
    }

    /// 执行一次工具调用。
    ///
    /// 结果通过**会话事件**回写（`ContentItem::ToolResult`），而不是返回值：
    /// 下一步构建 LLM 请求时，消息是从会话事件重建的
    /// （见 [`crate::llm::llm_request::LlmRequest::build_message`]）。
    /// 走事件流这一条路，事件、span、JSONL 轨迹三者的说法才不会分叉。
    async fn act(
        &self,
        tool_call: &ChatCompletionMessageToolCall,
        context: &mut ExecutionContext,
    ) -> anyhow::Result<()> {
        let tool_call_id = tool_call.id.clone();
        let tool_name = tool_call.function.name.clone();
        let args_json = tool_call.function.arguments.clone();

        // 工具执行 span 的入参。解析失败时退化成 `null`，不阻断执行。
        let arguments = serde_json::from_str(&args_json).unwrap_or(serde_json::Value::Null);

        context.session.add_event(AgentEvent::new(
            context.execution_id.clone(),
            self.name().to_owned(),
            vec![ContentItem::ToolCall(ToolCall::new(
                tool_call_id.clone(),
                tool_name.clone(),
                arguments.clone(),
            ))],
        ));

        tracing::info!("Tool call request ({tool_call_id}): {tool_name} with args: {args_json}");

        // 工具执行作用域。
        //
        // 规范要求：`gen_ai.tool.call.id` 必须与对应的 tool_call 请求和
        // tool_call_response 匹配——没有它，外部框架无法把"请求执行"
        // 和"执行结果"配对。
        //
        // 父节点取自 `context.observer`：本函数在 async 上下文里，
        // 线程可能在 await 点被调度走，线程局部的"当前 span"不可靠。
        //
        // 作用域对象在 Drop 时自动结束 span，因此下面两条分支
        // （before-callback 短路 / 正常执行）都不必显式收尾。
        let mut scope =
            self.observer()
                .start_tool(&context.observer, &tool_call_id, &tool_name, &arguments);

        // 工具执行：与"审批后执行"共用同一份逻辑，
        // 保证两条路径给模型看到的错误措辞一致。
        let (status, content) = self.execute_tool(&tool_name, &args_json, context).await;

        tracing::info!("Tool call result ({tool_call_id}): {content}");
        let mut after_callback_result = None;
        for callback in self.after_tool_callbacks() {
            after_callback_result = callback.call(context, tool_call, &content).await;
            if after_callback_result.is_some() {
                break;
            }
        }

        let result = after_callback_result.unwrap_or(content);

        // 工具失败时 span 标记为 ERROR，让外部框架能识别异常路径。
        let failed = matches!(status, ToolResultStatus::Error);

        context.session.add_event(AgentEvent::new(
            context.execution_id.clone(),
            self.name().to_owned(),
            vec![ContentItem::ToolResult(ToolResult::new(
                tool_call_id.clone(),
                tool_name.clone(),
                status,
                result.clone(),
            ))],
        ));

        scope.finish(&result, failed);

        Ok(())
    }
}
