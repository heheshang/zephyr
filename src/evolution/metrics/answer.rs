//! 回答准确率：Judge > 终态断言 > 运行成功。

use super::model::RunOutcome;
use crate::evolution::case::EvolutionCase;

/// 回答准确率：Judge > 终态断言 > 运行成功。
pub fn answer_accuracy(case: &EvolutionCase, run: &RunOutcome) -> f64 {
    if let Some(judged) = run.judged {
        return if judged { 1.0 } else { 0.0 };
    }

    if !case.expected_outcome_facts.is_empty() {
        let ok = case
            .expected_outcome_facts
            .iter()
            .all(|(key, want)| run.outcome.get(key).map(|got| got == want).unwrap_or(false));
        return if ok { 1.0 } else { 0.0 };
    }

    if run.success { 1.0 } else { 0.0 }
}
