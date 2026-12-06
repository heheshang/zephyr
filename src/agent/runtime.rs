use serde::de::DeserializeOwned;

use crate::{
    agent::{
        model::{Agent, AgentResult, AgentStatus},
        runtime::step::StepResult,
    },
    conversation::{AgentEvent, ContentItem, Message},
    execution::ExecutionContext,
    observation::AgentOutcome,
    session::tool_confirmation::{self, ToolConfirmation},
};

pub mod act;
pub mod step;
pub mod think;

/// 一次执行中允许的最大转移次数，防止 agent 之间无限来回转移。
const MAX_TRANSFERS: usize = 8;

impl Agent {
    /// 在已有的上下文上运行循环。工作流内部会调用它。
    ///
    /// # 埋点：根作用域
    ///
    /// 这是整棵 span 树的根。规范要求根 span：
    ///
    /// - `gen_ai.operation.name = invoke_agent`；
    /// - `gen_ai.conversation.id` —— 没有它，Langfuse 无法把分散的
    ///   span 聚合成一次 run。
    ///
    /// 转移给子 agent 时不会重复建根 span，而是在当前 span 之下
    /// 挂一个子 `invoke_agent` span，形成一棵真正的调用树。
    ///
    /// # 编排层只负责"发生了什么"
    ///
    /// 这里不碰任何遥测 API：作用域由 [`crate::observation::AgentObserver`]
    /// 的实现创建，编排层只负责把结果交给它。
    pub async fn run_in_context(
        &self,
        mut context: ExecutionContext,
    ) -> anyhow::Result<AgentResult<serde_json::Value>> {
        // 已经被取消的运行不再建立 span，也不发起任何模型调用。
        if context.is_cancelled() {
            anyhow::bail!(crate::execution::CANCELLED_MESSAGE);
        }

        // 建立 agent 作用域：实现方会把新 span 的父上下文写回
        // `context.observer`，后续 chat / tool 就挂在它下面。
        let mut scope = self.observer().start_agent(
            &mut context.observer,
            &context.session.session_id,
            self.name(),
        );

        // trace id 由作用域对象携带：OTel 启用时是真实 trace id，
        // 未启用时是本地派生 id。编排层不需要知道区别。
        if context.trace_id.is_empty() {
            context.set_trace_id(scope.trace_id().to_owned());
        }

        let result = self.run_loop(&mut context).await;

        // 内容回填 + 状态设置 + end，全在 scope 里。
        let status = match &result {
            Ok(agent_result) => agent_result.status,
            Err(_) => AgentStatus::Error,
        };
        scope.finish(&AgentOutcome {
            context: &context,
            output: result.as_ref().ok().and_then(|r| r.output.as_ref()),
            error: result.as_ref().err(),
            status,
        });

        result
    }

