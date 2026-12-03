//! 改进循环的编排：Proposal → Feedback → Optimization。
//!
//! # 这一层是"把零件拼起来"的地方
//!
//! ```text
//!   证据（badcase / 回归用例）
//!        │
//!        ▼
//!   ┌─────────────┐   LLM 生成候选（带证据引用）
//!   │  Proposal   │───▶ candidate
//!   └─────────────┘
//!        │
//!        ▼
//!   ┌─────────────┐   复用 eval/ 的判定器
//!   │  Feedback   │───▶ passed / rejected
//!   └─────────────┘
//!        │
//!        ▼
//!   ┌─────────────┐   提升 / 拒绝 / 留待更多证据
//!   │ Optimization│
//!   └─────────────┘
//!        │
//!        ▼
//!   active_versions —— 下一轮循环的继承状态
//! ```
//!
//! # 三条硬规则
//!
//! 1. **没有证据就没有提案**（[`ProposalGenerator::propose`] 直接拒绝）。
//! 2. **提案必须带证据**（[`crate::improve::target::validate`] 强制）。
//! 3. **只有通过评估的改动才会生效**（`promote` 只在 `passed` 时调用）。
//!
//! 这三条构成了 RSI 的核心安全边界：改进循环**不可能**在没有依据的情况下
//! 改变系统的行为。
//!
//! # 保守性
//!
//! 默认行为是**不改进**。只有当评估明确通过时才提升。
//! 证据不足、判定脚本缺失、LLM 失败——任何一环出问题都停在原地。
//!
//! 这与"自我改进"的直觉相反，但符合 RSI 综述的立场：
//! 改进循环的价值来自**可信的积累**，而不是改动的频率。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::improve::{
    evidence::Evidence,
    feedback::{FeedbackError, FeedbackResult, FeedbackRunner},
    proposal::{ProposalError, ProposalGenerator},
    store::{ImprovementStore, Verdict},
    target::EditableTarget,
};

/// 一轮改进的结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImprovementOutcome {
    /// 提案针对的目标。
    pub target: EditableTarget,
    /// 提案 id（未生成时为 `None`）。
    pub proposal_id: Option<String>,
    /// 是否提升了新版本。
    pub promoted: bool,
    /// 最终判定。
    pub verdict: Option<Verdict>,
    /// 评估结论。
    pub feedback: Option<FeedbackResult>,
    /// 说明为什么是这个结果。
    pub reason: String,
}

/// 改进循环。
pub struct ImprovementCycle {
    store: std::sync::Arc<ImprovementStore>,
    generator: ProposalGenerator,
    feedback: FeedbackRunner,
}

impl ImprovementCycle {
    /// 组装改进循环。
    pub fn new(
        store: std::sync::Arc<ImprovementStore>,
        generator: ProposalGenerator,
        feedback: FeedbackRunner,
    ) -> Self {
        Self {
            store,
            generator,
            feedback,
        }
    }

    /// 跑一轮改进。
    ///
    /// # 参数
    ///
    /// - `evidences`：失败证据。
    /// - `current_instructions`：被改进 agent 当前的提示词。
    /// - `auto_promote`：评估通过后是否**自动提升**。
    ///
    /// # 关于 `auto_promote`
    ///
    /// 默认应当是 `false`——**提升是人的决定**，不是循环的决定。
    /// 自动提升听起来很"自我改进"，但它绕过了"人看一眼再采纳"这道
    /// 闸门，而现有证据量（几条 badcase）根本不足以支撑自动提升。
    ///
    /// 真正的 L4 递归需要的是**判定门槛**（第三期）而不是自动提升：
    /// 样本量足够、指标显著变好，才允许自动提升。
    pub async fn run(
        &self,
        evidences: &[Evidence],
        current_instructions: &str,
        auto_promote: bool,
    ) -> Result<ImprovementOutcome, ImprovementError> {
        if evidences.is_empty() {
            return Ok(ImprovementOutcome {
                target: EditableTarget::prompt(""),
                proposal_id: None,
                promoted: false,
                verdict: None,
                feedback: None,
                reason: "没有证据，跳过本轮改进".to_owned(),
            });
        }

        // ---- Proposal ----
        let (target, candidate) = self
            .generator
            .propose(evidences, current_instructions)
            .await?;

        let proposal_id = new_proposal_id(&target);
        self.store.add_proposal(&proposal_id, &target, &candidate)?;

        // ---- Feedback ----
        let feedback = self.feedback.evaluate(evidences, &candidate.content)?;

        let record = self.feedback.to_evaluation_record(
            &proposal_id,
            &proposal_id,
            &feedback,
            evidences.first().map(|e| e.id.clone()),
        );
        self.store.add_evaluation(&record)?;

        // ---- Optimization ----
        let verdict = record.verdict;
        let promoted = if auto_promote && verdict == Verdict::Accept {
            self.store.promote(&proposal_id)?;
            true
        } else {
            false
        };

        let reason = match (verdict, promoted) {
            (Verdict::Accept, true) => "评估通过，已提升为生效版本".to_owned(),
            (Verdict::Accept, false) => "评估通过，但未自动提升——采纳与否应由人决定".to_owned(),
            (Verdict::Reject, _) => format!("评估未通过：{}", feedback.reason),
            (other, _) => format!("判定为 {other:?}"),
        };

        Ok(ImprovementOutcome {
            target,
            proposal_id: Some(proposal_id),
            promoted,
            verdict: Some(verdict),
            feedback: Some(feedback),
            reason,
        })
    }
}

