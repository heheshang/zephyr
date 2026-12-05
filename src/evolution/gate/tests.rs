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

/// 构造一组「每条用例是否可靠（全对）」可控的指标。
///
/// `reliable` 给出每条用例在基线/候选里的可靠性标记，
/// 用来精确控制 McNemar 的「修复 / 退化」配对数。
fn metrics_with_reliability(genome_id: &str, reliable: &[bool], answer: f64) -> AggregateMetrics {
    let per_case = reliable
        .iter()
        .enumerate()
        .map(|(index, ok)| CaseAggregate {
            case_id: format!("c{index}"),
            tier: "regression".to_owned(),
            trials: 3,
            passes: if *ok { 3 } else { 0 },
            pass_at_1: if *ok { 1.0 } else { 0.0 },
            pass_k: if *ok { 1.0 } else { 0.0 },
            answer_accuracy: answer,
            tool_accuracy: answer,
            chain_score: answer,
            mean_latency_ms: 100,
            mean_total_tokens: 1000,
            tools_called: Vec::new(),
            tools_called_all: Vec::new(),
        })
        .collect::<Vec<_>>();
    let pass = reliable.iter().filter(|ok| **ok).count() as f64 / reliable.len() as f64;
    AggregateMetrics {
        genome_id: genome_id.to_owned(),
        trials: 3,
        case_count: reliable.len(),
        answer_accuracy: answer,
        tool_accuracy: answer,
        chain_score: answer,
        pass_rate: pass,
        pass_k_rate: pass,
        regression_pass_k: pass,
        latency_p50_ms: 100,
        latency_p95_ms: 200,
        mean_total_tokens: 1000,
        mean_cost_usd: None,
        token_breakdown: Default::default(),
        per_case,
    }
}

#[test]
fn a_candidate_that_regresses_a_case_is_rejected() {
    // 基线可靠、候选不可靠 → 退化 → 拒绝（证据充分，确实更差）。
    let baseline = metrics_with_reliability("base", &[true, true], 1.0);
    let candidate = metrics_with_reliability("cand", &[true, false], 1.0);
    let decision = decide(&baseline, &candidate, 3);
    assert!(
        matches!(decision, Decision::Reject { .. }),
        "有退化必须拒绝，实际：{}",
        decision.reason()
    );
}

#[test]
fn a_flat_candidate_is_rejected_because_holding_even_is_not_improvement() {
    // 两条都可靠、候选一条都没修 → 持平 → 拒绝。
    let baseline = metrics_with_reliability("base", &[true, true], 1.0);
    let candidate = metrics_with_reliability("cand", &[true, true], 1.0);
    let decision = decide(&baseline, &candidate, 3);
    assert!(
        matches!(decision, Decision::Reject { .. }),
        "持平必须拒绝，实际：{}",
        decision.reason()
    );
    assert!(
        decision.reason().contains("持平不算改进"),
        "理由必须说清是「持平」而不是「更差」：{}",
        decision.reason()
    );
}

#[test]
fn an_improvement_without_significance_needs_more_evidence() {
    // 关键一档：候选修好了 1 条用例，但 McNemar 不显著（p=1.000）。
    //
    // 这**不是**「没变好」——它是「变好了但证据不足」。
    // 报成 reject 会让「有希望但样本不够」与「完全没进展」混在一起，
    // 改进循环就不知道该去攒证据还是该放弃这条线索。
    let baseline = metrics_with_reliability("base", &[false, true], 1.0);
    let candidate = metrics_with_reliability("cand", &[true, true], 1.0);
    let decision = decide(&baseline, &candidate, 3);
    assert!(
        matches!(decision, Decision::NeedsMoreEvidence { .. }),
        "修复但不显著必须是「证据不足」，实际：{}",
        decision.reason()
    );
}

#[test]
fn a_significant_improvement_is_accepted() {
    // 修复 6 条 → McNemar p=0.031 < 0.05 → 通过。
    let baseline_reliable = [false, false, false, false, false, false, true, true];
    let candidate_reliable = [true, true, true, true, true, true, true, true];
    let baseline = metrics_with_reliability("base", &baseline_reliable, 1.0);
    let candidate = metrics_with_reliability("cand", &candidate_reliable, 1.0);
    let decision = decide(&baseline, &candidate, 3);
    assert!(
        decision.is_accept(),
        "显著提升必须通过，实际：{}",
        decision.reason()
    );
}

