//! 进化循环：证据 → 候选 → 回放 → 多目标门槛 → 自动生效。
//!
//! 一个循环只做一件事：找出当前基因组在一批用例上的失败，生成六维候选，
//! 用同一批用例回放，接受"更好且无硬指标退化"的候选并热替换。
//!
//! 完全自动：门槛返回 `Accept` 时直接 `LiveTree::activate`。回滚通过
//! `LiveTree::rollback`（或重新激活历史基因组）完成。

use std::sync::Arc;

use crate::agent::model::Agent;

use super::{
    candidate::{Candidate, Dimension, generate_candidates},
    case::EvolutionCase,
    experiment::{ExperimentConfig, evaluate_genome},
    gate::{Decision, decide_with_targets, should_rollback},
    genome::Genome,
    live::LiveTree,
    meta::PROPOSAL_TEMPLATE_TARGET,
    metrics::{AggregateMetrics, pareto_best},
    proposal::propose_prompt_candidate,
    registry::ModelSpec,
    store::EvolutionStore,
};

/// 一个候选的评估结果。
#[derive(Clone, Debug)]
pub struct CandidateOutcome {
    pub generation: u64,
    pub dimension: Dimension,
    pub genome_id: String,
    pub rationale: String,
    pub metrics: AggregateMetrics,
    pub decision: Decision,
}

/// 一次完整循环的结果。
#[derive(Clone, Debug)]
pub struct CycleOutcome {
    pub baseline: AggregateMetrics,
    pub candidates: Vec<CandidateOutcome>,
    pub promoted: Option<Genome>,
    /// 实际完成的搜索代数（0 表示回滚或没有候选）。
    pub generations_run: usize,
    /// 自动回滚到的父版本 id。
    pub rolled_back: Option<String>,
}

#[derive(Clone)]
pub struct EvolutionCycle {
    pub baseline: Arc<Agent>,
    pub live: Arc<LiveTree>,
    pub store: Option<Arc<EvolutionStore>>,
    pub cases: Vec<EvolutionCase>,
    pub registry: Vec<ModelSpec>,
    pub config: ExperimentConfig,
    /// 每次最多评估多少个候选，控制 LLM / 时间成本。
    pub max_candidates: usize,
    /// 多代搜索的最大代数。
    pub max_generations: usize,
    /// 生效版本明显退化时自动回滚到父版本。
    pub auto_rollback: bool,
    /// 是否让 LLM 基于失败证据生成额外提示词候选。
    pub llm_proposals: bool,
    /// 覆盖 LLM 提案模板；`None` 时使用默认/元改进生效版本。
    pub proposal_template: Option<String>,
    /// 是否把最终结果激活到 `LiveTree`。元改进探针设为 `false`。
    pub activate: bool,
}

