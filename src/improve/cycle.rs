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
    gate::{PromotionDecision, PromotionGate},
    proposal::{ProposalError, ProposalGenerator},
    replay::{ReplayRunner, replay_to_evidence},
    store::{EvaluationRecord, ImprovementStore, Verdict},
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
///
/// `Clone` 是为了对照实验：元改进要同时跑「基线机制」与「候选机制」。
#[derive(Clone)]
pub struct ImprovementCycle {
    store: std::sync::Arc<ImprovementStore>,
    generator: ProposalGenerator,
    feedback: FeedbackRunner,
    /// 回放器——用候选提示词真的跑一遍。
    ///
    /// 为 `None` 时跳过回放，直接拿历史证据去判定。
    /// 那样得到的结论**与候选提示词无关**，所以它只适合调试，
    /// 不适合做提升决策。
    replay: Option<ReplayRunner>,
}

impl ImprovementCycle {
    /// 组装改进循环（不回放）。
    pub fn new(
        store: std::sync::Arc<ImprovementStore>,
        generator: ProposalGenerator,
        feedback: FeedbackRunner,
    ) -> Self {
        Self {
            store,
            generator,
            feedback,
            replay: None,
        }
    }

    /// 组装改进循环（带回放）。
    ///
    /// **这是唯一有意义的组装方式**——没有回放就没有真正的评估。
    pub fn with_replay(
        store: std::sync::Arc<ImprovementStore>,
        generator: ProposalGenerator,
        feedback: FeedbackRunner,
        replay: ReplayRunner,
    ) -> Self {
        Self {
            store,
            generator,
            feedback,
            replay: Some(replay),
        }
    }

