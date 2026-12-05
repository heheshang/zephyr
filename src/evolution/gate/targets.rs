//! 目标用例检查：失败证据里的用例必须提升 pass^k。

use super::Decision;
use crate::evolution::metrics::AggregateMetrics;

pub(super) fn check(
    baseline: &AggregateMetrics,
    candidate: &AggregateMetrics,
    required_cases: &[String],
) -> Result<(), Decision> {
    for case_id in required_cases {
        let baseline_case = baseline
            .per_case
            .iter()
            .find(|case| &case.case_id == case_id);
        let candidate_case = candidate
            .per_case
            .iter()
            .find(|case| &case.case_id == case_id);
        let (Some(baseline_case), Some(candidate_case)) = (baseline_case, candidate_case) else {
            return Err(Decision::Reject {
                reason: format!("目标用例 '{case_id}' 缺少评估数据"),
            });
        };
        // ⚠️ 门槛逐条检查目标用例，**第一个未改善的就是拒绝原因**。
        // 所以目标清单的顺序有诊断价值——它按课程顺序排（回归优先），
        // 报出来的第一条就是最该修的那条。
        if candidate_case.pass_k <= baseline_case.pass_k {
            return Err(Decision::Reject {
                reason: format!(
                    "目标用例 '{case_id}' 未改善：pass^k {:.3} -> {:.3}（需 k 次全对才算修好）",
                    baseline_case.pass_k, candidate_case.pass_k
                ),
            });
        }
    }
    Ok(())
}