#[test]
fn the_three_verdicts_have_distinguishable_labels() {
    // 「拒绝」与「证据不足」在界面上必须可区分——
    // 否则用户看到的都是「没通过」，无法判断该攒证据还是该放弃。
    assert_eq!(
        Decision::Accept {
            reason: String::new()
        }
        .verdict_label(),
        "[通过]"
    );
    assert_eq!(
        Decision::Reject {
            reason: String::new()
        }
        .verdict_label(),
        "[拒绝]"
    );
    assert_eq!(
        Decision::NeedsMoreEvidence {
            reason: String::new()
        }
        .verdict_label(),
        "[证据不足]"
    );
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

/// 构造一条指定用例的指标（用于 holdout 判定）。
fn metrics_with_case_quality(
    genome_id: &str,
    case_id: &str,
    quality: f64,
    visible_quality: f64,
) -> AggregateMetrics {
    let mut result = metrics(genome_id, visible_quality);
    result.per_case[0].case_id = case_id.to_owned();
    result.per_case[0].answer_accuracy = quality;
    result.per_case[0].tool_accuracy = quality;
    result.per_case[0].chain_score = quality;
    result.per_case[1].case_id = "visible".to_owned();
    result.per_case[1].answer_accuracy = visible_quality;
    result.per_case[1].tool_accuracy = visible_quality;
    result.per_case[1].chain_score = visible_quality;
    result
}

#[test]
fn a_candidate_that_degrades_the_holdout_is_rejected() {
    // 「可见集大胜、隐藏集完败」是过拟合的典型形态。
    // 总体提升会被可见集（占 80%）掩盖，
    // 所以必须在 holdout 上**单独**判。
    let baseline = metrics_with_case_quality("base", "holdout-case", 0.8, 0.8);
    let candidate = metrics_with_case_quality("cand", "holdout-case", 0.2, 1.0);
    let holdout_ids = std::collections::BTreeSet::from(["holdout-case".to_owned()]);

    let decision = decide_holdout(&baseline, &candidate, &holdout_ids);

    let Some(Decision::Reject { reason }) = decision else {
        panic!("隐藏集劣化必须被拒绝，实际：{decision:?}");
    };
    assert!(
        reason.contains("隐藏测试集劣化"),
        "拒绝理由要指向隐藏集：{reason}"
    );
}

#[test]
fn a_candidate_that_holds_the_holdout_is_not_rejected() {
    // holdout 的作用是**检验**「规则是不是只对可见集有效」，
    // 不是提供额外信息——所以口径是「不得劣化」，
    // 不要求 holdout 也改善（样本只有 1 条时改善与否几乎全是噪声）。
    let baseline = metrics_with_case_quality("base", "holdout-case", 0.8, 0.8);
    let candidate = metrics_with_case_quality("cand", "holdout-case", 0.9, 1.0);
    let holdout_ids = std::collections::BTreeSet::from(["holdout-case".to_owned()]);

    assert!(decide_holdout(&baseline, &candidate, &holdout_ids).is_none());
}

#[test]
fn no_holdout_means_no_holdout_verdict() {
    // 切分关闭（比例 0）时，不该凭空造出判定。
    let baseline = metrics("base", 1.0);
    let candidate = metrics("cand", 0.0);
    assert!(decide_holdout(&baseline, &candidate, &Default::default()).is_none());
}

#[test]
fn missing_holdout_data_is_not_treated_as_degradation() {
    // 数据缺失 ≠ 已判定劣化。
    // 拒绝会把「评估没覆盖到 holdout」误报成「候选过拟合」。
    let baseline = metrics("base", 1.0);
    let candidate = metrics("cand", 0.0);
    let holdout_ids = std::collections::BTreeSet::from(["not-evaluated".to_owned()]);

    assert!(decide_holdout(&baseline, &candidate, &holdout_ids).is_none());
}
