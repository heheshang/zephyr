//! 三档判定：accept / needs_more_evidence / reject。

use super::Decision;
use crate::evolution::metrics::AggregateMetrics;

pub(super) fn decide(
    baseline: &AggregateMetrics,
    candidate: &AggregateMetrics,
    improved: usize,
    regressed: usize,
    p_value: f64,
) -> Decision {
    // ---- 与 `eval/promotion_gate.py` 同源的三档判定 ----
    //
    // 这里的分档必须与 Python 侧**逐条对应**，否则会出现
    // 「进化说通过、CI 说失败」或反过来的情况。
    //
    // | 情形                    | 结论                 |
    // |-------------------------|----------------------|
    // | 有退化                  | reject（证据充分，确实更差） |
    // | 无修复（持平）           | reject（持平不算改进） |
    // | 有修复但配对检验不显著    | needs_more_evidence（**证据不足**） |
    // | 有修复且配对检验显著      | accept（证据充分，确实更好） |
    //
    // 第三档是**「样本不足必须单列」**的直接后果：
    // 当成「通过」→ 用噪音改系统，循环变成随机游走；
    // 当成「拒绝」→ 证据永远攒不够，循环永远不前进。
    // 正确做法是明确承认「不知道」，然后去攒更多证据。

    // 有退化 → 拒绝：候选引入了新的不稳定，不管它修了多少。
    // 修复可以回退，退化会直接影响用户。
    if regressed > 0 {
        return Decision::Reject {
            reason: format!(
                "候选引入 {regressed} 条退化用例（基线全对但候选不全对）：修复 {improved} 条"
            ),
        };
    }

    // 延迟收益用中位数判定：p95 在小样本下几乎等于最大值，一次网络抖动
    // 就能让“无效果”的候选看起来快了 70%。p95 只作为上限守卫。
    //
    // 这一档必须在「无修复 → 拒绝」**之前**：
    // 成本/延迟是**独立的改进轴**——通过数一条没变但延迟降了 30%，
    // 同样是变好了。Python 侧只判定通过数（没有成本维度），
    // 但 Rust 侧有成本维度，两边都保留各自的轴。
    let latency_gain =
        1.0 - candidate.latency_p50_ms as f64 / baseline.latency_p50_ms.max(1) as f64;
    let token_gain =
        1.0 - candidate.mean_total_tokens as f64 / baseline.mean_total_tokens.max(1) as f64;
    let cost_gain = match (baseline.mean_cost_usd, candidate.mean_cost_usd) {
        (Some(base), Some(candidate)) if base > 0.0 => 1.0 - candidate / base,
        _ => 0.0,
    };
    if latency_gain > 0.20 || token_gain > 0.20 || cost_gain > 0.20 {
        return Decision::Accept {
            reason: format!(
                "成本指标改善且无硬指标退化：中位延迟改善 {:.0}%，token 改善 {:.0}%，成本改善 {:.0}%",
                latency_gain * 100.0,
                token_gain * 100.0,
                cost_gain * 100.0
            ),
        };
    }

    // 无修复 → 拒绝：「不比原来差」不等于「更好」，持平不算改进。
    if improved == 0 {
        return Decision::Reject {
            reason: format!(
                "候选未带来改进：修复 0 条（基线质量 {:.3}，候选 {:.3}），持平不算改进",
                baseline.quality_score(),
                candidate.quality_score()
            ),
        };
    }

    if p_value < 0.05 {
        return Decision::Accept {
            reason: format!(
                "回答/工具通过数显著提升：修复 {improved}，退化 {regressed}，McNemar p={p_value:.4}"
            ),
        };
    }

    if candidate.tool_accuracy > baseline.tool_accuracy + 0.05
        || candidate.chain_score > baseline.chain_score + 0.05
    {
        return Decision::Accept {
            reason: format!(
                "工具/链路指标提升：工具 {:.3} -> {:.3}，链路 {:.3} -> {:.3}",
                baseline.tool_accuracy,
                candidate.tool_accuracy,
                baseline.chain_score,
                candidate.chain_score
            ),
        };
    }

    // 有修复、有退化 0，但配对检验不显著 → **证据不足**，不是「没变好」。
    //
    // 这一档必须与上面两条区分开：候选确实修好了东西，只是修复数量
    // 还不足以与运气区分。报成 reject 会让「变好了」被记成「没变好」，
    // 下一步就不知道该去攒证据还是该放弃这条线索。
    Decision::NeedsMoreEvidence {
        reason: format!(
            "候选修复了 {improved} 条用例，但配对检验未达显著（p={p_value:.3} ≥ 0.05）——\
             修复数量太少，还可能是运气；需要更多证据才能确认",
            p_value = p_value
        ),
    }
}
