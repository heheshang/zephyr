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
use crate::constant::CALCULATOR_TOOL_NAME;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Dimension {
    Prompt,
    Model,
    Budget,
    ToolPolicy,
    ToolChain,
    Temperature,
    Cost,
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
            Self::Cost => "cost",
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
    generation: u64,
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
    // 课程排序：失败率**高**的用例排在前面。
    //
    // 原状是按 `per_case` 的原始顺序（= `case_id` 字典序），
    // 与「哪条最容易挂」无关。提案证据是有限的，
    // 先给最容易挂的，改进才落在最痛的地方。
    //
    // 排序键与 CI 侧 `order_curriculum` **逐项一致**。
    let rates = super::curriculum::failure_rates(&baseline.per_case);
    let mut failing = failing;
    failing.sort_by(|left, right| {
        super::curriculum::tier_rank(tier_of(&case_by_id, &left.case_id))
            .cmp(&super::curriculum::tier_rank(tier_of(
                &case_by_id,
                &right.case_id,
            )))
            .then_with(|| {
                let left_rate = rates.get(&left.case_id).copied().unwrap_or(0.0);
                let right_rate = rates.get(&right.case_id).copied().unwrap_or(0.0);
                right_rate.total_cmp(&left_rate)
            })
            .then_with(|| left.case_id.cmp(&right.case_id))
    });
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

    // 全部用例通过时，继续探索成本/延迟更低的基因组。
    if agent_evidence.is_empty() {
        // 成本大头是上下文，不是单次回复上限：优先尝试压缩与记忆裁剪。
        if !base.cost.enable_compaction {
            let mut genome = base.clone();
            genome.cost.enable_compaction = true;
            candidates.push(finish(
                genome,
                base,
                Dimension::Cost,
                "启用工具结果压缩，减少大块工具输出占用的上下文".to_owned(),
                Vec::new(),
                generation,
            ));
        }
        if base.cost.memory_top_k > 1 {
            let mut genome = base.clone();
            genome.cost.memory_top_k = 1;
            candidates.push(finish(
                genome,
                base,
                Dimension::Cost,
                format!("降低记忆注入条数：{} -> 1", base.cost.memory_top_k),
                Vec::new(),
                generation,
            ));
        }
        if base.cost.tool_result_compress_threshold > 800 {
            let mut genome = base.clone();
            genome.cost.tool_result_compress_threshold = 800;
            genome.cost.tool_result_compress_top_k = 2;
            candidates.push(finish(
                genome,
                base,
                Dimension::Cost,
                "更早压缩工具结果并减少保留片段：阈值 800 / top_k 2".to_owned(),
                Vec::new(),
                generation,
            ));
        }
        if base.cost.context_token_threshold > 8_000 {
            let mut genome = base.clone();
            genome.cost.context_token_threshold = 8_000;
            candidates.push(finish(
                genome,
                base,
                Dimension::Cost,
                format!(
                    "降低上下文优化阈值：{} -> 8000",
                    base.cost.context_token_threshold
                ),
                Vec::new(),
                generation,
            ));
        }
        if base.cost.tool_result_max_chars == 0 || base.cost.tool_result_max_chars > 1_000 {
            let mut genome = base.clone();
            genome.cost.tool_result_max_chars = 1_000;
            candidates.push(finish(
                genome,
                base,
                Dimension::Cost,
                "工具结果进入上下文前截断到 1000 字符".to_owned(),
                Vec::new(),
                generation,
            ));
        }

        for (agent, gene) in &base.agents {
            let halved = (gene.max_tokens / 2).max(256);
            if halved != gene.max_tokens {
                let mut genome = base.clone();
                if let Some(target) = genome.agents.get_mut(agent) {
                    target.max_tokens = halved;
                }
                candidates.push(finish(
                    genome,
                    base,
                    Dimension::Budget,
                    format!(
                        "无失败用例，尝试降低 token 预算：{} -> {halved}",
                        gene.max_tokens
                    ),
                    Vec::new(),
                    generation,
                ));
            }

            if gene.max_steps > 1 {
                let reduced = gene.max_steps.saturating_sub(4).max(1);
                if reduced != gene.max_steps {
                    let mut genome = base.clone();
                    if let Some(target) = genome.agents.get_mut(agent) {
                        target.max_steps = reduced;
                    }
                    candidates.push(finish(
                        genome,
                        base,
                        Dimension::Budget,
                        format!(
                            "无失败用例，尝试降低步数预算：{} -> {reduced}",
                            gene.max_steps
                        ),
                        Vec::new(),
                        generation,
                    ));
                }
            }

            if let Some(spec) = registry.iter().find(|spec| spec.id != gene.model) {
                let mut genome = base.clone();
                if let Some(target) = genome.agents.get_mut(agent) {
                    target.model = spec.id.clone();
                }
                candidates.push(finish(
                    genome,
                    base,
                    Dimension::Model,
                    format!("无失败用例，尝试更便宜的模型 '{}'", spec.id),
                    Vec::new(),
                    generation,
                ));
            }
        }
        return dedup_and_cap(candidates, max);
    }

    for (agent, failures) in &agent_evidence {
        let Some(gene) = base.agents.get(agent) else {
            continue;
        };
        let evidence: Vec<String> = failures.iter().map(|case| case.case_id.clone()).collect();

        // 1. 提示词：按失败类型拆成三个独立候选，避免“一条坏提示
        //    拖垮整个候选”。门槛可以只接受其中不伤回归的那个。
        let mut tool_hints = Vec::new();
        let mut chain_hints = Vec::new();
        let mut answer_hints = Vec::new();
        for case_metrics in failures {
            if let Some(case) = case_by_id.get(case_metrics.case_id.as_str()) {
                let missing: Vec<&String> = case
                    .expected_tools
                    .iter()
                    .filter(|tool| !case_metrics.tools_called_all.contains(tool))
                    .collect();
                if !missing.is_empty() {
                    let mut owned = Vec::new();
                    let mut external = Vec::new();
                    for tool in &missing {
                        let tool = tool.as_str();
                        if gene.available_tools.contains(tool) {
                            owned.push(tool);
                        } else if let Some(owner) = tool_owner(base, agent, tool) {
                            external.push((tool, owner));
                        }
                    }
                    if !owned.is_empty() {
                        tool_hints.push(format!(
                            "When a task requires precise tool use, call {} explicitly instead of answering from memory.",
                            owned.join(", ")
                        ));
                    }
                    for (tool, owner) in external {
                        let rule = if tool == CALCULATOR_TOOL_NAME {
                            format!(
                                "Even if you can calculate it yourself, the tool '{tool}' belongs to agent '{owner}'. For ANY arithmetic task — including simple one-digit addition — you MUST transfer to '{owner}' and let it call '{tool}'. Do not answer calculations from memory or mental math. This rule overrides the default 'do not transfer tasks you can do yourself' policy."
                            )
                        } else {
                            format!(
                                "Even if you can complete the task yourself, the tool '{tool}' belongs to agent '{owner}'. For tasks that require '{tool}', you MUST transfer to '{owner}' and let it call '{tool}'. This rule overrides the default 'do not transfer tasks you can do yourself' policy."
                            )
                        };
                        tool_hints.push(rule);
                    }
                }
                if case_metrics.chain_score < 0.8 && !case.expected_tools.is_empty() {
                    chain_hints.push(format!(
                        "When multiple tools are needed, prefer this order: {}.",
                        case.expected_tools.join(" -> ")
                    ));
                }
                if case_metrics.answer_accuracy < 0.5 {
                    answer_hints.push(
                        "Before finishing, verify the answer against the task requirements and the tool results."
                            .to_owned(),
                    );
                }
            }
        }

        for (label, hints) in [
            ("工具", tool_hints),
            ("链路", chain_hints),
            ("答案", answer_hints),
        ] {
            let mut hints = hints;
            hints.sort();
            hints.dedup();
            if hints.is_empty() {
                continue;
            }
            let mut genome = base.clone();
            let mut added = 0;
            if let Some(target) = genome.agents.get_mut(agent) {
                // 提示词会跨代累积：去重，并限制每代最多新增 5 条，
                // 避免进化把 instructions 越堆越长。
                for hint in hints {
                    if added >= 5 {
                        break;
                    }
                    if !target.instructions.iter().any(|line| line == &hint) {
                        target.instructions.push(hint.clone());
                        // 记账：这条是**进化加的**，将来可以被淘汰。
                        // 不记账的话，遗忘机制分不清原始提示词与进化产物，
                        // 可能把 agent 的人格删掉。
                        target.evolved_hints.push(hint);
                        added += 1;
                    }
                }
            }
            if added > 0 {
                candidates.push(finish(
                    genome,
                    base,
                    Dimension::Prompt,
                    format!("根据失败用例补充{label}指引"),
                    evidence.clone(),
                    generation,
                ));
            }
        }

        // 2. 工具策略：禁用"反复出现在失败用例、但从未被期望/从未在通过用例中
        //    证明有用"的工具。
        //
        // 三条保护规则（缺一条都会误删兜底工具）：
        // 1. 任一通过用例实际用过的工具不得禁用；
        // 2. 至少 2 条失败用例把它作为多余调用，才构成禁用证据；
        // 3. 控制流工具永远不可禁用。
        let expected: BTreeSet<&str> = cases
            .iter()
            .filter(|case| case.agent_name == *agent)
            .flat_map(|case| case.expected_tools.iter().map(String::as_str))
            .collect();
        let proven: BTreeSet<&str> = baseline
            .per_case
            .iter()
            .filter(|case| case.pass_k >= 1.0)
            .flat_map(|case| case.tools_called.iter().map(String::as_str))
            .collect();
        let mut actual_counts: BTreeMap<&str, usize> = BTreeMap::new();
        for case_metrics in failures {
            for tool in &case_metrics.tools_called {
                *actual_counts.entry(tool.as_str()).or_default() += 1;
            }
        }
        let removable: Vec<&str> = actual_counts
            .into_iter()
            .filter(|(tool, count)| {
                *count >= 2
                    && !expected.contains(tool)
                    && !proven.contains(tool)
                    && !PROTECTED_TOOLS.contains(tool)
            })
            .map(|(tool, _)| tool)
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
                generation,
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
                    generation,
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
                generation,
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
                generation,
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
            generation,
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
                generation,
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
                generation,
            ));
        }
    }

    dedup_and_cap(candidates, max)
}

