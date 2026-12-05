use crate::constant::CALCULATOR_TOOL_NAME;

use super::*;
use crate::evolution::{
    genome::{AgentGenome, Genome},
    metrics::{AggregateMetrics, CaseAggregate},
};

fn genome() -> Genome {
    let mut agents = BTreeMap::new();
    agents.insert(
        "math".to_owned(),
        AgentGenome {
            agent: "math".to_owned(),
            instructions: vec!["math".to_owned()],
            model: "qwen-plus".to_owned(),
            max_steps: 6,
            max_tokens: 2048,
            temperature: None,
            available_tools: [CALCULATOR_TOOL_NAME.to_owned(), "web_search".to_owned()]
                .into_iter()
                .collect(),
            enabled_tools: Some([CALCULATOR_TOOL_NAME.to_owned(), "web_search".to_owned()].into()),
            tool_chain: Vec::new(),
            evolved_hints: Vec::new(),
        },
    );
    Genome {
        id: "genesis".to_owned(),
        parent_id: None,
        generation: 0,
        created_at: String::new(),
        rationale: String::new(),
        evidence: Vec::new(),
        cost: Default::default(),
        agents,
    }
}

fn case(id: &str) -> EvolutionCase {
    EvolutionCase {
        case_id: id.to_owned(),
        agent_name: "math".to_owned(),
        input: "1+1".to_owned(),
        expected_tools: vec![CALCULATOR_TOOL_NAME.to_owned()],
        expected_tool_arguments: Default::default(),
        expected_outcome_facts: Default::default(),
        success_criteria: None,
        tier: "regression".to_owned(),
    }
}

fn case_metrics(id: &str, pass: bool, tools: &[&str]) -> CaseAggregate {
    CaseAggregate {
        case_id: id.to_owned(),
        tier: "regression".to_owned(),
        trials: 3,
        passes: if pass { 3 } else { 0 },
        pass_at_1: if pass { 1.0 } else { 0.0 },
        pass_k: if pass { 1.0 } else { 0.0 },
        answer_accuracy: if pass { 1.0 } else { 0.0 },
        tool_accuracy: if pass { 1.0 } else { 0.0 },
        chain_score: if pass { 1.0 } else { 0.0 },
        mean_latency_ms: 100,
        mean_total_tokens: 1000,
        tools_called: tools.iter().map(|tool| (*tool).to_owned()).collect(),
        tools_called_all: tools.iter().map(|tool| (*tool).to_owned()).collect(),
    }
}

fn metrics(per_case: Vec<CaseAggregate>) -> AggregateMetrics {
    AggregateMetrics {
        genome_id: "genesis".to_owned(),
        trials: 3,
        case_count: per_case.len(),
        answer_accuracy: 0.0,
        tool_accuracy: 0.0,
        chain_score: 0.0,
        pass_rate: 0.0,
        pass_k_rate: 0.0,
        regression_pass_k: 0.0,
        latency_p50_ms: 100,
        latency_p95_ms: 200,
        mean_total_tokens: 1000,
        mean_cost_usd: None,
        token_breakdown: Default::default(),
        per_case,
    }
}

fn generate(cases: Vec<EvolutionCase>, metrics: AggregateMetrics) -> Vec<Candidate> {
    generate_candidates(
        &genome(),
        &metrics,
        &cases,
        &[ModelSpec {
            id: "qwen-turbo".to_owned(),
            input_per_mtok: None,
            output_per_mtok: None,
            notes: String::new(),
        }],
        12,
        1,
    )
}

