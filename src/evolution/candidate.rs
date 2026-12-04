//! 候选生成：六个维度分别生成一个可评估的候选基因组。
//!
//! 候选生成是**确定性的**（除了模型列表来自注册表），不依赖 LLM。
//! 这样在完全自动的循环里，候选数量与成本可控；提示词候选来自证据中的
//! 失败模式，而不是模型自由发挥。

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::{
    case::EvolutionCase,
    genome::{Genome, PROTECTED_TOOLS},
    metrics::AggregateMetrics,
    registry::ModelSpec,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Dimension {
    Prompt,
    Model,
    Budget,
    ToolPolicy,
    ToolChain,
    Temperature,
}

impl Dimension {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Prompt => "prompt",
            Self::Model => "model",
            Self::Budget => "budget",
            Self::ToolPolicy => "tool-policy",
            Self::ToolChain => "tool-chain",
            Self::Temperature => "temperature",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub dimension: Dimension,
    pub genome: Genome,
    pub rationale: String,
    pub evidence: Vec<String>,
}

/// 从基线基因组的失败证据生成候选。
pub fn generate_candidates(
    base: &Genome,
    baseline: &AggregateMetrics,
    cases: &[EvolutionCase],
    registry: &[ModelSpec],
    max: usize,
) -> Vec<Candidate> {
    let case_by_id: HashMap<&str, &EvolutionCase> = cases
        .iter()
        .map(|case| (case.case_id.as_str(), case))
        .collect();
    let failing: Vec<_> = baseline
        .per_case
        .iter()
        .filter(|case| case.pass_k < 1.0)
        .collect();
    if failing.is_empty() {
        return Vec::new();
    }

    let mut agent_evidence: BTreeMap<String, Vec<&super::metrics::CaseAggregate>> = BTreeMap::new();
    for case_metrics in &failing {
        let agent = case_by_id
            .get(case_metrics.case_id.as_str())
            .map(|case| case.agent_name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| base.agents.keys().next().cloned().unwrap_or_default());
        agent_evidence.entry(agent).or_default().push(case_metrics);
    }

    let mut candidates = Vec::new();
    for (agent, failures) in &agent_evidence {
        let Some(gene) = base.agents.get(agent) else {
            continue;
        };
        let evidence: Vec<String> = failures.iter().map(|case| case.case_id.clone()).collect();

        // 1. 提示词：把失败模式写成可执行指引。
        let mut hints = Vec::new();
        for case_metrics in failures {
            if let Some(case) = case_by_id.get(case_metrics.case_id.as_str()) {
                let missing: Vec<&String> = case
                    .expected_tools
                    .iter()
                    .filter(|tool| !case_metrics.tools_called.contains(tool))
                    .collect();
                if !missing.is_empty() {
                    hints.push(format!(
                        "For tasks like '{}', explicitly call: {}.",
                        case.input,
                        missing
                            .iter()
                            .map(|tool| tool.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                if case_metrics.chain_score < 0.8 && !case.expected_tools.is_empty() {
                    hints.push(format!(
                        "Prefer this tool order when applicable: {}.",
                        case.expected_tools.join(" -> ")
                    ));
                }
                if case_metrics.answer_accuracy < 0.5 {
                    hints.push(format!(
                        "Before finishing '{}', verify the answer against the task requirements.",
                        case.input
                    ));
                }
            }
        }
        hints.sort();
        hints.dedup();
        if !hints.is_empty() {
            let mut genome = base.clone();
            if let Some(target) = genome.agents.get_mut(agent) {
                // 提示词会跨代累积：去重，并限制每代最多新增 5 条，
                // 避免进化把 instructions 越堆越长。
                let mut added = 0;
                for hint in hints {
                    if added >= 5 {
                        break;
                    }
                    if !target.instructions.iter().any(|line| line == &hint) {
                        target.instructions.push(hint);
                        added += 1;
                    }
                }
            }
            let rationale = "根据失败用例补充工具/答案指引".to_owned();
            candidates.push(finish(
                genome,
                base,
                Dimension::Prompt,
                rationale,
                evidence.clone(),
            ));
        }

        // 2. 工具策略：禁用"实际调用过但从未被期望"的工具。
        let expected: BTreeSet<&str> = failures
            .iter()
            .filter_map(|case| case_by_id.get(case.case_id.as_str()))
            .flat_map(|case| case.expected_tools.iter().map(String::as_str))
            .collect();
        let actual: BTreeSet<&str> = failures
            .iter()
            .flat_map(|case| case.tools_called.iter().map(String::as_str))
            .collect();
        let removable: Vec<&str> = actual
            .iter()
            .copied()
            .filter(|tool| !expected.contains(tool) && !PROTECTED_TOOLS.contains(tool))
            .collect();
        if !removable.is_empty()
            && let Some(enabled) = gene.enabled_tools.clone()
        {
            let mut genome = base.clone();
            if let Some(target) = genome.agents.get_mut(agent) {
                let mut next = enabled;
                for tool in &removable {
                    next.remove(*tool);
                }
                target.enabled_tools = Some(next);
            }
            let rationale = format!("禁用失败用例中多余的工具：{}", removable.join(", "));
            candidates.push(finish(
                genome,
                base,
                Dimension::ToolPolicy,
                rationale,
                evidence.clone(),
            ));
        }

        // 2b. 工具策略：把被上一代禁用、但失败用例期望的工具重新启用。
        if let Some(enabled) = gene.enabled_tools.clone() {
            let missing: Vec<String> = expected
                .iter()
                .filter(|tool| !enabled.contains(**tool) && gene.available_tools.contains(**tool))
                .map(|tool| (*tool).to_owned())
                .collect();
            if !missing.is_empty() {
                let mut genome = base.clone();
                if let Some(target) = genome.agents.get_mut(agent) {
                    let mut next = enabled;
                    for tool in &missing {
                        next.insert(tool.clone());
                    }
                    target.enabled_tools = Some(next);
                }
                let rationale = format!("重新启用期望工具：{}", missing.join(", "));
                candidates.push(finish(
                    genome,
                    base,
                    Dimension::ToolPolicy,
                    rationale,
                    evidence.clone(),
                ));
            }
        }

        // 3. 模型替换：注册表里除当前模型外的前两个。
        let mut alternatives = registry
            .iter()
            .filter(|spec| spec.id != gene.model)
            .map(|spec| spec.id.clone())
            .take(2);
        for model in alternatives.by_ref() {
            let mut genome = base.clone();
            if let Some(target) = genome.agents.get_mut(agent) {
                target.model = model.clone();
            }
            candidates.push(finish(
                genome,
                base,
                Dimension::Model,
                format!("把 agent '{agent}' 的模型换成 '{model}'"),
                evidence.clone(),
            ));
        }

        // 4. 工具链路：用期望链路作为首选顺序。
        let chain: Vec<String> = failures
            .iter()
            .filter_map(|case| case_by_id.get(case.case_id.as_str()))
            .flat_map(|case| case.expected_tools.iter().cloned())
            .collect::<Vec<_>>();
        let mut chain = chain;
        chain.dedup();
        if !chain.is_empty() && gene.tool_chain != chain {
            let mut genome = base.clone();
            if let Some(target) = genome.agents.get_mut(agent) {
                target.tool_chain = chain.clone();
            }
            candidates.push(finish(
                genome,
                base,
                Dimension::ToolChain,
                format!("把首选工具链路设为 {}", chain.join(" -> ")),
                evidence.clone(),
            ));
        }

        // 5. 步数预算。
        let mut genome = base.clone();
        if let Some(target) = genome.agents.get_mut(agent) {
            target.max_steps = (gene.max_steps + 4).min(32);
        }
        candidates.push(finish(
            genome,
            base,
            Dimension::Budget,
            format!(
                "提高 max_steps：{} -> {}",
                gene.max_steps,
                (gene.max_steps + 4).min(32)
            ),
            evidence.clone(),
        ));

        // 6. token 预算：放大与缩小各一个。
        for (label, value) in [
            ("扩大", (gene.max_tokens.saturating_mul(2)).min(32_768)),
            ("缩小", (gene.max_tokens / 2).max(256)),
        ] {
            if value == gene.max_tokens {
                continue;
            }
            let mut genome = base.clone();
            if let Some(target) = genome.agents.get_mut(agent) {
                target.max_tokens = value;
            }
            candidates.push(finish(
                genome,
                base,
                Dimension::Budget,
                format!("{label} max_tokens：{} -> {value}", gene.max_tokens),
                evidence.clone(),
            ));
        }

        // 7. 温度：稳定优先。
        if gene.temperature != Some(0.0) {
            let mut genome = base.clone();
            if let Some(target) = genome.agents.get_mut(agent) {
                target.temperature = Some(0.0);
            }
            candidates.push(finish(
                genome,
                base,
                Dimension::Temperature,
                "把采样温度降为 0，减少随机波动".to_owned(),
                evidence.clone(),
            ));
        }
    }

    dedup_and_cap(candidates, max)
}

fn finish(
    mut genome: Genome,
    base: &Genome,
    dimension: Dimension,
    rationale: String,
    evidence: Vec<String>,
) -> Candidate {
    let generation = base.generation + 1;
    genome.parent_id = Some(base.id.clone());
    genome.generation = generation;
    genome.created_at = chrono::Utc::now().to_rfc3339();
    genome.rationale = rationale.clone();
    genome.evidence = evidence.clone();
    genome.id = format!(
        "g{generation}-{}-{}",
        dimension.as_str(),
        genome.fingerprint()
    );
    Candidate {
        dimension,
        genome,
        rationale,
        evidence,
    }
}

fn dedup_and_cap(candidates: Vec<Candidate>, max: usize) -> Vec<Candidate> {
    let mut seen = std::collections::HashSet::new();
    candidates
        .into_iter()
        .filter(|candidate| seen.insert(candidate.genome.fingerprint()))
        .take(max)
        .collect()
}

#[cfg(test)]
mod tests {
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
                available_tools: ["calculator".to_owned(), "web_search".to_owned()]
                    .into_iter()
                    .collect(),
                enabled_tools: Some(["calculator".to_owned(), "web_search".to_owned()].into()),
                tool_chain: Vec::new(),
            },
        );
        Genome {
            id: "genesis".to_owned(),
            parent_id: None,
            generation: 0,
            created_at: String::new(),
            rationale: String::new(),
            evidence: Vec::new(),
            agents,
        }
    }

    fn case() -> EvolutionCase {
        EvolutionCase {
            case_id: "c1".to_owned(),
            agent_name: "math".to_owned(),
            input: "1+1".to_owned(),
            expected_tools: vec!["calculator".to_owned()],
            expected_tool_arguments: Default::default(),
            expected_outcome_facts: Default::default(),
            success_criteria: None,
            tier: "regression".to_owned(),
        }
    }

    fn metrics() -> AggregateMetrics {
        AggregateMetrics {
            genome_id: "genesis".to_owned(),
            trials: 3,
            case_count: 1,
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
            per_case: vec![CaseAggregate {
                case_id: "c1".to_owned(),
                tier: "regression".to_owned(),
                trials: 3,
                passes: 0,
                pass_at_1: 0.0,
                pass_k: 0.0,
                answer_accuracy: 0.0,
                tool_accuracy: 0.0,
                chain_score: 0.0,
                mean_latency_ms: 100,
                mean_total_tokens: 1000,
                tools_called: vec!["web_search".to_owned()],
            }],
        }
    }

    #[test]
    fn candidates_cover_the_failing_dimensions() {
        let candidates = generate_candidates(
            &genome(),
            &metrics(),
            &[case()],
            &[ModelSpec {
                id: "qwen-turbo".to_owned(),
                input_per_mtok: None,
                output_per_mtok: None,
                notes: String::new(),
            }],
            12,
        );
        assert!(candidates.iter().any(|c| c.dimension == Dimension::Prompt));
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
}
