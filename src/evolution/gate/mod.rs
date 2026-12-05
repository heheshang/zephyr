//! 多目标门槛：回答准确率优先，工具/链路/延迟/token/成本作为约束。
//!
//! 全自动进化意味着门槛必须**保守**：任何硬指标退化都直接拒绝，
//! 只有"更好且没有明显变差"才接受。样本不足时明确返回
//! `NeedsMoreEvidence`，不拿噪音改系统。

use serde::{Deserialize, Serialize};

use crate::evolution::metrics::AggregateMetrics;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Decision {
    Accept { reason: String },
    Reject { reason: String },
    NeedsMoreEvidence { reason: String },
}

impl Decision {
    pub fn is_accept(&self) -> bool {
        matches!(self, Self::Accept { .. })
    }

    /// 是否是**明确拒绝**（区别于「证据不足」）。
    ///
    /// 遗忘机制只对明确拒绝生效：`needs_more_evidence` 是「还不知道」，
    /// 不是「已知有害」。LLM 有采样随机性，同一条规则可能这次没生效、
    /// 下次生效——按「证据不足」就删，会把还在起作用的东西删掉。
    pub fn is_reject(&self) -> bool {
        matches!(self, Self::Reject { .. })
    }

    /// 三档结论的短标签，用于把「拒绝」与「证据不足」区分开。
    ///
    /// 这两档**必须**在界面上可区分：
    /// 「候选变好了但证据不足」与「候选没变好」是两种完全不同的下一步——
    /// 前者该去攒更多证据，后者该放弃这条线索。混成一句
    /// 「不比基线更好」会把两者都记成"没进展"，改进循环就不知道往哪走。
    pub fn verdict_label(&self) -> &'static str {
        match self {
            Self::Accept { .. } => "[通过]",
            Self::Reject { .. } => "[拒绝]",
            Self::NeedsMoreEvidence { .. } => "[证据不足]",
        }
    }

    pub fn reason(&self) -> &str {
        match self {
            Self::Accept { reason }
            | Self::Reject { reason }
            | Self::NeedsMoreEvidence { reason } => reason,
        }
    }
}

mod guards;
mod holdout;
mod rollback;
mod stats;
mod targets;
mod verdict;

#[cfg(test)]
mod tests;

pub use holdout::decide_holdout;
pub use rollback::should_rollback;
pub use stats::mcnemar_exact;

/// 判定候选是否优于基线（不要求特定用例改善）。
pub fn decide(
    baseline: &AggregateMetrics,
    candidate: &AggregateMetrics,
    min_trials: usize,
) -> Decision {
    decide_with_targets(baseline, candidate, min_trials, &[])
}

/// 判定候选是否优于基线，并要求指定目标用例至少有改善。
///
/// `required_cases` 通常来自本轮触发的**失败证据**（全部 tier 的
/// `pass_k < 1.0` 用例，按课程顺序）。候选必须让这些用例的
/// **pass^k** 高于基线，否则拒绝。
pub fn decide_with_targets(
    baseline: &AggregateMetrics,
    candidate: &AggregateMetrics,
    min_trials: usize,
    required_cases: &[String],
) -> Decision {
    if candidate.case_count < 2 || candidate.trials < min_trials {
        return Decision::NeedsMoreEvidence {
            reason: format!(
                "样本不足：cases={} trials={}（要求 cases>=2, trials>={min_trials}）",
                candidate.case_count, candidate.trials
            ),
        };
    }

    if let Err(decision) = targets::check(baseline, candidate, required_cases) {
        return decision;
    }
    if let Err(decision) = guards::check(baseline, candidate) {
        return decision;
    }

    let (improved, regressed) = stats::paired_counts(baseline, candidate);
    let p_value = stats::mcnemar_exact(regressed, improved);
    verdict::decide(baseline, candidate, improved, regressed, p_value)
}
