//! 工具审批（human-in-the-loop）的端到端测试。
//!
//! # 为什么需要这个文件
//!
//! 审批是 agent 唯一会**跨两次 `run` 调用**的状态：
//!
//! ```text
//!   第一步：模型请求危险工具 → 运行时挂起，pending_tool_calls 留在会话里
//!   第二步：用户批准/拒绝     → 审批结果写进 session.state
//!           prepare_llm_request 消费审批 → 执行或拒绝 → 继续推理
//! ```
//!
//! 存储层的单元测试只验证"审批结果能存能取"，锁不住第二条链路：
//! 批准是否真的执行、拒绝是否真的不执行、改写参数是否生效、
//! 审批结果是否被一次性消费。这些错误都会静默发生——工具没跑，
//! 但模型以为跑了。
//!
//! 这里直接调用 `prepare_llm_request`（真实消费审批的入口），
//! 不复制任何分派逻辑。

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use async_trait::async_trait;
use zephyr::{
    agent::{
        model::Agent,
        tool_confirmation::{
            PendingToolCall, ToolArguments, ToolConfirmation, has_tool_confirmations,
            set_tool_confirmations,
        },
    },
    conversation::{ContentItem, ToolResultStatus},
    execution::ExecutionContext,
    session::model::Session,
    tool::{Tool, ToolBox},
};

/// 一个需要审批、会记录执行次数的回显工具。
struct EchoTool {
    executions: Arc<AtomicUsize>,
}

impl EchoTool {
    fn new() -> (Self, Arc<AtomicUsize>) {
        let executions = Arc::new(AtomicUsize::new(0));
        (
            Self {
                executions: executions.clone(),
            },
            executions,
        )
    }
}

#[async_trait]
impl Tool for EchoTool {
    fn name(&self) -> &str {
        "echo"
    }

    fn description(&self) -> &str {
        "echo back the arguments"
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({"type": "object", "properties": {"value": {"type": "string"}}})
    }

    fn requires_confirmation(&self) -> bool {
        true
    }

    fn confirmation_message_template(&self) -> &str {
        "run echo with {arguments}?"
    }

    async fn execute(
        &self,
        args_json: &str,
        _context: &ExecutionContext,
    ) -> anyhow::Result<String> {
        self.executions.fetch_add(1, Ordering::SeqCst);
        Ok(format!("echo:{args_json}"))
    }
}

fn agent_with(executions: Arc<AtomicUsize>) -> Agent {
    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(EchoTool { executions }));

    Agent::new(
        "test-model".to_owned(),
        vec!["tool confirmation test agent".to_owned()],
        Arc::new(toolbox),
    )
    .with_name("assistant".to_owned())
}

fn context() -> ExecutionContext {
    let mut context = ExecutionContext::new(Session::new("confirmation-test".to_owned(), None));
    context.begin_turn();
    context
}

fn pending(id: &str, arguments: &str) -> PendingToolCall {
    PendingToolCall {
        tool_call_id: id.to_owned(),
        name: "echo".to_owned(),
        arguments: arguments.to_owned(),
        confirmation_message: "approve?".to_owned(),
    }
}

fn approval(id: &str, approved: bool) -> ToolConfirmation {
    ToolConfirmation {
        tool_call_id: id.to_owned(),
        reason: Some(if approved {
            "approved in test".to_owned()
        } else {
            "denied in test".to_owned()
        }),
        approved,
        modified_arguments: None,
    }
}

