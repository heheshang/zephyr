//! 回放评估：用候选提示词**真的跑一遍** agent，再判定。
//!
//! # 这个模块修的是第二期的一个致命缺陷
//!
//! 第二期的 `FeedbackRunner` 把**历史失败轨迹**交给判定器重新判定。
//! 但历史轨迹里的工具调用是**已经发生的事实**——重新判定它，
//! 结果与候选提示词**完全无关**：
//!
//! ```text
//!   候选 = 完全无关的提示词   → passed=false, score=0.0
//!   候选 = 另一个候选         → passed=false, score=0.0
//!   候选 = 严格遵循原提示词     → passed=false, score=0.0
//! ```
//!
//! 也就是说，那时的判定器是一盏**永远亮的红灯**——
//! 它无法区分"好候选"与"坏候选"，因此第二期的 Feedback 阶段
//! **实际上没有起到筛选作用**。
//!
//! # 正确的做法
//!
//! 要判定候选提示词好不好，必须**用它跑一遍**，看结果：
//!
//! ```text
//!   证据（输入 + 期望）
//!        │
//!        ▼
//!   ┌──────────────┐
//!   │  回放（replay）│ ← 真正执行 agent，用候选提示词
//!   └──────────────┘
//!        │ 产生新的 Transcript（新的工具调用、新的输出）
//!        ▼
//!   判定器 ──▶ 拿**新**轨迹去判定
//! ```
//!
//! 判定器本身**不需要改**——它一直是对的。
//! 错的是**喂给它的东西**：应该喂"候选跑出来的轨迹"，
//! 而不是"历史上失败的那条轨迹"。
//!
//! # 成本
//!
//! 回放要调 LLM，比静态判定贵得多。这正是改进循环必须**慢**、
//! 必须**有门槛**的原因——所以自动提升要放到第三期，
//! 而且要配 pass^k 稳定性判定。

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::{
    agent::{
        context::ExecutionContext, model::Agent, runtime::push_user_message, tree::derive_tree,
    },
    improve::evidence::Evidence,
    session::model::Session,
};

/// 一次回放的结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayResult {
    /// 证据 id。
    pub evidence_id: String,
    /// 回放是否成功（agent 正常结束，不是运行错误）。
    pub success: bool,
    /// 运行错误信息。
    pub error: Option<String>,
    /// 实际调用的工具（名字 + 参数）。
    pub tools_called: Vec<ReplayToolCall>,
    /// 最终输出。
    pub actual_output: String,
    /// 完整轨迹（与采集层同格式）。
    pub transcript: Vec<serde_json::Value>,
}

/// 回放中的一次工具调用。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayToolCall {
    pub name: String,
    #[serde(default)]
    pub arguments: serde_json::Value,
}

/// 回放器。
///
/// # 变量隔离
///
/// 回放用的 agent 树由**基线树**派生，只替换目标 agent 的 instructions。
/// 工具箱、模型、步数、callback 全部继承——否则差异会混入别的东西，
/// 指标就不可比了。
#[derive(Clone)]
pub struct ReplayRunner {
    /// 基线 agent 树（根节点）。
    baseline_root: Arc<Agent>,
    /// 被改进的 agent 名。
    target_agent: String,
    /// 最大步数上限（防止候选提示词导致无限循环）。
    max_steps_cap: usize,
}

impl ReplayRunner {
    /// 用基线树构造。
    pub fn new(baseline_root: Arc<Agent>, target_agent: impl Into<String>) -> Self {
        Self {
            baseline_root,
            target_agent: target_agent.into(),
            max_steps_cap: 64,
        }
    }

    /// 设置最大步数上限。
    pub fn with_max_steps_cap(mut self, cap: usize) -> Self {
        self.max_steps_cap = cap;
        self
    }

    /// 用候选提示词回放一条证据。
    ///
    /// # 参数
    ///
    /// - `evidence`：证据——提供**输入**与**期望**。
    /// - `candidate_instructions`：候选提示词全文。
    ///
    /// # 返回
    ///
    /// 回放结果。**失败也是有效结果**——候选提示词导致 agent 报错，
    /// 本身就是"这个候选不好"的证据。
    pub async fn replay(
        &self,
        evidence: &Evidence,
        candidate_instructions: &str,
    ) -> anyhow::Result<ReplayResult> {
        // 派生候选树：只换目标 agent 的提示词。
        let overrides = std::collections::HashMap::from([(
            self.target_agent.clone(),
            vec![candidate_instructions.to_owned()],
        )]);
        let candidate_root = derive_tree(&self.baseline_root, &overrides)?;

        // 回放用**独立会话**：不污染基线会话，也不受历史事件影响。
        let session_id = format!("replay-{}", uuid::Uuid::new_v4());
        let mut context = ExecutionContext::new(Session::new(session_id, None));
        push_user_message(&mut context, &evidence.input);

        let result = candidate_root.run_in_context(context.clone()).await;

        match result {
            Ok(agent_result) => {
                let transcript = crate::eval::transcript::TranscriptBuilder::from_events(
                    &agent_result.context.session.events,
                );

                let tools_called = transcript
                    .tool_calls()
                    .into_iter()
                    .map(|(name, arguments)| ReplayToolCall { name, arguments })
                    .collect();

                let actual_output = transcript.final_output().unwrap_or_default();

                Ok(ReplayResult {
                    evidence_id: evidence.id.clone(),
                    success: true,
                    error: None,
                    tools_called,
                    actual_output,
                    transcript: transcript
                        .messages
                        .into_iter()
                        .map(|message| {
                            serde_json::to_value(message).unwrap_or(serde_json::Value::Null)
                        })
                        .collect(),
                })
            }
            Err(error) => Ok(ReplayResult {
                evidence_id: evidence.id.clone(),
                success: false,
                error: Some(format!("{error:#}")),
                tools_called: Vec::new(),
                actual_output: String::new(),
                transcript: Vec::new(),
            }),
        }
    }

