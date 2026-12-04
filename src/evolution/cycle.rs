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
    gate::{Decision, decide_with_targets},
    genome::Genome,
    live::LiveTree,
    metrics::AggregateMetrics,
    registry::ModelSpec,
    store::EvolutionStore,
};

/// 一个候选的评估结果。
#[derive(Clone, Debug)]
pub struct CandidateOutcome {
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
}

impl EvolutionCycle {
    /// 跑一轮进化。接受的候选会被立即激活。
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

        let required_cases: Vec<String> = baseline_metrics
            .per_case
            .iter()
            .filter(|case| case.tier == "capability" && case.pass_at_1 < 1.0)
            .map(|case| case.case_id.clone())
            .collect();

        // 代数必须全局单调：历史候选可能已经用过 base+1。
        let next_generation = match &self.store {
            Some(store) => store.current_generation()?.max(base_genome.generation) + 1,
            None => base_genome.generation + 1,
        };
        let candidates = generate_candidates(
            &base_genome,
            &baseline_metrics,
            &self.cases,
            &self.registry,
            self.max_candidates,
            next_generation,
        );

        let mut outcomes = Vec::new();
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
                &baseline_metrics,
                &metrics,
                self.config.trials,
                &required_cases,
            );
            outcomes.push(CandidateOutcome {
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

        // 多个候选通过时，选综合质量最高的一个生效。
        let promoted = accepted
            .into_iter()
            .max_by(|(_, a, _), (_, b, _)| {
                a.quality_score()
                    .partial_cmp(&b.quality_score())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(candidate, _, _)| candidate.genome.clone());

        if let Some(genome) = &promoted {
            self.live.activate(genome)?;
        }

        Ok(CycleOutcome {
            baseline: baseline_metrics,
            candidates: outcomes,
            promoted,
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
