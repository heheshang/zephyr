//! GAIA 评测结果汇总。
//!
//! # 为什么从 `bin/gaia.rs` 抽到这里
//!
//! 汇总逻辑原本写死在二进制入口里——它算的是「评测到底准不准」，
//! 也就是这套 GAIA 管线**唯一有意义的产出**，却完全无法被测试。
//! 二进制里的代码只能靠真的跑一遍 GAIA 数据集才能验证，
//! 那需要 HuggingFace 凭据与真金白银的 token。
//!
//! 抽成纯函数后，准确率口径这件事就有了确定的定义，
//! 也就能用构造出来的结果集直接断言。
//!
//! # 准确率口径
//!
//! **分母是全部被评测的题目，包含执行失败的**。
//!
//! 失败的题目同样消耗了题目预算，也同样没答对——
//! 把它们排除在分母之外会让准确率虚高：
//! 10 道题答对 1 道、另有 9 道全部执行失败，
//! 按「只算成功的」口径是 100%，按真实口径是 10%。
//!
//! 因此 [`GaiaSummary::accuracy`] 的分母是 [`GaiaSummary::total`]，
//! 而 [`GaiaSummary::failed`] 同时包含「答错」与「执行失败」。

use crate::gaia::model::GaiaEvalResult;

/// 一道题目的评测结局。
///
/// 两种可能：拿到了判定（哪怕判错），或者执行本身失败
/// （网络错误、模型返回无法解析等）。
#[derive(Debug)]
pub enum GaiaOutcome {
    /// 拿到了判定结果。
    Evaluated(GaiaEvalResult),
    /// 执行失败，没拿到判定。
    Failed,
}

/// 一批题目的汇总结果。
#[derive(Debug, Default, Clone, PartialEq)]
pub struct GaiaSummary {
    /// 被评测的题目总数（含执行失败的）。
    pub total: usize,
    /// 判定为正确的题目数。
    pub correct: usize,
    /// 执行失败、没拿到判定的题目数。
    pub errored: usize,
}

impl GaiaSummary {
    /// 未通过的题目数：答错的 + 执行失败的。
    pub fn failed(&self) -> usize {
        self.total.saturating_sub(self.correct)
    }

    /// 准确率（0.0 ~ 1.0）。
    ///
    /// 没有题目时返回 `0.0`——避免除零得到 `NaN`。
    pub fn accuracy(&self) -> f64 {
        if self.total == 0 {
            return 0.0;
        }
        self.correct as f64 / self.total as f64
    }
}

/// 汇总一批评测结局。
pub fn summarize(outcomes: &[GaiaOutcome]) -> GaiaSummary {
    let mut summary = GaiaSummary {
        total: outcomes.len(),
        ..GaiaSummary::default()
    };

    for outcome in outcomes {
        match outcome {
            GaiaOutcome::Evaluated(result) if result.correct => summary.correct += 1,
            GaiaOutcome::Evaluated(_) => {}
            GaiaOutcome::Failed => summary.errored += 1,
        }
    }

    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gaia::model::GaiaEvalResult;

    fn result(correct: bool) -> GaiaEvalResult {
        GaiaEvalResult {
            task_id: "task-1".to_owned(),
            model: "test-model".to_owned(),
            correct,
            is_solvable: Some(true),
            prediction: Some("42".to_owned()),
            answer: "42".to_owned(),
            unsolvable_reason: None,
            error: None,
        }
    }

    #[test]
    fn an_empty_run_has_no_accuracy() {
        let summary = summarize(&[]);

        assert_eq!(summary.total, 0);
        assert_eq!(summary.correct, 0);
        assert_eq!(summary.errored, 0);
        assert_eq!(summary.failed(), 0);
        assert_eq!(summary.accuracy(), 0.0);
    }

    #[test]
    fn only_correct_answers_count_as_correct() {
        let outcomes = vec![
            GaiaOutcome::Evaluated(result(true)),
            GaiaOutcome::Evaluated(result(false)),
            GaiaOutcome::Evaluated(result(true)),
        ];

        let summary = summarize(&outcomes);

        assert_eq!(summary.total, 3);
        assert_eq!(summary.correct, 2);
        assert_eq!(summary.errored, 0);
        assert_eq!(summary.failed(), 1);
        assert!((summary.accuracy() - 2.0 / 3.0).abs() < f64::EPSILON);
    }

    #[test]
    fn failed_runs_stay_in_the_denominator() {
        // 回归：曾经把执行失败的题目排除在分母之外，
        // 于是「答对 1 道、失败 9 道」被算成 100% 准确率。
        let outcomes = vec![
            GaiaOutcome::Evaluated(result(true)),
            GaiaOutcome::Failed,
            GaiaOutcome::Failed,
        ];

        let summary = summarize(&outcomes);

        assert_eq!(summary.total, 3);
        assert_eq!(summary.correct, 1);
        assert_eq!(summary.errored, 2);
        assert_eq!(summary.failed(), 2);
        assert!(
            (summary.accuracy() - 1.0 / 3.0).abs() < f64::EPSILON,
            "准确率: {}",
            summary.accuracy()
        );
    }

    #[test]
    fn an_all_failed_run_scores_zero() {
        let outcomes = vec![GaiaOutcome::Failed, GaiaOutcome::Failed];

        let summary = summarize(&outcomes);

        assert_eq!(summary.total, 2);
        assert_eq!(summary.correct, 0);
        assert_eq!(summary.errored, 2);
        assert_eq!(summary.failed(), 2);
        assert_eq!(summary.accuracy(), 0.0);
    }
}