    /// agent 主循环。
    ///
    /// 根作用域的建立放在 [`Agent::run_in_context`]，这里只管循环逻辑，
    /// 转移时也走这里——因此转移不会产生新的根 span。
    async fn run_loop(
        &self,
        context: &mut ExecutionContext,
    ) -> anyhow::Result<AgentResult<serde_json::Value>> {
        // 流式输出按 agent 分段：转移后终端能显示新的发言者。
        if let Some(sink) = &context.token_sink {
            sink.on_agent_start(self.name());
        }
        // 轨迹里记录"最后实际执行的是哪个模型"；模型路由后各 agent 可能不同。
        context.model = self.model().to_owned();

        let client = async_openai::Client::new();
        loop {
            if context.is_cancelled() {
                anyhow::bail!(crate::execution::CANCELLED_MESSAGE);
            }

            if context.current_step >= self.max_steps() {
                anyhow::bail!(
                    "Agent exceeded the maximum of {} steps without a final answer",
                    self.max_steps()
                );
            }

            // 取消要在**步与步之间**也能生效：`select!` 让等待中的
            // `step`（可能正卡在 LLM 或 embedding 请求上）被直接丢弃。
            let cancellation = context.cancellation.clone();
            let step = match cancellation {
                Some(cancellation) => tokio::select! {
                    biased;
                    _ = cancellation.cancelled() => {
                        anyhow::bail!(crate::execution::CANCELLED_MESSAGE)
                    }
                    result = self.step(&client, context) => result?,
                },
                None => self.step(&client, context).await?,
            };

            match step {
                StepResult::Continue => {
                    context.increment_step();

                    // ---- 重规划优先于转移 ----
                    //
                    // 反思说的是"这条路走不通"，转移说的是"换个人走"。
                    // 前者是**思路**问题，后者是**分工**问题——
                    // 思路不对的时候换个专家来走，多半还是不对。
                    //
                    // 所以先处理重规划：它会让当前 agent 清空思路重来。
                    if context.replan_requested {
                        context.replan_requested = false;
                        let dropped = context.replan();
                        tracing::info!(
                            "Replanning in {} (dropped {dropped} messages)",
                            self.name()
                        );
                        continue;
                    }

                    // 审批优先于转移：如果同一步里既请求了危险工具又请求了
                    // transfer，当前 agent 必须先处理审批，否则 pending 会
                    // 留在错误的 agent 上。
                    if !context.session.pending_tool_calls.is_empty() {
                        self.session_manager().save(context.session.clone()).await?;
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
                                    self.name(),
                                    target_name,
                                    self.transfer_targets()
                                        .iter()
                                        .map(|agent| agent.name().to_owned())
                                        .collect::<Vec<_>>()
                                )
                            })?;

                        // 每个 agent 有自己的步数预算；会话/事件则完全共享。
                        // 步数复位与路径记录都收在 `record_transfer` 里，
                        // 避免调用点各写一份（漏掉复位会让新 agent 直接超步）。
                        let handoff = context.record_transfer(self.name(), next_agent.name());

                        tracing::info!(
                            "Transferring control: {} -> {} (handoff #{handoff})",
                            self.name(),
                            next_agent.name()
                        );

                        // 交接前保存一次，避免接手的 agent 中途失败时丢失会话。
                        self.session_manager().save(context.session.clone()).await?;

                        // 转移是一个**子调用**：在当前作用域之下开一个新的
                        // `invoke_agent` 作用域，让 trace 树如实反映调用关系。
                        let mut scope = self.observer().start_agent(
                            &mut context.observer,
                            &context.session.session_id,
                            next_agent.name(),
                        );

                        // 克隆发生在 start_agent **之后**——这样克隆出的
                        // `child_context` 携带的观测上下文才是"子 span 已建立"的状态。
                        let mut child_context = context.clone();

                        // 递归调用会产生无限大小的 Future，必须装箱。
                        // 返回下一个 agent 的结果，意味着控制权已经彻底交给它，
                        // 原 agent 不再回复用户。
                        let result = Box::pin(next_agent.run_loop(&mut child_context)).await;

                        let status = match &result {
                            Ok(_) => AgentStatus::Complete,
                            Err(_) => AgentStatus::Error,
                        };
                        scope.finish(&AgentOutcome {
                            context: &child_context,
                            output: result.as_ref().ok().and_then(|r| r.output.as_ref()),
                            error: result.as_ref().err(),
                            status,
                        });

                        return result;
                    }
                }
                StepResult::Final(final_result) => {
                    let value = if self.has_final_answer_tool() {
                        serde_json::from_str::<serde_json::Value>(&final_result)?
                    } else {
                        serde_json::Value::String(final_result)
                    };
                    self.session_manager().save(context.session.clone()).await?;
                    return Ok(AgentResult::new(
                        Some(value),
                        context.clone(),
                        AgentStatus::Complete,
                    ));
                }
            }
        }
    }

    /// 跑一次完整对话：创建上下文 → 加入用户消息 → 调用 `run_in_context`。
    ///
    /// # 为什么库层不打印
    ///
    /// 终端输出属于**应用层**职责。`src/agent/` 是库，
    /// 在这里 `println!` 会让库无法在非终端环境（服务化、测试、嵌入）
    /// 里安静地使用。需要终端回显的调用方自行打印。
    pub async fn run<T: DeserializeOwned>(
        &self,
        user_prompt: &str,
        session_id: &str,
        tool_confirmations: Option<Vec<ToolConfirmation>>,
    ) -> anyhow::Result<AgentResult<T>> {
        let session = self
            .session_manager()
            .get_or_create(session_id, None)
            .await?;
        let mut context = ExecutionContext::new(session);

        // 回合边界：换新的 `execution_id`。
        //
        // `get_or_create` 拿到的可能是**已有**会话（同一 `session_id` 的
        // 上一轮），事件流是累积的。没有回合边界的话，本轮的 `final_answer`
        // 会命中上一轮的旧结果。
        context.begin_turn();

        push_user_message(&mut context, user_prompt);

        if let Some(confirmations) = tool_confirmations {
            tool_confirmation::set_tool_confirmations(&mut context.session, &confirmations)?;
        }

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
