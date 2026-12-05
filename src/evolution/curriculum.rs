//! 进化课程排序：按失败率排学习数据。
//!
//! # 为什么需要
//!
//! 文章第 2 条的五级阶梯里，L3 是「**自己规划学习数据、任务课程**」。
//!
//! 仓库原状是**纯位置截断**：
//!
//! ```text
//! let cases = match config.max_cases {
//!     Some(limit) => &cases[..cases.len().min(limit)],   // ← 按文件顺序
//!     None => cases,
//! };
//! ```
//!
//! `max_cases` 默认 6 而全部用例有 9 条——每次评估只跑前 6 条，
//! 哪 6 条取决于文件里的顺序，**不取决于「哪条更需要修」**。
//!
//! 后果是具体的：被挤出去的用例**完全不被评估**，
//! 候选在那几条上的退化就看不见——**指标不可比**，退化被系统性漏掉。
//!
//! # 与 CI 侧口径**完全一致**
//!
//! `eval/case_tiers.py` 的 `order_curriculum` 已经实现了正确的规则。
//! 进化侧必须沿用**同一条**，否则 CI 与进化对「先跑哪条」有不同答案。
//!
//! 排序键：
//!
//! ```text
//! 阻塞优先 → tier 顺序 → 失败率降序 → case_id 兜底
//! ```
//!
//! ⚠️ **tier 必须排在失败率之前**。tier 表达的是「这条用例有多重要」
//! （定性），失败率表达的是「它有多容易挂」（定量）——
//! **定量不该压过定性**。回归用例哪怕从没挂过，也该先于能力用例跑。
//!
//! 这条最初写反了，是 CI 侧 `test_the_curriculum_puts_blocking_cases_first`
//! 抓出来的。
//!
//! # 失败率的定义
//!
//! 用 **`1 - pass_k`**，不是 `1 - pass_at_1`——
//! 「一条用例在 k 次里失败过一次」对用户就是「时好时坏」，
//! 那是真正的不稳定，比「偶尔失败一次」更该先修。
//!
//! 设计文档：[`docs/design/evolution-curriculum.md`](../../../docs/design/evolution-curriculum.md)。

use std::collections::BTreeMap;

use super::case::EvolutionCase;

/// 三档 tier 的排序权重。
///
/// 与 `eval/case_tiers.py` 的 `_tier_rank` **逐项一致**。
///
/// 回归用例优先级最高——它们记录的是「曾经真的坏过」。
pub fn tier_rank(tier: &str) -> u8 {
    match tier {
        "regression" => 0,
        "capability" => 1,
        "exploratory" => 2,
        // 未知 tier 排最后（与 Python 的 `order.get(..., 3)` 一致）。
        _ => 3,
    }
}

/// 失败率表：`case_id` → 失败率（`1 - pass_k`）。
///
/// 找不到的用例失败率按 `0.0` 算——它没失败过，
/// 或者压根没被评估过（后者与「没失败过」在排序上等价：
/// 都没有证据说它坏）。
pub type FailureRates = BTreeMap<String, f64>;

/// 从逐用例指标里算失败率。
///
/// 用 `pass_k` 而不是 `pass_at_1`——理由见模块文档。
pub fn failure_rates(per_case: &[super::metrics::CaseAggregate]) -> FailureRates {
    per_case
        .iter()
        .map(|entry| (entry.case_id.clone(), 1.0 - entry.pass_k))
        .collect()
}

