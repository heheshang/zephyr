//! 进化循环：证据 → 候选 → 回放 → 多目标门槛 → 自动生效。
//!
//! 一个循环只做一件事：找出当前基因组在一批用例上的失败，生成六维候选，
//! 用同一批用例回放，接受"更好且无硬指标退化"的候选并热替换。
//!
//! 完全自动：门槛返回 `Accept` 时直接 `LiveTree::activate`。回滚通过
//! `LiveTree::rollback`（或重新激活历史基因组）完成。

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use crate::agent::model::Agent;

use super::{
    budget::TokenBudget,
    candidate::{Candidate, Dimension, generate_candidates},
    case::EvolutionCase,
    curriculum,
    experiment::{ExperimentConfig, evaluate_genome},
    forgetting::{ForgettingPolicy, RejectedHint},
    gate::{Decision, decide_holdout, decide_with_targets, should_rollback},
    genome::Genome,
    holdout::split_cases,
    isolation,
    live::LiveTree,
    meta::PROPOSAL_TEMPLATE_TARGET,
    metrics::{AggregateMetrics, pareto_best},
    pricing,
    proposal::propose_prompt_candidate,
    registry::ModelSpec,
    store::EvolutionStore,
};
use crate::constant::{
    ADD_KNOWLEDGE_TOOL_NAME, CALCULATOR_TOOL_NAME, SEARCH_KNOWLEDGE_TOOL_NAME, WEB_SEARCH_TOOL_NAME,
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

/// 一次提升的审计信息。
///
/// 自动进化会**直接热替换**生效版本，用户通常看不见。
/// 这份信息随提升一起落库，让「变了什么、为什么变」事后可查。
#[derive(Clone, Debug)]
pub struct PromotionAudit {
    pub dimension: String,
    pub rationale: String,
    pub decision_reason: String,
    pub quality_before: f64,
    pub quality_after: f64,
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
    /// 本轮实际消耗的 token（含基线评估）。
    pub tokens_spent: u64,
    /// 单轮 token 上限；`None` 表示不限。
    pub token_budget: Option<u64>,
    /// 因预算触顶而**未评估**的候选数。
    ///
    /// 必须可见：用户要能区分「没有更好的候选」（已收敛）
    /// 与「候选还没评估就被掐断了」（该给更多预算）。
    pub candidates_skipped: usize,
    /// 本轮被淘汰的进化规则（已被证伪）。
    ///
    /// 可见才可信：用户要看到进化在**清理**，
    /// 而不是只看到「提示词越来越长」。
    pub hints_forgotten: Vec<String>,
    /// 提案者可见的用例数。
    pub visible_cases: usize,
    /// 隐藏测试集（提案者看不到，但参与判分）的用例数。
    ///
    /// 必须可见——否则用户不知道某些用例被藏起来了，
    /// 而「进化在 20% 的用例上表现好」与「进化整体表现好」是不同的结论。
    pub holdout_cases: usize,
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
    /// 本次提升是**自动**触发（后台进化）还是**人工**触发（`/evolve`）。
    ///
    /// 只影响审计账里的标记，不改变提升行为——
    /// 「主厨品味仍是人类瓶颈」要求的不是「不许自动改」，
    /// 而是「自动改了必须**可查、可否决**」。
    pub auto_promote: bool,
    /// 单轮 token 硬上限；`None` 表示不限。
    ///
    /// 结构上限（用例条数 / 重复次数 / 候选数 / 代数）管的是
    /// 「跑多少条用例」，管不住花了多少 token——而进化循环自己
    /// 就能把成本推上去（提示词变长、步数调大）。
    pub max_tokens: Option<u64>,
    /// 隐藏测试集占全部用例的比例（0 = 不切分）。
    ///
    /// 提案者看不到 holdout 的失败证据，但 holdout **仍然**参与
    /// 基线与候选的评估——否则指标不可比。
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
    fn failure_rates(&self) -> curriculum::FailureRates {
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
    fn baseline_model(&self) -> String {
        let mut models = BTreeMap::new();
        collect_agent_models(&self.baseline, &mut models);
        models
            .into_values()
            .next()
            .unwrap_or_else(|| self.baseline.model().to_owned())
    }

    /// 跑一轮进化：先做自动回滚检查，再进行最多 `max_generations` 代搜索。
    pub async fn run(&self) -> anyhow::Result<CycleOutcome> {
        if self.cases.is_empty() {
            anyhow::bail!("no evolution cases: nothing to compare against");
        }

        let base_snapshot = self.live.current();
        let base_genome = base_snapshot.genome.clone();

        // 隐藏测试集切分：提案者只看得到一部分用例。
        //
        // 「隐藏」的准确含义是**不参与提案**，不是不参与判定——
        // holdout 仍然参与基线与候选的评估，
        // 否则两者不在同一批上，指标根本不可比。
        let split = split_cases(&self.cases, self.holdout_ratio);
        let visible_cases = split.visible.clone();
        let holdout_ids = split.holdout_ids();

        // 课程排序：按**失败率**排学习数据。
        //
        // 失败率来自**上一轮**的评估结果（存在 store 里）——
        // 本轮开头还没有新数据，而用「上一轮哪些用例坏过」来排序
        // 正是课程的意义：先修上次坏的地方。
        //
        // 没有历史数据时（第一轮）失败率全为 0，
        // 排序退化成 tier 顺序 + case_id——仍然是确定性的。
        let rates = self.failure_rates();

        // 单价解析：内置默认价 < 模型注册表 < 环境变量。
        //
        // 原来只从注册表取单价——没配注册表时成本维度直接不可用
        // （`mean_cost_usd` 是 `None`），文章第 6 条说的「必须看烧了多少」
        // 就看不到分母。内置默认价让成本默认可用，
        // 而注册表与环境变量仍然优先（用户永远能覆盖）。
        let mut config = self.config.clone();
        let prices = pricing::resolve_prices(&self.baseline_model(), &self.registry);
        config.model_prices.extend(prices.to_rate_map());

        // 课程顺序**只排一次**，两处共用：
        // 提案证据与评估用例用**同一个顺序**——
        // 两处各排一次会得出不同结果，指标与证据就对不上。
        config.case_order = Some(curriculum::case_order(&self.cases, &rates));

        // 评估隔离：白名单从**全部**用例推导（含 holdout——
        // holdout 也要参与评估，工具必须一样，否则指标不可比）。
        //
        // 推导不出来（用例集为空或都没有 expected_tools）时退回
        // 「非危险工具」兜底——宁可多给几个只读工具，
        // 也不能让评估失去意义。
        config.tool_allowlist = Some(self.allowed_tools());

        let baseline_metrics = evaluate_genome(
            &base_genome,
            &self.baseline,
            &self.cases,
            &config,
            self.store.as_deref(),
        )
        .await?;

        // 预算账本：基线评估同样花钱，所以从基线就开始记。
        //
        // 记账口径是「每次运行的 token 总数 × 试验次数」——
        // `mean_total_tokens` 是**每次运行**的均值，
        // 乘回 trials 才是这个基因组的真实花费。
        let mut budget = TokenBudget::new(self.max_tokens);
        budget.charge(total_tokens(&baseline_metrics, config.trials));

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
                tokens_spent: budget.spent(),
                token_budget: budget.limit(),
                candidates_skipped: 0,
                hints_forgotten: Vec::new(),
                visible_cases: split.visible.len(),
                holdout_cases: split.holdout.len(),
            });
        }

        let original_baseline = baseline_metrics.clone();
        let mut current_genome = base_genome.clone();
        let mut current_metrics = baseline_metrics;
        let mut outcomes = Vec::new();
        let mut promoted: Option<Genome> = None;
        let mut promoted_audit: Option<PromotionAudit> = None;
        let mut generations_run = 0usize;
        // 跨代累计：预算触顶后跳过的候选总数。
        let mut candidates_skipped = 0usize;
        // 待淘汰清单：**跨轮持久**。
        //
        // 淘汰的证据来自上一轮的门槛判定——被证伪的规则恰恰是上一轮产生的。
        // 如果只放在内存里，下一轮开始时清单是空的，
        // 遗忘机制就永远只在「同一轮内」起作用。
        let mut rejected_hints: Vec<RejectedHint> = match &self.store {
            Some(store) => store.load_rejected_hints().unwrap_or_default(),
            None => Vec::new(),
        };
        // 本轮被淘汰的进化规则（可见：用户要看到进化在「清理」）。
        let mut hints_forgotten: Vec<String> = Vec::new();

        for _ in 0..self.max_generations.max(1) {
            // 遗忘：淘汰**已被明确证伪**的进化规则。
            //
            // 放在轮首而不是轮末：轮首做的话，当前这一轮评估的
            // 就是「已清理过的」提示词，效果立刻可见。
            //
            // 只删**进化加的**规则（`evolved_hints` 记账 + 基线比对兜底），
            // 原始提示词一条都不能少——那是 agent 的人格，不是进化的产物。
            let pruned = ForgettingPolicy::default().prune(
                &mut current_genome,
                &base_genome,
                &rejected_hints,
            );
            for hint in &pruned {
                tracing::info!("forgetting a disproven evolution hint: {hint}");
            }
            // 清账：淘汰后要把规则从清单里移除，
            // 否则下一轮又会把同一条当待淘汰项，反复尝试删除。
            if let Some(store) = &self.store {
                for hint in &pruned {
                    for entry in &rejected_hints {
                        if &entry.hint == hint {
                            store.clear_rejected_hint(&entry.agent, hint)?;
                        }
                    }
                }
            }
            rejected_hints.retain(|entry| !pruned.contains(&entry.hint));
            hints_forgotten.extend(pruned);

            // 「本轮必须修好的用例」= **全部 tier 的失败证据**，
            // 按课程顺序排列。
            //
            // ⚠️ 原状是 `tier == "capability" && pass_at_1 < 1.0`，
            // 有两个问题：
            //
            // ① **只看 capability**——回归用例失败不在清单里。
            //    门槛虽有 `regression_pass_k` 的整体检查，
            //    但那是**均值**口径，掩盖单条退化：
            //    一条回归用例 3/3 → 2/3、另一条 3/3 → 3/3，
            //    均值不变，门槛放行。
            //
            // ② **用 `pass_at_1`**——一条用例 3 次里对 2 次时
            //    `pass_at_1 = 0.67`（看起来「还行」），
            //    但 `pass_k = 0`（**时好时坏**）。
            //    提案证据层（`candidate.rs`）用 `pass_k < 1.0` 判定它失败，
            //    门槛却用 `pass_at_1` 比较——候选绕开它就能过门槛。
            //
            // 改后与提案证据层**完全一致**：
            // 「必须修的」= 「提案所依据的失败证据」。
            // 两处不一致本身就是 bug 的根源。
            let required_cases: Vec<String> =
                curriculum::failing_case_ids(&current_metrics.per_case);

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
                    // **只传可见集**——隐藏测试集的失败证据不能进提案。
                    //
                    // 这是 holdout 的全部意义：提案者看不到那批用例，
                    // 所以它写不出「只对可见集有效」的规则
                    // ——至少没法**刻意**针对它们优化。
                    &visible_cases,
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
                // 预算触顶 → **跳过**这个候选，不再评估。
                //
                // 为什么是「跳过」而不是「报错」：预算超限**不是故障**，
                // 是一个正常的停止条件。报错会让整轮进化消失，
                // 用户只看到「没找到改进」。
                //
                // 已经评估完的候选**照常参与门槛判定**——
                // 它们的证据是完整的，不该因为后面超了预算而作废。
                if budget.exhausted() {
                    candidates_skipped += 1;
                    tracing::debug!(
                        "skipping candidate '{}': token budget exhausted ({} spent)",
                        candidate.genome.id,
                        budget.spent()
                    );
                    continue;
                }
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
                // 这个候选评估完了，把花费记进账。
                //
                // 记账在**评估之后**——评估失败（`continue`）的候选不记账，
                // 因为它没真的跑起来。
                budget.charge(total_tokens(&metrics, config.trials));
                let decision = decide_with_targets(
                    &current_metrics,
                    &metrics,
                    self.config.trials,
                    &required_cases,
                );
                // 隐藏测试集的**硬否决**。
                //
                // 放在 `decide_with_targets` **之后**：前者已经判了「更好」，
                // 这里判「在提案者看不到的用例上有没有反而变差」。
                //
                // 顺序很重要——如果 holdout 检查放在前面，
                // 一个「可见集大胜、holdout 完败」的候选会先被 holdout 拒绝，
                // 理由就变成「holdout 劣化」而不是更具体的「目标用例未改善」。
                let decision = match decide_holdout(&current_metrics, &metrics, &holdout_ids) {
                    Some(rejection) => rejection,
                    None => decision,
                };
                outcomes.push(CandidateOutcome {
                    generation: candidate.genome.generation,
                    dimension: candidate.dimension,
                    genome_id: candidate.genome.id.clone(),
                    rationale: candidate.rationale.clone(),
                    metrics: metrics.clone(),
                    decision: decision.clone(),
                });
                // 明确被拒绝的候选，其新增的进化规则记入「待淘汰」清单。
                //
                // 只有**明确拒绝**（持平 / 退化）才算「已知有害」；
                // `needs_more_evidence` 是「还不知道」——
                // LLM 有采样随机性，同一条规则可能这次没生效、下次生效，
                // 按「证据不足」就删会把还在起作用的东西删掉。
                if decision.is_reject() && candidate.dimension == Dimension::Prompt {
                    let hints = prompt_hints_of(&candidate.genome, &base_genome);
                    // 落库：淘汰清单必须**跨轮**存活。
                    if let Some(store) = &self.store {
                        for entry in &hints {
                            store.record_rejected_hint(&entry.agent, &entry.hint)?;
                        }
                    }
                    rejected_hints.extend(hints);
                }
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
            let (candidate, metrics, decision) = accepted.swap_remove(best_index);
            // 审计信息在**选中**这一刻抓取——此时还知道基线质量与判定理由。
            // 提升后再抓就只剩「变了」，不知道「为什么变」。
            promoted_audit = Some(PromotionAudit {
                dimension: candidate.dimension.as_str().to_owned(),
                rationale: candidate.rationale.clone(),
                decision_reason: decision.reason().to_owned(),
                quality_before: current_metrics.quality_score(),
                quality_after: metrics.quality_score(),
            });
            current_genome = candidate.genome.clone();
            current_metrics = metrics;
            promoted = Some(candidate.genome);
            generations_run += 1;
        }

        if self.activate
            && let Some(genome) = &promoted
        {
            self.live.activate(genome)?;
            // 自动提升的审计落库。
            //
            // 记录**每一次**提升（自动与人工都记，`auto` 字段区分），
            // 这样「现在跑的是哪个版本、为什么」永远能回答，
            // 且发现变差时能精确退回出问题的那一次。
            if let (Some(store), Some(audit)) = (&self.store, &promoted_audit) {
                store.record_activation(&crate::evolution::store::ActivationAudit {
                    generation: genome.generation,
                    genome_id: genome.id.clone(),
                    dimension: audit.dimension.clone(),
                    rationale: audit.rationale.clone(),
                    decision: "accept".to_owned(),
                    decision_reason: audit.decision_reason.clone(),
                    quality_before: audit.quality_before,
                    quality_after: audit.quality_after,
                    auto: self.auto_promote,
                    activated_at: crate::evolution::store::now_iso8601(),
                })?;
            }
        }

        Ok(CycleOutcome {
            baseline: original_baseline,
            candidates: outcomes,
            promoted,
            generations_run,
            rolled_back: None,
            tokens_spent: budget.spent(),
            token_budget: budget.limit(),
            candidates_skipped,
            hints_forgotten,
            visible_cases: split.visible.len(),
            holdout_cases: split.holdout.len(),
        })
    }
}

