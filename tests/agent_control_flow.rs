//! Agent 控制流工具的端到端测试：`final_answer` 与进化工具白名单。
//!
//! # 为什么需要这个文件
//!
//! 这两条规则都有真实后果，但此前只在各自模块里有零散单测：
//!
//! 1. **`final_answer` 改变终止方式**：有它时 `tool_choice` 必须是
//!    `Required`，且它的结果不能被包成不可信工具输出，否则结构化输出
//!    解析会失败；
//! 2. **进化白名单是安全边界**：被禁用的工具即使模型幻觉出名字，
//!    运行时的兜底也必须拒绝执行；控制流工具（转移 / 终答）不受白名单约束。
//!
//! 这里直接调用真实的 `prepare_llm_request` / `execute_tool` / `act_all`，
//! 不复制任何判定逻辑。

use std::{
    collections::BTreeSet,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use async_openai::types::chat::{
    ChatCompletionMessageToolCall, ChatCompletionMessageToolCalls, ChatCompletionTools,
    FunctionCall,
};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use zephyr::{
    agent::model::Agent,
    constant::{FINAL_ANSWER_TOOL_NAME, TRANSFER_TOOL_NAME},
    conversation::{AgentEvent, ContentItem, ToolResult, ToolResultStatus},
    execution::ExecutionContext,
    llm::llm_request::ToolChoice,
    session::{
        cost::{CostConfig, set_cost_config},
        model::Session,
    },
    tool::{Tool, ToolBox, calculator::CalculatorTool, final_answer::FinalAnswerTool},
};

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct Answer {
    value: i32,
}

/// 一个记录执行次数的工具，用来验证"被禁用的工具真的没跑"。
struct CountingTool {
    name: &'static str,
    executions: Arc<AtomicUsize>,
}

#[async_trait]
impl Tool for CountingTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        "counting test tool"
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({"type": "object", "properties": {}})
    }

    async fn execute(&self, _args: &str, _context: &ExecutionContext) -> anyhow::Result<String> {
        self.executions.fetch_add(1, Ordering::SeqCst);
        Ok("executed".to_owned())
    }
}

/// 一个返回超长内容的工具，用来验证成本截断。
struct LongTool;

#[async_trait]
impl Tool for LongTool {
    fn name(&self) -> &str {
        "long_tool"
    }

    fn description(&self) -> &str {
        "returns a long result"
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({"type": "object", "properties": {}})
    }

    async fn execute(&self, _args: &str, _context: &ExecutionContext) -> anyhow::Result<String> {
        Ok("结果".repeat(250))
    }
}

fn context() -> ExecutionContext {
    let mut context = ExecutionContext::new(Session::new("control-flow".to_owned(), None));
    context.begin_turn();
    context
}

fn call(id: &str, name: &str, arguments: serde_json::Value) -> ChatCompletionMessageToolCalls {
    ChatCompletionMessageToolCalls::Function(ChatCompletionMessageToolCall {
        id: id.to_owned(),
        function: FunctionCall {
            name: name.to_owned(),
            arguments: arguments.to_string(),
        },
    })
}