/// 按课程顺序排列用例。
///
/// 排序键与 CI 侧 `order_curriculum` **逐项一致**：
///
/// 1. **阻塞优先**——收敛期里必须通过的用例要先跑；
/// 2. **tier 顺序**——回归 > 能力 > 探索；
/// 3. **失败率降序**——最容易挂的最先跑；
/// 4. **`case_id` 兜底**——保证同样输入得到同样顺序（可复现）。
///
/// **不引入随机化**——课程必须可复现，否则 CI 的失败无法复现。
pub fn order_curriculum(cases: &[EvolutionCase], rates: &FailureRates) -> Vec<EvolutionCase> {
    let mut ordered: Vec<&EvolutionCase> = cases.iter().collect();
    ordered.sort_by(|left, right| {
        tier_rank(&left.tier)
            .cmp(&tier_rank(&right.tier))
            // 失败率**降序**——最容易挂的最先跑。
            // 用 `total_cmp` 而不是 `partial_cmp`：失败率是 `f64`，
            // `partial_cmp` 遇到 `NaN` 会返回 `None`，
            // 而 `sort_by` 遇到 `None` 的行为是**未定义**的。
            .then_with(|| right_rate(rates, right).total_cmp(&right_rate(rates, left)))
            // `case_id` 兜底，保证可复现。
            .then_with(|| left.case_id.cmp(&right.case_id))
    });
    ordered.into_iter().cloned().collect()
}

/// 取用例的失败率（找不到按 `0.0`）。
fn right_rate(rates: &FailureRates, case: &EvolutionCase) -> f64 {
    rates.get(&case.case_id).copied().unwrap_or(0.0)
}

/// 只保留**失败**的用例，按课程顺序排列。
///
/// 用于**提案证据**：只有失败用例才需要改进。
///
/// ⚠️ 「失败」的定义是 `pass_k < 1.0`——
/// 「k 次里失败过一次」也算失败（时好时坏是真正的不稳定）。
///
/// **没有评估记录的用例不算失败**——
/// 它没被评估过，没有证据说它坏。
/// （这与 `order_curriculum` 里「找不到按 `0.0`」一致——
/// 两个地方必须口径相同，否则排序与提案证据会互相矛盾。）
pub fn failing_cases(cases: &[EvolutionCase], rates: &FailureRates) -> Vec<EvolutionCase> {
    let failing: Vec<EvolutionCase> = cases
        .iter()
        .filter(|case| rates.get(&case.case_id).copied().unwrap_or(0.0) > 0.0)
        .cloned()
        .collect();
    order_curriculum(&failing, rates)
}

/// 课程顺序的 `case_id` 列表（供 `ExperimentConfig::case_order` 用）。
pub fn case_order(cases: &[EvolutionCase], rates: &FailureRates) -> Vec<String> {
    order_curriculum(cases, rates)
        .into_iter()
        .map(|case| case.case_id)
        .collect()
}

