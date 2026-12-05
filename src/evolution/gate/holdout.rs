//! 隐藏测试集判定：只在 holdout 上硬否决劣化。

use super::Decision;
use crate::evolution::metrics::{AggregateMetrics, CaseAggregate};

/// 判定候选在**隐藏测试集**上是否没有劣化。
///
/// # 为什么需要
///
/// 提案者与门槛用同一批用例时，「针对这批用例过拟合」和「真的变好了」
/// 在指标上不可区分。隐藏测试集就是那批「提案者没见过的用例」。
///
/// 关键在于**只在 holdout 上单独判**：一个「可见集大胜、holdout 完败」的候选
/// 会被总体提升掩盖（可见集占 80%）。
/// 所以这里是**硬否决**——holdout 劣化即拒绝，不看其它指标。
///
/// # 为什么不要求 holdout 改善
///
/// holdout 的作用是**检验**「这条规则是不是只对可见集有效」，
/// 不是提供额外信息。要求 holdout 也改善会让门槛过严：
/// 样本只有 1 条时，改善与否几乎全是噪声。
/// 所以口径是「**不得劣化**」——能挡住「过拟合型候选」就够了。
pub fn decide_holdout(
    baseline: &AggregateMetrics,
    candidate: &AggregateMetrics,
    holdout_ids: &std::collections::BTreeSet<String>,
) -> Option<Decision> {
    if holdout_ids.is_empty() {
        return None;
    }

    let score = |metrics: &AggregateMetrics| -> Option<f64> {
        let cases: Vec<&CaseAggregate> = metrics
            .per_case
            .iter()
            .filter(|case| holdout_ids.contains(&case.case_id))
            .collect();
        if cases.is_empty() {
            return None;
        }
        Some(
            cases
                .iter()
                .map(|case| {
                    case.answer_accuracy * 0.6 + case.tool_accuracy * 0.25 + case.chain_score * 0.15
                })
                .sum::<f64>()
                / cases.len() as f64,
        )
    };

    let (Some(baseline_score), Some(candidate_score)) = (score(baseline), score(candidate)) else {
        // holdout 用例没有评估数据 → 无法判定。
        //
        // 这里**不拒绝**：数据缺失与「已判定劣化」是两回事。
        // 拒绝会把「评估没覆盖到 holdout」误报成「候选过拟合」。
        return None;
    };

    if candidate_score + 0.01 < baseline_score {
        return Some(Decision::Reject {
            reason: format!(
                "隐藏测试集劣化：{:.3} -> {:.3}（提案者看不到这批用例）",
                baseline_score, candidate_score
            ),
        });
    }
    None
}
