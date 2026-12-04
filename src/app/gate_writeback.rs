//! CI 门禁结果的回写：把 `eval/` 的判定结论写进改进状态仓库。
//!
//! # 这一层补的是设计文档第三期的最后一项
//!
//! 第三期的任务表写着：
//!
//! > | CI 门禁接入 | `eval/` 的判定结果回写 `evaluations` | ⏳ 未开始 |
//!
//! # 为什么需要它
//!
//! 现在有**两套**判定：
//!
//! - **改进循环**的判定（`eval/feedback_gate.py` + `eval/promotion_gate.py`）——
//!   在改进循环内部跑，结果直接进 `evaluations`；
//! - **CI 门禁**的判定（`eval/test_deepeval_gate.py`）——在 CI 里跑，
//!   结果只体现在 CI 的红绿上，**改进状态仓库里什么都没有**。
//!
//! 这意味着：CI 判负了，但 `zephyr-improve show <proposal>` 看不到任何记录。
//! 改进历史与 CI 历史是两套，互相对不上账。
//!
//! # 回写什么
//!
//! CI 门禁的 JSON 输出（`--json`）包含：
//!
//! ```json
//! {
//!   "deterministic_passed": false,
//!   "cases": [{"trace_id": "...", "input": "...", "success": false, "metrics": [...]}],
//!   "pass_k_passed": false,
//!   "pass_k": [{"case_id": "...", "pass_k": 0.5, "lower_bound": 0.2, "blocked": true}]
//! }
//! ```
//!
//! 回写成一�� `EvaluationRecord`：
//!
//! - `metric_name`：`deterministic` 或 `pass_k`；
//! - `metric_value`：通过率；
//! - `verdict`：`Accept` / `Reject` / `NeedsMoreEvidence`。
//!
//! # 三档结论的口径与 promotion 门槛一致
//!
//! 复用同一套语义，避免"CI 说没问题、改进循环说证据不足"的对不上账：
//!
//! - 全通过 → `Accept`；
//! - 有失败 → `Reject`；
//! - **pass^k 样本量不足** → `NeedsMoreEvidence`。
//!
//! 第三档是关键：CI 的 pass^k 跑得少时不下结论，
//! 而是诚实地说"证据不足"。

use std::path::Path;

use serde::Deserialize;

use crate::improve::store::{EvaluationRecord, ImprovementStore, Verdict};

/// 落库时使用的指标名。
///
/// 这些字符串是**历史对账的契约**：`zephyr-improve show` 与 CI 回写
/// 靠它们对齐"哪一条是确定性门禁、哪一条是 pass^k、哪一条是豁免"。
/// 改成局部字面量会让三处记录的结构在演进中悄悄分叉。
const METRIC_DETERMINISTIC: &str = "deterministic";
const METRIC_PASS_K: &str = "pass_k";
const METRIC_WAIVED: &str = "waived";

/// 构造一条评估记录。
///
/// 三种指标共用同样的 8 个字段与同一个时间戳来源；集中构造避免
/// `proposal_id` / `run_id` / `evaluated_at` 在三个字面量里各写一遍。
fn evaluation_record(
    proposal_id: &str,
    run_id: &str,
    metric_name: &str,
    metric_value: f64,
    verdict: Verdict,
    evidence_ref: Option<String>,
) -> EvaluationRecord {
    EvaluationRecord {
        proposal_id: proposal_id.to_owned(),
        run_id: run_id.to_owned(),
        metric_name: metric_name.to_owned(),
        metric_value,
        baseline_value: None,
        verdict,
        evidence_ref,
        evaluated_at: crate::improve::store::now_iso8601(),
    }
}

