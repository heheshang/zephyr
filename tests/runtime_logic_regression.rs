//! 运行时逻辑缺陷的回归测试。
//!
//! 这些测试锁住四条**曾经出错、且出错时静默**的规则：
//!
//! 1. `final_answer` 不得跨回合泄漏（模型还没回答就吐出上一题的答案）；
//! 2. 一条 JSONL 轨迹 = **一个回合**，不得混入别的回合的历史；
//! 3. 重规划丢弃的步骤不该继续占 `max_steps` 预算；
//! 4. 回合边界必须可识别——`begin_turn()` 要换新的 `execution_id`。

use std::sync::Arc;

use zephyr::{
    agent::{
        context::ExecutionContext,
        event::{AgentEvent, ContentItem, Message, ToolCall, ToolResult, ToolResultStatus},
        model::Agent,
    },
    constant::FINAL_ANSWER_TOOL_NAME,
    eval::transcript::TranscriptBuilder,
    session::model::Session,
    tool::{Tool, ToolBox},
};

// ---------------------------------------------------------------------------
// 测试替身
// ---------------------------------------------------------------------------

/// 只会返回固定文本的工具。
struct StaticTool {
    name: &'static str,
    output: &'static str,
}

#[async_trait::async_trait]
impl Tool for StaticTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        "static"
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({"type": "object", "properties": {}})
    }

    async fn execute(
        &self,
        _args_json: &str,
        _context: &ExecutionContext,
    ) -> anyhow::Result<String> {
        Ok(self.output.to_owned())
    }
}

/// 造一个带 `final_answer` 工具的 agent。
fn agent_with_final_answer() -> Agent {
    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(StaticTool {
        name: FINAL_ANSWER_TOOL_NAME,
        output: "{}",
    }));
    Agent::new("test-model".to_owned(), Vec::new(), Arc::new(toolbox))
}

/// 造一条成功的 `final_answer` 工具结果事件。
fn final_answer_event(execution_id: &str, tool_call_id: &str, content: &str) -> AgentEvent {
    AgentEvent::new(
        execution_id.to_owned(),
        "assistant".to_owned(),
        vec![ContentItem::ToolResult(ToolResult::new(
            tool_call_id.to_owned(),
            FINAL_ANSWER_TOOL_NAME.to_owned(),
            ToolResultStatus::Success,
            content.to_owned(),
        ))],
    )
}

/// 造一条用户消息事件。
fn user_event(execution_id: &str, text: &str) -> AgentEvent {
    AgentEvent::new(
        execution_id.to_owned(),
        "user".to_owned(),
        vec![ContentItem::Message(Message::new(
            "user".to_owned(),
            text.to_owned(),
        ))],
    )
}

/// 造一条工具调用事件。
fn tool_call_event(execution_id: &str, tool_call_id: &str, name: &str) -> AgentEvent {
    AgentEvent::new(
        execution_id.to_owned(),
        "assistant".to_owned(),
        vec![ContentItem::ToolCall(ToolCall::new(
            tool_call_id.to_owned(),
            name.to_owned(),
            serde_json::json!({}),
        ))],
    )
}

// ---------------------------------------------------------------------------
// 缺陷 1：跨回合的 `final_answer` 泄漏
// ---------------------------------------------------------------------------

