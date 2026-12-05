//! 配对统计：McNemar 精确检验与通过数统计。

use crate::evolution::metrics::{AggregateMetrics, paired_passes};

/// 统计基线通过、候选未通过（regressed）与反向（improved）的用例数。
pub(super) fn paired_counts(
    baseline: &AggregateMetrics,
    candidate: &AggregateMetrics,
) -> (usize, usize) {
    let baseline_passes = paired_passes(baseline);
    let candidate_passes = paired_passes(candidate);
    let mut improved = 0usize;
    let mut regressed = 0usize;
    for (case_id, baseline_pass) in &baseline_passes {
        let Some(candidate_pass) = candidate_passes.get(case_id) else {
            continue;
        };
        match (*baseline_pass, *candidate_pass) {
            (false, true) => improved += 1,
            (true, false) => regressed += 1,
            _ => {}
        }
    }
    (improved, regressed)
}

/// 精确 McNemar 检验（双侧）。
pub fn mcnemar_exact(b: usize, c: usize) -> f64 {
    let n = b + c;
    if n == 0 {
        return 1.0;
    }
    let k = b.min(c);
    let mut tail = 0.0;
    for i in 0..=k {
        tail += choose(n, i) * 0.5f64.powi(n as i32);
    }
    (2.0 * tail).min(1.0)
}

fn choose(n: usize, k: usize) -> f64 {
    let k = k.min(n - k);
    let mut result = 1.0;
    for i in 0..k {
        result *= (n - i) as f64 / (i + 1) as f64;
    }
    result
}