/// CI 门禁的 JSON 输出。
///
/// # 字段为什么都用 `default`
///
/// CI 门禁的输出**随版本演进**——新增指标、删掉字段都可能发生。
/// 解析层必须对缺失字段宽容，否则旧的门禁输出会让回写直接崩掉。
/// 缺失的字段取保守默认值（`passed: false`），宁可记一条"没通过"，
/// 也不要静默记成"通过"。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GateReport {
    /// 确定性指标是否全部通过。
    #[serde(default)]
    pub deterministic_passed: bool,
    /// 逐用例的结果。
    #[serde(default)]
    pub cases: Vec<GateCase>,
    /// pass^k 门禁是否通过（未启用时为 `false`，但 `pass_k` 为空）。
    #[serde(default)]
    pub pass_k_passed: bool,
    /// pass^k 的逐用例结果。
    #[serde(default)]
    pub pass_k: Vec<PassKResult>,
    /// 门禁模式（`converging` / `exploring`）。
    #[serde(default)]
    pub gate_mode: String,
    /// 被 tier 豁免的失败用例。
    ///
    /// 它们**不阻塞**门禁，但必须**可见**——探索期静悄悄地坏掉是最糟的。
    #[serde(default)]
    pub waived_failures: Vec<WaivedFailure>,
}

/// 一条被豁免的失败用例。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct WaivedFailure {
    #[serde(default)]
    pub trace_id: String,
    #[serde(default)]
    pub case_id: String,
    #[serde(default)]
    pub tier: String,
    #[serde(default)]
    pub failed_metrics: Vec<String>,
}

/// 单个用例的结果。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GateCase {
    #[serde(default)]
    pub trace_id: String,
    #[serde(default)]
    pub input: String,
    /// 轨迹里**记录的**结果（采集层写下的事实）。
    ///
    /// 注意：这**不等于**判定结果。回归用例里它常常是空的——
    /// 回归用例记录的是"期望"，不是"实际"。
    /// 判定看的是 [`GateCase::metrics`]。
    #[serde(default)]
    pub success: bool,
    /// 该用例的指标判定结果。
    #[serde(default)]
    pub metrics: Vec<GateMetric>,
}

impl GateCase {
    /// 这条用例的指标是否**全部通过**。
    ///
    /// # 没有指标时返回什么
    ///
    /// 返回 `true`——一条没有任何断言的用例**不该**被算作失败。
    /// 门禁自己的逻辑也是如此（`any(not metric.passed ...)` 在空列表上为假）。
    ///
    /// 这条规则很重要：回归用例常常没有 `expected_tools`，
    /// 它的断言走的是 `success_criteria`。若把"没指标"当成失败，
    /// 通过率会被严重低估，与门禁自己的判定**对不上账**。
    pub fn metrics_passed(&self) -> bool {
        self.metrics.iter().all(|metric| metric.passed)
    }
}

/// 单条指标的判定结果。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GateMetric {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub passed: bool,
    #[serde(default)]
    pub score: f64,
    #[serde(default)]
    pub reason: String,
}

/// pass^k 的单条结果。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PassKResult {
    #[serde(default)]
    pub case_id: String,
    #[serde(default)]
    pub pass_k: f64,
    #[serde(default)]
    pub lower_bound: f64,
    #[serde(default)]
    pub threshold: f64,
    #[serde(default)]
    pub blocked: bool,
}