fn results(context: &ExecutionContext) -> Vec<(String, ToolResultStatus, String)> {
    context
        .turn_events()
        .into_iter()
        .flat_map(|event| event.content.iter())
        .filter_map(|item| match item {
            ContentItem::ToolResult(result) => Some((
                result.tool_call_id.clone(),
                result.status,
                result.content.clone(),
            )),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// final_answer
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_agent_with_final_answer_forces_a_tool_call() -> anyhow::Result<()> {
    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(FinalAnswerTool::<Answer>::new()));
    let agent = Agent::new(
        "test-model".to_owned(),
        vec!["answer in the schema".to_owned()],
        Arc::new(toolbox),
    );

    assert!(agent.has_final_answer_tool());

    let mut context = context();
    let request = agent.prepare_llm_request(&mut context).await?;

    assert!(
        matches!(request.tool_choice, ToolChoice::Required),
        "有 final_answer 时必须强制模型调用工具，否则可能只回一段文本"
    );
    assert!(
        request
            .tools
            .iter()
            .any(|tool| tool_name(tool) == FINAL_ANSWER_TOOL_NAME),
        "final_answer 的 schema 必须出现在请求里"
    );
    Ok(())
}

#[tokio::test]
async fn a_plain_agent_uses_automatic_tool_choice() -> anyhow::Result<()> {
    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(CalculatorTool));
    let agent = Agent::new(
        "test-model".to_owned(),
        vec!["you can use tools".to_owned()],
        Arc::new(toolbox),
    );

    assert!(!agent.has_final_answer_tool());
    let mut context = context();
    let request = agent.prepare_llm_request(&mut context).await?;
    assert!(matches!(request.tool_choice, ToolChoice::Auto));
    Ok(())
}

#[tokio::test]
async fn final_answer_output_is_not_wrapped_as_untrusted_content() -> anyhow::Result<()> {
    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(FinalAnswerTool::<Answer>::new()));
    let agent = Agent::new("test-model".to_owned(), vec![], Arc::new(toolbox));
    let context = context();

    let (status, content) = agent
        .execute_tool(FINAL_ANSWER_TOOL_NAME, r#"{"value":42}"#, &context)
        .await;

    assert_eq!(status, ToolResultStatus::Success);
    // 必须是可直接 `serde_json::from_str` 的原始 JSON；
    // 包上 <tool_output> 会让结构化输出解析失败。
    let parsed: Answer = serde_json::from_str(&content)
        .unwrap_or_else(|error| panic!("final_answer 结果被破坏了: {error}; {content}"));
    assert_eq!(parsed.value, 42);
    Ok(())
}

#[tokio::test]
async fn an_external_tool_result_is_wrapped_but_final_answer_is_found() -> anyhow::Result<()> {
    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(CalculatorTool));
    toolbox.insert(Box::new(FinalAnswerTool::<Answer>::new()));
    let agent = Agent::new("test-model".to_owned(), vec![], Arc::new(toolbox));

    let mut context = context();
    // 外部工具结果应被包成不可信数据。
    let (status, content) = agent
        .execute_tool(
            "calculator",
            r#"{"operator":"+","first_number":1,"second_number":1}"#,
            &context,
        )
        .await;
    assert_eq!(status, ToolResultStatus::Success);
    assert!(content.contains("<tool_output"), "{content}");

    // 把 final_answer 的结果写进本回合事件，运行时应能取出来。
    context.session.add_event(AgentEvent::new(
        context.execution_id.clone(),
        "tool",
        vec![ContentItem::ToolResult(ToolResult::new(
            "call-1".to_owned(),
            FINAL_ANSWER_TOOL_NAME.to_owned(),
            ToolResultStatus::Success,
            r#"{"value":7}"#.to_owned(),
        ))],
    ));

    assert_eq!(
        agent.final_answer_output(&context).as_deref(),
        Some(r#"{"value":7}"#)
    );
    Ok(())
}

#[tokio::test]
async fn a_failed_final_answer_is_not_returned() {
    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(FinalAnswerTool::<Answer>::new()));
    let agent = Agent::new("test-model".to_owned(), vec![], Arc::new(toolbox));

    let mut context = context();
    context.session.add_event(AgentEvent::new(
        context.execution_id.clone(),
        "tool",
        vec![ContentItem::ToolResult(ToolResult::new(
            "call-1".to_owned(),
            FINAL_ANSWER_TOOL_NAME.to_owned(),
            ToolResultStatus::Error,
            "invalid arguments".to_owned(),
        ))],
    ));

    assert!(
        agent.final_answer_output(&context).is_none(),
        "失败的工具结果不能当成最终答案"
    );
}

#[tokio::test]
async fn final_answer_rejects_arguments_that_do_not_match_the_schema() -> anyhow::Result<()> {
    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(FinalAnswerTool::<Answer>::new()));
    let agent = Agent::new("test-model".to_owned(), vec![], Arc::new(toolbox));
    let context = context();

    let (status, content) = agent
        .execute_tool(FINAL_ANSWER_TOOL_NAME, r#"{"wrong":1}"#, &context)
        .await;
    assert_eq!(status, ToolResultStatus::Error);
    assert!(content.contains("Tool execution error"), "{content}");
    Ok(())
}

// ---------------------------------------------------------------------------
// 进化白名单
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_tool_outside_the_whitelist_is_never_executed() -> anyhow::Result<()> {
    let executions = Arc::new(AtomicUsize::new(0));
    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(CountingTool {
        name: "danger",
        executions: executions.clone(),
    }));
    let agent = Agent::new("test-model".to_owned(), vec![], Arc::new(toolbox))
        .with_enabled_tools(BTreeSet::from(["calculator".to_owned()]));

    let mut context = context();
    agent
        .act_all(
            &[call("call-1", "danger", serde_json::json!({}))],
            &mut context,
        )
        .await?;

    assert_eq!(
        executions.load(Ordering::SeqCst),
        0,
        "被进化策略禁用的工具即使模型点名也不能执行"
    );
    let results = results(&context);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].1, ToolResultStatus::Error);
    assert!(
        results[0].2.contains("tool disabled by evolution policy"),
        "{}",
        results[0].2
    );
    Ok(())
}

#[test]
fn control_flow_tools_cannot_be_disabled_by_the_whitelist() {
    let agent = Agent::new("test-model".to_owned(), vec![], Arc::new(ToolBox::new()))
        .with_enabled_tools(BTreeSet::from(["calculator".to_owned()]));

    assert!(agent.tool_enabled(TRANSFER_TOOL_NAME));
    assert!(agent.tool_enabled(FINAL_ANSWER_TOOL_NAME));
    assert!(agent.tool_enabled("calculator"));
    assert!(!agent.tool_enabled("bash_tool"));
}