fn two_agent_genome() -> Genome {
    let assistant = AgentGenome {
        agent: "assistant".to_owned(),
        instructions: vec!["assistant".to_owned()],
        model: "qwen-plus".to_owned(),
        max_steps: 24,
        max_tokens: 2048,
        temperature: None,
        available_tools: ["reflection".to_owned()].into_iter().collect(),
        enabled_tools: Some(["reflection".to_owned()].into_iter().collect()),
        tool_chain: Vec::new(),
        evolved_hints: Vec::new(),
    };
    let math = AgentGenome {
        agent: "math".to_owned(),
        instructions: vec!["math".to_owned()],
        model: "qwen-plus".to_owned(),
        max_steps: 6,
        max_tokens: 2048,
        temperature: None,
        available_tools: [CALCULATOR_TOOL_NAME.to_owned()].into_iter().collect(),
        enabled_tools: Some([CALCULATOR_TOOL_NAME.to_owned()].into_iter().collect()),
        tool_chain: Vec::new(),
        evolved_hints: Vec::new(),
    };
    Genome {
        id: "genesis".to_owned(),
        parent_id: None,
        generation: 0,
        created_at: String::new(),
        rationale: String::new(),
        evidence: Vec::new(),
        cost: Default::default(),
        agents: [
            ("assistant".to_owned(), assistant),
            ("math".to_owned(), math),
        ]
        .into_iter()
        .collect(),
    }
}

#[test]
fn the_deterministic_path_and_the_genome_agree_on_tool_ownership() {
    // 工具归属只有一份定义。确定性候选与 LLM 提案若对同一工具
    // 给出不同 owner，会产出互相矛盾的规则——两条路径都会因此失准。
    let genome = two_agent_genome();
    assert_eq!(
        tool_owner(&genome, "assistant", CALCULATOR_TOOL_NAME),
        genome.tool_owner("assistant", CALCULATOR_TOOL_NAME)
    );
    assert_eq!(
        tool_owner(&genome, "assistant", "reflection"),
        genome.tool_owner("assistant", "reflection")
    );
}

#[test]
fn tool_hints_are_ownership_aware_and_do_not_embed_case_text() {
    let case = EvolutionCase {
        case_id: "cap".to_owned(),
        agent_name: "assistant".to_owned(),
        input: "计算 2+2".to_owned(),
        expected_tools: vec!["reflection".to_owned(), CALCULATOR_TOOL_NAME.to_owned()],
        expected_tool_arguments: Default::default(),
        expected_outcome_facts: Default::default(),
        success_criteria: None,
        tier: "capability".to_owned(),
    };
    let metrics = metrics(vec![case_metrics("cap", false, &["reflection"])]);
    let candidates = generate_candidates(
        &two_agent_genome(),
        &metrics,
        &[case],
        &[ModelSpec {
            id: "qwen-turbo".to_owned(),
            input_per_mtok: None,
            output_per_mtok: None,
            notes: String::new(),
        }],
        12,
        1,
    );

    let prompt_hints: Vec<&str> = candidates
        .iter()
        .filter(|candidate| candidate.dimension == Dimension::Prompt)
        .flat_map(|candidate| candidate.genome.agents["assistant"].instructions[1..].iter())
        .map(String::as_str)
        .collect();

    assert!(
        prompt_hints.iter().any(|hint| {
            hint.contains("belongs to agent 'math'")
                && hint.contains(CALCULATOR_TOOL_NAME)
                && hint.contains("ANY arithmetic")
                && hint.contains("mental math")
                && hint.contains("overrides")
        }),
        "缺失工具属于 math 时，应生成可覆盖默认策略的 transfer 提示：{prompt_hints:?}"
    );
    assert!(
        prompt_hints.iter().all(|hint| !hint.contains("2+2")),
        "提示不应嵌入用例原文：{prompt_hints:?}"
    );
}

