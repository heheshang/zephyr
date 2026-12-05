//! 自动回滚判定：生效版本相对父版本是否显著退化。

use crate::evolution::metrics::AggregateMetrics;

/// 自动回滚判定：当前生效版本相对父版本是否显著退化。
///
/// 只在样本口径一致（case_count / trials 相同）时比较；阈值刻意保守，
/// 避免小样本波动触发回滚。
pub fn should_rollback(parent: Option<&AggregateMetrics>, active: &AggregateMetrics) -> bool {
    let Some(parent) = parent else {
        return false;
    };
    if parent.case_count != active.case_count || parent.trials != active.trials {
        return false;
    }
    let regressed_regression = active.regression_pass_k + 0.20 < parent.regression_pass_k;
    let regressed_answer = active.answer_accuracy + 0.15 < parent.answer_accuracy;
    let regressed_tool = active.tool_accuracy + 0.15 < parent.tool_accuracy;
    regressed_regression || regressed_answer || regressed_tool
}
