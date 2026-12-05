//! 候选生成：七个候选维度按失败证据生成可评估的基因组。
//!
//! 候选生成是**确定性的**（除了模型列表来自注册表），不依赖 LLM。
//! 这样在完全自动的循环里，候选数量与成本可控；提示词候选来自证据中的
//! 失败模式，而不是模型自由发挥。

use std::collections::{BTreeMap, HashMap};

use super::{
    case::EvolutionCase,
    genome::{AgentGenome, Genome},
    metrics::{AggregateMetrics, CaseAggregate},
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

/// 单个 agent 的候选生成上下文。
///
/// 把「同一个 agent 的失败证据、用例、基线」收在一起，避免每个维度
/// 重复传 7~8 个参数，也避免子模块签名随维度增加而继续膨胀。
#[derive(Clone, Copy)]
pub(super) struct CandidateContext<'a> {
    pub base: &'a Genome,
    pub agent: &'a str,
    pub gene: &'a AgentGenome,
    pub cases: &'a [EvolutionCase],
    pub baseline: &'a AggregateMetrics,
    pub case_by_id: &'a HashMap<&'a str, &'a EvolutionCase>,
    pub failures: &'a [&'a CaseAggregate],
    pub registry: &'a [ModelSpec],
    pub evidence: &'a [String],
    pub generation: u64,
}

mod budget;
mod model;
mod no_failure;
mod prompt;
mod temperature;
mod tools;

#[cfg(test)]
mod tests;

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
    // 课程排序：失败率高的排前面；键与 CI 侧 `order_curriculum` 一致。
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

    // 全部用例通过时，继续探索成本 / 延迟更低的基因组。
    if agent_evidence.is_empty() {
        return dedup_and_cap(no_failure::generate(base, registry, generation), max);
    }

    let mut candidates = Vec::new();
    for (agent, failures) in &agent_evidence {
        let agent = agent.as_str();
        let Some(gene) = base.agents.get(agent) else {
            continue;
        };
        let evidence: Vec<String> = failures.iter().map(|case| case.case_id.clone()).collect();
        let ctx = CandidateContext {
            base,
            agent,
            gene,
            cases,
            baseline,
            case_by_id: &case_by_id,
            failures,
            registry,
            evidence: &evidence,
            generation,
        };

        // 顺序是行为的一部分：dedup 只保留首次出现的候选。
        candidates.extend(prompt::generate(&ctx));
        candidates.extend(tools::policy(&ctx));
        candidates.extend(model::generate(&ctx));
        candidates.extend(tools::chain(&ctx));
        candidates.extend(budget::generate(&ctx));
        candidates.extend(temperature::generate(&ctx));
    }

    dedup_and_cap(candidates, max)
}

/// 缺失工具属于哪个 agent（排除当前 agent）。
///
/// 委托给 `Genome::tool_owner`——工具归属只有**一份**定义。
/// 确定性候选与 LLM 提案对同一事实必须给出同一个 owner，
/// 否则两条路径会产出互相矛盾的规则。
pub(super) fn tool_owner<'a>(base: &'a Genome, current: &str, tool: &str) -> Option<&'a str> {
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
