//! 给单次运行打分。

use super::{
    answer_accuracy, chain_score,
    model::{RunMetrics, RunOutcome},
    tool_accuracy,
};
use crate::evolution::case::EvolutionCase;

/// 给一次运行打分。
pub fn evaluate_case(
    genome_id: &str,
    case: &EvolutionCase,
    trial: usize,
    run: &RunOutcome,
) -> RunMetrics {
    let tool_accuracy = tool_accuracy(case, &run.tools_called);
    let chain_score = chain_score(case, &run.tools_called);
    let answer_accuracy = answer_accuracy(case, run);

    // 一条用例"通过"的判定：运行成功、工具基本正确、回答达标、链路不太差。
    let pass = run.success && tool_accuracy >= 0.8 && answer_accuracy >= 0.5 && chain_score >= 0.5;

    RunMetrics {
        genome_id: genome_id.to_owned(),
        case_id: case.case_id.clone(),
        tier: case.tier.clone(),
        trial,
        pass,
        success: run.success,
        answer_accuracy,
        tool_accuracy,
        chain_score,
        latency_ms: run.latency_ms,
        input_tokens: run.input_tokens,
        output_tokens: run.output_tokens,
        total_tokens: run.input_tokens + run.output_tokens,
        cost_usd: crate::eval::cost::estimate_from_env(run.input_tokens, run.output_tokens),
        steps: run.steps,
        tools_called: run
            .tools_called
            .iter()
            .map(|call| call.name.clone())
            .collect(),
        error: run.error.clone(),
        actual_output: run.output.clone(),
        judge_reason: run.judge_reason.clone(),
        token_breakdown: run.token_breakdown.clone(),
    }
}