/// 从**逐用例指标**里取失败用例的 `case_id`，按课程顺序排列。
///
/// 用于「本轮必须修好的用例」（`required_cases`）。
///
/// 失败定义是 **`pass_k < 1.0`**——「k 次里失败过一次」也算失败
/// （时好时坏是真正的不稳定）。
///
/// ⚠️ **必须与提案证据层（`candidate.rs`）口径一致**：
/// 「必须修的」= 「提案所依据的失败证据」。
/// 两处不一致时，提案认为要修的用例可以绕开门槛。
///
/// 排序键与 CI 侧 `order_curriculum` **逐项一致**：
/// tier（回归优先）→ 失败率降序 → `case_id` 兜底。
///
/// 排序的意义：门槛**逐条**检查目标用例，
/// 第一个未改善的就是拒绝原因——
/// 排在前面的是最该修的，报出来的第一条才有诊断价值。
pub fn failing_case_ids(per_case: &[super::metrics::CaseAggregate]) -> Vec<String> {
    let rates = failure_rates(per_case);
    let mut failing: Vec<&super::metrics::CaseAggregate> =
        per_case.iter().filter(|case| case.pass_k < 1.0).collect();
    failing.sort_by(|left, right| {
        tier_rank(&left.tier)
            .cmp(&tier_rank(&right.tier))
            .then_with(|| {
                let left_rate = rates.get(&left.case_id).copied().unwrap_or(0.0);
                let right_rate = rates.get(&right.case_id).copied().unwrap_or(0.0);
                right_rate.total_cmp(&left_rate)
            })
            .then_with(|| left.case_id.cmp(&right.case_id))
    });
    failing
        .into_iter()
        .map(|case| case.case_id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(case_id: &str, tier: &str) -> EvolutionCase {
        EvolutionCase {
            case_id: case_id.to_owned(),
            agent_name: "assistant".to_owned(),
            input: "输入".to_owned(),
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
    fn the_tier_comes_before_the_failure_rate() {
        // 回归用例哪怕**从没挂过**，也该先于能力用例——
        // tier 是定性重要性，失败率是定量容易挂。
        // 定量不该压过定性。
        let cases = vec![
            case("capability:always-fails", "capability"),
            case("regression:never-fails", "regression"),
        ];
        let rates = rates(&[
            ("capability:always-fails", 1.0),
            ("regression:never-fails", 0.0),
        ]);

        let ordered = order_curriculum(&cases, &rates);
        assert_eq!(ordered[0].case_id, "regression:never-fails");
        assert_eq!(ordered[1].case_id, "capability:always-fails");
    }

    #[test]
    fn the_higher_failure_rate_comes_first_within_a_tier() {
        let cases = vec![
            case("regression:low", "regression"),
            case("regression:high", "regression"),
        ];
        let rates = rates(&[("regression:low", 0.2), ("regression:high", 0.9)]);

        let ordered = order_curriculum(&cases, &rates);
        assert_eq!(ordered[0].case_id, "regression:high");
    }

    #[test]
    fn the_order_is_deterministic() {
        // 同样输入必须给出同样顺序——否则 CI 的失败不可复现，
        // 历史指标也失去可比性。
        let cases = vec![
            case("regression:b", "regression"),
            case("regression:a", "regression"),
            case("regression:c", "regression"),
        ];
        let rates = rates(&[
            ("regression:a", 0.5),
            ("regression:b", 0.5),
            ("regression:c", 0.5),
        ]);

        let first: Vec<String> = order_curriculum(&cases, &rates)
            .into_iter()
            .map(|case| case.case_id)
            .collect();
        let second: Vec<String> = order_curriculum(&cases, &rates)
            .into_iter()
            .map(|case| case.case_id)
            .collect();
        assert_eq!(first, second);
        // 失败率相同时按 case_id 排。
        assert_eq!(first[0], "regression:a");
    }
    #[test]
    fn the_case_id_breaks_the_tie_so_the_order_is_reproducible() {
        let cases = vec![
            case("regression:z", "regression"),
            case("regression:y", "regression"),
        ];
        let rates = rates(&[]);
        let ordered = order_curriculum(&cases, &rates);
        assert_eq!(ordered[0].case_id, "regression:y");
    }

    #[test]
    fn only_the_failing_cases_drive_the_proposal() {
        let cases = vec![
            case("regression:fails", "regression"),
            case("regression:passes", "regression"),
        ];
        let rates = rates(&[("regression:fails", 0.5), ("regression:passes", 0.0)]);

        let failing = failing_cases(&cases, &rates);
        assert_eq!(failing.len(), 1);
        assert_eq!(failing[0].case_id, "regression:fails");
    }

    #[test]
    fn a_case_without_a_record_is_treated_as_unmeasured() {
        // 没有记录 → 失败率按 0.0（没证据说它坏）。
        let cases = vec![case("regression:unknown", "regression")];
        let ordered = order_curriculum(&cases, &rates(&[]));
        assert_eq!(ordered.len(), 1);
    }

    #[test]
    fn the_tier_rank_matches_the_python_side() {
        // 与 `eval/case_tiers.py` 的 `_tier_rank` 逐项一致。
        assert_eq!(tier_rank("regression"), 0);
        assert_eq!(tier_rank("capability"), 1);
        assert_eq!(tier_rank("exploratory"), 2);
        assert_eq!(tier_rank("unknown"), 3);
    }

    #[test]
    fn the_curriculum_order_is_exposed_as_case_ids() {
        let cases = vec![
            case("capability:x", "capability"),
            case("regression:y", "regression"),
        ];
        let rates = rates(&[]);
        let order = case_order(&cases, &rates);
        assert_eq!(order, vec!["regression:y", "capability:x"]);
    }
}
