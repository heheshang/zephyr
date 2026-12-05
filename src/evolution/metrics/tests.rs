use std::collections::BTreeMap;

use crate::eval::OutcomeSnapshot;
use crate::evolution::case::EvolutionCase;

use super::*;

fn case() -> EvolutionCase {
    EvolutionCase {
        case_id: "c1".to_owned(),
        agent_name: "math".to_owned(),
        input: "1+1".to_owned(),
        expected_tools: vec!["calculator".to_owned()],
        expected_tool_arguments: BTreeMap::new(),
        expected_outcome_facts: BTreeMap::new(),
        success_criteria: None,
        tier: "regression".to_owned(),
    }
}

fn call(name: &str) -> ToolCall {
    ToolCall {
        name: name.to_owned(),
        arguments: serde_json::json!({}),
        success: true,
    }
}

/// 一条带自由文本入参（检索 query）的用例。
fn search_case() -> EvolutionCase {
    let mut case = case();
    case.expected_tools = vec!["search_knowledge".to_owned()];
    case.expected_tool_arguments = BTreeMap::from([(
        "search_knowledge".to_owned(),
        serde_json::json!({"query": "向量索引 关键词召回"}),
    )]);
    case
}

#[test]
fn a_more_specific_query_still_covers_the_expected_terms() {
    // 真实进化记录：42 次运行答案全对，却因查询词措辞不同被判 tool_accuracy=0，
    // 从第 4 代起这条用例永远过不了门槛。覆盖判定让它重新能被评价。
    let case = search_case();
    let calls = vec![ToolCall {
        name: "search_knowledge".to_owned(),
        arguments: serde_json::json!({"query": "向量索引构建方法 关键词召回技术"}),
        success: true,
    }];
    assert_eq!(tool_accuracy(&case, &calls), 1.0);
}

#[test]
fn a_query_that_drops_the_expected_terms_still_fails() {
    // 放宽的是「措辞」，不是「内容」：丢掉期望里的词照样判失败。
    let case = search_case();
    let calls = vec![ToolCall {
        name: "search_knowledge".to_owned(),
        arguments: serde_json::json!({"query": "向量索引"}),
        success: true,
    }];
    assert_eq!(tool_accuracy(&case, &calls), 0.0);
}

#[test]
fn structured_arguments_still_require_exact_equality() {
    // 数字是「不同的计算」，不能因为「差不多」就放过。
    let mut case = case();
    case.expected_tools = vec!["calculator".to_owned()];
    case.expected_tool_arguments = BTreeMap::from([(
        "calculator".to_owned(),
        serde_json::json!({"first_number": 2, "second_number": 2}),
    )]);
    let calls = vec![ToolCall {
        name: "calculator".to_owned(),
        arguments: serde_json::json!({"first_number": 2, "second_number": 3}),
        success: true,
    }];
    assert_eq!(tool_accuracy(&case, &calls), 0.0);
}

#[test]
fn an_exactly_matching_query_passes() {
    let case = search_case();
    let calls = vec![ToolCall {
        name: "search_knowledge".to_owned(),
        arguments: serde_json::json!({"query": "向量索引 关键词召回"}),
        success: true,
    }];
    assert_eq!(tool_accuracy(&case, &calls), 1.0);
}

#[test]
fn a_missing_argument_is_a_failure() {
    let case = search_case();
    let calls = vec![ToolCall {
        name: "search_knowledge".to_owned(),
        arguments: serde_json::json!({}),
        success: true,
    }];
    assert_eq!(tool_accuracy(&case, &calls), 0.0);
}

fn candidate(quality: f64, latency: u64, tokens: u64) -> AggregateMetrics {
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
        latency_p50_ms: latency,
        latency_p95_ms: latency,
        mean_total_tokens: tokens,
        mean_cost_usd: None,
        token_breakdown: Default::default(),
        per_case: Vec::new(),
    }
}

#[test]
fn pareto_prefers_a_dominating_candidate() {
    let a = candidate(0.8, 100, 1000);
    let b = candidate(0.9, 90, 900);
    assert!(b.dominates(&a));
    assert!(!a.dominates(&b));
    let best = pareto_best(&[&a, &b]).unwrap();
    assert_eq!(best.genome_id, "g");
    assert_eq!(best.answer_accuracy, 0.9);
}

#[test]
fn pareto_keeps_tradeoffs_on_the_front() {
    let fast = candidate(0.8, 50, 500);
    let accurate = candidate(0.9, 200, 2000);
    assert!(!fast.dominates(&accurate));
    assert!(!accurate.dominates(&fast));
    let best = pareto_best(&[&fast, &accurate]).unwrap();
    // 两者都在前沿，按综合质量选准确率更高的。
    assert_eq!(best.answer_accuracy, 0.9);
}

#[test]
fn missing_tool_lowers_accuracy() {
    assert_eq!(tool_accuracy(&case(), &[call("web_search")]), 0.0);
    assert_eq!(tool_accuracy(&case(), &[call("calculator")]), 1.0);
}

#[test]
fn chain_score_rewards_expected_order() {
    let calls = [call("calculator"), call("calculator")];
    assert!((chain_score(&case(), &calls) - 2.0 / 3.0).abs() < 1e-9);
    let calls = [call("calculator"), call("web_search")];
    assert!(chain_score(&case(), &calls) < 1.0);
}

#[test]
fn tools_called_all_is_the_intersection_across_trials() {
    let case = case();
    let mut run1 = RunOutcome {
        case_id: case.case_id.clone(),
        output: "4".to_owned(),
        tools_called: vec![call("calculator")],
        latency_ms: 10,
        input_tokens: 1,
        output_tokens: 1,
        steps: 1,
        success: true,
        error: None,
        outcome: OutcomeSnapshot::empty(),
        judged: Some(true),
        judge_reason: None,
        token_breakdown: Default::default(),
    };
    let run2 = RunOutcome {
        tools_called: Vec::new(),
        ..run1.clone()
    };
    run1.judged = Some(true);
    let metrics = vec![
        evaluate_case("g", &case, 0, &run1),
        evaluate_case("g", &case, 1, &run2),
    ];
    let agg = aggregate("g", &metrics);
    assert_eq!(agg.per_case[0].tools_called, vec!["calculator".to_owned()]);
    assert!(
        agg.per_case[0].tools_called_all.is_empty(),
        "有一次没调用，就不算每次都调用"
    );
}

#[test]
fn pass_k_requires_all_trials() {
    let case = case();
    let mut runs = Vec::new();
    for trial in 0..3 {
        let run = RunOutcome {
            case_id: case.case_id.clone(),
            output: String::new(),
            tools_called: vec![call("calculator")],
            latency_ms: 10,
            input_tokens: 1,
            output_tokens: 1,
            steps: 1,
            success: true,
            error: None,
            outcome: OutcomeSnapshot::empty(),
            judged: Some(trial != 2),
            judge_reason: None,
            token_breakdown: Default::default(),
        };
        runs.push(evaluate_case("g", &case, trial, &run));
    }
    let agg = aggregate("g", &runs);
    assert_eq!(agg.per_case[0].pass_at_1, 2.0 / 3.0);
    assert_eq!(agg.per_case[0].pass_k, 0.0);
}
