use async_openai::config::OpenAIConfig;

use crate::{
    agent::model::Agent,
    constant::FINAL_ANSWER_TOOL_NAME,
    conversation::{AgentEvent, ContentItem, Message, ToolResultStatus},
    execution::ExecutionContext,
};

impl Agent {
    pub async fn step(
        &self,
        client: &async_openai::Client<OpenAIConfig>,
        context: &mut ExecutionContext,
    ) -> anyhow::Result<StepResult> {
        let llm_request = self.prepare_llm_request(context).await?;
        let response = self.think(client, llm_request, context).await?;
        let choice = response
            .choices
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("Model returned no choices"))?;
        let finish_reason = choice.finish_reason;
        let response_message = choice.message;

        if let Some(tool_calls) = response_message.tool_calls {
            self.act_all(&tool_calls, context).await?;
            if let Some(output) = self.final_answer_output(context) {
                return Ok(StepResult::Final(output));
            }
        } else if let Some(content) = response_message.content {
            tracing::debug!("assistant content: {content}");
            context.session.add_event(AgentEvent::new(
                context.execution_id.clone(),
                self.name().to_owned(),
                vec![ContentItem::Message(Message::new(
                    "assistant".to_owned(),
                    content.clone(),
                ))],
            ));
            if self.has_final_answer_tool() {
                return Ok(StepResult::Continue);
            }
            return Ok(StepResult::Final(content));
        } else {
            if let Some(refusal) = &response_message.refusal {
                tracing::warn!("Model refused: {refusal}");
            }
            anyhow::bail!(
                "Empty response from model: finish_reason={:?}, message={:?}",
                finish_reason,
                response_message
            );
        }
        Ok(StepResult::Continue)
    }

    /// 取本回合的 `final_answer` 结果。
    ///
    /// # 为什么只看本回合
    ///
    /// 会话事件是**跨回合累积**的。原先这里在整个 `session.events` 里
    /// 倒序找第一个成功的 `final_answer`，于是第 2 回合模型还没回答，
    /// 就先匹配到第 1 回合的旧结果——表现为「刚提问就吐出上一题的答案」。
    ///
    /// 回合边界由 `execution_id` 标记（见
    /// [`crate::execution::ExecutionContext::begin_turn`]），
    /// 因此这里只在本回合的事件里找。
    pub fn final_answer_output(&self, context: &ExecutionContext) -> Option<String> {
        if !self.has_final_answer_tool() {
            return None;
        }
        context
            .turn_events()
            .into_iter()
            .flat_map(|ev| ev.content.iter())
            .rev()
            .find_map(|item| match item {
                ContentItem::ToolResult(r)
                    if r.name == FINAL_ANSWER_TOOL_NAME
                        && matches!(r.status, ToolResultStatus::Success) =>
                {
                    Some(r.content.clone())
                }
                _ => None,
            })
    }
}

pub enum StepResult {
    Continue,
    Final(String),
}
