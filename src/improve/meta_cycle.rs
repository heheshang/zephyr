//! 元改进循环：让改进机制自己也能被改进。
//!
//! # 这一层回答的问题
//!
//! 「改进机制自己变好了吗？」
//!
//! RSI 综述对递归进展的判据是 \(\Phi_k\) 发生变化：
//! 提案机制 \(P_k\) / 执行环境 \(E_k\) / 验证器 \(V_k\) /
//! 更新策略 \(U_k\) / 资源分配规则 \(B_k\)。
//!
//! 本模块只开放 **\(P_k\)**（提案提示词）与 **\(B_k\)**（预算），
//! 其余三项保持人工门控。
//!
//! # 关键设计：元改进必须**跑过普通改进**才能评估
//!
//! 这是本模块最重要的一条约束。
//!
//! 「提案机制变好了」是什么意思？它的意思是：
//! **用新提案机制跑出来的候选，比用旧机制跑出来的更好。**
//!
//! 所以元改进的评估流程是：
//!
//! ```text
//!   元改进候选（新的提案提示词 / 预算）
//!        │
//!        ▼
//!   用它跑一整轮普通改进 ──▶ 得到候选质量指标
//!        │
//!        ▼
//!   与基线（默认提案提示词）的候选质量对比
//!        │
//!        ▼
//!   门槛判定 → 三档结论
//! ```
//!
//! 没有跑过普通改进，就无从判断提案机制变好了还是变坏了。
//! 这意味着元改进的评估**天然昂贵**——它要跑完整轮次。
//!
//! # 为什么元改进**一律不自动生效**
//!
//! 见 [`crate::improve::meta::MetaTargetKind::allows_auto_promote`]：
//! 能被自动采纳的元改进，会让"改进通过了门槛"在下一轮变成
//! "改进自己声明自己通过"——裁判给自己发奖牌。
//!
//! 所以本模块**根本不提供**自动提升路径。
//!
//! # 提案质量怎么量化
//!
//! 用**候选的可验证性**作为代理指标：
//!
//! - 候选是否通过了 [`crate::improve::target::validate`]（有证据、理由提及证据）；
//! - 候选的回放是否通过判定；
//! - 候选是否带来净改善（由 promotion 门槛判定）。
//!
//! 前两项是**过程指标**（提案是否合规），
//! 第三项是**结果指标**（提案是否有用）。
//! 只有结果指标才能作为「机制变好了」的证据——
//! 过程指标变好但结果没变好，说明只是"提案更花哨了"。

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::improve::{
    cycle::{ImprovementCycle, ImprovementOutcome},
    evidence::Evidence,
    meta::{MetaTarget, MetaTargetKind},
    meta_store::MetaStore,
    store::Verdict,
};

/// 元改进的结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetaOutcome {
    /// 元目标。
    pub target: MetaTarget,
    /// 提案 id。
    pub proposal_id: Option<String>,
    /// 是否已提升（元改进永不自动提升，这里只反映人工确认后的调用）。
    pub promoted: bool,
    /// 结论。
    pub verdict: Option<Verdict>,
    /// 理由。
    pub reason: String,
}

/// 候选质量指标。
///
/// # 为什么要有这个结构
///
/// 「提案机制变好了」需要一个**可比较的数字**。
/// 这个数字由普通改进循环产出——具体是候选的回放通过情况。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ProposalQuality {
    /// 提出的候选数。
    pub proposals: usize,
    /// 通过校验的候选数（有证据、理由提及证据）。
    pub valid: usize,
    /// 通过回放判定的候选数。
    pub passed: usize,
}

impl ProposalQuality {
    /// 合规率：通过的校验占比。
    pub fn validity_rate(&self) -> f64 {
        if self.proposals == 0 {
            return 0.0;
        }
        self.valid as f64 / self.proposals as f64
    }

    /// 有效率：通过回放判定的占比。
    pub fn pass_rate(&self) -> f64 {
        if self.proposals == 0 {
            return 0.0;
        }
        self.passed as f64 / self.proposals as f64
    }
}

/// 元改进循环。
pub struct MetaCycle {
    /// 元状态仓库。
    meta_store: Arc<MetaStore>,
    /// 用来跑对照实验的普通改进循环。
    ///
    /// 构造它时用**基线**提案提示词；评估候选时用**元候选**的提示词。
    inner: ImprovementCycle,
}

impl MetaCycle {
    /// 组装元改进循环。
    ///
    /// `inner` 必须是**用基线提案提示词**构造的普通改进循环——
    /// 它代表"改进机制现在的样子"。
    pub fn new(meta_store: Arc<MetaStore>, inner: ImprovementCycle) -> Self {
        Self { meta_store, inner }
    }

