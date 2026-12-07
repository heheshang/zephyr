use std::sync::Arc;

use crate::{
    gaia::{
        model::{GaiaEvalResult, GaiaOutput, GaiaRow},
        solver::{solve_gaia_problem_with_retry, solve_gaia_problem_with_tools_with_retry},
    },
    tool::ToolBox,
};

pub const GAIA_PROMPT: &str = r#"You are a general AI assistant. I will ask you a question.
First, determine if you can solve this problem with your current capabilities and set "is_solvable" accordingly.
If you can solve it, set "is_solvable" to true and provide your answer in "final_answer".
If you cannot solve it, set "is_solvable" to false and explain why in "unsolvable_reason".
Your final answer should be a number OR as few words as possible OR a comma-separated list of numbers and/or strings.
If you are asked for a number, don't use a comma to write your number neither use units such as $ or percent sign unless specified otherwise.
If you are asked for a string, don't use articles, neither abbreviations (e.g., for cities), and write the digits in plain text unless specified otherwise.
If you are asked for a comma-separated list, apply the above rules depending on whether the element is a number or a string."#;

fn is_correct(prediction: &str, answer: &str) -> bool {
    // 先 trim 再判空：只含空白的预测等于"没答出来"，
    // 若先判 `is_empty()` 再比较，`"   "` 会与空答案相等而被算成答对。
    let prediction = prediction.trim();
    !prediction.is_empty() && prediction.to_lowercase() == answer.trim().to_lowercase()
}

fn to_eval_result(
    problem: GaiaRow,
    model: &str,
    result: anyhow::Result<GaiaOutput>,
) -> GaiaEvalResult {
    match result {
        Ok(output) => GaiaEvalResult {
            task_id: problem.task_id,
            model: String::from(model),
            correct: is_correct(&output.final_answer, &problem.final_answer),
            is_solvable: Some(output.is_solvable),
            prediction: Some(output.final_answer),
            answer: problem.final_answer,
            unsolvable_reason: Some(output.unsolvable_reason),
            error: None,
        },
        Err(err) => GaiaEvalResult {
            task_id: problem.task_id,
            model: String::from(model),
            correct: false,
            is_solvable: None,
            prediction: None,
            answer: problem.final_answer,
            unsolvable_reason: None,
            error: Some(err.to_string()),
        },
    }
}

pub async fn evaluate_gaia_single(problem: GaiaRow, model: &str) -> GaiaEvalResult {
    let result = solve_gaia_problem_with_retry(model, GAIA_PROMPT, &problem.question).await;
    to_eval_result(problem, model, result)
}

pub async fn evaluate_gaia_single_with_tools(
    problem: GaiaRow,
    model: &str,
    toolbox: Arc<ToolBox>,
) -> GaiaEvalResult {
    let result =
        solve_gaia_problem_with_tools_with_retry(model, GAIA_PROMPT, &problem, toolbox).await;
    to_eval_result(problem, model, result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gaia::model::GaiaOutput;

    fn row(answer: &str) -> GaiaRow {
        GaiaRow {
            task_id: "task-1".to_owned(),
            question: "问题".to_owned(),
            level: "1".to_owned(),
            final_answer: answer.to_owned(),
            file_name: None,
            file_path: None,
        }
    }

    #[test]
    fn answers_are_compared_case_insensitively_after_trimming() {
        // GAIA 的答案要求"尽可能短"，模型常带首尾空白或大小写差异。
        assert!(is_correct("  Paris ", "paris"));
        assert!(is_correct("PARIS", "Paris"));
        assert!(is_correct("42", "42"));
    }

    #[test]
    fn an_empty_prediction_is_never_correct() {
        // 空字符串与空答案相等，但"没答出来"不该被算成答对。
        assert!(!is_correct("", ""));
        assert!(!is_correct("   ", ""));
    }

    #[test]
    fn a_different_answer_is_incorrect() {
        assert!(!is_correct("Paris", "London"));
    }

    #[test]
    fn a_successful_run_carries_the_comparison_and_reason() {
        let result = to_eval_result(
            row("Paris"),
            "test-model",
            Ok(GaiaOutput {
                is_solvable: true,
                unsolvable_reason: String::new(),
                final_answer: "paris".to_owned(),
            }),
        );

        assert_eq!(result.task_id, "task-1");
        assert_eq!(result.model, "test-model");
        assert!(result.correct);
        assert_eq!(result.is_solvable, Some(true));
        assert_eq!(result.prediction.as_deref(), Some("paris"));
        assert_eq!(result.answer, "Paris");
        assert_eq!(result.unsolvable_reason.as_deref(), Some(""));
        assert!(result.error.is_none());
    }

    #[test]
    fn an_unsolvable_verdict_is_preserved() {
        let result = to_eval_result(
            row("42"),
            "test-model",
            Ok(GaiaOutput {
                is_solvable: false,
                unsolvable_reason: "缺少附件".to_owned(),
                final_answer: String::new(),
            }),
        );

        assert!(!result.correct);
        assert_eq!(result.is_solvable, Some(false));
        assert_eq!(result.unsolvable_reason.as_deref(), Some("缺少附件"));
        assert!(result.error.is_none());
    }

    #[test]
    fn an_error_run_is_recorded_as_a_failed_case() {
        let result = to_eval_result(
            row("Paris"),
            "test-model",
            Err(anyhow::anyhow!("network unreachable")),
        );

        assert!(!result.correct);
        assert!(result.is_solvable.is_none());
        assert!(result.prediction.is_none());
        assert_eq!(result.answer, "Paris");
        assert!(
            result
                .error
                .as_deref()
                .is_some_and(|e| e.contains("network unreachable")),
            "{:?}",
            result.error
        );
    }

    #[test]
    fn the_default_prompt_asks_for_the_json_verdict() {
        assert!(GAIA_PROMPT.contains("is_solvable"));
        assert!(GAIA_PROMPT.contains("final_answer"));
        assert!(GAIA_PROMPT.contains("unsolvable_reason"));
    }
}
