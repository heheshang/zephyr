//! 进化目标口径统一的集成测试。
//!
//! # 为什么需要这个文件
//!
//! 「本轮必须修好的用例」（`required_cases`）与
//! 「门槛如何判定候选修好了」（`decide_with_targets`）
//! 必须与**提案证据层**口径一致：
//!
//! ```text
//! 提案证据：pass_k < 1.0（全部 tier）  ←  谁要改进什么
//! 必须修的：pass_k < 1.0（全部 tier）  ←  门槛逼着修什么
//! 门槛判定：pass_k 上升                ←  怎么算修好了
//! ```
//!
//! 三处口径不一致时，会留下两个空隙：
//!
//! ① 提案认为要修的用例**可以绕开门槛**（回归用例失败不在清单里）；
//! ② 候选把 `pass_at_1` 从 0.67 提到 0.75 就能过，
//!    而用例**依然时好时坏**（`pass_k` 仍是 0）。
//!
//! 设计文档：[`docs/design/evolution-target-alignment.md`](../docs/design/evolution-target-alignment.md)。

use zephyr::evolution::{
    curriculum::failing_case_ids,
    gate::decide_with_targets,
    metrics::{AggregateMetrics, CaseAggregate},
};

/// 构造一条用例聚合。
fn case(case_id: &str, tier: &str, trials: usize, passes: usize) -> CaseAggregate {
    CaseAggregate {
        case_id: case_id.to_owned(),
        tier: tier.to_owned(),
        trials,
        passes,
        pass_at_1: passes as f64 / trials as f64,
        pass_k: if passes == trials { 1.0 } else { 0.0 },
        answer_accuracy: 1.0,
        tool_accuracy: 1.0,
        chain_score: 1.0,
        mean_latency_ms: 100,
        mean_total_tokens: 1000,
        tools_called: Vec::new(),
        tools_called_all: Vec::new(),
    }
}

/// 构造一份聚合指标。
fn aggregate(cases: Vec<CaseAggregate>) -> AggregateMetrics {
    let case_count = cases.len();
    let trials = cases.first().map(|c| c.trials).unwrap_or(1);
    AggregateMetrics {
        genome_id: "g".to_owned(),
        trials,
        case_count,
        answer_accuracy: 1.0,
        tool_accuracy: 1.0,
        chain_score: 1.0,
        pass_rate: 1.0,
        pass_k_rate: 1.0,
        regression_pass_k: 1.0,
        latency_p50_ms: 100,
        latency_p95_ms: 200,
        mean_total_tokens: 1000,
        mean_cost_usd: None,
        token_breakdown: Default::default(),
        per_case: cases,
    }
}

#[test]
fn a_failing_regression_case_is_a_required_target() {
    // 回归用例失败**必须**进「必须修」清单。
    //
    // 原状是 `tier == "capability"`，回归用例被排除——
    // 门槛的整体 `regression_pass_k` 检查是**均值**口径，
    // 会掩盖单条退化。
    let metrics = aggregate(vec![
        case("regression:broken", "regression", 3, 1),
        case("capability:fine", "capability", 3, 3),
    ]);

    let required = failing_case_ids(&metrics.per_case);
    assert_eq!(
        required,
        vec!["regression:broken"],
        "回归用例失败必须进目标清单，不能被 capability 过滤漏掉"
    );
}

#[test]
fn a_capability_failure_is_still_a_required_target() {
    let metrics = aggregate(vec![case("capability:broken", "capability", 3, 1)]);
    let required = failing_case_ids(&metrics.per_case);
    assert_eq!(required, vec!["capability:broken"]);
}

#[test]
fn a_passing_case_is_not_a_required_target() {
    let metrics = aggregate(vec![case("regression:fine", "regression", 3, 3)]);
    let required = failing_case_ids(&metrics.per_case);
    assert!(
        required.is_empty(),
        "通过的用例不该进目标清单（否则门槛逼着修没坏的东西）"
    );
}

#[test]
fn an_unstable_case_counts_as_failing() {
    // 3 次里对 2 次 → `pass_at_1 = 0.67`（看起来「还行」）
    //                      `pass_k = 0`（**时好时坏**）
    //
    // 「k 次里失败过一次」对用户就是「时好时坏」——
    // 它必须算失败，进目标清单。
    let metrics = aggregate(vec![case("regression:flaky", "regression", 3, 2)]);
    let required = failing_case_ids(&metrics.per_case);
    assert_eq!(
        required,
        vec!["regression:flaky"],
        "时好时坏的用例必须算失败（用 pass_k 口径，不是 pass_at_1）"
    );
}

#[test]
fn the_required_targets_are_ordered_by_the_curriculum() {
    // 回归优先于能力（tier 是定性重要性，压过失败率这个定量项）。
    let metrics = aggregate(vec![
        case("capability:broken", "capability", 3, 0),
        case("regression:flaky", "regression", 3, 2),
    ]);

    let required = failing_case_ids(&metrics.per_case);
    assert_eq!(
        required,
        vec!["regression:flaky", "capability:broken"],
        "回归用例必须排在前面"
    );
}

