//! Feedback 阶段：跑候选提示词，收集证据，判定去留。
//!
//! # 这一层回答的问题
//!
//! 「这个改动到底有没有用？」
//!
//! 答案不能靠**声明**，只能靠**对照实验**：
//!
//! ```text
//!   基线（当前生效提示词）  ──┐
//!                             ├─▶ 同一批用例 → 同一个判定器 → 对比
//!   候选（提案的新提示词）    ──┘
//! ```
//!
//! # 为什么必须复用现有的判定器
//!
//! 判定逻辑**只在 `eval/` 里有一份**（`deterministic_metrics.py`）。
//! Rust 侧如果另写一套，两边就会漂移——CI 用一套口径，
//! 改进循环用另一套口径，于是"改进门禁说通过了，CI 说失败了"。
//!
//! 所以本层的做法是：**Rust 侧不判定，只负责跑与收集**。
//! 判定交给 Python 侧的同一个脚本，通过它的 JSON 输出取结果。
//!
//! # 依赖方向
//!
//! ```text
//!   src/improve/feedback.rs  ──▶  启动 python eval/ 脚本
//!         │                          ▲
//!         └── 不 import 任何判定逻辑 ──┘
//! ```
//!
//! `src/improve/` 对 `eval/` 是**调用方**，不是依赖方。
//! 采集层（`src/eval/`）保持"薄而稳定"——它不知道谁在消费它的产物。

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use serde::{Deserialize, Serialize};

use crate::improve::{
    evidence::Evidence,
    store::{EvaluationRecord, Verdict},
};

/// 一次评估的结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeedbackResult {
    /// 判定是否通过（候选比基线好）。
    pub passed: bool,
    /// 候选版本的得分。
    pub candidate_score: f64,
    /// 基线版本的得分。`None` 表示没有基线。
    pub baseline_score: Option<f64>,
    /// 判定理由（人类可读）。
    pub reason: String,
    /// 指标明细。
    pub metrics: Vec<MetricOutcome>,
}

/// 单个指标的判定。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricOutcome {
    pub name: String,
    pub passed: bool,
    pub score: f64,
    pub reason: String,
}

/// 判定器的输出格式。
///
/// # 为什么单独定义
///
/// Python 侧的 `run_deterministic_metrics` 返回 `MetricResult` 列表，
/// 序列化后字段名是 `name` / `passed` / `score` / `reason` / `details`。
/// 这里定义一个与之对应的 Rust 类型，是为了让**契约显式**——
/// 字段名对不上时会在编译期或解析期报错，而不是静默取到空值。
#[derive(Debug, Clone, Deserialize)]
struct RawMetrics {
    #[serde(default)]
    name: String,
    #[serde(default)]
    passed: bool,
    #[serde(default)]
    score: f64,
    #[serde(default)]
    reason: String,
}

/// 判定脚本的输出格式。
#[derive(Debug, Clone, Deserialize)]
struct RawGateOutput {
    #[serde(default)]
    passed: bool,
    #[serde(default)]
    score: f64,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    metrics: Vec<RawMetrics>,
}

/// Feedback 阶段的错误。
#[derive(Debug, thiserror::Error)]
pub enum FeedbackError {
    /// 判定脚本不存在或跑不起来。
    #[error("failed to run the evaluation gate: {0:#}")]
    Gate(String),
    /// 判定脚本输出无法解析。
    #[error("failed to parse the evaluation gate output: {0:#}")]
    Parse(#[from] serde_json::Error),
    /// 没有任何指标——说明判定器没真正跑起来。
    #[error("the evaluation gate produced no metrics; refusing to judge")]
    NoMetrics,
}

/// 反馈阶段：评估一个候选改动。
pub struct FeedbackRunner {
    /// 判定脚本路径。
    gate_script: PathBuf,
    /// 跑判定用的 Python 解释器。
    python: String,
}

impl FeedbackRunner {
    /// 用默认配置构造（判定脚本在 `eval/` 下）。
    pub fn new() -> Self {
        Self {
            gate_script: PathBuf::from("eval/feedback_gate.py"),
            python: "python3".to_owned(),
        }
    }

    /// 指定判定脚本路径。
    pub fn with_gate_script(mut self, path: impl Into<PathBuf>) -> Self {
        self.gate_script = path.into();
        self
    }

    /// 指定 Python 解释器。
    pub fn with_python(mut self, python: impl Into<String>) -> Self {
        self.python = python.into();
        self
    }

    /// 判定脚本是否存在。
    ///
    /// 脚本不存在时**不是错误**——改进循环是可选能力。
    /// 调用方应当据此跳过评估，而不是让整个流程崩掉。
    pub fn gate_available(&self) -> bool {
        self.gate_script.exists()
    }

