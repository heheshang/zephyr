//! 多目标门槛：回答准确率优先，工具/链路/延迟/token/成本作为约束。
//!
//! 全自动进化意味着门槛必须**保守**：任何硬指标退化都直接拒绝，
//! 只有"更好且没有明显变差"才接受。样本不足时明确返回
//! `NeedsMoreEvidence`，不拿噪音改系统。

use serde::{Deserialize, Serialize};

use super::metrics::{AggregateMetrics, paired_passes};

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

    pub fn reason(&self) -> &str {
        match self {
            Self::Accept { reason }
            | Self::Reject { reason }
            | Self::NeedsMoreEvidence { reason } => reason,
        }
    }
}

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
/// `required_cases` 通常来自本轮触发的 capability 失败用例。候选必须让
/// 这些用例的 **通过率** 高于基线（不要求一次就达到 pass^k=1），否则拒绝。
/// 这防止“靠其他用例的提升通过门槛，但目标问题没修”的假进化。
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

    for case_id in required_cases {
        let baseline_case = baseline
            .per_case
            .iter()
            .find(|case| &case.case_id == case_id);
        let candidate_case = candidate
            .per_case
            .iter()
            .find(|case| &case.case_id == case_id);
        let (Some(baseline_case), Some(candidate_case)) = (baseline_case, candidate_case) else {
            return Decision::Reject {
                reason: format!("目标用例 '{case_id}' 缺少评估数据"),
            };
        };
        if candidate_case.pass_at_1 <= baseline_case.pass_at_1 {
            return Decision::Reject {
                reason: format!(
                    "目标用例 '{case_id}' 未改善：通过率 {:.3} -> {:.3}",
                    baseline_case.pass_at_1, candidate_case.pass_at_1
                ),
            };
        }
    }

    if candidate.regression_pass_k + 0.01 < baseline.regression_pass_k {
        return Decision::Reject {
            reason: format!(
                "回归集 pass^k 下降：{} -> {}",
                baseline.regression_pass_k, candidate.regression_pass_k
            ),
        };
    }
    if candidate.answer_accuracy + 0.02 < baseline.answer_accuracy {
        return Decision::Reject {
            reason: format!(
                "回答准确率下降：{:.3} -> {:.3}",
                baseline.answer_accuracy, candidate.answer_accuracy
            ),
        };
    }
    if candidate.tool_accuracy + 0.02 < baseline.tool_accuracy {
        return Decision::Reject {
            reason: format!(
                "工具准确率下降：{:.3} -> {:.3}",
                baseline.tool_accuracy, candidate.tool_accuracy
            ),
        };
    }
    if candidate.chain_score + 0.05 < baseline.chain_score {
        return Decision::Reject {
            reason: format!(
                "工具链路质量下降：{:.3} -> {:.3}",
                baseline.chain_score, candidate.chain_score
            ),
        };
    }
    if baseline.latency_p50_ms > 0
        && candidate.latency_p50_ms > baseline.latency_p50_ms.saturating_mul(15) / 10 + 250
    {
        return Decision::Reject {
            reason: format!(
                "中位延迟超出预算：{}ms -> {}ms",
                baseline.latency_p50_ms, candidate.latency_p50_ms
            ),
        };
    }
    // p95 只保留一个绝对异常上限，避免一次网络卡死拖垮整个候选。
    if candidate.latency_p95_ms > 60_000 {
        return Decision::Reject {
            reason: format!("p95 延迟超过 60s：{}ms", candidate.latency_p95_ms),
        };
    }
    if baseline.mean_total_tokens > 0
        && candidate.mean_total_tokens > baseline.mean_total_tokens.saturating_mul(13) / 10
    {
        return Decision::Reject {
            reason: format!(
                "token 使用量超出预算：{} -> {}",
                baseline.mean_total_tokens, candidate.mean_total_tokens
            ),
        };
    }
    if let (Some(base_cost), Some(candidate_cost)) =
        (baseline.mean_cost_usd, candidate.mean_cost_usd)
        && candidate_cost > base_cost * 1.30
    {
        return Decision::Reject {
            reason: format!("成本超出预算：${base_cost:.4} -> ${candidate_cost:.4}"),
        };
    }

    let baseline_passes = paired_passes(baseline);
    let candidate_passes = paired_passes(candidate);
    let mut improved = 0usize;
    let mut regressed = 0usize;
    for (case_id, baseline_pass) in &baseline_passes {
        let Some(candidate_pass) = candidate_passes.get(case_id) else {
            continue;
        };
        match (*baseline_pass, *candidate_pass) {
            (false, true) => improved += 1,
            (true, false) => regressed += 1,
            _ => {}
        }
    }
    let p_value = mcnemar_exact(regressed, improved);

    if improved > regressed && p_value < 0.05 {
        return Decision::Accept {
            reason: format!(
                "回答/工具通过数显著提升：修复 {improved}，退化 {regressed}，McNemar p={p_value:.4}"
            ),
        };
    }

    if candidate.tool_accuracy > baseline.tool_accuracy + 0.05
        || candidate.chain_score > baseline.chain_score + 0.05
    {
        return Decision::Accept {
            reason: format!(
                "工具/链路指标提升：工具 {:.3} -> {:.3}，链路 {:.3} -> {:.3}",
                baseline.tool_accuracy,
                candidate.tool_accuracy,
                baseline.chain_score,
                candidate.chain_score
            ),
        };
    }

    // 延迟收益用中位数判定：p95 在小样本下几乎等于最大值，一次网络抖动
    // 就能让“无效果”的候选看起来快了 70%。p95 只作为上限守卫。
    let latency_gain =
        1.0 - candidate.latency_p50_ms as f64 / baseline.latency_p50_ms.max(1) as f64;
    let token_gain =
        1.0 - candidate.mean_total_tokens as f64 / baseline.mean_total_tokens.max(1) as f64;
    let cost_gain = match (baseline.mean_cost_usd, candidate.mean_cost_usd) {
        (Some(base), Some(candidate)) if base > 0.0 => 1.0 - candidate / base,
        _ => 0.0,
    };
    if latency_gain > 0.20 || token_gain > 0.20 || cost_gain > 0.20 {
        return Decision::Accept {
            reason: format!(
                "成本指标改善且无硬指标退化：中位延迟改善 {:.0}%，token 改善 {:.0}%，成本改善 {:.0}%",
                latency_gain * 100.0,
                token_gain * 100.0,
                cost_gain * 100.0
            ),
        };
    }

    Decision::Reject {
        reason: format!(
            "不比基线更好：质量 {:.3} -> {:.3}，修复 {improved} / 退化 {regressed}，p={p_value:.3}",
            baseline.quality_score(),
            candidate.quality_score()
        ),
    }
}