/// 取出本回合所有工具结果：(id, 状态, 内容)。
fn tool_results(context: &ExecutionContext) -> Vec<(String, ToolResultStatus, String)> {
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
// 批准
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_approved_call_is_executed_and_consumed_once() -> anyhow::Result<()> {
    let (_, executions) = EchoTool::new();
    let agent = agent_with(executions.clone());

    let mut context = context();
    context
        .session
        .add_pending_tool_call(pending("call-1", r#"{"value":"hello"}"#));
    set_tool_confirmations(&mut context.session, &[approval("call-1", true)])?;

    let request = agent.prepare_llm_request(&mut context).await?;

    assert_eq!(executions.load(Ordering::SeqCst), 1, "批准后必须真的执行");
    assert!(
        context.session.pending_tool_calls.is_empty(),
        "处理完审批后挂起项必须清空"
    );
    assert!(
        !has_tool_confirmations(&context.session),
        "审批结果是一次性数据，消费后必须移除"
    );

    let results = tool_results(&context);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, "call-1");
    assert_eq!(results[0].1, ToolResultStatus::Success);
    // 外部工具输出会被包成不可信数据，原始内容仍在里面。
    assert!(
        results[0].2.contains(r#"echo:{"value":"hello"}"#),
        "{}",
        results[0].2
    );

    // 工具结果已经进入下一次请求，模型能看到它。
    assert!(
        request
            .contents
            .iter()
            .any(|item| matches!(item, ContentItem::ToolResult(result)
                if result.tool_call_id == "call-1")),
        "工具结果必须进入接下来的 LLM 请求"
    );

    // 再准备一次请求：不能重复执行已经批过的工具。
    agent.prepare_llm_request(&mut context).await?;
    assert_eq!(
        executions.load(Ordering::SeqCst),
        1,
        "审批结果被消费后，同一次调用不得重复执行"
    );
    Ok(())
}

#[tokio::test]
async fn modified_arguments_override_the_model_arguments() -> anyhow::Result<()> {
    let (_, executions) = EchoTool::new();
    let agent = agent_with(executions);

    let mut context = context();
    context
        .session
        .add_pending_tool_call(pending("call-1", r#"{"value":"original","keep":1}"#));

    let mut modified = ToolArguments::new();
    modified.insert("value".to_owned(), serde_json::json!("changed"));
    let confirmation = ToolConfirmation {
        tool_call_id: "call-1".to_owned(),
        reason: None,
        approved: true,
        modified_arguments: Some(modified),
    };
    set_tool_confirmations(&mut context.session, &[confirmation])?;

    agent.prepare_llm_request(&mut context).await?;

    let results = tool_results(&context);
    let content = &results[0].2;
    assert!(content.contains(r#""value":"changed""#), "{content}");
    assert!(
        content.contains(r#""keep":1"#),
        "改写是覆盖字段而不是整体替换：{content}"
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// 拒绝与缺失
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_denied_call_is_not_executed_and_uses_the_user_reason() -> anyhow::Result<()> {
    let (_, executions) = EchoTool::new();
    let agent = agent_with(executions.clone());

    let mut context = context();
    context
        .session
        .add_pending_tool_call(pending("call-1", r#"{"value":"delete"}"#));
    set_tool_confirmations(&mut context.session, &[approval("call-1", false)])?;

    agent.prepare_llm_request(&mut context).await?;

    assert_eq!(executions.load(Ordering::SeqCst), 0, "拒绝后不得执行");
    let results = tool_results(&context);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].1, ToolResultStatus::Error);
    assert_eq!(results[0].2, "denied in test");
    assert!(context.session.pending_tool_calls.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_pending_call_without_its_own_approval_is_reported_as_not_approved() -> anyhow::Result<()>
{
    let (_, executions) = EchoTool::new();
    let agent = agent_with(executions.clone());

    let mut context = context();
    context
        .session
        .add_pending_tool_call(pending("call-1", "{}"));
    context
        .session
        .add_pending_tool_call(pending("call-2", "{}"));
    // 只批准了第一条；第二条没有对应审批结果。
    set_tool_confirmations(&mut context.session, &[approval("call-1", true)])?;

    agent.prepare_llm_request(&mut context).await?;

    assert_eq!(
        executions.load(Ordering::SeqCst),
        1,
        "只有被批准的那条会执行"
    );
    let results = tool_results(&context);
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].1, ToolResultStatus::Success);
    assert_eq!(results[1].1, ToolResultStatus::Error);
    assert_eq!(
        results[1].2, "Tool execution was not approved.",
        "缺失审批不能被当成批准"
    );
    Ok(())
}

#[tokio::test]
async fn pending_calls_are_left_alone_when_no_approval_arrived() -> anyhow::Result<()> {
    // 挂起但用户还没回答：不能把 pending 清掉（那会让审批永远丢失），
    // 也不能执行工具。
    let (_, executions) = EchoTool::new();
    let agent = agent_with(executions.clone());

    let mut context = context();
    context
        .session
        .add_pending_tool_call(pending("call-1", "{}"));

    agent.prepare_llm_request(&mut context).await?;

    assert_eq!(executions.load(Ordering::SeqCst), 0);
    assert_eq!(
        context.session.pending_tool_calls.len(),
        1,
        "用户还没回答时挂起项必须保留"
    );
    assert!(tool_results(&context).is_empty());
    Ok(())
}

// ---------------------------------------------------------------------------
// 工具不存在
// ---------------------------------------------------------------------------

#[tokio::test]
async fn approving_a_tool_that_does_not_exist_returns_a_tool_error() -> anyhow::Result<()> {
    let (_, executions) = EchoTool::new();
    let agent = agent_with(executions.clone());

    let mut context = context();
    context.session.add_pending_tool_call(PendingToolCall {
        tool_call_id: "call-1".to_owned(),
        name: "ghost".to_owned(),
        arguments: "{}".to_owned(),
        confirmation_message: "approve?".to_owned(),
    });
    set_tool_confirmations(&mut context.session, &[approval("call-1", true)])?;

    agent.prepare_llm_request(&mut context).await?;

    assert_eq!(executions.load(Ordering::SeqCst), 0);
    let results = tool_results(&context);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].1, ToolResultStatus::Error);
    assert!(
        results[0].2.contains("unable to get tool: ghost"),
        "{}",
        results[0].2
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// 多条审批：顺序与 id 一一对应
// ---------------------------------------------------------------------------

#[tokio::test]
async fn multiple_approvals_preserve_call_order() -> anyhow::Result<()> {
    let (_, executions) = EchoTool::new();
    let agent = agent_with(executions);

    let mut context = context();
    context
        .session
        .add_pending_tool_call(pending("call-a", r#"{"value":"a"}"#));
    context
        .session
        .add_pending_tool_call(pending("call-b", r#"{"value":"b"}"#));
    set_tool_confirmations(
        &mut context.session,
        &[approval("call-a", true), approval("call-b", false)],
    )?;

    agent.prepare_llm_request(&mut context).await?;

    let results = tool_results(&context);
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].0, "call-a");
    assert_eq!(results[0].1, ToolResultStatus::Success);
    assert_eq!(results[1].0, "call-b");
    assert_eq!(results[1].1, ToolResultStatus::Error);
    Ok(())
}