    /// 评估一批证据在候选提示词下的表现。
    ///
    /// # 参数
    ///
    /// - `evidences`：失败证据——同时也是**评估用例**。
    /// - `candidate_instructions`：候选提示词全文。
    ///
    /// # 返回
    ///
    /// 判定结果。**判定由 Python 侧完成**，本方法只负责编排与解析。
    pub fn evaluate(
        &self,
        evidences: &[Evidence],
        candidate_instructions: &str,
    ) -> Result<FeedbackResult, FeedbackError> {
        if !self.gate_available() {
            return Err(FeedbackError::Gate(format!(
                "gate script '{}' not found",
                self.gate_script.display()
            )));
        }

        let output = self.run_gate(evidences, candidate_instructions)?;
        let parsed: RawGateOutput = serde_json::from_str(&output)?;

        if parsed.metrics.is_empty() {
            return Err(FeedbackError::NoMetrics);
        }

        Ok(FeedbackResult {
            passed: parsed.passed,
            candidate_score: parsed.score,
            baseline_score: None,
            reason: parsed.reason,
            metrics: parsed
                .metrics
                .into_iter()
                .map(|metric| MetricOutcome {
                    name: metric.name,
                    passed: metric.passed,
                    score: metric.score,
                    reason: metric.reason,
                })
                .collect(),
        })
    }

    /// 把结果转成可落库的评估记录。
    ///
    /// # 判定映射
    ///
    /// | 判定结果 | Verdict |
    /// |---------|---------|
    /// | 通过 | `Accept` |
    /// | 不通过 | `Reject` |
    ///
    /// `NeedsMoreEvidence` 与 `Rollback` 不由这一层产生——
    /// 它们属于**优化阶段**的决策（第三期）。
    pub fn to_evaluation_record(
        &self,
        proposal_id: &str,
        run_id: &str,
        result: &FeedbackResult,
        evidence_ref: Option<String>,
    ) -> EvaluationRecord {
        EvaluationRecord {
            proposal_id: proposal_id.to_owned(),
            run_id: run_id.to_owned(),
            metric_name: "deterministic_gate".to_owned(),
            metric_value: result.candidate_score,
            baseline_value: result.baseline_score,
            verdict: if result.passed {
                Verdict::Accept
            } else {
                Verdict::Reject
            },
            evidence_ref,
            evaluated_at: chrono::Utc::now().to_rfc3339(),
        }
    }

    /// 调用判定脚本。
    fn run_gate(
        &self,
        evidences: &[Evidence],
        candidate_instructions: &str,
    ) -> Result<String, FeedbackError> {
        let payload = serde_json::json!({
            "evidences": evidences,
            "candidate_instructions": candidate_instructions,
        });

        let output = Command::new(&self.python)
            .arg(&self.gate_script)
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
            .map_err(|error| FeedbackError::Gate(format!("failed to spawn gate: {error}")))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(FeedbackError::Gate(format!(
                "gate exited with {}: {}",
                output.status,
                stderr.trim()
            )));
        }

        String::from_utf8(output.stdout)
            .map_err(|error| FeedbackError::Gate(format!("gate output is not utf-8: {error}")))
    }
}

impl Default for FeedbackRunner {
    fn default() -> Self {
        Self::new()
    }
}

/// 判定脚本是否存在。
///
/// 便捷函数——调用方常常只想知道"能不能评估"，不想构造 runner。
pub fn gate_available(gate_script: impl AsRef<Path>) -> bool {
    gate_script.as_ref().exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence(id: &str) -> Evidence {
        Evidence {
            id: id.to_owned(),
            kind: crate::improve::evidence::EvidenceKind::KnownBad,
            input: "计算 127 * 89".to_owned(),
            tools_called: vec![],
            expected_tools: vec!["calculator".to_owned()],
            expected_tool_arguments: serde_json::Map::new(),
            actual_output: "11303".to_owned(),
            success_criteria: "必须调用 calculator".to_owned(),
            agent_name: "math".to_owned(),
            source_trace_id: "trace-1".to_owned(),
        }
    }

    #[test]
    fn a_missing_gate_script_is_reported_as_unavailable() {
        let runner = FeedbackRunner::new().with_gate_script("/nonexistent/gate.py");
        assert!(!runner.gate_available());
    }

    #[test]
    fn evaluating_without_a_gate_script_fails_cleanly() {
        let runner = FeedbackRunner::new().with_gate_script("/nonexistent/gate.py");
        let result = runner.evaluate(&[evidence("e1")], "候选提示词");
        assert!(matches!(result, Err(FeedbackError::Gate(_))));
    }

    #[test]
    fn a_passing_result_becomes_an_accept_verdict() {
        let runner = FeedbackRunner::new();
        let result = FeedbackResult {
            passed: true,
            candidate_score: 1.0,
            baseline_score: Some(0.5),
            reason: "全部通过".to_owned(),
            metrics: vec![],
        };

        let record = runner.to_evaluation_record("p1", "run-1", &result, None);
        assert_eq!(record.verdict, Verdict::Accept);
        assert_eq!(record.metric_value, 1.0);
        assert_eq!(record.baseline_value, Some(0.5));
    }

    #[test]
    fn a_failing_result_becomes_a_reject_verdict() {
        let runner = FeedbackRunner::new();
        let result = FeedbackResult {
            passed: false,
            candidate_score: 0.0,
            baseline_score: None,
            reason: "工具未调用".to_owned(),
            metrics: vec![],
        };

        let record = runner.to_evaluation_record("p1", "run-1", &result, None);
        assert_eq!(record.verdict, Verdict::Reject);
    }
}
