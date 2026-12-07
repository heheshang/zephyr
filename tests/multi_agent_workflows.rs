//! 多智能体工作流的端到端测试。
//!
//! # 为什么需要这个文件
//!
//! `multi_agent/` 里的三个工作流**没有任何单元测试**，但它们各自都有
//! 容易静默出错的控制流规则：
//!
//! ```text
//!   sequential：用户输入只给第一个节点，后续节点收到 None（"继续"）
//!   parallel  ：用户消息只加一次；每个分支从同一基线出发，事件按分支顺序合并
//!   loop      ：只有第一轮拿用户输入；停止条件满足或到上限就结束
//! ```
//!
//! 这些规则出错时不会 panic，只会让 agent"看起来跑了但没接上"。
//! 因此这里用可脚本化的假节点真实跑一遍工作流，断言输入分发、
//! 状态传播与事件合并，而不是复制一份工作流逻辑。

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use zephyr::{
    agent::model::{AgentResult, AgentStatus},
    conversation::{AgentEvent, ContentItem, Message},
    execution::ExecutionContext,
    multi_agent::{
        node::AgentNode,
        workflow::{
            r#loop::LoopWorkflow, parallel::ParallelWorkflow, run_chain,
            sequential::SequentialWorkflow,
        },
    },
    session::model::Session,
};

/// 记录每次被调用时收到的输入。
type CallLog = Arc<Mutex<Vec<Option<String>>>>;

/// 一个按脚本返回结果的假 agent。
///
/// `output` 会作为 `AgentResult::output` 返回；同时向会话追加一条
/// 带自己名字的消息，用来验证工作流是否把分支事件合并回来。
struct ScriptedNode {
    name: String,
    output: String,
    status: AgentStatus,
    log: CallLog,
    /// 为真时 `execute` 返回 `Err`，用来验证错误传播。
    fail: bool,
}

impl ScriptedNode {
    fn new(name: &str, output: &str) -> Self {
        Self {
            name: name.to_owned(),
            output: output.to_owned(),
            status: AgentStatus::Complete,
            log: Arc::new(Mutex::new(Vec::new())),
            fail: false,
        }
    }

    fn with_status(mut self, status: AgentStatus) -> Self {
        self.status = status;
        self
    }

    fn failing(mut self) -> Self {
        self.fail = true;
        self
    }

    /// 该节点被调用时收到的全部输入。
    fn inputs(&self) -> Arc<Mutex<Vec<Option<String>>>> {
        self.log.clone()
    }
}

#[async_trait]
impl AgentNode for ScriptedNode {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        "scripted test node"
    }

    async fn execute(
        &self,
        user_input: Option<String>,
        mut context: ExecutionContext,
    ) -> anyhow::Result<AgentResult<serde_json::Value>> {
        self.log
            .lock()
            .expect("call log mutex poisoned")
            .push(user_input.clone());

        if self.fail {
            anyhow::bail!("{} failed on purpose", self.name);
        }

        // 模拟一个真实 agent 的副作用：追加一条本节点产生的事件。
        context.session.add_event(AgentEvent::new(
            context.execution_id.clone(),
            self.name.clone(),
            vec![ContentItem::Message(Message::new(
                "assistant".to_owned(),
                self.output.clone(),
            ))],
        ));

        Ok(AgentResult::new(
            Some(serde_json::Value::String(self.output.clone())),
            context,
            self.status,
        ))
    }
}

fn context() -> ExecutionContext {
    let mut context = ExecutionContext::new(Session::new("workflow-test".to_owned(), None));
    context.begin_turn();
    context
}

fn node(name: &str, output: &str) -> Arc<ScriptedNode> {
    Arc::new(ScriptedNode::new(name, output))
}

fn as_nodes(nodes: &[Arc<ScriptedNode>]) -> Vec<Arc<dyn AgentNode>> {
    nodes
        .iter()
        .map(|node| node.clone() as Arc<dyn AgentNode>)
        .collect()
}