/// 上一回合遗留的 `final_answer` 结果不得被当成本回合的最终答案。
///
/// 回归场景：会话是跨回合累积的（`Session::events` 一直追加），
/// 而 `final_answer_output` 原本在整个事件流里**倒序**找第一个成功结果。
/// 于是第 2 回合里模型还没来得及回答，就先匹配到第 1 回合的旧结果——
/// 表现为「刚提问就立刻吐出上一题的答案」。
#[test]
fn stale_final_answer_from_previous_turn_is_not_reused() {
    let agent = agent_with_final_answer();
    let mut context = ExecutionContext::new(Session::new("s1".to_owned(), None));

    // --- 第 1 回合：模型调用 final_answer，返回 {"answer": 1} ---
    let turn_1 = context.execution_id.clone();
    context
        .session
        .add_event(final_answer_event(&turn_1, "call-1", r#"{"answer":1}"#));

    // 第 2 回合开始：会话事件仍在（跨回合累积），但回合边界已切换。
    context.begin_turn();

    // 本回合模型没有产出新的 final_answer —— 不应该拿到上一回合的结果。
    assert!(
        agent.final_answer_output(&context).is_none(),
        "上一回合的 final_answer 泄漏到了本回合"
    );
}

/// 本回合产出的 `final_answer` 必须能被取到。
#[test]
fn current_turn_final_answer_is_found() {
    let agent = agent_with_final_answer();
    let mut context = ExecutionContext::new(Session::new("s1".to_owned(), None));
    context.begin_turn();

    let turn = context.execution_id.clone();
    context
        .session
        .add_event(final_answer_event(&turn, "call-1", r#"{"answer":1}"#));

    assert_eq!(
        agent.final_answer_output(&context).as_deref(),
        Some(r#"{"answer":1}"#)
    );
}

/// 本回合失败（Error 状态）的 `final_answer` 不算成功结果。
#[test]
fn failed_final_answer_is_not_returned() {
    let agent = agent_with_final_answer();
    let mut context = ExecutionContext::new(Session::new("s1".to_owned(), None));
    context.begin_turn();

    let turn = context.execution_id.clone();
    context.session.add_event(AgentEvent::new(
        turn,
        "assistant".to_owned(),
        vec![ContentItem::ToolResult(ToolResult::new(
            "call-1".to_owned(),
            FINAL_ANSWER_TOOL_NAME.to_owned(),
            ToolResultStatus::Error,
            "boom".to_owned(),
        ))],
    ));

    assert!(agent.final_answer_output(&context).is_none());
}

// ---------------------------------------------------------------------------
// 缺陷 2：轨迹跨回合污染
// ---------------------------------------------------------------------------

/// 一条轨迹只包含**本回合**的事件。
///
/// 回归场景：JSONL 轨迹是 DeepEval 的输入。若取整个会话，第 2 轮的轨迹会：
///
/// - `input` = 第 1 轮的问题；
/// - `tools_called` = 两轮的工具调用之和；
/// - `transcript` = 整个会话。
///
/// 这会直接让门禁判定错误——第 2 轮会声称自己调用了第 1 轮的工具。
#[test]
fn a_trace_contains_only_the_current_turn() {
    let mut context = ExecutionContext::new(Session::new("s1".to_owned(), None));

    // --- 第 1 回合 ---
    context.begin_turn();
    let turn_1 = context.execution_id.clone();
    context
        .session
        .add_event(user_event(&turn_1, "第一轮的问题"));
    context
        .session
        .add_event(tool_call_event(&turn_1, "call-1", "calculator"));

    // --- 第 2 回合 ---
    context.begin_turn();
    let turn_2 = context.execution_id.clone();
    context
        .session
        .add_event(user_event(&turn_2, "第二轮的问题"));
    context
        .session
        .add_event(tool_call_event(&turn_2, "call-2", "web_search"));

    let transcript = TranscriptBuilder::from_event_refs(&context.turn_events());

    assert_eq!(
        transcript.first_user_input().as_deref(),
        Some("第二轮的问题"),
        "input 必须是本回合的问题"
    );
    assert_eq!(
        transcript.tool_calls().len(),
        1,
        "tools_called 不得包含别的回合"
    );
    assert_eq!(transcript.tool_calls()[0].0, "web_search");
}

/// 回合边界必须可识别：`begin_turn()` 换新的 `execution_id`。
///
/// 这是上一条规则的地基——事件按 `execution_id` 归属回合，
/// 不换 id 就分不出本回合的事件。
#[test]
fn begin_turn_starts_a_new_execution_id() {
    let mut context = ExecutionContext::new(Session::new("s1".to_owned(), None));
    let first = context.execution_id.clone();

    context.begin_turn();
    let second = context.execution_id.clone();

    assert_ne!(first, second, "每回合必须有自己的 execution_id");
}

// ---------------------------------------------------------------------------
// 缺陷 3：重规划不吃掉步数预算
// ---------------------------------------------------------------------------

/// 重规划丢弃的步骤不该继续占 `max_steps` 预算。
///
/// 回归场景：被丢弃的那些步骤是**白走的**——产出已经被丢掉，模型不会再参考。
/// 不复位的话，一个 `max_steps = 6` 的 agent 反思两次就只剩 4 步可用，
/// 而实际只干了 2 步有效工作，最后却以「超出最大步数」失败。
///
/// 这与 `record_transfer` 的处理一致：换执行者、换思路，都从零开始计步。
#[test]
fn a_replan_resets_the_step_budget() {
    let mut context = ExecutionContext::new(Session::new("s1".to_owned(), None));
    context.begin_turn();

    // 走错的两步。
    context.increment_step();
    context.increment_step();
    assert_eq!(context.current_step, 2);

    // 重规划：丢弃这些步骤的产出。
    let turn = context.execution_id.clone();
    context.session.add_event(user_event(&turn, "任务"));
    context
        .session
        .add_event(tool_call_event(&turn, "call-1", "calculator"));

    context.replan();

    assert_eq!(context.current_step, 0, "被丢弃的步骤不该继续占预算");
    assert_eq!(
        context.total_steps, 2,
        "total_steps 记的是实际走过的步数，不能被篡改"
    );
}

/// 转移同样复位步数——两条路径的语义必须一致。
#[test]
fn a_transfer_resets_the_step_budget_too() {
    let mut context = ExecutionContext::new(Session::new("s1".to_owned(), None));
    context.begin_turn();

    context.increment_step();
    context.increment_step();
    context.record_transfer("assistant", "math");

    assert_eq!(context.current_step, 0);
}