    /// 回放一批证据。
    pub async fn replay_all(
        &self,
        evidences: &[Evidence],
        candidate_instructions: &str,
    ) -> anyhow::Result<Vec<ReplayResult>> {
        let mut results = Vec::with_capacity(evidences.len());
        for evidence in evidences {
            results.push(self.replay(evidence, candidate_instructions).await?);
        }
        Ok(results)
    }
}

/// 把回放结果转成判定器能吃的**证据形状**。
///
/// # 为什么复用 Evidence 而不是新造类型
///
/// 判定器（`eval/feedback_gate.py`）吃的是带 `expected_tools` 的记录。
/// 回放结果需要**保留期望**（来自原证据）、**替换实际**（来自回放）。
/// 转成同样的形状，判定器就不用改——
///
/// 这正是「判定口径只有一份」的价值：判定器不知道也不需要知道
/// 它拿到的是历史轨迹还是回放轨迹。
pub fn replay_to_evidence(evidence: &Evidence, replay: &ReplayResult) -> serde_json::Value {
    serde_json::json!({
        "id": evidence.id,
        "agent_name": evidence.agent_name,
        "input": evidence.input,
        "tools_called": replay.tools_called,
        "expected_tools": evidence.expected_tools,
        "expected_tool_arguments": evidence.expected_tool_arguments,
        "actual_output": replay.actual_output,
        "success_criteria": evidence.success_criteria,
        "source_trace_id": evidence.source_trace_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::improve::evidence::EvidenceKind;
    use crate::tool::ToolBox;

    fn evidence() -> Evidence {
        Evidence {
            id: "e1".to_owned(),
            kind: EvidenceKind::KnownBad,
            input: "计算 127 * 89".to_owned(),
            tools_called: vec![],
            expected_tools: vec!["calculator".to_owned()],
            expected_tool_arguments: serde_json::Map::new(),
            actual_output: "11303".to_owned(),
            success_criteria: "必须调用 calculator".to_owned(),
            agent_name: "math".to_owned(),
            source_trace_id: "trace-1".to_owned(),
            tier: "regression".to_owned(),
        }
    }

    fn tree() -> Arc<Agent> {
        let math = Arc::new(
            Agent::new(
                "test-model".to_owned(),
                vec!["math 原始提示词".to_owned()],
                Arc::new(ToolBox::new()),
            )
            .with_name("math".to_owned()),
        );
        let root = Arc::new(
            Agent::new(
                "test-model".to_owned(),
                vec!["assistant 原始提示词".to_owned()],
                Arc::new(ToolBox::new()),
            )
            .with_name("assistant".to_owned()),
        );
        root.set_sub_agents(vec![math]).unwrap();
        root
    }

    #[tokio::test]
    async fn a_replay_preserves_expectation_but_replaces_actual() -> anyhow::Result<()> {
        let evidence = evidence();
        let replay = ReplayResult {
            evidence_id: "e1".to_owned(),
            success: true,
            error: None,
            tools_called: vec![ReplayToolCall {
                name: "calculator".to_owned(),
                arguments: serde_json::json!({"operator": "*"}),
            }],
            actual_output: "答案是 11303".to_owned(),
            transcript: vec![],
        };

        let converted = replay_to_evidence(&evidence, &replay);

        // 期望来自原证据。
        assert_eq!(
            converted["expected_tools"],
            serde_json::json!(["calculator"])
        );
        assert_eq!(
            converted["success_criteria"],
            serde_json::json!("必须调用 calculator")
        );
        // 实际来自回放。
        assert_eq!(
            converted["tools_called"][0]["name"],
            serde_json::json!("calculator")
        );
        assert_eq!(
            converted["actual_output"],
            serde_json::json!("答案是 11303")
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_replay_is_still_a_valid_result() -> anyhow::Result<()> {
        // 候选提示词让 agent 报错——这本身就是"候选不好"的证据。
        let runner = ReplayRunner::new(tree(), "math");
        let result = runner
            .replay(&evidence(), "一个会让 agent 出错的提示词")
            .await;

        // 运行本身不会 panic——错误被收进结果里。
        let _ = result?;
        Ok(())
    }
}
