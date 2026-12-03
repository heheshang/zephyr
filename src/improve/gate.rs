//! Promotion 门槛：决定一个候选够不够格生效。
//!
//! # 这一层是"薄壳"
//!
//! 判定逻辑**只在 Python 侧有一份**——`eval/promotion_gate.py`，
//! 它复用 `eval/pass_k.py` 的 Wilson 下界与 McNemar 配对检验，
//! 与 CI 门禁同源。
//!
//! Rust 侧只做三件事：编排调用、解析结果、把结论落库。
//!
//! # 为什么不把判定逻辑写在 Rust 里
//!
//! 因为 CI 门禁（`eval/test_deepeval_gate.py`）已经在用 `pass_k.py`。
//! Rust 侧再写一份 Wilson/McNemar，两边就会漂移——
//! 改进循环认为"显著改进"，CI 门禁认为"没有统计证据"。
//!
//! 代价是多一次进程启动，收益是口径永远一致。
//!
//! # 三档结论
//!
//! | 结论 | 含义 |
//! |------|------|
//! | `Accept` | 证据充分，候选确实更好 |
//! | `NeedsMoreEvidence` | **样本不足**，不能下结论 |
//! | `Reject` | 证据充分，候选没带来改进或引入了退化 |
//!
//! # 为什么"样本不足"必须单列一档
//!
//! 这是最容易被做错的地方：
//!
//! - 当成"通过" → 用噪音改系统，改进循环变成随机游走；
//! - 当成"拒绝" → 证据永远攒不够，循环永远不前进。
//!
//! 正确做法是**明确承认"不知道"**，然后去攒更多证据。

use std::{path::PathBuf, process::Command};

use serde::{Deserialize, Serialize};

use crate::improve::store::Verdict;

/// 门槛判定结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PromotionDecision {
    /// 结论。
    pub verdict: Verdict,
    /// 基线的可靠率（全对用例占比）。
    pub baseline_score: f64,
    /// 候选的可靠率。
    pub candidate_score: f64,
    /// 逐用例的判定。
    pub cases: Vec<CaseOutcome>,
    /// 人类可读的理由。
    pub reason: String,
    /// 还需要多少次试验才能下结论。
    pub needed_trials: usize,
}

/// 单条用例的判定。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaseOutcome {
    pub case_id: String,
    /// 基线是否全对。
    pub baseline_passed: bool,
    /// 候选是否全对。
    pub candidate_passed: bool,
}

/// 门槛的错误。
#[derive(Debug, thiserror::Error)]
pub enum GateError {
    /// 门槛脚本不存在或跑不起来。
    #[error("failed to run the promotion gate: {0:#}")]
    Execution(String),
    /// 门槛输出无法解析。
    #[error("failed to parse the promotion gate output: {0:#}")]
    Parse(#[from] serde_json::Error),
}

/// Promotion 门槛。
pub struct PromotionGate {
    script: PathBuf,
    python: String,
    /// 每条用例至少要跑多少次。
    min_trials: usize,
    /// 显著性水平。
    significance: f64,
}

impl Default for PromotionGate {
    fn default() -> Self {
        Self::new()
    }
}

impl PromotionGate {
    /// 用默认配置构造。
    ///
    /// `min_trials = 3` 与 CI 门禁的 pass^k 默认值一致。
    pub fn new() -> Self {
        Self {
            script: PathBuf::from("eval/promotion_gate.py"),
            python: "python3".to_owned(),
            min_trials: 3,
            significance: 0.05,
        }
    }

    /// 指定门槛脚本路径。
    pub fn with_script(mut self, path: impl Into<PathBuf>) -> Self {
        self.script = path.into();
        self
    }

    /// 指定 Python 解释器。
    pub fn with_python(mut self, python: impl Into<String>) -> Self {
        self.python = python.into();
        self
    }

    /// 设置每条用例的最少试验次数。
    pub fn with_min_trials(mut self, min_trials: usize) -> Self {
        self.min_trials = min_trials;
        self
    }

    /// 门槛脚本是否可用。
    pub fn is_available(&self) -> bool {
        self.script.exists()
    }