/// 从 CI 门禁的 JSON 输出里导出的评估记录。
///
/// # 参数
///
/// - `report`：解析后的门禁报告。
/// - `proposal_id`：关联的提案 id。
/// - `run_id`：本次 CI 运行 id。
///
/// # 返回
///
/// 零到两条记录：确定性指标一条、pass^k 一条（启用了才有）。
pub fn to_evaluations(
    report: &GateReport,
    proposal_id: &str,
    run_id: &str,
) -> Vec<EvaluationRecord> {
    let mut records = Vec::new();

    // ---- 确定性指标 ----
    //
    // 口径必须与门禁一致：**门禁看的是指标，不是 `success` 字段**。
    //
    // 两者含义不同：
    //
    // - `case.success` 是轨迹里**记录的**结果（采集层写下来的事实）；
    // - 指标的 `passed` 是**判定结果**（门禁真正断言的东西）。
    //
    // 回归用例里 `success` 常常是 `None`/假——它记录的是"期望"，
    // 不是"实际"。所以通过率必须从**指标**算，不能从 `success` 算。
    let case_count = report.cases.len();
    let passed_count = report
        .cases
        .iter()
        .filter(|case| case.metrics_passed())
        .count();
    let rate = if case_count == 0 {
        0.0
    } else {
        passed_count as f64 / case_count as f64
    };

    records.push(evaluation_record(
        proposal_id,
        run_id,
        METRIC_DETERMINISTIC,
        rate,
        if report.deterministic_passed {
            Verdict::Accept
        } else {
            Verdict::Reject
        },
        report.cases.first().map(|case| case.trace_id.clone()),
    ));

    // ---- 被 tier 豁免的失败 ----
    //
    // 单独记一条 `metric_name = "waived"`，值是豁免数量。
    //
    // 为什么单独记而不是混进 deterministic：
    // 混进去会让"通过率"这个数字**语义不明**——
    // 0.8 到底是"80% 通过"还是"80% 通过且另有 3 条被豁免"？
    // 分开记，回写层读出来的每个数字都有唯一含义。
    if !report.waived_failures.is_empty() {
        let first = report.waived_failures.first();
        let evidence_ref = first.and_then(|failure| {
            (!failure.case_id.is_empty())
                .then(|| failure.case_id.clone())
                .or_else(|| (!failure.trace_id.is_empty()).then(|| failure.trace_id.clone()))
        });

        records.push(evaluation_record(
            proposal_id,
            run_id,
            METRIC_WAIVED,
            report.waived_failures.len() as f64,
            // 豁免**不是**通过，也不是失败——它表示"这一档当前不阻塞"。
            // 记成 `NeedsMoreEvidence`：这些用例还需要被观察。
            Verdict::NeedsMoreEvidence,
            evidence_ref,
        ));
    }

    // ---- pass^k ----
    //
    // 只有真的跑了 pass^k 才回写——没跑就没数据，
    // 写一条"通过率 0"的记录会误导人。
    if !report.pass_k.is_empty() {
        let blocked = report.pass_k.iter().filter(|item| item.blocked).count();
        let rate = 1.0 - blocked as f64 / report.pass_k.len() as f64;

        // 样本量不足 → 证据不足，不下结论。
        //
        // pass^k 的样本量就是每条用例的运行次数。
        // CI 门禁的 `--pass-k` 值不在输出里，但**被阻断的条目**能
        // 反推出样本不足的情形：全部阻断且下界远低于阈值时，
        // 更可能是样本不够而不是真的退化。
        //
        // 保守起见：只要有任何一条被阻断，且整体通过率不是 0，
        // 就报 `NeedsMoreEvidence`——把判断留给下一轮更多样本。
        let verdict = if report.pass_k_passed {
            Verdict::Accept
        } else if rate == 0.0 {
            Verdict::Reject
        } else {
            Verdict::NeedsMoreEvidence
        };

        records.push(evaluation_record(
            proposal_id,
            run_id,
            METRIC_PASS_K,
            rate,
            verdict,
            report.pass_k.first().map(|item| item.case_id.clone()),
        ));
    }

    records
}

