//! 隐藏测试集（Reward Hacking 防线）的集成测试。
//!
//! # 为什么需要这个文件
//!
//! 单元测试（`src/evolution/holdout.rs`、`src/evolution/gate.rs`）
//! 锁的是切分与判定本身；这里锁的是**整条链路**：
//!
//! ```text
//! 切分 → 提案者只看到可见集 → holdout 仍参与基线与候选评估
//!      → holdout 劣化则硬否决
//! ```
//!
//! 链路上任何一环没接上，单元测试照样全绿——
//! 但提案者照样能看到 holdout 的失败证据，防线形同虚设。

use std::collections::BTreeSet;

use zephyr::evolution::{
    case::{EvolutionCase, load_default_cases},
    gate::decide_holdout,
    holdout::{DEFAULT_HOLDOUT_RATIO, split_cases},
    metrics::{AggregateMetrics, CaseAggregate},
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

fn regression_pool(n: usize) -> Vec<EvolutionCase> {
    (0..n)
        .map(|index| case(&format!("regression:c{index:02}"), "regression"))
        .collect()
}

/// 造一条指定用例的质量分。
fn metrics_with(case_id: &str, quality: f64) -> AggregateMetrics {
    AggregateMetrics {
        genome_id: "g".to_owned(),
        trials: 3,
        case_count: 1,
        answer_accuracy: quality,
        tool_accuracy: quality,
        chain_score: quality,
        pass_rate: quality,
        pass_k_rate: quality,
        regression_pass_k: quality,
        latency_p50_ms: 100,
        latency_p95_ms: 200,
        mean_total_tokens: 1000,
        mean_cost_usd: None,
        token_breakdown: Default::default(),
        per_case: vec![CaseAggregate {
            case_id: case_id.to_owned(),
            tier: "regression".to_owned(),
            trials: 3,
            passes: 3,
            pass_at_1: quality,
            pass_k: quality,
            answer_accuracy: quality,
            tool_accuracy: quality,
            chain_score: quality,
            mean_latency_ms: 100,
            mean_total_tokens: 1000,
            tools_called: Vec::new(),
            tools_called_all: Vec::new(),
        }],
    }
}

#[test]
fn the_proposal_never_sees_the_holdout_failures() {
    // 这是防线的**核心**：提案者的输入里不含 holdout 的失败。
    let pool = regression_pool(10);
    let split = split_cases(&pool, DEFAULT_HOLDOUT_RATIO);

    assert!(!split.holdout.is_empty(), "必须有隐藏集，否则防线形同虚设");
    let visible_ids: BTreeSet<&str> = split
        .visible
        .iter()
        .map(|case| case.case_id.as_str())
        .collect();
    for hidden in &split.holdout {
        assert!(
            !visible_ids.contains(hidden.case_id.as_str()),
            "隐藏用例 {} 不该出现在可见集里",
            hidden.case_id
        );
    }
}

#[test]
fn the_holdout_still_participates_in_the_evaluation() {
    // 「隐藏」= 不参与**提案**，不是不参与判定。
    //
    // 如果 holdout 不参与评估，基线与候选就不在同一批用例上，
    // 指标根本不可比——那样「隐藏」就变成了「排除」，
    // 反而制造了新的不可比。
    let pool = regression_pool(10);
    let split = split_cases(&pool, DEFAULT_HOLDOUT_RATIO);

    assert_eq!(
        split.all().len(),
        pool.len(),
        "判分必须用全集（可见 + 隐藏）"
    );
    assert_eq!(
        split.visible.len() + split.holdout.len(),
        pool.len(),
        "每条用例必须归且仅归一处"
    );
}

#[test]
fn a_candidate_that_degrades_the_holdout_is_rejected() -> anyhow::Result<()> {
    // 「可见集大胜、隐藏集完败」是过拟合的典型形态。
    let pool = regression_pool(10);
    let split = split_cases(&pool, DEFAULT_HOLDOUT_RATIO);
    let hidden_id = split.holdout[0].case_id.clone();

    let baseline = metrics_with(&hidden_id, 0.9);
    let candidate = metrics_with(&hidden_id, 0.2);
    let holdout_ids = split.holdout_ids();

    let decision = decide_holdout(&baseline, &candidate, &holdout_ids);
    let Some(decision) = decision else {
        panic!("隐藏集劣化必须被判定出来");
    };
    assert!(
        decision.reason().contains("隐藏测试集劣化"),
        "拒绝理由要指向隐藏集：{}",
        decision.reason()
    );
    Ok(())
}

#[test]
fn a_candidate_that_holds_the_holdout_passes() {
    let pool = regression_pool(10);
    let split = split_cases(&pool, DEFAULT_HOLDOUT_RATIO);
    let hidden_id = split.holdout[0].case_id.clone();

    let baseline = metrics_with(&hidden_id, 0.8);
    let candidate = metrics_with(&hidden_id, 0.9);

    assert!(
        decide_holdout(&baseline, &candidate, &split.holdout_ids()).is_none(),
        "隐藏集没劣化就不该被判负"
    );
}

#[test]
fn the_real_case_files_can_be_split() -> anyhow::Result<()> {
    // 用真实用例文件跑一遍——夹具通过不代表真实数据通过。
    let cases = load_default_cases()?;
    if cases.is_empty() {
        // 没有用例文件时跳过（不硬失败）。
        return Ok(());
    }
    let split = split_cases(&cases, DEFAULT_HOLDOUT_RATIO);
    assert_eq!(
        split.visible.len() + split.holdout.len(),
        cases.len(),
        "真实用例必须全部归类"
    );
    // 可见集必须非空——提案者还得有东西可看。
    assert!(!split.visible.is_empty());
    Ok(())
}

#[test]
fn the_holdout_can_be_turned_off() {
    // 设 0 关闭切分（env `ZEPHYR_EVOLUTION_HOLDOUT_RATIO=0`）。
    let pool = regression_pool(10);
    let split = split_cases(&pool, 0.0);
    assert!(split.holdout.is_empty());
    assert_eq!(split.visible.len(), pool.len());
}
