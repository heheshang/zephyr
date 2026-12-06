//! `run()` 的阶段拆分。
//!
//! 每个阶段一个变化原因：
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
//! ⚠️ 这是**纯结构变化**：判定逻辑、指标口径、公开 API 全部不变。
//! 拆分前后的判定结果必须逐条一致。

use std::collections::BTreeSet;

use crate::evolution::{
    budget::TokenBudget,
    candidate::{Candidate, Dimension, generate_candidates},
    case::EvolutionCase,
    curriculum,
    experiment::evaluate_genome,
    forgetting::ForgettingPolicy,
    gate::{Decision, decide_holdout, decide_with_targets, should_rollback},
    genome::Genome,
    holdout::split_cases,
    meta::PROPOSAL_TEMPLATE_TARGET,
    metrics::AggregateMetrics,
    pricing,
    proposal::propose_prompt_candidate,
};

use super::{
    EvolutionCycle,
    outcome::{CandidateOutcome, CycleOutcome, PromotionAudit},
    prompt_hints_of, total_tokens,
};

/// 一轮循环内部的可变状态。
///
/// 跨阶段传递的东西集中在这里，而不是靠六个阶段的返回值层层搬运。
struct CycleState {
    /// 基线基因组（原始生效版本）。
    base_genome: Genome,
    /// 当前基因组（可能已被上一代候选替换）。
    current_genome: Genome,
    /// 当前基因组的实测指标。
    current_metrics: AggregateMetrics,
    /// 原始基线指标（`CycleOutcome.baseline` 要的是它，不是当前的）。
    original_baseline: AggregateMetrics,
    /// 逐候选结论。
    outcomes: Vec<CandidateOutcome>,
    /// 最终被接受的基因组。
    promoted: Option<Genome>,
    /// 提升审计信息。
    promoted_audit: Option<PromotionAudit>,
    /// 已跑了多少代。
    generations_run: usize,
    /// 因预算触顶而跳过的候选数。
    candidates_skipped: usize,
    /// 本轮被淘汰的进化规则。
    hints_forgotten: Vec<String>,
    /// 待淘汰清单（**跨轮持久**）。
    ///
    /// 淘汰的证据来自上一轮的门槛判定——被证伪的规则恰恰是上一轮产生的。
    /// 如果只放在内存里，下一轮开始时清单是空的，
    /// 遗忘机制就永远只在「同一轮内」起作用。
    rejected_hints: Vec<crate::evolution::forgetting::RejectedHint>,
}

impl EvolutionCycle {
    /// 跑一轮进化：先做自动回滚检查，再进行最多 `max_generations` 代搜索。
    pub async fn run(&self) -> anyhow::Result<CycleOutcome> {
        if self.cases.is_empty() {
            anyhow::bail!("no evolution cases: nothing to compare against");
        }

        // 阶段 1：基线评估 + 预算初始化 + 切分 + 课程排序 + 隔离 + 单价。
        let mut baseline = self.stage_baseline().await?;

        // 阶段 2：自动回滚检查。
        if let Some(outcome) = self.stage_rollback_check(&baseline)? {
            return Ok(outcome);
        }

        for _ in 0..self.max_generations.max(1) {
            // 阶段 3：遗忘已证伪的进化规则。
            self.stage_forgetting(&mut baseline.state)?;

            // 阶段 4：候选生成（含 LLM 提案）。
            let candidates = self
                .stage_candidates(&baseline.state, &baseline.visible_cases, &baseline.config)
                .await?;
            if candidates.is_empty() {
                break;
            }

            // 阶段 5：逐候选回放 + 门槛判定。
            let mut accepted = self
                .stage_evaluate(
                    &mut baseline.state,
                    &mut baseline.budget,
                    candidates,
                    &baseline.config,
                    &baseline.holdout_ids,
                )
                .await?;
            if accepted.is_empty() {
                break;
            }

            // 多个候选通过时，在 Pareto 前沿里选综合质量最高的一个。
            let metric_refs: Vec<&AggregateMetrics> =
                accepted.iter().map(|(_, metrics, _)| metrics).collect();
            let Some(best_metric) = crate::evolution::metrics::pareto_best(&metric_refs) else {
                break;
            };
            let best_index = accepted
                .iter()
                .position(|(_, metrics, _)| std::ptr::eq(metrics, best_metric))
                .unwrap_or(0);
            let (candidate, metrics, decision) = accepted.swap_remove(best_index);
            // 审计信息在**选中**这一刻抓取——此时还知道基线质量与判定理由。
            // 提升后再抓就只剩「变了」，不知道「为什么变」。
            baseline.state.promoted_audit = Some(PromotionAudit {
                dimension: candidate.dimension.as_str().to_owned(),
                rationale: candidate.rationale.clone(),
                decision_reason: decision.reason().to_owned(),
                quality_before: baseline.state.current_metrics.quality_score(),
                quality_after: metrics.quality_score(),
            });
            baseline.state.current_genome = candidate.genome.clone();
            baseline.state.current_metrics = metrics;
            baseline.state.promoted = Some(candidate.genome);
            baseline.state.generations_run += 1;
        }

        // 阶段 6：提升激活 + 审计落库。
        self.stage_promote(&baseline.state)?;

        Ok(CycleOutcome {
            baseline: baseline.state.original_baseline,
            candidates: baseline.state.outcomes,
            promoted: baseline.state.promoted,
            generations_run: baseline.state.generations_run,
            rolled_back: None,
            tokens_spent: baseline.budget.spent(),
            token_budget: baseline.budget.limit(),
            candidates_skipped: baseline.state.candidates_skipped,
            hints_forgotten: baseline.state.hints_forgotten,
            visible_cases: baseline.visible_cases.len(),
            holdout_cases: baseline.holdout_ids.len(),
        })
    }