fn outputs_of(context: &ExecutionContext) -> Vec<String> {
    context
        .session
        .events
        .iter()
        .flat_map(|event| event.content.iter())
        .filter_map(|item| match item {
            ContentItem::Message(message) => Some(message.content.clone()),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// sequential
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sequential_gives_the_user_input_only_to_the_first_node() -> anyhow::Result<()> {
    let first = node("first", "第一步");
    let second = node("second", "第二步");
    let workflow = SequentialWorkflow::new(as_nodes(&[first.clone(), second.clone()]));

    let result = workflow.execute(Some("开始".to_owned()), context()).await?;

    assert_eq!(
        result.output,
        Some(serde_json::Value::String("第二步".to_owned())),
        "顺序工作流返回最后一个节点的输出"
    );
    assert_eq!(result.status, AgentStatus::Complete);

    // 只有第一个节点拿到用户输入；第二个节点收到 None 表示"继续"。
    assert_eq!(
        *first.inputs().lock().unwrap(),
        vec![Some("开始".to_owned())]
    );
    assert_eq!(*second.inputs().lock().unwrap(), vec![None]);

    // 两个节点的事件都累积进了同一个上下文，顺序与执行顺序一致。
    assert_eq!(outputs_of(&result.context), vec!["第一步", "第二步"]);
    Ok(())
}

#[tokio::test]
async fn sequential_stops_at_pending_confirmation_and_does_not_run_later_nodes() {
    let first = node("first", "第一步");
    let second = Arc::new(
        ScriptedNode::new("second", "需要审批").with_status(AgentStatus::PendingConfirmation),
    );
    let third = node("third", "第三步");
    let workflow =
        SequentialWorkflow::new(as_nodes(&[first.clone(), second.clone(), third.clone()]));

    let result = workflow
        .execute(Some("开始".to_owned()), context())
        .await
        .expect("pending 不是错误");

    assert_eq!(result.status, AgentStatus::PendingConfirmation);
    assert_eq!(
        result.output,
        Some(serde_json::Value::String("需要审批".to_owned())),
        "停下时把该节点的输出原样交回调用方"
    );
    assert!(
        third.inputs().lock().unwrap().is_empty(),
        "挂起后不该继续执行后续节点"
    );
}

#[tokio::test]
async fn sequential_propagates_node_errors() {
    let first = node("first", "第一步");
    let broken = Arc::new(ScriptedNode::new("broken", "").failing());
    let workflow = SequentialWorkflow::new(as_nodes(&[first, broken]));

    let error = workflow
        .execute(Some("开始".to_owned()), context())
        .await
        .expect_err("节点错误必须向上传播");

    assert!(error.to_string().contains("failed on purpose"), "{error}");
}

#[tokio::test]
async fn sequential_rejects_an_empty_agent_list() {
    let workflow = SequentialWorkflow::new(Vec::new());
    let error = workflow
        .execute(Some("开始".to_owned()), context())
        .await
        .expect_err("空工作流没有意义");

    assert!(error.to_string().contains("has no agents"), "{error}");
}

// ---------------------------------------------------------------------------
// parallel
// ---------------------------------------------------------------------------

#[tokio::test]
async fn parallel_adds_the_user_message_once_and_labels_each_branch() -> anyhow::Result<()> {
    let left = node("left", "左");
    let right = node("right", "右");
    let workflow = ParallelWorkflow::new(as_nodes(&[left.clone(), right.clone()]));

    let result = workflow
        .execute(Some("并行问题".to_owned()), context())
        .await?;

    // 用户消息只在分叉前加一次；分支收到 None。
    assert_eq!(*left.inputs().lock().unwrap(), vec![None]);
    assert_eq!(*right.inputs().lock().unwrap(), vec![None]);

    assert_eq!(
        result.output,
        Some(serde_json::Value::String(
            "[left]\n左\n\n[right]\n右".to_owned()
        ))
    );

    let messages = outputs_of(&result.context);
    assert_eq!(
        messages,
        vec!["并行问题", "左", "右"],
        "基线用户消息只能出现一次，两个分支的事件按 agent 顺序追加"
    );
    Ok(())
}

#[tokio::test]
async fn parallel_rejects_a_branch_that_needs_confirmation() {
    let ready = node("ready", "好");
    let waiting =
        Arc::new(ScriptedNode::new("waiting", "").with_status(AgentStatus::PendingConfirmation));
    let workflow = ParallelWorkflow::new(as_nodes(&[ready, waiting]));

    let error = workflow
        .execute(Some("并行".to_owned()), context())
        .await
        .expect_err("并行分支里的审批暂不支持，必须显式失败");

    assert!(
        error
            .to_string()
            .contains("confirmation inside parallel branches"),
        "{error}"
    );
}

#[tokio::test]
async fn parallel_propagates_branch_errors() {
    let broken = Arc::new(ScriptedNode::new("broken", "").failing());
    let workflow = ParallelWorkflow::new(as_nodes(&[broken]));

    let error = workflow
        .execute(Some("并行".to_owned()), context())
        .await
        .expect_err("分支错误必须向上传播");
    assert!(error.to_string().contains("failed on purpose"), "{error}");
}

#[tokio::test]
async fn parallel_rejects_an_empty_agent_list() {
    let workflow = ParallelWorkflow::new(Vec::new());
    assert!(
        workflow
            .execute(Some("并行".to_owned()), context())
            .await
            .is_err()
    );
}

// ---------------------------------------------------------------------------
// loop
// ---------------------------------------------------------------------------

#[tokio::test]
async fn loop_runs_the_chain_until_the_stop_condition() -> anyhow::Result<()> {
    let worker = node("worker", "一轮");
    let workflow = LoopWorkflow::new(as_nodes(std::slice::from_ref(&worker)), 10)
        .with_stop_condition(|_result, iteration| iteration == 3);

    let result = workflow.execute(Some("开始".to_owned()), context()).await?;

    assert_eq!(result.status, AgentStatus::Complete);
    assert_eq!(
        *worker.inputs().lock().unwrap(),
        vec![Some("开始".to_owned()), None, None],
        "只有第一轮拿用户输入，后续轮次是继续"
    );
    assert_eq!(
        outputs_of(&result.context).len(),
        3,
        "每轮产生一条事件，上下文跨轮累积"
    );
    Ok(())
}

#[tokio::test]
async fn loop_stops_at_max_iterations_when_the_condition_never_fires() -> anyhow::Result<()> {
    let worker = node("worker", "一轮");
    let workflow = LoopWorkflow::new(as_nodes(std::slice::from_ref(&worker)), 2);

    let result = workflow.execute(Some("开始".to_owned()), context()).await?;

    // 没有停止条件时，循环固定执行 max_iterations 次。
    assert_eq!(worker.inputs().lock().unwrap().len(), 2);
    assert_eq!(outputs_of(&result.context).len(), 2);
    assert_eq!(result.status, AgentStatus::Complete);
    Ok(())
}

#[tokio::test]
async fn loop_stops_on_pending_confirmation() {
    let ready = node("ready", "好");
    let waiting = Arc::new(
        ScriptedNode::new("waiting", "等待").with_status(AgentStatus::PendingConfirmation),
    );
    let workflow = LoopWorkflow::new(as_nodes(&[ready.clone(), waiting]), 5);

    let result = workflow
        .execute(Some("开始".to_owned()), context())
        .await
        .expect("pending 不是错误");

    assert_eq!(result.status, AgentStatus::PendingConfirmation);
    assert_eq!(
        ready.inputs().lock().unwrap().len(),
        1,
        "挂起后不该进入下一轮"
    );
}

#[tokio::test]
async fn loop_rejects_zero_iterations_and_an_empty_agent_list() {
    let worker = node("worker", "一轮");
    let zero = LoopWorkflow::new(as_nodes(&[worker]), 0);
    let error = zero
        .execute(Some("开始".to_owned()), context())
        .await
        .expect_err("循环必须有上限，且上限必须大于 0");
    assert!(error.to_string().contains("max_iterations > 0"), "{error}");

    let empty = LoopWorkflow::new(Vec::new(), 3);
    assert!(
        empty
            .execute(Some("开始".to_owned()), context())
            .await
            .is_err()
    );
}

// ---------------------------------------------------------------------------
// run_chain：三个工作流共用的内层语义
// ---------------------------------------------------------------------------

#[tokio::test]
async fn run_chain_with_no_agents_is_a_noop() -> anyhow::Result<()> {
    let result = run_chain(&[], Some("没人接".to_owned()), context()).await?;

    assert_eq!(result.status, AgentStatus::Complete);
    assert!(result.output.is_none());
    assert!(
        result.context.session.events.is_empty(),
        "没有节点就没有输入进入会话"
    );
    Ok(())
}

#[tokio::test]
async fn workflow_names_are_overridable() {
    let sequential = SequentialWorkflow::new(vec![]).with_name("seq");
    assert_eq!(sequential.name(), "seq");

    let parallel = ParallelWorkflow::new(vec![]).with_name("par");
    assert_eq!(parallel.name(), "par");

    let r#loop = LoopWorkflow::new(vec![], 1).with_name("lp");
    assert_eq!(r#loop.name(), "lp");
}