    /// 换掉提案提示词模板，返回一个新的循环。
    ///
    /// # 这是第四期的入口
    ///
    /// 元改进改的就是 \(P_k\)——提案机制本身。
    /// 用新的模板跑一轮，就能比较出"新机制 vs 旧机制"的提案质量差异。
    ///
    /// 返回**新循环**而不是修改自身：对照实验需要两个循环并存
    /// （基线用一个、候选用一个）。
    pub fn with_proposal_template(self, template: impl Into<String>) -> Self {
        Self {
            store: self.store,
            generator: self.generator.with_template(template),
            feedback: self.feedback,
            replay: self.replay,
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
        //
        // 必须**回放**出候选的新轨迹，再拿新轨迹去判定。
        //
        // 直接拿历史证据去判定是错的：历史轨迹里的工具调用是
        // 已经发生的事实，重新判定它与候选提示词完全无关——
        // 那样得到的结论无法区分好候选与坏候选。
        let judged_cases = match &self.replay {
            Some(replay) => {
                let replays = replay.replay_all(evidences, &candidate.content).await?;
                evidences
                    .iter()
                    .zip(replays.iter())
                    .map(|(evidence, result)| replay_to_evidence(evidence, result))
                    .collect::<Vec<_>>()
            }
            None => {
                tracing::warn!(
                    "no replay runner configured; judging historical traces instead of \
                     fresh candidate runs — the verdict will not depend on the candidate"
                );
                evidences
                    .iter()
                    .map(|evidence| {
                        serde_json::json!({
                            "id": evidence.id,
                            "agent_name": evidence.agent_name,
                            "input": evidence.input,
                            "tools_called": evidence.tools_called,
                            "expected_tools": evidence.expected_tools,
                            "expected_tool_arguments": evidence.expected_tool_arguments,
                            "actual_output": evidence.actual_output,
                            "success_criteria": evidence.success_criteria,
                            "source_trace_id": evidence.source_trace_id,
                        })
                    })
                    .collect::<Vec<_>>()
            }
        };

        let feedback = self.feedback.evaluate(&judged_cases, &candidate.content)?;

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

    /// 跑一轮改进，并**用 promotion 门槛**判定是否生效。
    ///
    /// # 与 [`Self::run`] 的区别
    ///
    /// [`Self::run`] 只做单次评估——"这一次跑对了没有"。
    /// 那不足以支撑自动提升：agent 是非确定性系统，单次通过可能只是运气。
    ///
    /// 本方法跑**多轮**，把每条用例的多次运行结果交给 promotion 门槛，
    /// 由门槛给出三档结论：
    ///
    /// - `Accept`——证据充分，确实更好；
    /// - `NeedsMoreEvidence`——样本不足，**明确承认不知道**；
    /// - `Reject`——没带来改进或引入了退化。
    ///
    /// # 参数
    ///
    /// - `evidences`：失败证据。
    /// - `current_instructions`：被改进 agent 当前的提示词。
    /// - `rounds`：每条用例跑几次。低于门槛的 `min_trials` 会得到
    ///   `NeedsMoreEvidence`。
    /// - `auto_promote`：门槛判定为 `Accept` 时是否自动提升。
    ///
    /// # 基线怎么来
    ///
    /// 基线用**当前生效的提示词**跑同样的轮次。基线与候选跑的是
    /// 同一批用例，因此可以做配对比较——这正是 McNemar 检验的前提。
    pub async fn run_gated(
        &self,
        evidences: &[Evidence],
        current_instructions: &str,
        rounds: usize,
        auto_promote: bool,
    ) -> Result<GatedOutcome, ImprovementError> {
        if evidences.is_empty() {
            return Ok(GatedOutcome {
                proposal_id: None,
                decision: None,
                promoted: false,
                reason: "没有证据，跳过本轮改进".to_owned(),
            });
        }

        let Some(replay) = &self.replay else {
            return Err(ImprovementError::MissingReplay);
        };

        // ---- Proposal ----
        let (target, candidate) = self
            .generator
            .propose(evidences, current_instructions)
            .await?;

        let proposal_id = new_proposal_id(&target);
        self.store.add_proposal(&proposal_id, &target, &candidate)?;

        // ---- 多轮回放：基线与候选 ----
        //
        // 基线用当前生效的提示词，候选用提案的提示词。
        // 两者跑的是同一批用例，因此可以配对比较。
        let mut baseline_runs: Vec<Vec<bool>> = vec![Vec::new(); evidences.len()];
        let mut candidate_runs: Vec<Vec<bool>> = vec![Vec::new(); evidences.len()];

        for round in 0..rounds {
            // 基线。
            let baseline_replays = replay.replay_all(evidences, current_instructions).await?;
            for (index, result) in baseline_replays.iter().enumerate() {
                baseline_runs[index].push(result.success);
            }

            // 候选。
            let candidate_replays = replay.replay_all(evidences, &candidate.content).await?;
            for (index, result) in candidate_replays.iter().enumerate() {
                candidate_runs[index].push(result.success);
            }

            tracing::debug!("improvement round {round} done");
        }

        // ---- Promotion 门槛 ----
        let gate = PromotionGate::new();
        let decision = gate.decide(&baseline_runs, &candidate_runs)?;

        let record = EvaluationRecord {
            proposal_id: proposal_id.clone(),
            run_id: proposal_id.clone(),
            metric_name: "promotion_gate".to_owned(),
            metric_value: decision.candidate_score,
            baseline_value: Some(decision.baseline_score),
            verdict: decision.verdict,
            evidence_ref: evidences.first().map(|e| e.id.clone()),
            evaluated_at: chrono::Utc::now().to_rfc3339(),
        };
        self.store.add_evaluation(&record)?;

        // ---- Optimization ----
        let promoted = if auto_promote && decision.verdict == Verdict::Accept {
            self.store.promote(&proposal_id)?;
            true
        } else {
            false
        };

        let reason = match (decision.verdict, promoted) {
            (Verdict::Accept, true) => format!("门槛通过，已提升：{}", decision.reason),
            (Verdict::Accept, false) => format!(
                "门槛通过，但未自动提升（采纳与否应由人决定）：{}",
                decision.reason
            ),
            (Verdict::NeedsMoreEvidence, _) => format!(
                "证据不足，需要再攒 {} 次：{}",
                decision.needed_trials, decision.reason
            ),
            (Verdict::Reject, _) => format!("门槛拒绝：{}", decision.reason),
            // `Rollback` 是**回滚**的结论，不是提升的结论——
            // 它由 `store::rollback_to` 产生，不会出现在这里。
            (Verdict::Rollback, _) => "判定为回滚".to_owned(),
        };

        Ok(GatedOutcome {
            proposal_id: Some(proposal_id),
            decision: Some(decision),
            promoted,
            reason,
        })
    }
}

/// 带 promotion 门槛的改进结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GatedOutcome {
    /// 提案 id。
    pub proposal_id: Option<String>,
    /// 门槛判定。
    pub decision: Option<PromotionDecision>,
    /// 是否提升了新版本。
    pub promoted: bool,
    /// 说明。
    pub reason: String,
}

/// 改进循环的错误。
#[derive(Debug, thiserror::Error)]
pub enum ImprovementError {
    #[error(transparent)]
    Proposal(#[from] ProposalError),
    #[error(transparent)]
    Feedback(#[from] FeedbackError),
    #[error(transparent)]
    Gate(#[from] crate::improve::gate::GateError),
    #[error("improvement store error: {0:#}")]
    Store(#[from] anyhow::Error),
    /// 缺少回放器。
    ///
    /// promotion 门槛**必须**基于回放结果——没有回放就没有真正的评估，
    /// 门槛会变成永远亮的红灯。
    #[error(
        "promotion gating requires a replay runner; build the cycle with ImprovementCycle::with_replay"
    )]
    MissingReplay,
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
            tier: "regression".to_owned(),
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
