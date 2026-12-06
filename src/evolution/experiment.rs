//! 回放实验：把一个基因组放到同一批用例上跑 k 次，产出多维指标。
//!
//! 关键隔离：
//! - 每次试验使用**独立会话**，候选不会接在基线历史上跑；
//! - 派生树的工具箱 / 观测器 / callback 与基线共享，只有基因组维度不同；
//! - 不传 session manager，避免候选实验写入线上会话库。

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
    time::Instant,
};

use crate::{
    agent::{
        context::ExecutionContext,
        model::{Agent, AgentStatus},
        runtime::push_user_message,
    },
    constant::{KNOWLEDGE_DB, MEMORY_DB},
    eval::{
        outcome::{OutcomeSnapshot, default_outcome_source},
        transcript::{Transcript, TranscriptBuilder, TranscriptPart},
    },
    session::model::Session,
};

use super::{
    case::EvolutionCase,
    genome::Genome,
    judge::AnswerJudge,
    metrics::{AggregateMetrics, RunOutcome, ToolCall, aggregate, evaluate_case},
    store::EvolutionStore,
};
use crate::constant::ADD_KNOWLEDGE_TOOL_NAME;

#[derive(Clone, Debug)]
pub struct ExperimentConfig {
    /// 每条用例跑几次。pass^k 要求 k 次全对。
    pub trials: usize,
    /// 回答准确率 Judge 使用的模型；`None` 时退化为终态断言。
    pub judge_model: Option<String>,
    /// 限制参与实验的用例数，控制成本。
    pub max_cases: Option<usize>,
    /// 是否采集环境终态。
    pub capture_outcome: bool,
    /// 实验期间禁止的写工具。默认阻止知识库写入，避免进化评估污染线上数据。
    ///
    /// 这是**黑名单**——只在 `tool_allowlist` 为 `None` 时生效。
    /// 有白名单时，白名单已经排除了所有不该用的工具，黑名单不再需要。
    pub blocked_tools: Vec<String>,
    /// 评估期允许使用的工具白名单。
    ///
    /// `Some(白名单)` 时，评估期的工具箱**只剩**白名单里的工具——
    /// 危险工具（删文件 / 跑代码 / 传文件）**根本不在工具箱里**，
    /// 模型看不到也就不会调，副作用物理上不可能发生。
    ///
    /// `None` 时维持既有黑名单行为。
    ///
    /// 白名单通常由 [`super::isolation::allowed_tools`] 从用例的
    /// `expected_tools` 推导 + 保留控制流工具，见
    /// `docs/design/evolution-isolation.md`。
    pub tool_allowlist: Option<BTreeSet<String>>,
    /// 用例的**课程顺序**（`case_id` 列表）。
    ///
    /// `Some(顺序)` 时，评估按这个顺序取用例（前 `max_cases` 条）；
    /// `None` 时退回按传入顺序。
    ///
    /// 为什么要显式传顺序而不是评估侧自己排：
    /// **排序只有一处**。两处各排一次会得出不同结果——
    /// 提案看的是「先修哪条」，评估看的是「先测哪条」，
    /// 两者不一致时，指标与证据就对不上。
    pub case_order: Option<Vec<String>>,
    /// 模型单价（每百万 token）：模型替换维度用它比较成本。
    pub model_prices: HashMap<String, (f64, f64)>,
    /// 评估时统一覆盖 temperature（默认 0.0），降低 LLM 采样方差。
    ///
    /// 只覆盖未显式设置 temperature 的 agent；temperature 维度仍是可进化的。
    pub temperature_override: Option<f32>,
}

impl Default for ExperimentConfig {
    fn default() -> Self {
        Self {
            trials: 3,
            judge_model: None,
            max_cases: None,
            capture_outcome: true,
            blocked_tools: vec![ADD_KNOWLEDGE_TOOL_NAME.to_owned()],
            tool_allowlist: None,
            case_order: None,
            model_prices: HashMap::new(),
            temperature_override: Some(0.0),
        }
    }
}