#[test]
fn a_tool_missing_in_one_trial_still_generates_a_hint() {
    let case = EvolutionCase {
        case_id: "cap".to_owned(),
        agent_name: "assistant".to_owned(),
        input: "计算 2+2".to_owned(),
        expected_tools: vec!["reflection".to_owned(), CALCULATOR_TOOL_NAME.to_owned()],
        expected_tool_arguments: Default::default(),
        expected_outcome_facts: Default::default(),
        success_criteria: None,
        tier: "capability".to_owned(),
    };
    let mut case_metrics = case_metrics("cap", false, &["reflection"]);
    // 并集里有 reflection，但并非每次试验都调用。
    case_metrics.tools_called_all.clear();
    let metrics = metrics(vec![case_metrics]);
    let candidates = generate_candidates(
        &two_agent_genome(),
        &metrics,
        &[case],
        &[ModelSpec {
            id: "qwen-turbo".to_owned(),
            input_per_mtok: None,
            output_per_mtok: None,
            notes: String::new(),
        }],
        12,
        1,
    );

    let prompt_hints: Vec<&str> = candidates
        .iter()
        .filter(|candidate| candidate.dimension == Dimension::Prompt)
        .flat_map(|candidate| candidate.genome.agents["assistant"].instructions[1..].iter())
        .map(String::as_str)
        .collect();

    assert!(
        prompt_hints
            .iter()
            .any(|hint| hint.contains("call reflection explicitly")),
        "reflection 只要有一次缺失，就应生成提示：{prompt_hints:?}"
    );
    assert!(
        prompt_hints
            .iter()
            .any(|hint| hint.contains("belongs to agent 'math'")),
        "calculator 属于 math，应生成 transfer 提示：{prompt_hints:?}"
    );
}

#[test]
fn a_green_baseline_still_explores_cost_candidates() {
    let candidates = generate(
        vec![case("c1")],
        metrics(vec![case_metrics("c1", true, &[CALCULATOR_TOOL_NAME])]),
    );
    assert!(
        candidates.iter().any(|c| c.dimension == Dimension::Budget),
        "全部通过时仍应尝试降低预算"
    );
    assert!(
        candidates.iter().any(|c| c.dimension == Dimension::Model),
        "全部通过时仍应尝试更便宜的模型"
    );
    assert!(
        candidates
            .iter()
            .any(|c| c.dimension == Dimension::Cost && c.genome.cost.enable_compaction),
        "全部通过时应尝试启用上下文压缩"
    );
}

#[test]
fn candidates_cover_the_failing_dimensions() {
    let cases = vec![case("c1"), case("c2")];
    let metrics = metrics(vec![
        case_metrics("c1", false, &["web_search"]),
        case_metrics("c2", false, &["web_search"]),
    ]);
    let candidates = generate(cases, metrics);
    assert_eq!(
        candidates
            .iter()
            .filter(|c| c.dimension == Dimension::Prompt)
            .count(),
        3,
        "工具/链路/答案应各生成一个独立提示词候选"
    );
    assert!(
        candidates
            .iter()
            .any(|c| c.dimension == Dimension::ToolPolicy)
    );
    assert!(candidates.iter().any(|c| c.dimension == Dimension::Model));
    assert!(
        candidates
            .iter()
            .any(|c| c.dimension == Dimension::ToolChain)
    );
    assert!(candidates.iter().any(|c| c.dimension == Dimension::Budget));
}

#[test]
fn a_single_failure_is_not_enough_to_disable_a_tool() {
    let candidates = generate(
        vec![case("c1")],
        metrics(vec![case_metrics("c1", false, &["web_search"])]),
    );
    assert!(
        !candidates
            .iter()
            .any(|c| c.dimension == Dimension::ToolPolicy),
        "单条失败证据不应触发工具禁用"
    );
}

#[test]
fn a_tool_proven_in_a_passing_case_is_not_disabled() {
    let candidates = generate(
        vec![case("c1"), case("c2")],
        metrics(vec![
            case_metrics("c1", false, &["web_search"]),
            case_metrics("c2", true, &["web_search"]),
        ]),
    );
    assert!(
        !candidates
            .iter()
            .any(|c| c.dimension == Dimension::ToolPolicy),
        "通过用例中实际用过的工具不得被禁用"
    );
}