#[test]
fn the_gate_rejects_a_candidate_that_raised_pass_at_1_but_not_pass_k() {
    // ⚠️ 这条是**核心性质**。
    //
    // 基线：3 次里对 2 次（`pass_at_1 = 0.67`，`pass_k = 0`）
    // 候选：3 次里对 3 次…… 等等，这是真修好了。
    //
    // 这里构造的是更隐蔽的情形：候选把 `pass_at_1` 从 0.67 提到 0.75
    // （4 次里对 3 次），但 `pass_k` **仍是 0**——
    // 用例依然时好时坏。
    //
    // 用 `pass_at_1` 比较的门槛会让它通过；用 `pass_k` 的门槛必须拒绝。
    let baseline = aggregate(vec![
        case("regression:flaky", "regression", 3, 2),
        case("regression:other", "regression", 3, 3),
    ]);
    let candidate = aggregate(vec![
        case("regression:flaky", "regression", 4, 3),
        case("regression:other", "regression", 4, 4),
    ]);

    let decision = decide_with_targets(&baseline, &candidate, 1, &["regression:flaky".to_owned()]);
    assert!(
        !decision.is_accept(),
        "pass_at_1 上升但 pass_k 仍为 0（依然时好时坏）→ 必须拒绝，实际是 {decision:?}"
    );
}

#[test]
fn the_gate_accepts_a_candidate_that_made_the_target_stable() {
    // 目标用例从「3 次里对 2 次」变成「3 次全对」——
    // `pass_k` 从 0 变成 1，**真的修好了**。
    //
    // ⚠️ 但**「目标用例修好了」不等于「整体通过门槛」**：
    // McNemar 配对检验要求修复数量显著（1 条不够，p=1.000）。
    // 门槛是三档的：样本不足 → `needs_more_evidence`，
    // 修复数不显著 → 也是 `needs_more_evidence`。
    //
    // 所以这里断言的是「**不是拒绝**」——
    // 目标用例的判定已经过关，剩下的交给统计显著性。
    let baseline = aggregate(vec![
        case("regression:flaky", "regression", 3, 2),
        case("regression:other", "regression", 3, 3),
    ]);
    let candidate = aggregate(vec![
        case("regression:flaky", "regression", 3, 3),
        case("regression:other", "regression", 3, 3),
    ]);

    let decision = decide_with_targets(&baseline, &candidate, 1, &["regression:flaky".to_owned()]);
    assert!(
        !decision.is_reject(),
        "目标用例变稳定（pass_k 0 -> 1）不该被拒，实际是 {decision:?}"
    );
    assert!(
        !decision.reason().contains("未改善"),
        "拒绝原因不应是「目标用例未改善」，实际是：{}",
        decision.reason()
    );
}

#[test]
fn the_gate_needs_more_evidence_when_the_fix_count_is_not_significant() {
    // 修好了 1 条 → McNemar 不显著（p=1.000）→ `needs_more_evidence`。
    //
    // 这与「样本不足必须单列一档」是同一件事：
    // 当成「通过」→ 用噪音改系统，循环变成随机游走；
    // 当成「拒绝」→ 证据永远攒不够，循环永远不前进。
    // 正确做法是**明确承认「不知道」**。
    let baseline = aggregate(vec![
        case("regression:flaky", "regression", 3, 2),
        case("regression:other", "regression", 3, 3),
    ]);
    let candidate = aggregate(vec![
        case("regression:flaky", "regression", 3, 3),
        case("regression:other", "regression", 3, 3),
    ]);

    let decision = decide_with_targets(&baseline, &candidate, 1, &["regression:flaky".to_owned()]);
    assert!(
        matches!(
            decision,
            zephyr::evolution::gate::Decision::NeedsMoreEvidence { .. }
        ),
        "修复 1 条不够显著 → 应报「证据不足」，实际是 {decision:?}"
    );
}

#[test]
fn the_gate_rejects_a_candidate_that_left_the_target_failing() {
    // 其它用例都变好、目标用例**没变**——典型的「假进化」。
    let baseline = aggregate(vec![
        case("regression:target", "regression", 3, 0),
        case("regression:other", "regression", 3, 3),
    ]);
    let candidate = aggregate(vec![
        case("regression:target", "regression", 3, 0),
        case("regression:other", "regression", 3, 3),
    ]);

    let decision = decide_with_targets(&baseline, &candidate, 1, &["regression:target".to_owned()]);
    assert!(
        !decision.is_accept(),
        "目标用例没改善 → 必须拒绝（哪怕其它用例在涨），实际是 {decision:?}"
    );
}

#[test]
fn the_gate_reports_the_first_unimproved_target() {
    // 门槛**逐条**检查目标用例，所以清单顺序有诊断价值：
    // 报出来的第一条应该是**最该修**的那条（课程顺序：回归优先）。
    let baseline = aggregate(vec![
        case("regression:broken", "regression", 3, 0),
        case("capability:broken", "capability", 3, 0),
    ]);
    let candidate = aggregate(vec![
        case("regression:broken", "regression", 3, 0),
        case("capability:broken", "capability", 3, 0),
    ]);

    let decision = decide_with_targets(
        &baseline,
        &candidate,
        1,
        &[
            "regression:broken".to_owned(),
            "capability:broken".to_owned(),
        ],
    );
    let reason = decision.reason();
    assert!(
        reason.contains("regression:broken"),
        "拒绝原因应指向第一个未改善的目标用例，实际是：{reason}"
    );
}