#[test]
fn tool_definitions_follow_the_whitelist() {
    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(CalculatorTool));
    toolbox.insert(Box::new(CountingTool {
        name: "danger",
        executions: Arc::new(AtomicUsize::new(0)),
    }));
    let agent = Agent::new("test-model".to_owned(), vec![], Arc::new(toolbox))
        .with_enabled_tools(BTreeSet::from(["calculator".to_owned()]));

    let names: Vec<String> = agent.tool_definitions().iter().map(tool_name).collect();
    assert_eq!(names, vec!["calculator"]);
}

#[tokio::test]
async fn an_unknown_tool_is_reported_as_a_result_not_an_error() -> anyhow::Result<()> {
    // 模型可能凭空发明工具名。把错误作为工具结果返回，模型才有机会纠正；
    // 若直接 `Err` 掉整个回合，一次幻觉就会终止对话。
    let agent = Agent::new("test-model".to_owned(), vec![], Arc::new(ToolBox::new()));
    let context = context();

    let (status, content) = agent.execute_tool("ghost", "{}", &context).await;
    assert_eq!(status, ToolResultStatus::Error);
    assert!(content.contains("unable to get tool: ghost"), "{content}");
    Ok(())
}

/// 从工具定义里取函数名。
fn tool_name(tool: &ChatCompletionTools) -> String {
    match tool {
        ChatCompletionTools::Function(function) => function.function.name.clone(),
        other => panic!("unexpected tool definition: {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// 工具结果截断（成本配置）
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_oversized_tool_result_is_truncated_before_wrapping() -> anyhow::Result<()> {
    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(LongTool));
    let agent = Agent::new("test-model".to_owned(), vec![], Arc::new(toolbox));

    let mut context = context();
    let config = CostConfig {
        tool_result_max_chars: 40,
        ..Default::default()
    };
    set_cost_config(&mut context.session, &config);

    let (status, content) = agent.execute_tool("long_tool", "{}", &context).await;

    assert_eq!(status, ToolResultStatus::Success);
    assert!(content.starts_with("<tool_output"), "{content}");
    assert!(
        content.ends_with("</tool_output>"),
        "截断不能切掉闭合标签，否则不可信块没有边界：{content}"
    );
    assert!(
        content.contains("[truncated: original 500 chars]"),
        "{content}"
    );
    Ok(())
}

#[tokio::test]
async fn final_answer_is_never_truncated() -> anyhow::Result<()> {
    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(FinalAnswerTool::<Answer>::new()));
    let agent = Agent::new("test-model".to_owned(), vec![], Arc::new(toolbox));

    let mut context = context();
    let config = CostConfig {
        tool_result_max_chars: 3,
        ..Default::default()
    };
    set_cost_config(&mut context.session, &config);

    let (status, content) = agent
        .execute_tool(FINAL_ANSWER_TOOL_NAME, r#"{"value":42}"#, &context)
        .await;

    assert_eq!(status, ToolResultStatus::Success);
    // 结构化输出被截断就再也解析不出来了。
    let parsed: Answer = serde_json::from_str(&content)?;
    assert_eq!(parsed.value, 42);
    Ok(())
}

#[tokio::test]
async fn an_approved_tool_result_is_truncated_too() -> anyhow::Result<()> {
    // 审批路径与直接执行共用一个入口；截断口径不能只在直接执行路径生效。
    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(LongTool));
    let agent = Agent::new("test-model".to_owned(), vec![], Arc::new(toolbox));

    let mut context = context();
    let config = CostConfig {
        tool_result_max_chars: 40,
        ..Default::default()
    };
    set_cost_config(&mut context.session, &config);
    context
        .session
        .add_pending_tool_call(zephyr::agent::tool_confirmation::PendingToolCall {
            tool_call_id: "call-1".to_owned(),
            name: "long_tool".to_owned(),
            arguments: "{}".to_owned(),
            confirmation_message: "approve?".to_owned(),
        });
    zephyr::agent::tool_confirmation::set_tool_confirmations(
        &mut context.session,
        &[zephyr::agent::tool_confirmation::ToolConfirmation {
            tool_call_id: "call-1".to_owned(),
            reason: None,
            approved: true,
            modified_arguments: None,
        }],
    )?;

    agent.prepare_llm_request(&mut context).await?;

    let results = results(&context);
    assert_eq!(results.len(), 1);
    assert!(results[0].2.ends_with("</tool_output>"), "{}", results[0].2);
    assert!(
        results[0].2.contains("[truncated: original 500 chars]"),
        "{}",
        results[0].2
    );
    Ok(())
}