    /// 判定候选是否够格生效。
    ///
    /// # 参数
    ///
    /// - `baseline_runs`：基线在每条用例上的多次运行结果。
    ///   形状是 `[用例][该用例的第几次运行]`，值表示该次运行是否通过。
    /// - `candidate_runs`：候选的运行结果，形状与基线**一一对应**。
    ///
    /// # 判定规则（由 Python 侧实现）
    ///
    /// 1. 样本量不足 → `NeedsMoreEvidence`；
    /// 2. 候选引入退化 → `Reject`；
    /// 3. 候选无修复（持平）→ `Reject`；
    /// 4. 修复数量经 McNemar 检验不显著 → `NeedsMoreEvidence`；
    /// 5. 否则 → `Accept`。
    pub fn decide(
        &self,
        baseline_runs: &[Vec<bool>],
        candidate_runs: &[Vec<bool>],
    ) -> Result<PromotionDecision, GateError> {
        let payload = serde_json::json!({
            "baseline_runs": baseline_runs,
            "candidate_runs": candidate_runs,
            "min_trials": self.min_trials,
            "significance": self.significance,
        });

        let output = Command::new(&self.python)
            .arg(&self.script)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write;
                if let Some(mut stdin) = child.stdin.take() {
                    stdin.write_all(payload.to_string().as_bytes())?;
                }
                child.wait_with_output()
            })
            .map_err(|error| GateError::Execution(format!("failed to spawn gate: {error}")))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(GateError::Execution(format!(
                "gate exited with {}: {}",
                output.status,
                stderr.trim()
            )));
        }

        let raw: RawGateOutput = serde_json::from_slice(&output.stdout)?;
        Ok(PromotionDecision {
            verdict: parse_verdict(&raw.verdict),
            baseline_score: raw.baseline_score,
            candidate_score: raw.candidate_score,
            cases: raw
                .cases
                .into_iter()
                .map(|case| CaseOutcome {
                    case_id: case.case_id,
                    baseline_passed: case.baseline_passed,
                    candidate_passed: case.candidate_passed,
                })
                .collect(),
            reason: raw.reason,
            needed_trials: raw.needed_trials,
        })
    }
}

/// 门槛脚本的原始输出。
#[derive(Debug, Clone, Deserialize)]
struct RawGateOutput {
    #[serde(default)]
    verdict: String,
    #[serde(default)]
    baseline_score: f64,
    #[serde(default)]
    candidate_score: f64,
    #[serde(default)]
    cases: Vec<RawCaseOutcome>,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    needed_trials: usize,
}

/// 单条用例的原始输出。
#[derive(Debug, Clone, Deserialize)]
struct RawCaseOutcome {
    #[serde(default)]
    case_id: String,
    #[serde(default)]
    baseline_passed: bool,
    #[serde(default)]
    candidate_passed: bool,
}

/// 把脚本的字符串结论转成 [`Verdict`]。
///
/// 未知取值一律映射成 `NeedsMoreEvidence`——**默认是"不知道"**，
/// 不是"通过"。这与门槛的保守立场一致。
fn parse_verdict(raw: &str) -> Verdict {
    match raw {
        "accept" => Verdict::Accept,
        "reject" => Verdict::Reject,
        _ => Verdict::NeedsMoreEvidence,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_verdict_strings_map_correctly() {
        assert_eq!(parse_verdict("accept"), Verdict::Accept);
        assert_eq!(parse_verdict("reject"), Verdict::Reject);
        assert_eq!(
            parse_verdict("needs_more_evidence"),
            Verdict::NeedsMoreEvidence
        );
    }

    #[test]
    fn an_unknown_verdict_falls_back_to_needing_more_evidence() {
        // 默认是"不知道"，不是"通过"——保守立场。
        assert_eq!(parse_verdict("something_else"), Verdict::NeedsMoreEvidence);
        assert_eq!(parse_verdict(""), Verdict::NeedsMoreEvidence);
    }

    #[test]
    fn a_missing_script_is_reported_as_unavailable() {
        let gate = PromotionGate::new().with_script("/nonexistent/gate.py");
        assert!(!gate.is_available());
    }

    #[test]
    fn deciding_without_a_script_fails_cleanly() {
        let gate = PromotionGate::new().with_script("/nonexistent/gate.py");
        let result = gate.decide(&[], &[]);
        assert!(matches!(result, Err(GateError::Execution(_))));
    }
}