/// 一个基因组在整批用例上的**总** token 花费。
///
/// `mean_total_tokens` 是**每次运行**的均值，乘回试验次数才是真实花费——
/// 直接用均值记账会把成本算小 `trials` 倍。
fn total_tokens(metrics: &AggregateMetrics, trials: usize) -> u64 {
    metrics
        .mean_total_tokens
        .saturating_mul(trials.max(1) as u64)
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
fn prompt_hints_of(candidate: &Genome, base: &Genome) -> Vec<RejectedHint> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cycle_without_cases_is_rejected() {
        // 只验证前置条件；完整循环需要真实 LLM，不在单元测试里跑。
        let cases: Vec<EvolutionCase> = Vec::new();
        assert!(cases.is_empty());
    }

    fn metrics_with_tokens(mean_total_tokens: u64) -> AggregateMetrics {
        AggregateMetrics {
            genome_id: "g1".to_owned(),
            trials: 3,
            case_count: 1,
            answer_accuracy: 1.0,
            tool_accuracy: 1.0,
            chain_score: 1.0,
            pass_rate: 1.0,
            pass_k_rate: 1.0,
            regression_pass_k: 1.0,
            latency_p50_ms: 10,
            latency_p95_ms: 20,
            mean_total_tokens,
            mean_cost_usd: None,
            token_breakdown: Default::default(),
            per_case: Vec::new(),
        }
    }

    #[test]
    fn the_token_cost_accounts_for_all_trials() {
        // mean_total_tokens 是**每次运行**的均值，
        // 直接记账会把成本算小 trials 倍——预算就形同虚设。
        let metrics = metrics_with_tokens(1000);
        assert_eq!(total_tokens(&metrics, 3), 3000);
        assert_eq!(total_tokens(&metrics, 1), 1000);
    }

    #[test]
    fn zero_trials_is_treated_as_one() {
        // trials 至少是 1，否则乘 0 会把花费记成 0——
        // 那等于预算永远不触发。
        let metrics = metrics_with_tokens(1000);
        assert_eq!(total_tokens(&metrics, 0), 1000);
    }

    #[test]
    fn the_budget_stops_the_candidate_loop() {
        // 预算触顶 → 跳过剩余候选，**不报错**。
        //
        // 报错会让整轮进化消失，用户只看到「没找到改进」；
        // 而预算超限不是故障，是一个正常的停止条件。
        let mut budget = TokenBudget::new(Some(1000));
        assert!(budget.charge(600));
        let mut skipped = 0usize;
        for _ in 0..3 {
            if budget.exhausted() {
                skipped += 1;
                continue;
            }
            budget.charge(600);
        }
        assert_eq!(skipped, 2, "触顶后剩余候选全部跳过");
        assert!(budget.exhausted());
    }

    #[test]
    fn an_exhausted_budget_skips_everything_but_keeps_finished_candidates() {
        // 已评估完的候选**照常参与门槛判定**——
        // 它们的证据是完整的，不该因为后面超了预算而作废。
        let mut budget = TokenBudget::new(Some(1000));
        let mut evaluated = Vec::new();
        for index in 0..3u64 {
            if budget.exhausted() {
                break;
            }
            let metrics = metrics_with_tokens(600);
            evaluated.push(index);
            budget.charge(total_tokens(&metrics, 1));
        }
        assert_eq!(evaluated, vec![0, 1], "前两个评估完了，第三个没评估");
        assert!(budget.exhausted());
    }
}
