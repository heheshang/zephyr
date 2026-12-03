//! 重规划控制流的集成测试。
//!
//! # 背景
//!
//! `ReflectionTool` 的 `need_replan` 参数以前被解析出来，
//! 但**没有任何代码消费它**——模型说"需要重新规划"，
//! 系统只把它当成一串文本。那时的 reflection 是**装饰性工具**。
//!
//! 这一组测试锁定新的行为：它有**控制流后果**。

use std::sync::Arc;

use zephyr::{
    agent::{
        context::ExecutionContext,
        event::{AgentEvent, ContentItem, Message, ToolCall, ToolResult, ToolResultStatus},
        model::Agent,
    },
    constant::REFLECTION_TOOL_NAME,
    session::model::Session,
    tool::{ReflectionTool, ToolBox},
};

// ---------------------------------------------------------------------------
// 单元层：ExecutionContext 的重规划计数
// ---------------------------------------------------------------------------

#[test]
fn a_replan_request_is_accepted_the_first_time() -> anyhow::Result<()> {
    let mut context = ExecutionContext::new(Session::new("s1".to_owned(), None));

    assert!(context.request_replan());
    assert!(context.replan_requested);
    assert_eq!(context.replan_count, 1);
    Ok(())
}

#[test]
fn replans_are_capped_to_prevent_an_endless_loop() -> anyhow::Result<()> {
    // "反思 → 重规划 → 又反思 → 再重规划"会无限循环。
    // 达到上限后请求被忽略，改为继续走完当前路径。
    let mut context = ExecutionContext::new(Session::new("s1".to_owned(), None));

    let mut accepted = 0;
    for _ in 0..10 {
        if context.request_replan() {
            accepted += 1;
        }
        context.replan_requested = false;
    }

    assert_eq!(
        accepted,
        zephyr::agent::context::MAX_REPLANS,
        "重规划次数必须被上限约束"
    );
    Ok(())
}

#[test]
fn a_refused_replan_clears_the_flag() -> anyhow::Result<()> {
    // 请求被拒绝时标志必须清掉——否则会带着过期的请求进入下一步。
    let mut context = ExecutionContext::new(Session::new("s1".to_owned(), None));
    for _ in 0..zephyr::agent::context::MAX_REPLANS {
        context.request_replan();
        context.replan_requested = false;
    }

    assert!(!context.request_replan());
    assert!(!context.replan_requested);
    Ok(())
}

// ---------------------------------------------------------------------------
// 集成层：反思工具真的会触发重规划
// ---------------------------------------------------------------------------

/// 造一个带反思工具的 agent。
fn agent_with_reflection() -> Arc<Agent> {
    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(ReflectionTool));

    Arc::new(
        Agent::new(
            "test-model".to_owned(),
            vec!["你是测试助手。".to_owned()],
            Arc::new(toolbox),
        )
        .with_name("tester".to_owned()),
    )
}

/// 造一条 `reflection` 工具调用。
fn reflection_call(need_replan: bool) -> async_openai::types::chat::ChatCompletionMessageToolCalls {
    use async_openai::types::chat::{
        ChatCompletionMessageToolCall, ChatCompletionMessageToolCalls, FunctionCall,
    };

    ChatCompletionMessageToolCalls::Function(ChatCompletionMessageToolCall {
        id: "call-1".to_owned(),
        function: FunctionCall {
            name: REFLECTION_TOOL_NAME.to_owned(),
            arguments: format!("{{\"analysis\":\"这条路走不通\",\"need_replan\":{need_replan}}}"),
        },
    })
}

#[tokio::test]
async fn a_reflection_with_need_replan_requests_a_replan() -> anyhow::Result<()> {
    let agent = agent_with_reflection();
    let mut context = ExecutionContext::new(Session::new("s1".to_owned(), None));

    agent
        .act_all(&[reflection_call(true)], &mut context)
        .await?;

    assert!(
        context.replan_requested,
        "need_replan=true 必须真的请求重规划"
    );
    assert_eq!(context.replan_count, 1);
    Ok(())
}

#[tokio::test]
async fn a_reflection_without_need_replan_requests_nothing() -> anyhow::Result<()> {
    let agent = agent_with_reflection();
    let mut context = ExecutionContext::new(Session::new("s1".to_owned(), None));

    agent
        .act_all(&[reflection_call(false)], &mut context)
        .await?;

    assert!(!context.replan_requested);
    assert_eq!(context.replan_count, 0);
    Ok(())
}

