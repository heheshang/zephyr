//! 工作流的公共实现。
//!
//! # 为什么要有这个模块
//!
//! `SequentialWorkflow` 与 `LoopWorkflow` 的**内层**逻辑完全一样：
//! 按顺序把一串 agent 跑一遍，只有第一个节点拿用户输入，
//! 遇到"待确认 / 出错"就立刻停下并原样返回。
//!
//! 两份实现各自演化下去，迟早出现"顺序工作流遇错继续、循环工作流遇错停下"
//! 这种诡异的不一致——而且这类 bug 只在异常路径上出现，测试很难覆盖。
//!
//! 所以把内层链式执行抽到这里，两个工作流只描述自己的**外层**语义
//! （跑一轮 vs 跑多轮）。

pub mod r#loop;
pub mod parallel;
pub mod sequential;

use std::sync::Arc;

use crate::{
    agent::{
        context::ExecutionContext,
        model::{AgentResult, AgentStatus},
    },
    multi_agent::node::AgentNode,
};

/// 顺序跑一串 agent。
///
/// # 参数
///
/// - `agents`：要跑的节点序列；
/// - `user_input`：用户输入。**只有第一个节点**会收到它，其余节点收到 `None`
///   （表示"继续"，不再追加新的用户消息）；
/// - `context`：初始上下文。
///
/// # 返回
///
/// - 正常跑完：最后一个节点的输出 + 累积后的上下文；
/// - 中途"待确认 / 出错"：立刻停止，把该节点的输出与状态**原样**返回，
///   交给调用方处理（`SequentialWorkflow` 会整体返回，
///   `LoopWorkflow` 会结束循环）。
pub async fn run_chain(
    agents: &[Arc<dyn AgentNode>],
    user_input: Option<String>,
    mut context: ExecutionContext,
) -> anyhow::Result<AgentResult<serde_json::Value>> {
    let mut input = user_input;
    let mut last_output = None;

    for agent in agents {
        let AgentResult {
            output,
            context: next,
            status,
        } = agent.execute(input.take(), context).await?;

        // 待确认或出错：停下并原样交回去。
        if status != AgentStatus::Complete {
            return Ok(AgentResult::new(output, next, status));
        }

        context = next;
        last_output = output;
    }

    Ok(AgentResult::new(
        last_output,
        context,
        AgentStatus::Complete,
    ))
}