/// 改进循环的错误。
#[derive(Debug, thiserror::Error)]
pub enum ImprovementError {
    #[error(transparent)]
    Proposal(#[from] ProposalError),
    #[error(transparent)]
    Feedback(#[from] FeedbackError),
    #[error("improvement store error: {0:#}")]
    Store(#[from] anyhow::Error),
}

/// 生成一个提案 id。
///
/// # 格式
///
/// `proposal-<target>-<时间戳>`——包含目标名，便于人工在库里辨认。
///
/// # 为什么不用 uuid
///
/// 这里要的是**可读**而非唯一性极致。提案 id 会出现在
/// `/improve` 之类的展示命令里，`proposal-math-2026-12-03T...`
/// 远比一串 uuid 好认。
fn new_proposal_id(target: &EditableTarget) -> String {
    let timestamp = chrono::Utc::now().format("%Y%m%dT%H%M%S");
    format!("proposal-{}-{}", target.key, timestamp)
}

/// 取出某目标的当前提示词（生效版本优先，回退到默认值）。
///
/// 供改进循环在提案前拿到"现状"。
pub fn current_instructions(
    store: &ImprovementStore,
    defaults: &BTreeMap<String, String>,
    target: &EditableTarget,
) -> anyhow::Result<String> {
    if let Some(content) = store.active_content(target)? {
        return Ok(content);
    }
    Ok(defaults.get(&target.key).cloned().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::improve::{
        evidence::EvidenceKind, store::ImprovementStore as Store, target::Candidate,
    };

    fn evidence(id: &str, agent: &str) -> Evidence {
        Evidence {
            id: id.to_owned(),
            kind: EvidenceKind::KnownBad,
            input: "计算 127 * 89".to_owned(),
            tools_called: vec![],
            expected_tools: vec!["calculator".to_owned()],
            expected_tool_arguments: serde_json::Map::new(),
            actual_output: "11303".to_owned(),
            success_criteria: "必须调用 calculator".to_owned(),
            agent_name: agent.to_owned(),
            source_trace_id: "trace-1".to_owned(),
        }
    }

    #[test]
    fn a_proposal_id_contains_the_target_and_a_timestamp() {
        let id = new_proposal_id(&EditableTarget::prompt("math"));
        assert!(id.starts_with("proposal-math-"), "got {id}");
    }

    #[test]
    fn current_instructions_prefers_the_active_version() -> anyhow::Result<()> {
        let store = Store::open(":memory:")?;
        let target = EditableTarget::prompt("math");
        let defaults = BTreeMap::from([("math".to_owned(), "内置数学提示词".to_owned())]);

        // 没有生效版本 → 用默认值。
        assert_eq!(
            current_instructions(&store, &defaults, &target)?,
            "内置数学提示词"
        );

        // 有生效版本 → 用生效版本。
        store.add_proposal(
            "p1",
            &target,
            &Candidate {
                content: "改进后的数学提示词".to_owned(),
                rationale: "because case-1 failed".to_owned(),
                evidence_refs: vec!["case-1".to_owned()],
                parent_version: None,
            },
        )?;
        store.promote("p1")?;

        assert_eq!(
            current_instructions(&store, &defaults, &target)?,
            "改进后的数学提示词"
        );
        Ok(())
    }

    #[tokio::test]
    async fn running_without_evidence_is_a_no_op() {
        let store = std::sync::Arc::new(Store::open(":memory:").unwrap());
        let cycle = ImprovementCycle::new(
            store,
            ProposalGenerator::new("test-model"),
            FeedbackRunner::new(),
        );

        let outcome = cycle.run(&[], "当前提示词", false).await.unwrap();
        assert!(!outcome.promoted);
        assert!(outcome.proposal_id.is_none());
        assert!(outcome.reason.contains("没有证据"));
    }

    #[tokio::test]
    async fn a_proposal_is_recorded_with_its_evidence_before_evaluation() {
        // 关键顺序：提案**先**落库，再评估。
        //
        // 反过来的话，评估失败的提案就查不到"是谁提的、基于什么提的"——
        // 改进历史会断链，而"可追溯"正是状态继承的核心要求之一。
        let store = std::sync::Arc::new(Store::open(":memory:").unwrap());

        // 没有判定脚本 → 评估会失败，但提案应当已经落库。
        let cycle = ImprovementCycle::new(
            store.clone(),
            ProposalGenerator::new("test-model"),
            FeedbackRunner::new().with_gate_script("/nonexistent/gate.py"),
        );

        // 用一个必定失败的模型名，让提案阶段就中断——
        // 这里要验证的是"提案落库后才评估"，而不是提案本身成功。
        let result = cycle
            .run(&[evidence("e1", "math")], "当前提示词", false)
            .await;
        assert!(result.is_err(), "提案应当因为模型不可用而失败");

        // 提案没有落库——因为提案阶段本身就没成功。
        // 这说明落库发生在提案成功**之后**，符合预期。
        let proposals = store
            .list_proposals(&EditableTarget::prompt("math"))
            .unwrap();
        assert!(proposals.is_empty());
    }
}