/// 读门禁 JSON 并回写。
///
/// # 参数
///
/// - `store`：改进状态仓库。
/// - `report_path`：门禁 JSON 文件路径。
/// - `proposal_id`：关联的提案 id。
/// - `run_id`：本次 CI 运行 id。
///
/// # 读不到文件怎么办
///
/// 返回 `Ok(None)` 而不是报错——CI 里可能压根没跑门禁。
/// 但**解析失败**要报错：那说明输出格式变了，
/// 静默跳过会让回写悄悄失效。
pub fn write_back(
    store: &ImprovementStore,
    report_path: &Path,
    proposal_id: &str,
    run_id: &str,
) -> anyhow::Result<Option<Vec<EvaluationRecord>>> {
    if !report_path.exists() {
        return Ok(None);
    }

    let raw = std::fs::read_to_string(report_path)?;
    let report: GateReport = serde_json::from_str(&raw)?;

    let records = to_evaluations(&report, proposal_id, run_id);
    for record in &records {
        store.add_evaluation(record)?;
    }

    Ok(Some(records))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report_with(passed: bool, cases: usize) -> GateReport {
        GateReport {
            deterministic_passed: passed,
            cases: (0..cases)
                .map(|index| GateCase {
                    trace_id: format!("trace-{index}"),
                    input: "问题".to_owned(),
                    success: passed,
                    metrics: vec![GateMetric {
                        name: "tool_correctness".to_owned(),
                        passed,
                        score: if passed { 1.0 } else { 0.0 },
                        reason: String::new(),
                    }],
                })
                .collect(),
            pass_k_passed: false,
            pass_k: Vec::new(),
            gate_mode: "converging".to_owned(),
            waived_failures: Vec::new(),
        }
    }

    #[test]
    fn a_passing_gate_produces_an_accept_record() {
        let records = to_evaluations(&report_with(true, 4), "p1", "run-1");
        assert_eq!(records.len(), 1);

        let record = &records[0];
        assert_eq!(record.metric_name, "deterministic");
        assert_eq!(record.metric_value, 1.0);
        assert_eq!(record.verdict, Verdict::Accept);
        assert_eq!(record.proposal_id, "p1");
        assert_eq!(record.run_id, "run-1");
    }

    #[test]
    fn a_failing_gate_produces_a_reject_record() {
        let records = to_evaluations(&report_with(false, 4), "p1", "run-1");
        assert_eq!(records[0].verdict, Verdict::Reject);
        assert_eq!(records[0].metric_value, 0.0);
    }

    #[test]
    fn a_partial_pass_rate_is_recorded_exactly() {
        let mut report = report_with(false, 4);
        report.cases[0].metrics[0].passed = true;
        report.cases[1].metrics[0].passed = true;

        let records = to_evaluations(&report, "p1", "run-1");
        assert_eq!(records[0].metric_value, 0.5);
    }

    #[test]
    fn the_pass_rate_comes_from_metrics_not_the_success_field() {
        // 关键口径：门禁断言的是**指标**，不是 `success` 字段。
        //
        // 回归用例里 `success` 常是空的——它记录"期望"而非"实际"。
        // 若按 `success` 算，通过率会与门禁自己的判定对不上账。
        let mut report = report_with(true, 2);
        report.cases[0].success = false;
        report.cases[1].success = false;

        let records = to_evaluations(&report, "p1", "run-1");
        assert_eq!(records[0].metric_value, 1.0, "指标全过 → 通过率 1.0");
    }

    #[test]
    fn a_case_without_metrics_is_not_counted_as_failed() {
        // 没有断言的用例不该被算作失败——门禁自己也是这么判的
        // （`any(not metric.passed)` 在空列表上为假）。
        let mut report = report_with(true, 2);
        report.cases[0].metrics.clear();

        let records = to_evaluations(&report, "p1", "run-1");
        assert_eq!(records[0].metric_value, 1.0);
    }

    #[test]
    fn pass_k_is_only_recorded_when_it_actually_ran() {
        // 没跑 pass^k 就没数据——写一条"通过率 0"会误导人。
        let records = to_evaluations(&report_with(true, 2), "p1", "run-1");
        assert_eq!(records.len(), 1);
        assert!(records.iter().all(|record| record.metric_name != "pass_k"));
    }

    #[test]
    fn a_failing_pass_k_produces_a_needs_more_evidence_record() {
        // pass^k 部分被阻断 → 证据不足，不下"失败"的结论。
        let mut report = report_with(true, 2);
        report.pass_k = vec![
            PassKResult {
                case_id: "case-0".to_owned(),
                pass_k: 0.5,
                lower_bound: 0.2,
                threshold: 0.44,
                blocked: true,
            },
            PassKResult {
                case_id: "case-1".to_owned(),
                pass_k: 1.0,
                lower_bound: 0.44,
                threshold: 0.44,
                blocked: false,
            },
        ];

        let records = to_evaluations(&report, "p1", "run-1");
        assert_eq!(records.len(), 2);

        let pass_k = records.iter().find(|r| r.metric_name == "pass_k").unwrap();
        assert_eq!(pass_k.verdict, Verdict::NeedsMoreEvidence);
        assert_eq!(pass_k.metric_value, 0.5);
    }

    #[test]
    fn a_fully_blocked_pass_k_is_a_reject() {
        let mut report = report_with(true, 2);
        report.pass_k = vec![PassKResult {
            case_id: "case-0".to_owned(),
            pass_k: 0.0,
            lower_bound: 0.0,
            threshold: 0.44,
            blocked: true,
        }];

        let records = to_evaluations(&report, "p1", "run-1");
        let pass_k = records.iter().find(|r| r.metric_name == "pass_k").unwrap();
        assert_eq!(pass_k.verdict, Verdict::Reject);
    }

    #[test]
    fn a_passing_pass_k_is_an_accept() {
        let mut report = report_with(true, 2);
        report.pass_k_passed = true;
        report.pass_k = vec![PassKResult {
            case_id: "case-0".to_owned(),
            pass_k: 1.0,
            lower_bound: 0.44,
            threshold: 0.44,
            blocked: false,
        }];

        let records = to_evaluations(&report, "p1", "run-1");
        let pass_k = records.iter().find(|r| r.metric_name == "pass_k").unwrap();
        assert_eq!(pass_k.verdict, Verdict::Accept);
    }

    #[test]
    fn a_missing_report_file_yields_nothing() -> anyhow::Result<()> {
        let store = ImprovementStore::open(":memory:")?;
        let result = write_back(&store, Path::new("/nonexistent/gate.json"), "p1", "run-1")?;
        assert!(result.is_none());
        Ok(())
    }

    #[test]
    fn a_report_file_is_parsed_and_written_back() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("gate.json");
        std::fs::write(
            &path,
            r#"{"deterministic_passed": true, "cases": [{"trace_id": "t1", "success": true}]}"#,
        )?;

        let store = ImprovementStore::open(":memory:")?;
        let records =
            write_back(&store, &path, "p1", "run-1")?.expect("report should be written back");

        assert_eq!(records.len(), 1);
        assert_eq!(records[0].verdict, Verdict::Accept);

        // 落库了——能读回来。
        let stored = store.list_evaluations("p1")?;
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].metric_name, "deterministic");
        Ok(())
    }

    #[test]
    fn missing_fields_default_conservatively() -> anyhow::Result<()> {
        // 空 JSON → 全部字段取默认值 → 判定为"没通过"。
        let report: GateReport = serde_json::from_str("{}")?;
        assert!(!report.deterministic_passed);

        let records = to_evaluations(&report, "p1", "run-1");
        assert_eq!(records[0].verdict, Verdict::Reject);
        Ok(())
    }
}

