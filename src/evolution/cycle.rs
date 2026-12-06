//! 进化循环：证据 → 候选 → 回放 → 多目标门槛 → 自动生效。
//!
//! 一个循环只做一件事：找出当前基因组在一批用例上的失败，生成六维候选，
//! 用同一批用例回放，接受"更好且无硬指标退化"的候选并热替换。
//!
//! 完全自动：门槛返回 `Accept` 时直接 `LiveTree::activate`。回滚 through
//! `LiveTree::rollback`（或重新激活历史基因组）完成。
//!
//! # 子模块
//!
//! ```text
//!   evolution/cycle.rs      ── 模块门面：文档 + re-export
//!   evolution/cycle/
//!   ├── outcome.rs     ── CycleOutcome / CandidateOutcome / PromotionAudit
//!   ├── stages.rs      ── run() 的阶段拆分：基线 / 回滚 / 遗忘 / 候选 / 评估 / 提升
//!   └── tests.rs       ── 循环前置条件与预算记账测试
//! ```
//!
//! # 为什么 `run()` 要拆成阶段
//!
//! 原来 `run()` 是一个约 450 行的函数，里面塞了：预算初始化 →
//! 自动回滚 → 遗忘 → 候选生成 → LLM 提案 → 逐候选评估 → 门槛判定 →
//! 审计落库 → 提升激活。九件事，一个变化原因也没有——改任何一件事
//! 都要读整个函数。
//!
//! 现在按**阶段**拆开，每个阶段一个变化原因：
//!
//! ```text
//!   run()
//!   ├── stage_baseline()        → 基线评估 + 预算初始化
//!   ├── stage_rollback_check()  → 自动回滚判定
//!   ├── stage_forgetting()      → 遗忘已证伪规则
//!   ├── stage_candidates()      → 候选生成（含 LLM 提案）
//!   ├── stage_evaluate()        → 逐候选回放 + 门槛判定
//!   └── stage_promote()         → 提升激活 + 审计落库
//! ```
//!
//! 拆分**纯结构变化**：判定逻辑、指标口径、公开 API 全部不变。

pub mod outcome;
pub mod stages;

#[cfg(test)]
mod tests;

pub use outcome::{CandidateOutcome, CycleOutcome, PromotionAudit};

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use crate::agent::model::Agent;

use super::{
    case::EvolutionCase, curriculum, experiment::ExperimentConfig, forgetting::RejectedHint,
    genome::Genome, isolation, live::LiveTree, metrics::AggregateMetrics, registry::ModelSpec,
    store::EvolutionStore,
};
use crate::constant::{
    ADD_KNOWLEDGE_TOOL_NAME, CALCULATOR_TOOL_NAME, SEARCH_KNOWLEDGE_TOOL_NAME, WEB_SEARCH_TOOL_NAME,
};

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
    /// 本次提升是**自动**触发（后台进化）还是**人工**触发（`/evolve`）。
    ///
    /// 只影响审计账里的标记，不改变提升行为——
    /// 「主厨品味仍是人类瓶颈」要求的不是「不许自动改」，
    /// 而是「自动改了必须**可查、可否决**」。
    pub auto_promote: bool,
    /// 单轮 token 硬上限。`None` 或 0 表示不限。
    pub max_tokens: Option<u64>,
    /// 隐藏测试集占全部用例的比例（0 表示关闭切分）。
    pub holdout_ratio: f64,
}

impl EvolutionCycle {
    /// 评估期允许使用的工具集合。
    ///
    /// 从用例的 `expected_tools` 推导 + 保留控制流工具。
    /// 推导不出来时退回「非危险工具」兜底。
    ///
    /// 见 [`super::isolation`] 与 `docs/design/evolution-isolation.md`。
    pub fn allowed_tools(&self) -> BTreeSet<String> {
        let derived = isolation::allowed_tools(&self.cases);
        if !derived.is_empty() {
            return derived;
        }
        // 兜底：保留全部非危险工具。
        // 拿不到基线的完整工具清单时，退回「控制流工具 + 只读常用工具」——
        // 至少 agent 还能用计算器和检索，否则评估完全失能。
        let mut fallback = derived;
        for tool in [
            CALCULATOR_TOOL_NAME,
            SEARCH_KNOWLEDGE_TOOL_NAME,
            WEB_SEARCH_TOOL_NAME,
            "memory_search",
            ADD_KNOWLEDGE_TOOL_NAME,
        ] {
            fallback.insert(tool.to_owned());
        }
        fallback
    }

    /// 上一轮的失败率（`case_id` → `1 - pass_k`）。
    ///
    /// 来源是 store 里**当前生效基因组**的历史评估结果。
    /// 没有历史（第一轮）时返回空表——
    /// 排序退化成 tier 顺序 + `case_id`，仍然确定性。
    pub(super) fn failure_rates(&self) -> curriculum::FailureRates {
        let Some(store) = &self.store else {
            return curriculum::FailureRates::new();
        };
        let genome_id = self.live.current().genome_id.clone();
        match store.failed_cases(&genome_id) {
            Ok(cases) => curriculum::failure_rates(&cases),
            // 读不到历史不该让整轮进化失败——
            // 退回「没有课程信息」，排序仍然确定性。
            Err(_) => curriculum::FailureRates::new(),
        }
    }

    /// 当前使用的模型名。
    ///
    /// 单价解析需要一个「当前模型」作为候选——
    /// 内置价表里的模型不一定覆盖它。
    ///
    /// 取**基线 agent 树**里出现过的第一个模型（而不是注册表）：
    /// 基线才是真正在跑的模型，注册表只是「候选来源」。
    pub(super) fn baseline_model(&self) -> String {
        let mut models = BTreeMap::new();
        collect_agent_models(&self.baseline, &mut models);
        models
            .into_values()
            .next()
            .unwrap_or_else(|| self.baseline.model().to_owned())
    }
}

/// 收集 agent 树里出现过的模型名（按 agent 名去重）。
fn collect_agent_models(agent: &Arc<Agent>, out: &mut BTreeMap<String, String>) {
    out.insert(agent.name().to_owned(), agent.model().to_owned());
    for sub in agent.sub_agents() {
        collect_agent_models(sub, out);
    }
}

/// 候选相对基线**新增**的进化规则（按 agent 分组）。
///
/// 只认 `evolved_hints` 的差集——那是进化自己记账的「我加的」。
/// 用 `instructions` 的差集会有歧义：
/// 基线本来就有、进化又重复加了一遍的规则，去重后只剩一份，
/// 差集算不出来。
pub(super) fn prompt_hints_of(candidate: &Genome, base: &Genome) -> Vec<RejectedHint> {
    let mut hints = Vec::new();
    for (agent_name, gene) in &candidate.agents {
        let Some(base_gene) = base.agents.get(agent_name) else {
            continue;
        };
        for hint in &gene.evolved_hints {
            if !base_gene.evolved_hints.contains(hint) {
                hints.push(RejectedHint {
                    hint: hint.clone(),
                    agent: agent_name.clone(),
                });
            }
        }
    }
    hints
}

/// 一个基因组在整批用例上的**总** token 花费。
///
/// `mean_total_tokens` 是**每次运行**的均值，乘回试验次数才是真实花费——
/// 直接用均值记账会把成本算小 `trials` 倍。
pub(super) fn total_tokens(metrics: &AggregateMetrics, trials: usize) -> u64 {
    metrics
        .mean_total_tokens
        .saturating_mul(trials.max(1) as u64)
}
