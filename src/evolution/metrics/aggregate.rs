//! 多次运行 → 逐用例聚合 → 基因组聚合，以及 Pareto 选择。

use std::collections::BTreeMap;

use crate::execution::TokenBreakdown;

use super::model::{AggregateMetrics, CaseAggregate, RunMetrics};

/// 从候选里选 Pareto 前沿中综合质量最高的一个。
pub fn pareto_best<'a>(candidates: &[&'a AggregateMetrics]) -> Option<&'a AggregateMetrics> {
    let front: Vec<&AggregateMetrics> = candidates
        .iter()
        .copied()
        .filter(|candidate| {
            !candidates
                .iter()
                .any(|other| !std::ptr::eq(*other, *candidate) && other.dominates(candidate))
        })
        .collect();
    front.into_iter().max_by(|a, b| {
        a.quality_score()
            .partial_cmp(&b.quality_score())
            .unwrap_or(std::cmp::Ordering::Equal)
    })
}

/// 聚合多次运行。按 `case_id` 分组；每组的 `trials` 可能不同。
pub fn aggregate(genome_id: &str, runs: &[RunMetrics]) -> AggregateMetrics {
    let mut by_case: BTreeMap<&str, Vec<&RunMetrics>> = BTreeMap::new();
    for run in runs {
        by_case.entry(run.case_id.as_str()).or_default().push(run);
    }

    let mut per_case = Vec::new();
    for (case_id, case_runs) in &by_case {
        let trials = case_runs.len();
        let passes = case_runs.iter().filter(|run| run.pass).count();
        let mean = |values: Vec<f64>| {
            if values.is_empty() {
                0.0
            } else {
                values.iter().sum::<f64>() / values.len() as f64
            }
        };
        per_case.push(CaseAggregate {
            case_id: (*case_id).to_owned(),
            tier: case_runs[0].tier.clone(),
            trials,
            passes,
            pass_at_1: passes as f64 / trials as f64,
            pass_k: if passes == trials { 1.0 } else { 0.0 },
            answer_accuracy: mean(case_runs.iter().map(|r| r.answer_accuracy).collect()),
            tool_accuracy: mean(case_runs.iter().map(|r| r.tool_accuracy).collect()),
            chain_score: mean(case_runs.iter().map(|r| r.chain_score).collect()),
            mean_latency_ms: mean_u64(case_runs.iter().map(|r| r.latency_ms).collect()),
            mean_total_tokens: mean_u64(case_runs.iter().map(|r| r.total_tokens).collect()),
            tools_called: {
                let mut tools = case_runs
                    .iter()
                    .flat_map(|run| run.tools_called.iter().cloned())
                    .collect::<Vec<_>>();
                tools.sort();
                tools.dedup();
                tools
            },
            tools_called_all: {
                let mut intersection: Option<Vec<String>> = None;
                for run in case_runs {
                    let mut tools = run.tools_called.clone();
                    tools.sort();
                    tools.dedup();
                    intersection = Some(match intersection {
                        None => tools,
                        Some(previous) => previous
                            .into_iter()
                            .filter(|tool| tools.contains(tool))
                            .collect(),
                    });
                }
                intersection.unwrap_or_default()
            },
        });
    }

    let mean = |values: Vec<f64>| {
        if values.is_empty() {
            0.0
        } else {
            values.iter().sum::<f64>() / values.len() as f64
        }
    };
    let regression_pass = per_case
        .iter()
        .filter(|case| case.tier == "regression")
        .map(|case| case.pass_k)
        .collect::<Vec<_>>();

    let latencies = runs.iter().map(|run| run.latency_ms).collect::<Vec<_>>();
    let costs = runs
        .iter()
        .filter_map(|run| run.cost_usd)
        .collect::<Vec<_>>();

    let mut breakdown = TokenBreakdown::default();
    for run in runs {
        breakdown.merge(&run.token_breakdown);
    }
    let breakdown = breakdown.mean(runs.len() as u64);

    AggregateMetrics {
        genome_id: genome_id.to_owned(),
        trials: runs.len().checked_div(per_case.len().max(1)).unwrap_or(0),
        case_count: per_case.len(),
        answer_accuracy: mean(runs.iter().map(|run| run.answer_accuracy).collect()),
        tool_accuracy: mean(runs.iter().map(|run| run.tool_accuracy).collect()),
        chain_score: mean(runs.iter().map(|run| run.chain_score).collect()),
        pass_rate: mean(runs.iter().map(|run| run.pass as u8 as f64).collect()),
        pass_k_rate: mean(per_case.iter().map(|case| case.pass_k).collect()),
        regression_pass_k: mean(regression_pass),
        latency_p50_ms: percentile(&latencies, 0.50),
        latency_p95_ms: percentile(&latencies, 0.95),
        mean_total_tokens: mean_u64(runs.iter().map(|run| run.total_tokens).collect()),
        mean_cost_usd: if costs.is_empty() {
            None
        } else {
            Some(mean(costs))
        },
        token_breakdown: breakdown,
        per_case,
    }
}

fn mean_u64(values: Vec<u64>) -> u64 {
    if values.is_empty() {
        0
    } else {
        values.iter().sum::<u64>() / values.len() as u64
    }
}

fn percentile(values: &[u64], p: f64) -> u64 {
    if values.is_empty() {
        return 0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let index = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[index.min(sorted.len() - 1)]
}
