//! 硬指标守卫：回归、回答、工具、链路、延迟、token、成本。

use super::Decision;
use crate::evolution::metrics::AggregateMetrics;

pub(super) fn check(
    baseline: &AggregateMetrics,
    candidate: &AggregateMetrics,
) -> Result<(), Decision> {
    if candidate.regression_pass_k + 0.01 < baseline.regression_pass_k {
        return Err(Decision::Reject {
            reason: format!(
                "回归集 pass^k 下降：{} -> {}",
                baseline.regression_pass_k, candidate.regression_pass_k
            ),
        });
    }
    if candidate.answer_accuracy + 0.02 < baseline.answer_accuracy {
        return Err(Decision::Reject {
            reason: format!(
                "回答准确率下降：{:.3} -> {:.3}",
                baseline.answer_accuracy, candidate.answer_accuracy
            ),
        });
    }
    if candidate.tool_accuracy + 0.02 < baseline.tool_accuracy {
        return Err(Decision::Reject {
            reason: format!(
                "工具准确率下降：{:.3} -> {:.3}",
                baseline.tool_accuracy, candidate.tool_accuracy
            ),
        });
    }
    if candidate.chain_score + 0.05 < baseline.chain_score {
        return Err(Decision::Reject {
            reason: format!(
                "工具链路质量下降：{:.3} -> {:.3}",
                baseline.chain_score, candidate.chain_score
            ),
        });
    }
    if baseline.latency_p50_ms > 0
        && candidate.latency_p50_ms > baseline.latency_p50_ms.saturating_mul(15) / 10 + 250
    {
        return Err(Decision::Reject {
            reason: format!(
                "中位延迟超出预算：{}ms -> {}ms",
                baseline.latency_p50_ms, candidate.latency_p50_ms
            ),
        });
    }
    // p95 只保留一个绝对异常上限，避免一次网络卡死拖垮整个候选。
    if candidate.latency_p95_ms > 60_000 {
        return Err(Decision::Reject {
            reason: format!("p95 延迟超过 60s：{}ms", candidate.latency_p95_ms),
        });
    }
    if baseline.mean_total_tokens > 0
        && candidate.mean_total_tokens > baseline.mean_total_tokens.saturating_mul(13) / 10
    {
        return Err(Decision::Reject {
            reason: format!(
                "token 使用量超出预算：{} -> {}",
                baseline.mean_total_tokens, candidate.mean_total_tokens
            ),
        });
    }
    if let (Some(base_cost), Some(candidate_cost)) =
        (baseline.mean_cost_usd, candidate.mean_cost_usd)
        && candidate_cost > base_cost * 1.30
    {
        return Err(Decision::Reject {
            reason: format!("成本超出预算：${base_cost:.4} -> ${candidate_cost:.4}"),
        });
    }
    Ok(())
}
