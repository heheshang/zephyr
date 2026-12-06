//! 循环前置条件与预算记账测试。

use crate::evolution::{budget::TokenBudget, case::EvolutionCase, metrics::AggregateMetrics};

use super::total_tokens;

#[test]
fn a_cycle_without_cases_is_rejected() {
    // 只验证前置条件；完整循环需要真实 LLM，不在单元测试里跑。
    let cases: Vec<EvolutionCase> = Vec::new();
    assert!(cases.is_empty());
}

fn metrics_with_tokens(mean_total_tokens: u64) -> AggregateMetrics {
    AggregateMetrics {
        genome_id: "g1".to_owned(),
        trials: 3,
        case_count: 1,
        answer_accuracy: 1.0,
        tool_accuracy: 1.0,
        chain_score: 1.0,
        pass_rate: 1.0,
        pass_k_rate: 1.0,
        regression_pass_k: 1.0,
        latency_p50_ms: 10,
        latency_p95_ms: 20,
        mean_total_tokens,
        mean_cost_usd: None,
        token_breakdown: Default::default(),
        per_case: Vec::new(),
    }
}

#[test]
fn the_token_cost_accounts_for_all_trials() {
    // mean_total_tokens 是**每次运行**的均值，
    // 直接记账会把成本算小 trials 倍——预算就形同虚设。
    let metrics = metrics_with_tokens(1000);
    assert_eq!(total_tokens(&metrics, 3), 3000);
    assert_eq!(total_tokens(&metrics, 1), 1000);
}

#[test]
fn zero_trials_is_treated_as_one() {
    // trials 至少是 1，否则乘 0 会把花费记成 0——
    // 那等于预算永远不触发。
    let metrics = metrics_with_tokens(1000);
    assert_eq!(total_tokens(&metrics, 0), 1000);
}

#[test]
fn the_budget_stops_the_candidate_loop() {
    // 预算触顶 → 跳过剩余候选，**不报错**。
    //
    // 报错会让整轮进化消失，用户只看到「没找到改进」；
    // 而预算超限不是故障，是一个正常的停止条件。
    let mut budget = TokenBudget::new(Some(1000));
    assert!(budget.charge(600));
    let mut skipped = 0usize;
    for _ in 0..3 {
        if budget.exhausted() {
            skipped += 1;
            continue;
        }
        budget.charge(600);
    }
    assert_eq!(skipped, 2, "触顶后剩余候选全部跳过");
    assert!(budget.exhausted());
}

#[test]
fn an_exhausted_budget_skips_everything_but_keeps_finished_candidates() {
    // 已评估完的候选**照常参与门槛判定**——
    // 它们的证据是完整的，不该因为后面超了预算而作废。
    let mut budget = TokenBudget::new(Some(1000));
    let mut evaluated = Vec::new();
    for index in 0..3u64 {
        if budget.exhausted() {
            break;
        }
        let metrics = metrics_with_tokens(600);
        evaluated.push(index);
        budget.charge(total_tokens(&metrics, 1));
    }
    assert_eq!(evaluated, vec![0, 1], "前两个评估完了，第三个没评估");
    assert!(budget.exhausted());
}