    /// 阶段 1：基线评估 + 预算初始化 + 用例切分 + 课程排序 + 工具隔离 + 单价。
    async fn stage_baseline(&self) -> anyhow::Result<BaselineStage> {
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

        let rejected_hints = match &self.store {
            Some(store) => store.load_rejected_hints().unwrap_or_default(),
            None => Vec::new(),
        };

        let state = CycleState {
            base_genome: base_genome.clone(),
            current_genome: base_genome,
            current_metrics: baseline_metrics.clone(),
            original_baseline: baseline_metrics,
            outcomes: Vec::new(),
            promoted: None,
            promoted_audit: None,
            generations_run: 0,
            candidates_skipped: 0,
            hints_forgotten: Vec::new(),
            rejected_hints,
        };

        Ok(BaselineStage {
            state,
            budget,
            config,
            visible_cases,
            holdout_ids,
        })
    }

    /// 阶段 2：自动回滚检查。
    ///
    /// 当前生效版本相对父版本明显退化时，先回到父版本并结束本轮。
    fn stage_rollback_check(
        &self,
        baseline: &BaselineStage,
    ) -> anyhow::Result<Option<CycleOutcome>> {
        let base_genome = &baseline.state.base_genome;
        let base_metrics = &baseline.state.original_baseline;

        if self.auto_rollback
            && let Some(store) = &self.store
            && let Some(parent_id) = &base_genome.parent_id
            && let Some(parent_metrics) = store.aggregate(parent_id)?
            && should_rollback(Some(&parent_metrics), base_metrics)
            && let Some(parent) = store.get_genome(parent_id)?
        {
            self.live.rollback(&parent)?;
            return Ok(Some(CycleOutcome {
                baseline: base_metrics.clone(),
                candidates: Vec::new(),
                promoted: None,
                generations_run: 0,
                rolled_back: Some(parent_id.clone()),
                tokens_spent: baseline.budget.spent(),
                token_budget: baseline.budget.limit(),
                candidates_skipped: 0,
                hints_forgotten: Vec::new(),
                visible_cases: baseline.visible_cases.len(),
                holdout_cases: baseline.holdout_ids.len(),
            }));
        }
        Ok(None)
    }

    /// 阶段 3：遗忘已证伪的进化规则。
    ///
    /// 放在轮首而不是轮末：轮首做的话，当前这一轮评估的
    /// 就是「已清理过的」提示词，效果立刻可见。
    fn stage_forgetting(&self, state: &mut CycleState) -> anyhow::Result<()> {
        // 只删**进化加的**规则（`evolved_hints` 记账 + 基线比对兜底），
        // 原始提示词一条都不能少——那是 agent 的人格，不是进化的产物。
        let pruned = ForgettingPolicy::default().prune(
            &mut state.current_genome,
            &state.base_genome,
            &state.rejected_hints,
        );
        for hint in &pruned {
            tracing::info!("forgetting a disproven evolution hint: {hint}");
        }
        // 清账：淘汰后要把规则从清单里移除，
        // 否则下一轮又会把同一条当待淘汰项，反复尝试删除。
        if let Some(store) = &self.store {
            for hint in &pruned {
                for entry in &state.rejected_hints {
                    if &entry.hint == hint {
                        store.clear_rejected_hint(&entry.agent, hint)?;
                    }
                }
            }
        }
        state
            .rejected_hints
            .retain(|entry| !pruned.contains(&entry.hint));
        state.hints_forgotten.extend(pruned);
        Ok(())
    }

