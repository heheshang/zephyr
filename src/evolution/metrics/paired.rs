//! 配对通过标记：供 McNemar 与门槛使用。

use std::collections::HashMap;

use super::model::AggregateMetrics;

/// 按 case_id 取基线/候选的通过标记，供 McNemar 使用。
pub fn paired_passes(metrics: &AggregateMetrics) -> HashMap<&str, bool> {
    metrics
        .per_case
        .iter()
        .map(|case| (case.case_id.as_str(), case.pass_k >= 1.0))
        .collect()
}