/// 在一个基因组上跑完整实验。
pub async fn evaluate_genome(
    genome: &Genome,
    baseline: &Arc<Agent>,
    cases: &[EvolutionCase],
    config: &ExperimentConfig,
    store: Option<&EvolutionStore>,
) -> anyhow::Result<AggregateMetrics> {
    let mut experiment_genome = genome.clone();
    match &config.tool_allowlist {
        // 白名单模式：工具箱**只剩**白名单里的工具。
        //
        // 危险工具（删文件 / 跑代码 / 传文件）根本不在工具箱里——
        // 模型看不到也就不会调，副作用物理上不可能发生。
        Some(allowlist) => {
            experiment_genome.apply_isolation_to_genes(baseline, allowlist);
        }
        // 黑名单模式：只在白名单缺失时生效。
        None => {
            if !config.blocked_tools.is_empty() {
                for gene in experiment_genome.agents.values_mut() {
                    if let Some(enabled) = &mut gene.enabled_tools {
                        for tool in &config.blocked_tools {
                            enabled.remove(tool);
                        }
                    }
                    gene.tool_chain
                        .retain(|tool| !config.blocked_tools.contains(tool));
                }
            }
        }
    }
    if let Some(temperature) = config.temperature_override {
        for gene in experiment_genome.agents.values_mut() {
            if gene.temperature.is_none() {
                gene.temperature = Some(temperature);
            }
        }
    }
    experiment_genome.validate(baseline)?;
    let root = experiment_genome.apply(baseline, None)?;
    let judge = config
        .judge_model
        .as_ref()
        .map(|model| AnswerJudge::new(model.clone()));
    let outcome_source = config
        .capture_outcome
        .then(|| default_outcome_source(Some(MEMORY_DB), Some(KNOWLEDGE_DB)));

    // 用例选择：按**课程顺序**取前 `max_cases` 条。
    //
    // 原状是 `&cases[..min(limit)]`——纯位置截断，
    // 哪几条被选中取决于文件顺序，不取决于「哪条更需要修」。
    // 被挤出去的用例**完全不被评估**，
    // 候选在那几条上的退化就看不见——退化被系统性漏掉。
    let ordered: Vec<&EvolutionCase> = match &config.case_order {
        Some(order) => {
            // 按给定顺序重排；顺序里没有的用例**追加在后面**——
            // 漏一条不该让评估失能。
            let mut by_id: BTreeMap<&str, &EvolutionCase> = BTreeMap::new();
            for case in cases {
                by_id.insert(case.case_id.as_str(), case);
            }
            let mut picked: Vec<&EvolutionCase> = Vec::new();
            for case_id in order {
                if let Some(case) = by_id.remove(case_id.as_str()) {
                    picked.push(case);
                }
            }
            picked.extend(by_id.into_values());
            picked
        }
        None => cases.iter().collect(),
    };
    let cases = match config.max_cases {
        Some(limit) => &ordered[..ordered.len().min(limit)],
        None => &ordered[..],
    };

    let mut runs = Vec::new();
    for case in cases {
        for trial in 0..config.trials.max(1) {
            let session_id = format!(
                "evolve-{}-{}-{trial}",
                genome.id,
                case.case_id.replace(':', "-")
            );
            let mut context = ExecutionContext::new(Session::new(session_id, None));
            crate::session::cost::set_cost_config(&mut context.session, &genome.cost);
            push_user_message(&mut context, &case.input);

            let started = Instant::now();
            let result = root.run_in_context(context).await;
            let run_model = result
                .as_ref()
                .ok()
                .map(|result| result.context.model.clone());
            let latency_ms = started.elapsed().as_millis() as u64;
            let outcome = outcome_source
                .as_ref()
                .map(|source| source.capture())
                .unwrap_or_else(OutcomeSnapshot::empty);

            let run = match result {
                Ok(result) => {
                    // 只取本回合的事件：trial 用的是全新会话，
                    // 但按 `execution_id` 取更保险——将来若复用会话做多次 trial，
                    // 轨迹不会串到别的 trial 上。
                    let transcript =
                        TranscriptBuilder::from_event_refs(&result.context.turn_events());
                    let output = transcript.final_output().unwrap_or_default();
                    let tools = extract_tools(&transcript);
                    let judged = match &judge {
                        Some(judge) => judge.judge(case, &output, &tools).await,
                        None => None,
                    };
                    let complete = matches!(result.status, AgentStatus::Complete);
                    RunOutcome {
                        case_id: case.case_id.clone(),
                        output,
                        tools_called: tools,
                        latency_ms,
                        input_tokens: result.context.input_tokens,
                        output_tokens: result.context.output_tokens,
                        steps: result.context.total_steps,
                        success: complete,
                        error: (!complete)
                            .then(|| format!("agent did not complete: {:?}", result.status)),
                        outcome,
                        judged: judged.as_ref().map(|(passed, _)| *passed),
                        judge_reason: judged.map(|(_, reason)| reason),
                        token_breakdown: result.context.token_breakdown.clone(),
                    }
                }
                Err(error) => {
                    let outcome = outcome_source
                        .as_ref()
                        .map(|source| source.capture())
                        .unwrap_or_else(OutcomeSnapshot::empty);
                    RunOutcome {
                        case_id: case.case_id.clone(),
                        output: String::new(),
                        tools_called: Vec::new(),
                        latency_ms,
                        input_tokens: 0,
                        output_tokens: 0,
                        steps: 0,
                        success: false,
                        error: Some(format!("{error:#}")),
                        outcome,
                        judged: None,
                        judge_reason: None,
                        token_breakdown: Default::default(),
                    }
                }
            };

            let mut metrics = evaluate_case(&genome.id, case, trial, &run);
            if let Some(model) = &run_model
                && let Some((input_rate, output_rate)) = config.model_prices.get(model)
            {
                metrics.cost_usd = Some(crate::eval::cost::estimate(
                    metrics.input_tokens,
                    metrics.output_tokens,
                    *input_rate,
                    *output_rate,
                ));
            }
            if let Some(store) = store {
                store.save_run(&metrics)?;
            }
            runs.push(metrics);
        }
    }

    Ok(aggregate(&genome.id, &runs))
}

fn extract_tools(transcript: &Transcript) -> Vec<ToolCall> {
    let mut results = HashMap::new();
    for message in &transcript.messages {
        for part in &message.parts {
            if let TranscriptPart::ToolCallResponse { id, success, .. } = part {
                results.insert(id.clone(), *success);
            }
        }
    }

    let mut calls = Vec::new();
    for message in &transcript.messages {
        for part in &message.parts {
            if let TranscriptPart::ToolCall {
                id,
                name,
                arguments,
            } = part
            {
                calls.push(ToolCall {
                    name: name.clone(),
                    arguments: arguments.clone(),
                    success: results.get(id).copied().unwrap_or(true),
                });
            }
        }
    }
    calls
}