    /// 评估一个元改进候选。
    ///
    /// # 参数
    ///
    /// - `target`：元目标。
    /// - `candidate_content`：候选内容（新的提案模板或预算值）。
    /// - `rationale`：改动理由——必须提及证据。
    /// - `evidence_refs`：证据引用。
    /// - `evidences`：用于跑对照实验的失败证据。
    /// - `current_instructions`：被改进 agent 当前的提示词。
    ///
    /// # 判定
    ///
    /// 候选必须**严格优于**基线的提案质量，否则判 `Reject`。
    /// 样本不足（提案数为 0）判 `NeedsMoreEvidence`。
    ///
    /// # 返回
    ///
    /// 元改进结果。**永远不自动提升**。
    pub async fn evaluate(
        &self,
        target: &MetaTarget,
        candidate_content: &str,
        rationale: &str,
        evidence_refs: &[String],
        evidences: &[Evidence],
        current_instructions: &str,
    ) -> Result<MetaOutcome, anyhow::Error> {
        // 元改进候选也要满足「有证据、理由提及证据」的基本要求。
        let candidate = crate::improve::target::Candidate {
            content: candidate_content.to_owned(),
            rationale: rationale.to_owned(),
            evidence_refs: evidence_refs.to_vec(),
            parent_version: None,
        };
        crate::improve::target::validate(&candidate)?;

        let proposal_id = format!("meta-{}", target.kind.as_str());
        self.meta_store.add_proposal(
            &proposal_id,
            target,
            candidate_content,
            rationale,
            evidence_refs,
            None,
        )?;

        // ---- 预算目标：提前返回 ----
        //
        // 预算不影响提案质量——它影响的是**成本**。
        // 这里必须在跑对照实验**之前**返回：否则会白白花一次 LLM 调用
        // 去评估一个注定判不了的东西。
        if target.kind == MetaTargetKind::Budget {
            return Ok(MetaOutcome {
                target: target.clone(),
                proposal_id: Some(proposal_id),
                promoted: false,
                verdict: Some(Verdict::NeedsMoreEvidence),
                reason: "预算目标不改变提案质量，需要用成本指标单独评估".to_owned(),
            });
        }

        // ---- 对照实验 ----
        //
        // 基线：现有改进机制（`inner` 用的就是基线提示词）。
        let baseline = self
            .inner
            .run(evidences, current_instructions, false)
            .await?;

        // 候选：用元候选的提案模板重跑。
        //
        // 这里 **clone** 基线循环再换模板——对照实验需要两个循环并存：
        // 基线用旧模板，候选用新模板。
        let candidate_cycle = self.inner.clone().with_proposal_template(candidate_content);
        let candidate_outcome = candidate_cycle
            .run(evidences, current_instructions, false)
            .await?;
        let candidate_quality = quality_of(&candidate_outcome);

        let baseline_quality = quality_of(&baseline);

        // ---- 判定 ----
        let verdict = if candidate_quality.proposals == 0 || baseline_quality.proposals == 0 {
            Verdict::NeedsMoreEvidence
        } else if candidate_quality.pass_rate() > baseline_quality.pass_rate() {
            Verdict::Accept
        } else {
            Verdict::Reject
        };

        let reason = format!(
            "基线提案有效率 {:.2}（{}/{}），候选 {:.2}（{}/{}）",
            baseline_quality.pass_rate(),
            baseline_quality.passed,
            baseline_quality.proposals,
            candidate_quality.pass_rate(),
            candidate_quality.passed,
            candidate_quality.proposals,
        );

        Ok(MetaOutcome {
            target: target.clone(),
            proposal_id: Some(proposal_id),
            promoted: false,
            verdict: Some(verdict),
            reason,
        })
    }
}

/// 从改进结果里提取提案质量。
fn quality_of(outcome: &ImprovementOutcome) -> ProposalQuality {
    let proposals = usize::from(outcome.proposal_id.is_some());
    let passed = usize::from(
        outcome
            .feedback
            .as_ref()
            .map(|feedback| feedback.passed)
            .unwrap_or(false),
    );

    ProposalQuality {
        proposals,
        // 候选通过了校验才会走到这一步——`run` 内部已经校验过。
        valid: proposals,
        passed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::improve::evidence::EvidenceKind;

    fn evidence() -> Evidence {
        Evidence {
            id: "case-1".to_owned(),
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

    #[test]
    fn a_quality_with_no_proposals_has_zero_rates() {
        let quality = ProposalQuality {
            proposals: 0,
            valid: 0,
            passed: 0,
        };
        assert_eq!(quality.validity_rate(), 0.0);
        assert_eq!(quality.pass_rate(), 0.0);
    }

    #[test]
    fn rates_are_computed_over_proposals() {
        let quality = ProposalQuality {
            proposals: 4,
            valid: 4,
            passed: 3,
        };
        assert_eq!(quality.validity_rate(), 1.0);
        assert_eq!(quality.pass_rate(), 0.75);
    }

    #[tokio::test]
    async fn a_meta_candidate_without_evidence_is_rejected() -> anyhow::Result<()> {
        let store = Arc::new(MetaStore::open(":memory:")?);
        let inner = ImprovementCycle::new(
            Arc::new(crate::improve::store::ImprovementStore::open(":memory:")?),
            crate::improve::proposal::ProposalGenerator::new("test-model"),
            crate::improve::feedback::FeedbackRunner::new(),
        );
        let cycle = MetaCycle::new(store, inner);

        // 没有证据引用 → 校验失败。
        let result = cycle
            .evaluate(
                &MetaTarget::proposal_prompt("default"),
                "新的模板",
                "因为提案质量不够高",
                &[],
                &[evidence()],
                "当前提示词",
            )
            .await;
        assert!(result.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn a_budget_target_is_reported_as_needing_its_own_metric() -> anyhow::Result<()> {
        // 预算不改变提案质量——如实报"需要单独评估"，
        // 而不是编一个数字出来。
        let store = Arc::new(MetaStore::open(":memory:")?);
        let inner = ImprovementCycle::new(
            Arc::new(crate::improve::store::ImprovementStore::open(":memory:")?),
            crate::improve::proposal::ProposalGenerator::new("test-model"),
            crate::improve::feedback::FeedbackRunner::new(),
        );
        let cycle = MetaCycle::new(store, inner);

        let outcome = cycle
            .evaluate(
                &MetaTarget::budget("default"),
                "5",
                "因为 case-1 需要更多轮次",
                &["case-1".to_owned()],
                &[evidence()],
                "当前提示词",
            )
            .await?;

        assert_eq!(outcome.verdict, Some(Verdict::NeedsMoreEvidence));
        assert!(!outcome.promoted);
        assert!(outcome.reason.contains("成本指标"));
        Ok(())
    }
}