#[tokio::test]
async fn a_malformed_reflection_does_not_trigger_a_replan() -> anyhow::Result<()> {
    // 一个坏参数不该触发控制流突变——
    // 那会让一次格式错误变成一次行为改写。
    use async_openai::types::chat::{
        ChatCompletionMessageToolCall, ChatCompletionMessageToolCalls, FunctionCall,
    };

    let agent = agent_with_reflection();
    let mut context = ExecutionContext::new(Session::new("s1".to_owned(), None));

    let broken = ChatCompletionMessageToolCalls::Function(ChatCompletionMessageToolCall {
        id: "call-1".to_owned(),
        function: FunctionCall {
            name: REFLECTION_TOOL_NAME.to_owned(),
            arguments: "{not valid json".to_owned(),
        },
    });

    agent.act_all(&[broken], &mut context).await?;

    assert!(!context.replan_requested);
    assert_eq!(context.replan_count, 0);
    Ok(())
}

#[tokio::test]
async fn a_reflection_is_still_recorded_in_the_event_stream() -> anyhow::Result<()> {
    // 重规划不能丢掉轨迹——事件流、span、JSONL 三者的说法不能分叉。
    let agent = agent_with_reflection();
    let mut context = ExecutionContext::new(Session::new("s1".to_owned(), None));

    agent
        .act_all(&[reflection_call(true)], &mut context)
        .await?;

    let has_call = context.session.events.iter().any(|event| {
        event.content.iter().any(
            |item| matches!(item, ContentItem::ToolCall(call) if call.name == REFLECTION_TOOL_NAME),
        )
    });
    let has_result = context.session.events.iter().any(|event| {
        event
            .content
            .iter()
            .any(|item| matches!(item, ContentItem::ToolResult(result) if result.name == REFLECTION_TOOL_NAME))
    });

    assert!(has_call, "工具调用必须进事件流");
    assert!(has_result, "工具结果必须进事件流");
    Ok(())
}

// ---------------------------------------------------------------------------
// 重规划的语义：清掉旧轨迹，保留任务定义
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_replan_drops_the_assistant_and_tool_history_but_keeps_the_task() -> anyhow::Result<()> {
    // 这是"重规划"与"修订"的分界线：
    //
    // - 修订 = 在旧轨迹上打补丁（保留 assistant/tool 消息）；
    // - 重规划 = 丢掉旧轨迹，从"当前掌握的事实"重新出发。
    //
    // 但**用户的原始请求必须留下**——它是任务的定义。
    let agent = agent_with_reflection();
    let mut context = ExecutionContext::new(Session::new("s1".to_owned(), None));

    // 先放入用户请求。
    context.session.add_event(AgentEvent::new(
        context.execution_id.clone(),
        "user".to_owned(),
        vec![ContentItem::Message(Message::new(
            "user".to_owned(),
            "计算 127 * 89".to_owned(),
        ))],
    ));

    // 再放入走错的那几步。
    context.session.add_event(AgentEvent::new(
        context.execution_id.clone(),
        "tester".to_owned(),
        vec![ContentItem::ToolCall(ToolCall::new(
            "call-0".to_owned(),
            "calculator".to_owned(),
            serde_json::json!({"expression": "127 + 89"}),
        ))],
    ));
    context.session.add_event(AgentEvent::new(
        context.execution_id.clone(),
        "tester".to_owned(),
        vec![ContentItem::ToolResult(ToolResult::new(
            "call-0".to_owned(),
            "calculator".to_owned(),
            ToolResultStatus::Success,
            "216".to_owned(),
        ))],
    ));

    let before = context.session.events.len();

    // 触发重规划。
    agent
        .act_all(&[reflection_call(true)], &mut context)
        .await?;
    assert!(context.replan_requested);

    // 模拟运行时的重规划动作。
    context.replan_requested = false;
    let dropped = context.replan();

    assert!(dropped > 0, "应该丢掉一些消息");

    // 用户请求还在。
    let has_user = context.session.events.iter().any(|event| {
        event
            .content
            .iter()
            .any(|item| matches!(item, ContentItem::Message(message) if message.role == "user"))
    });
    assert!(has_user, "用户的原始请求必须保留");

    // 工具痕迹没了。
    let has_tool = context.session.events.iter().any(|event| {
        event
            .content
            .iter()
            .any(|item| matches!(item, ContentItem::ToolCall(_)))
    });
    assert!(!has_tool, "工具调用痕迹必须被丢掉");

    assert!(context.session.events.len() < before);
    Ok(())
}