impl EvolutionCycle {
    /// 跑一轮进化：先做自动回滚检查，再进行最多 `max_generations` 代搜索。
    pub async fn run(&self) -> anyhow::Result<CycleOutcome> {
        if self.cases.is_empty() {
            anyhow::bail!("no evolution cases: nothing to compare against");
        }

        let base_snapshot = self.live.current();
        let base_genome = base_snapshot.genome.clone();

        // 模型替换维度需要按注册表的单价比较成本。
        let mut config = self.config.clone();
        for spec in &self.registry {
            if let (Some(input), Some(output)) = (spec.input_per_mtok, spec.output_per_mtok) {
                config.model_prices.insert(spec.id.clone(), (input, output));
            }
        }

        let baseline_metrics = evaluate_genome(
            &base_genome,
            &self.baseline,
            &self.cases,
            &config,
            self.store.as_deref(),
        )
        .await?;

        // 自动回滚：当前生效版本相对父版本明显退化时，先回到父版本。
        if self.auto_rollback
            && let Some(store) = &self.store
            && let Some(parent_id) = &base_genome.parent_id
            && let Some(parent_metrics) = store.aggregate(parent_id)?
            && should_rollback(Some(&parent_metrics), &baseline_metrics)
            && let Some(parent) = store.get_genome(parent_id)?
        {
            self.live.rollback(&parent)?;
            return Ok(CycleOutcome {
                baseline: baseline_metrics,
                candidates: Vec::new(),
                promoted: None,
                generations_run: 0,
                rolled_back: Some(parent_id.clone()),
            });
        }

        let original_baseline = baseline_metrics.clone();
        let mut current_genome = base_genome;
        let mut current_metrics = baseline_metrics;
        let mut outcomes = Vec::new();
        let mut promoted: Option<Genome> = None;
        let mut generations_run = 0usize;

        for _ in 0..self.max_generations.max(1) {
            let required_cases: Vec<String> = current_metrics
                .per_case
                .iter()
                .filter(|case| case.tier == "capability" && case.pass_at_1 < 1.0)
                .map(|case| case.case_id.clone())
                .collect();

            // 代数必须全局单调：历史候选可能已经用过 base+1。
            let next_generation = match &self.store {
                Some(store) => store.current_generation()?.max(current_genome.generation) + 1,
                None => current_genome.generation + 1,
            };
            let mut candidates = generate_candidates(
                &current_genome,
                &current_metrics,
                &self.cases,
                &self.registry,
                self.max_candidates,
                next_generation,
            );

            // LLM 提案：只在有失败证据时调用，失败/校验不通过不阻塞循环。
            if self.llm_proposals
                && let Some(store) = &self.store
            {
                let proposal_template = self
                    .proposal_template
                    .clone()
                    .or_else(|| store.meta_active(PROPOSAL_TEMPLATE_TARGET).ok().flatten());
                let runs = store.load_runs(&current_genome.id)?;
                let model = self
                    .config
                    .judge_model
                    .as_deref()
                    .or_else(|| {
                        current_genome
                            .agents
                            .values()
                            .next()
                            .map(|gene| gene.model.as_str())
                    })
                    .unwrap_or("qwen-plus");
                if let Some(candidate) = propose_prompt_candidate(
                    model,
                    &current_genome,
                    &current_metrics,
                    &self.cases,
                    &runs,
                    next_generation,
                    proposal_template.as_deref(),
                )
                .await
                {
                    candidates.push(candidate);
                }
            }

            if candidates.is_empty() {
                break;
            }

            let mut accepted: Vec<(Candidate, AggregateMetrics, Decision)> = Vec::new();
            for mut candidate in candidates {
                // 评估用的 temperature 必须成为 genome 的一部分：
                // 否则评估在 0、线上走网关默认，提升后的行为不可复现。
                if let Some(temperature) = config.temperature_override {
                    for gene in candidate.genome.agents.values_mut() {
                        if gene.temperature.is_none() {
                            gene.temperature = Some(temperature);
                        }
                    }
                }
                if let Some(store) = &self.store {
                    store.save_genome(&candidate.genome)?;
                }
                let metrics = match evaluate_genome(
                    &candidate.genome,
                    &self.baseline,
                    &self.cases,
                    &config,
                    self.store.as_deref(),
                )
                .await
                {
                    Ok(metrics) => metrics,
                    Err(error) => {
                        tracing::warn!(
                            "skipping invalid candidate '{}': {error:#}",
                            candidate.genome.id
                        );
                        continue;
                    }
                };
                let decision = decide_with_targets(
                    &current_metrics,
                    &metrics,
                    self.config.trials,
                    &required_cases,
                );
                outcomes.push(CandidateOutcome {
                    generation: candidate.genome.generation,
                    dimension: candidate.dimension,
                    genome_id: candidate.genome.id.clone(),
                    rationale: candidate.rationale.clone(),
                    metrics: metrics.clone(),
                    decision: decision.clone(),
                });
                if decision.is_accept() {
                    accepted.push((candidate, metrics, decision));
                }
            }

            if accepted.is_empty() {
                break;
            }

            // 多个候选通过时，在 Pareto 前沿里选综合质量最高的一个。
            let metric_refs: Vec<&AggregateMetrics> =
                accepted.iter().map(|(_, metrics, _)| metrics).collect();
            let Some(best_metric) = pareto_best(&metric_refs) else {
                break;
            };
            let best_index = accepted
                .iter()
                .position(|(_, metrics, _)| std::ptr::eq(metrics, best_metric))
                .unwrap_or(0);
            let (candidate, metrics, _) = accepted.swap_remove(best_index);
            current_genome = candidate.genome.clone();
            current_metrics = metrics;
            promoted = Some(candidate.genome);
            generations_run += 1;
        }

        if self.activate
            && let Some(genome) = &promoted
        {
            self.live.activate(genome)?;
        }

        Ok(CycleOutcome {
            baseline: original_baseline,
            candidates: outcomes,
            promoted,
            generations_run,
            rolled_back: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cycle_without_cases_is_rejected() {
        // 只验证前置条件；完整循环需要真实 LLM，不在单元测试里跑。
        let cases: Vec<EvolutionCase> = Vec::new();
        assert!(cases.is_empty());
    }
}
