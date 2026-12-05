//! 工具链路：期望顺序与实际顺序的 LCS F1。

use super::model::ToolCall;
use crate::constant::{FINAL_ANSWER_TOOL_NAME, TRANSFER_TOOL_NAME};
use crate::evolution::case::EvolutionCase;

/// 控制流工具不计入"工具调用链路"指标。
const CHAIN_IGNORED_TOOLS: &[&str] = &[TRANSFER_TOOL_NAME, FINAL_ANSWER_TOOL_NAME];

/// 工具调用链路：期望顺序与实际顺序的 LCS F1。
pub fn chain_score(case: &EvolutionCase, calls: &[ToolCall]) -> f64 {
    let expected: Vec<&str> = case
        .expected_tools
        .iter()
        .map(String::as_str)
        .filter(|name| !CHAIN_IGNORED_TOOLS.contains(name))
        .collect();
    if expected.is_empty() {
        return 1.0;
    }

    let actual: Vec<&str> = calls
        .iter()
        .map(|call| call.name.as_str())
        .filter(|name| !CHAIN_IGNORED_TOOLS.contains(name))
        .collect();
    if actual.is_empty() {
        return 0.0;
    }

    let lcs = lcs_len(&expected, &actual);
    2.0 * lcs as f64 / (expected.len() + actual.len()) as f64
}

fn lcs_len(a: &[&str], b: &[&str]) -> usize {
    let mut dp = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            dp[i][j] = if a[i - 1] == b[j - 1] {
                dp[i - 1][j - 1] + 1
            } else {
                dp[i - 1][j].max(dp[i][j - 1])
            };
        }
    }
    dp[a.len()][b.len()]
}
