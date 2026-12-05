//! 元改进：让「提案模板」本身成为可进化的目标。
//!
//! 普通进化改的是 agent 的提示词；元改进改的是 **生成提示词候选的模板**。
//! 判定不能看“模板是否更漂亮”，而要看**用它跑一轮普通进化后产出的候选质量**：
//!
//! ```text
//!   当前模板 ──▶ 普通进化探针（回放 + 门槛）──▶ 最佳被接受候选的质量
//!   候选模板 ──▶ 普通进化探针 ─────────────────▶ 最佳被接受候选的质量
//!                                                     │
//!                                       只有显著更好才激活
//! ```
//!
//! 探针设置 `activate = false`，不会改动线上 agent；元改进只改下一轮使用的模板。

use std::sync::Arc;

use crate::agent::model::Agent;

use super::{
    case::EvolutionCase,
    cycle::{CycleOutcome, EvolutionCycle},
    experiment::ExperimentConfig,
    live::LiveTree,
    proposal::STRICT_PROPOSAL_TEMPLATE,
    registry::ModelSpec,
    store::EvolutionStore,
};

/// 元目标的键：LLM 提案模板。
pub const PROPOSAL_TEMPLATE_TARGET: &str = "proposal_template";

/// 一次模板探针的结果。
#[derive(Clone, Debug)]
pub struct ProbeSummary {
    pub template: Option<String>,
    pub baseline_quality: f64,
    pub best_accepted_quality: Option<f64>,
    pub accepted_genome: Option<String>,
    pub outcome: CycleOutcome,
}

/// 元改进结果。
#[derive(Clone, Debug)]
pub struct MetaOutcome {
    pub baseline: ProbeSummary,
    pub candidate: ProbeSummary,
    pub activated: bool,
}

pub struct MetaCycle {
    pub baseline: Arc<Agent>,
    pub live: Arc<LiveTree>,
    pub store: Arc<EvolutionStore>,
    pub cases: Vec<EvolutionCase>,
    pub registry: Vec<ModelSpec>,
    pub config: ExperimentConfig,
}

impl MetaCycle {
    pub async fn run(&self) -> anyhow::Result<MetaOutcome> {
        let active = self.store.meta_active(PROPOSAL_TEMPLATE_TARGET)?;

        // 当前模板 vs 更严格的候选模板；各自跑一轮普通进化探针。
        let baseline = self.probe(active.clone()).await?;
        let candidate = self
            .probe(Some(STRICT_PROPOSAL_TEMPLATE.to_owned()))
            .await?;

        let activated = should_activate(
            baseline.best_accepted_quality,
            candidate.best_accepted_quality,
        );
        if activated {
            self.store.set_meta_active(
                PROPOSAL_TEMPLATE_TARGET,
                STRICT_PROPOSAL_TEMPLATE,
                "元改进：候选模板产出了更高质量的提示词候选",
            )?;
        }

        Ok(MetaOutcome {
            baseline,
            candidate,
            activated,
        })
    }

    async fn probe(&self, template: Option<String>) -> anyhow::Result<ProbeSummary> {
        let cycle = EvolutionCycle {
            baseline: self.baseline.clone(),
            live: self.live.clone(),
            store: Some(self.store.clone()),
            cases: self.cases.clone(),
            registry: self.registry.clone(),
            config: self.config.clone(),
            // 只用 LLM 提案，隔离模板变量。
            max_candidates: 0,
            max_generations: 1,
            auto_rollback: false,
            llm_proposals: true,
            proposal_template: template.clone(),
            activate: false,
            // 元探针**不提升**任何版本，所以既不是自动也不是人工提升。
            auto_promote: false,
            // 元探针要跑完整轮普通改进才能评估提案质量，
            // 这里**不设预算上限**——它由元循环自己控制轮数。
            max_tokens: None,
            // 元探针**不切** holdout——它要对比的是完整批次的候选质量，
            // 切掉一部分会让基线与候选的对比失真。
            holdout_ratio: 0.0,
        };
        let outcome = cycle.run().await?;

        let best = outcome
            .candidates
            .iter()
            .filter(|candidate| candidate.decision.is_accept())
            .max_by(|a, b| {
                a.metrics
                    .quality_score()
                    .partial_cmp(&b.metrics.quality_score())
                    .unwrap_or(std::cmp::Ordering::Equal)
            });

        Ok(ProbeSummary {
            template,
            baseline_quality: outcome.baseline.quality_score(),
            best_accepted_quality: best.map(|candidate| candidate.metrics.quality_score()),
            accepted_genome: best.map(|candidate| candidate.genome_id.clone()),
            outcome,
        })
    }
}

/// 元改进的判定：候选模板必须产出**显著更好**的被接受候选。
///
/// 不比较“模板文本”，只比较结果；没有可接受候选时，候选模板有而基线没有也算赢。
pub fn should_activate(baseline: Option<f64>, candidate: Option<f64>) -> bool {
    match (baseline, candidate) {
        (None, Some(_)) => true,
        (Some(baseline), Some(candidate)) => candidate > baseline + 0.02,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_candidate_with_no_baseline_accepted_wins() {
        assert!(should_activate(None, Some(0.8)));
    }

    #[test]
    fn a_clearly_better_candidate_wins() {
        assert!(should_activate(Some(0.80), Some(0.85)));
        assert!(!should_activate(Some(0.80), Some(0.81)));
        assert!(!should_activate(Some(0.85), Some(0.80)));
    }

    #[test]
    fn no_candidate_means_no_activation() {
        assert!(!should_activate(None, None));
        assert!(!should_activate(Some(0.9), None));
    }
}