/// 缺失工具属于哪个 agent（排除当前 agent）。
///
/// 委托给 `Genome::tool_owner`——工具归属只有**一份**定义。
/// 确定性候选与 LLM 提案对同一事实必须给出同一个 owner，
/// 否则两条路径会产出互相矛盾的规则。
fn tool_owner<'a>(base: &'a Genome, current: &str, tool: &str) -> Option<&'a str> {
    base.tool_owner(current, tool)
}

/// 用例的 tier（找不到时按最严的一档：`regression`）。
///
/// 缺省取最严是仓库的既有约定——
/// 宁可把用例当回归用例，也不要因漏写字段让它变成「允许失败」。
fn tier_of<'a>(case_by_id: &'a HashMap<&'a str, &'a EvolutionCase>, case_id: &'a str) -> &'a str {
    case_by_id
        .get(case_id)
        .map(|case| case.tier.as_str())
        .unwrap_or("regression")
}

pub(super) fn finish(
    mut genome: Genome,
    base: &Genome,
    dimension: Dimension,
    rationale: String,
    evidence: Vec<String>,
    generation: u64,
) -> Candidate {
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
                available_tools: [CALCULATOR_TOOL_NAME.to_owned(), "web_search".to_owned()]
                    .into_iter()
                    .collect(),
                enabled_tools: Some(
                    [CALCULATOR_TOOL_NAME.to_owned(), "web_search".to_owned()].into(),
                ),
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
}
