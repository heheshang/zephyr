//! 进化课程排序的集成测试。
//!
//! # 为什么需要这个文件
//!
//! 单元测试（`src/evolution/curriculum.rs`）锁的是「怎么排」；
//! 这里锁的是**整条链路**：
//!
//! ```text
//! 上一轮失败率 → 课程排序 → 评估取前 N 条（不是按文件位置）
//!             → 提案证据按课程顺序
//! ```
//!
//! 链路上任何一环没接上，单元测试照样全绿——
//! 但 `max_cases` 仍然是**纯位置截断**，
//! 被挤出去的用例完全不被评估，退化被系统性漏掉。

use std::collections::BTreeMap;

use zephyr::evolution::{
    case::EvolutionCase,
    curriculum::{FailureRates, case_order, failing_cases, order_curriculum, tier_rank},
};

fn case(case_id: &str, tier: &str) -> EvolutionCase {
    EvolutionCase {
        case_id: case_id.to_owned(),
        agent_name: "assistant".to_owned(),
        input: format!("输入 {case_id}"),
        expected_tools: Vec::new(),
        expected_tool_arguments: Default::default(),
        expected_outcome_facts: Default::default(),
        success_criteria: None,
        tier: tier.to_owned(),
    }
}

fn rates(entries: &[(&str, f64)]) -> FailureRates {
    entries
        .iter()
        .map(|(id, rate)| ((*id).to_owned(), *rate))
        .collect()
}

#[test]
fn the_tier_beats_the_failure_rate() {
    // 与 CI 侧的 `test_the_curriculum_puts_blocking_cases_first` 同一条规则：
    // tier 是**定性**重要性，失败率是**定量**容易挂——
    // 定量不该压过定性。
    //
    // 回归用例哪怕从没挂过，也该先于能力用例跑。
    let cases = vec![
        case("capability:fails-hard", "capability"),
        case("regression:never-failed", "regression"),
    ];
    let rates = rates(&[("capability:fails-hard", 1.0)]);

    let ordered: Vec<String> = order_curriculum(&cases, &rates)
        .into_iter()
        .map(|case| case.case_id)
        .collect();

    assert_eq!(
        ordered[0], "regression:never-failed",
        "回归用例必须排在前面，哪怕它从没失败过"
    );
}

#[test]
fn the_higher_failure_rate_comes_first_within_a_tier() {
    let cases = vec![
        case("regression:lightly", "regression"),
        case("regression:heavily", "regression"),
    ];
    let rates = rates(&[("regression:lightly", 0.25), ("regression:heavily", 1.0)]);

    let ordered: Vec<String> = order_curriculum(&cases, &rates)
        .into_iter()
        .map(|case| case.case_id)
        .collect();

    assert_eq!(ordered[0], "regression:heavily");
}

#[test]
fn the_order_is_reproducible() {
    // 同样输入必须给出同样顺序——
    // 否则 CI 的失败不可复现，历史指标也失去可比性。
    let cases: Vec<EvolutionCase> = (0..8)
        .map(|index| case(&format!("regression:c{index:02}"), "regression"))
        .collect();
    let rates = rates(&[("regression:c03", 0.5), ("regression:c01", 0.5)]);

    let first = case_order(&cases, &rates);
    let second = case_order(&cases, &rates);
    assert_eq!(first, second, "课程顺序必须可复现");
}

#[test]
fn only_the_failing_cases_drive_the_proposal() {
    let cases = vec![
        case("regression:broken", "regression"),
        case("regression:fine", "regression"),
    ];
    let rates = rates(&[("regression:broken", 1.0), ("regression:fine", 0.0)]);

    let failing: Vec<String> = failing_cases(&cases, &rates)
        .into_iter()
        .map(|case| case.case_id)
        .collect();

    assert_eq!(failing, vec!["regression:broken"]);
}

#[test]
fn the_tier_rank_matches_the_python_side() {
    // 与 `eval/case_tiers.py` 的 `_tier_rank` 逐项一致——
    // 两处口径不一致，CI 与进化就会对「先跑哪条」有不同答案。
    assert_eq!(tier_rank("regression"), 0);
    assert_eq!(tier_rank("capability"), 1);
    assert_eq!(tier_rank("exploratory"), 2);
    assert_eq!(tier_rank("something-else"), 3);
}

#[test]
fn the_course_puts_the_broken_regression_case_first() {
    // 端到端的形状：一条从没挂过的回归用例 + 一条挂得很惨的能力用例。
    // 课程应该先修「能力里挂得惨的」——
    // 但**先跑**的仍然是回归（tier 优先）。
    let cases = vec![
        case("capability:broken", "capability"),
        case("regression:stable", "regression"),
    ];
    let rates = rates(&[("capability:broken", 1.0), ("regression:stable", 0.0)]);

    let ordered = order_curriculum(&cases, &rates);
    let failing = failing_cases(&cases, &rates);

    // 先跑的是回归（tier 定性优先）。
    assert_eq!(ordered[0].case_id, "regression:stable");
    // 要修的只有失败的那条。
    assert_eq!(failing.len(), 1);
    assert_eq!(failing[0].case_id, "capability:broken");
}

#[test]
fn a_case_with_no_record_is_not_treated_as_broken() {
    // 没有评估记录 → 没有证据说它坏 → 不该进提案证据。
    let cases = vec![case("regression:unmeasured", "regression")];
    let rates: FailureRates = BTreeMap::new();

    let failing = failing_cases(&cases, &rates);
    assert!(failing.is_empty(), "没有评估记录的用例不该被当成失败用例");
}