/// 自动回滚判定：当前生效版本相对父版本是否显著退化。
///
/// 只在样本口径一致（case_count / trials 相同）时比较；阈值刻意保守，
/// 避免小样本波动触发回滚。
pub fn should_rollback(parent: Option<&AggregateMetrics>, active: &AggregateMetrics) -> bool {
    let Some(parent) = parent else {
        return false;
    };
    if parent.case_count != active.case_count || parent.trials != active.trials {
        return false;
    }
    let regressed_regression = active.regression_pass_k + 0.20 < parent.regression_pass_k;
    let regressed_answer = active.answer_accuracy + 0.15 < parent.answer_accuracy;
    let regressed_tool = active.tool_accuracy + 0.15 < parent.tool_accuracy;
    regressed_regression || regressed_answer || regressed_tool
}

/// 精确 McNemar 检验（双侧）。
pub fn mcnemar_exact(b: usize, c: usize) -> f64 {
    let n = b + c;
    if n == 0 {
        return 1.0;
    }
    let k = b.min(c);
    let mut tail = 0.0;
    for i in 0..=k {
        tail += choose(n, i) * 0.5f64.powi(n as i32);
    }
    (2.0 * tail).min(1.0)
}

fn choose(n: usize, k: usize) -> f64 {
    let k = k.min(n - k);
    let mut result = 1.0;
    for i in 0..k {
        result *= (n - i) as f64 / (i + 1) as f64;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evolution::metrics::{AggregateMetrics, CaseAggregate};

    fn metrics(genome_id: &str, pass: f64) -> AggregateMetrics {
        AggregateMetrics {
            genome_id: genome_id.to_owned(),
            trials: 3,
            case_count: 2,
            answer_accuracy: pass,
            tool_accuracy: pass,
            chain_score: pass,
            pass_rate: pass,
            pass_k_rate: pass,
            regression_pass_k: pass,
            latency_p50_ms: 100,
            latency_p95_ms: 200,
            mean_total_tokens: 1000,
            mean_cost_usd: None,
            token_breakdown: Default::default(),
            per_case: vec![
                CaseAggregate {
                    case_id: "c1".to_owned(),
                    tier: "regression".to_owned(),
                    trials: 3,
                    passes: if pass > 0.5 { 3 } else { 0 },
                    pass_at_1: pass,
                    pass_k: if pass > 0.5 { 1.0 } else { 0.0 },
                    answer_accuracy: pass,
                    tool_accuracy: pass,
                    chain_score: pass,
                    mean_latency_ms: 100,
                    mean_total_tokens: 1000,
                    tools_called: Vec::new(),
                    tools_called_all: Vec::new(),
                },
                CaseAggregate {
                    case_id: "c2".to_owned(),
                    tier: "regression".to_owned(),
                    trials: 3,
                    passes: if pass > 0.5 { 3 } else { 0 },
                    pass_at_1: pass,
                    pass_k: if pass > 0.5 { 1.0 } else { 0.0 },
                    answer_accuracy: pass,
                    tool_accuracy: pass,
                    chain_score: pass,
                    mean_latency_ms: 100,
                    mean_total_tokens: 1000,
                    tools_called: Vec::new(),
                    tools_called_all: Vec::new(),
                },
            ],
        }
    }

    #[test]
    fn mcnemar_is_one_when_there_are_no_discordant_pairs() {
        assert_eq!(mcnemar_exact(0, 0), 1.0);
    }

    #[test]
    fn six_improved_and_zero_regressed_is_significant() {
        assert!(mcnemar_exact(0, 6) < 0.05);
    }

    #[test]
    fn a_target_case_must_improve_even_if_overall_metrics_do() {
        let baseline = metrics("base", 0.0);
        let mut candidate = metrics("cand", 0.0);
        // 只改善 c2，c1（目标）保持失败。
        let case = &mut candidate.per_case[1];
        case.passes = 3;
        case.pass_at_1 = 1.0;
        case.pass_k = 1.0;
        case.answer_accuracy = 1.0;
        case.tool_accuracy = 1.0;
        case.chain_score = 1.0;
        candidate.answer_accuracy = 0.5;
        candidate.tool_accuracy = 0.5;
        candidate.chain_score = 0.5;

        let decision = decide_with_targets(&baseline, &candidate, 3, &["c1".to_owned()]);
        assert!(
            decision.reason().contains("目标用例"),
            "目标用例未改善时必须拒绝：{}",
            decision.reason()
        );
    }

    #[test]
    fn an_improved_target_is_not_rejected_by_the_target_guard() {
        let baseline = metrics("base", 0.0);
        let candidate = metrics("cand", 1.0);
        let decision = decide_with_targets(&baseline, &candidate, 3, &["c1".to_owned()]);
        assert!(
            !decision.reason().contains("目标用例"),
            "目标用例已改善，不应被目标守卫拒绝：{}",
            decision.reason()
        );
    }

    #[test]
    fn a_p95_outlier_without_median_gain_is_not_accepted() {
        let mut baseline = metrics("base", 1.0);
        baseline.latency_p50_ms = 1_000;
        baseline.latency_p95_ms = 40_000;
        let mut candidate = metrics("cand", 1.0);
        candidate.latency_p50_ms = 900;
        candidate.latency_p95_ms = 9_000;

        let decision = decide(&baseline, &candidate, 3);
        assert!(
            matches!(decision, Decision::Reject { .. }),
            "p95 异常不能掩盖中位数没有改善：{}",
            decision.reason()
        );
    }

    #[test]
    fn a_median_latency_gain_is_accepted() {
        let mut baseline = metrics("base", 1.0);
        baseline.latency_p50_ms = 1_000;
        baseline.latency_p95_ms = 2_000;
        let mut candidate = metrics("cand", 1.0);
        candidate.latency_p50_ms = 700;
        candidate.latency_p95_ms = 1_800;

        let decision = decide(&baseline, &candidate, 3);
        assert!(
            decision.is_accept(),
            "中位延迟改善 30% 应接受：{}",
            decision.reason()
        );
    }

    #[test]
    fn median_latency_budget_is_fifteen_percent_plus_250ms() {
        let mut baseline = metrics("base", 1.0);
        baseline.latency_p50_ms = 1000;
        baseline.latency_p95_ms = 2000;
        let mut candidate = metrics("cand", 1.0);
        candidate.latency_p50_ms = 1700;
        candidate.latency_p95_ms = 2000;
        let decision = decide(&baseline, &candidate, 3);
        assert!(
            !decision.reason().contains("延迟"),
            "1700ms 在 1.5x + 250ms 预算内，不应因延迟拒绝：{}",
            decision.reason()
        );

        candidate.latency_p50_ms = 1800;
        let decision = decide(&baseline, &candidate, 3);
        assert!(
            decision.reason().contains("中位延迟"),
            "1800ms 超出预算，应因中位延迟拒绝：{}",
            decision.reason()
        );
    }

    #[test]
    fn rollback_triggers_only_on_matching_sample_shapes() {
        let parent = metrics("parent", 1.0);
        let mut active = metrics("active", 1.0);
        active.regression_pass_k = 0.5;
        assert!(should_rollback(Some(&parent), &active));

        active.case_count = 3;
        assert!(!should_rollback(Some(&parent), &active));
    }

    #[test]
    fn small_fluctuation_does_not_trigger_rollback() {
        let parent = metrics("parent", 1.0);
        let mut active = metrics("active", 1.0);
        active.tool_accuracy = 0.90;
        assert!(!should_rollback(Some(&parent), &active));
    }

    #[test]
    fn a_regression_is_rejected() {
        let baseline = metrics("base", 1.0);
        let candidate = metrics("cand", 0.0);
        assert!(matches!(
            decide(&baseline, &candidate, 3),
            Decision::Reject { .. }
        ));
    }

    /// 真实进化记录里的那次误判，完整地锁在这里。
    ///
    /// 场景（2026-12-04，第 10 轮）：
    ///
    /// - 确定性候选的 transfer 规则**修好了**目标用例
    ///   （`capability:reflect-before-calc` 0/1 → 1/1）；
    /// - 但回归用例 `regression:calculator-basic` 有一次失败，
    ///   失败理由是 Judge 因为出现了 `transfer_to_agent` 而判负——
    ///   而验收条件只要求「calculator 被调用一次」；
    /// - 于是回归 pass^k 3/3 → 2/3，候选被守卫挡下，**规则永远无法生效**。
    ///
    /// 这个测试锁住「Judge 修正后，候选能通过门槛」这条完整链路：
    /// 它同时覆盖目标守卫、回归守卫与工具指标接受分支。
    #[test]
    fn the_routing_tool_judge_fix_unblocks_the_target_fixing_candidate() {
        // 基线：capability 失败，三条回归全过。
        let mut baseline = metrics("genesis", 1.0);
        baseline.tool_accuracy = 0.875;
        baseline.chain_score = 0.812;
        baseline.per_case[0].tier = "capability".to_owned();
        baseline.per_case[0].passes = 0;
        baseline.per_case[0].pass_at_1 = 0.0;
        baseline.per_case[0].pass_k = 0.0;
        baseline.per_case[0].answer_accuracy = 0.5;
        baseline.per_case[0].tool_accuracy = 0.5;
        baseline.per_case[0].chain_score = 0.667;

        // 候选：capability 修好，回归在 Judge 修正后仍全过。
        let mut candidate = metrics("g1-prompt-fixed", 1.0);
        candidate.tool_accuracy = 1.0;
        candidate.chain_score = 0.917;
        candidate.per_case[0].tier = "capability".to_owned();
        candidate.per_case[0].passes = 3;
        candidate.per_case[0].pass_at_1 = 1.0;
        candidate.per_case[0].pass_k = 1.0;
        candidate.per_case[0].answer_accuracy = 1.0;
        candidate.per_case[0].tool_accuracy = 1.0;
        candidate.per_case[0].chain_score = 1.0;

        let decision = decide_with_targets(&baseline, &candidate, 3, &["c1".to_owned()]);

        assert!(
            decision.is_accept(),
            "修好目标用例且回归无退化的候选必须被接受：{}",
            decision.reason()
        );
    }
}