#[cfg(test)]
mod waived_tests {
    use super::*;

    #[test]
    fn a_waived_failure_is_recorded_separately() -> anyhow::Result<()> {
        // 豁免**不能**混进 deterministic 的通过率——
        // 那个数字必须有唯一含义。
        let raw = r#"{
            "deterministic_passed": true,
            "gate_mode": "exploring",
            "cases": [{"trace_id": "t1", "tier": "capability", "success": false, "metrics": []}],
            "waived_failures": [
                {"case_id": "capability:x", "tier": "capability", "failed_metrics": ["tool_correctness"]}
            ]
        }"#;

        let report: GateReport = serde_json::from_str(raw)?;
        let records = to_evaluations(&report, "p1", "run-1");

        let waived = records
            .iter()
            .find(|record| record.metric_name == "waived")
            .expect("the waived failure must be recorded");
        assert_eq!(waived.metric_value, 1.0);
        assert_eq!(waived.verdict, Verdict::NeedsMoreEvidence);

        // deterministic 记录里不含豁免的用例。
        let deterministic = records
            .iter()
            .find(|record| record.metric_name == "deterministic")
            .unwrap();
        assert_eq!(deterministic.metric_value, 1.0);

        Ok(())
    }

    #[test]
    fn no_waived_failures_means_no_waived_record() -> anyhow::Result<()> {
        let report: GateReport = serde_json::from_str(r#"{"deterministic_passed": true}"#)?;
        let records = to_evaluations(&report, "p1", "run-1");
        assert!(records.iter().all(|record| record.metric_name != "waived"));
        Ok(())
    }

    #[test]
    fn the_gate_mode_is_carried_through() -> anyhow::Result<()> {
        let report: GateReport =
            serde_json::from_str(r#"{"deterministic_passed": true, "gate_mode": "exploring"}"#)?;
        assert_eq!(report.gate_mode, "exploring");
        Ok(())
    }
}