    /// 阶段 4：候选生成（含 LLM 提案）。
    ///
    /// 返回空表示"没有候选可评估"，调用方据此结束本轮。
    async fn stage_candidates(
        &self,
        state: &CycleState,
        visible_cases: &[EvolutionCase],
        config: &crate::evolution::experiment::ExperimentConfig,
    ) -> anyhow::Result<Vec<Candidate>> {
        // 代数必须全局单调：历史候选可能已经用过 base+1。
        let next_generation = match &self.store {
            Some(store) => {
                store
                    .current_generation()?
                    .max(state.current_genome.generation)
                    + 1
            }
            None => state.current_genome.generation + 1,
        };
        let mut candidates = generate_candidates(
            &state.current_genome,
            &state.current_metrics,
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
            let runs = store.load_runs(&state.current_genome.id)?;
            let model = config
                .judge_model
                .as_deref()
                .or_else(|| {
                    state
                        .current_genome
                        .agents
                        .values()
                        .next()
                        .map(|gene| gene.model.as_str())
                })
                .unwrap_or("qwen-plus");
            if let Some(candidate) = propose_prompt_candidate(
                model,
                &state.current_genome,
                // **只传可见集**——隐藏测试集的失败证据不能进提案。
                //
                // 这是 holdout 的全部意义：提案者看不到那批用例，
                // 所以它写不出「只对可见集有效」的规则
                // ——至少没法**刻意**针对它们优化。
                visible_cases,
                &runs,
                next_generation,
                proposal_template.as_deref(),
            )
            .await
            {
                candidates.push(candidate);
            }
        }

        Ok(candidates)
    }

    /// 阶段 5：逐候选回放 + 门槛判定。
    ///
    /// 返回**通过门槛**的候选（带指标与判定）。
    /// 已被明确拒绝的候选，其新增的进化规则记入「待淘汰」清单。
    async fn stage_evaluate(
        &self,
        state: &mut CycleState,
        budget: &mut TokenBudget,
        candidates: Vec<Candidate>,
        config: &crate::evolution::experiment::ExperimentConfig,
        holdout_ids: &BTreeSet<String>,
    ) -> anyhow::Result<Vec<(Candidate, AggregateMetrics, Decision)>> {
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
            curriculum::failing_case_ids(&state.current_metrics.per_case);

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
                state.candidates_skipped += 1;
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
                config,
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
                &state.current_metrics,
                &metrics,
                config.trials,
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
            let decision = match decide_holdout(&state.current_metrics, &metrics, holdout_ids) {
                Some(rejection) => rejection,
                None => decision,
            };
            state.outcomes.push(CandidateOutcome {
                generation: candidate.genome.generation as usize,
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
                let hints = prompt_hints_of(&candidate.genome, &state.base_genome);
                // 落库：淘汰清单必须**跨轮**存活。
                if let Some(store) = &self.store {
                    for entry in &hints {
                        store.record_rejected_hint(&entry.agent, &entry.hint)?;
                    }
                }
                state.rejected_hints.extend(hints);
            }
            if decision.is_accept() {
                accepted.push((candidate, metrics, decision));
            }
        }

        Ok(accepted)
    }

    /// 阶段 6：提升激活 + 审计落库。
    fn stage_promote(&self, state: &CycleState) -> anyhow::Result<()> {
        if self.activate
            && let Some(genome) = &state.promoted
        {
            self.live.activate(genome)?;
            // 自动提升的审计落库。
            //
            // 记录**每一次**提升（自动与人工都记，`auto` 字段区分），
            // 这样「现在跑的是哪个版本、为什么」永远能回答，
            // 且发现变差时能精确退回出问题的那一次。
            if let (Some(store), Some(audit)) = (&self.store, &state.promoted_audit) {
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
        Ok(())
    }
}

/// 阶段 1 的产物：基线状态 + 预算 + 评估配置 + 用例切分。
struct BaselineStage {
    /// 循环状态。
    state: CycleState,
    /// 预算账本（阶段 5 会继续往里记账）。
    budget: TokenBudget,
    /// 评估配置（含课程顺序、工具白名单、单价）。
    config: crate::evolution::experiment::ExperimentConfig,
    /// 提案者可见的用例。
    visible_cases: Vec<EvolutionCase>,
    /// 隐藏用例的 id（参与判定，但不参与提案）。
    holdout_ids: BTreeSet<String>,
}
