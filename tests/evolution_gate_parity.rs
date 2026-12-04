//! 进化门槛与 `eval/promotion_gate.py` 的**跨语言一致性**守卫。
//!
//! # 为什么要有这个测试
//!
//! 判定逻辑**只有一份**这个原则，在 Python 与 Rust 之间特别容易破：
//!
//! - Python 侧是 CI 门禁（`promotion_gate.py`），Rust 侧是运行时进化循环
//!   （`src/evolution/gate.rs`）。两边都做「候选能不能生效」的判定，
//!   但它们跑在**不同的进程**里、面对**不同的输入形态**。
//!
//! 一旦两边口径分叉，就会出现两种难查的故障：
//!
//! - 进化循环报「通过」，CI 门禁说「失败」——候选被提升到线上，
//!   然后 CI 把它拦下来；
//! - 进化循环报「证据不足」，CI 门禁说「通过」——改进循环永远不前进，
//!   但 CI 明明认为这条路走得通。
//!
//! 单元测试只能锁住**各自**的分支，锁不住「两边对同一组输入给出同一个结论」。
//! 这个测试就是来做后者的：把同一份运行结果喂给两边，断言结论一致。
//!
//! # 口径来源
//!
//! | 情形                    | 结论                 |
//! |-------------------------|----------------------|
//! | 有退化                  | reject               |
//! | 无修复（持平）           | reject               |
//! | 有修复但配对检验不显著    | needs_more_evidence  |
//! | 有修复且配对检验显著      | accept               |
//! | 样本不足                | needs_more_evidence  |

use std::process::Command;

use zephyr::evolution::gate::{Decision, decide};
use zephyr::evolution::metrics::{AggregateMetrics, CaseAggregate};

/// 构造一组「每条用例是否可靠（全对）」可控的指标。
///
/// `reliable` 给出每条用例在基线/候选里的可靠性标记，
/// 用来精确控制 McNemar 的「修复 / 退化」配对数。
fn metrics(genome_id: &str, reliable: &[bool]) -> AggregateMetrics {
    let per_case = reliable
        .iter()
        .enumerate()
        .map(|(index, ok)| CaseAggregate {
            case_id: format!("case-{index}"),
            tier: "regression".to_owned(),
            trials: 3,
            passes: if *ok { 3 } else { 0 },
            pass_at_1: if *ok { 1.0 } else { 0.0 },
            pass_k: if *ok { 1.0 } else { 0.0 },
            answer_accuracy: 1.0,
            tool_accuracy: 1.0,
            chain_score: 1.0,
            mean_latency_ms: 100,
            mean_total_tokens: 1000,
            tools_called: Vec::new(),
            tools_called_all: Vec::new(),
        })
        .collect::<Vec<_>>();
    let pass = reliable.iter().filter(|ok| **ok).count() as f64 / reliable.len() as f64;
    AggregateMetrics {
        genome_id: genome_id.to_owned(),
        trials: 3,
        case_count: reliable.len(),
        answer_accuracy: 1.0,
        tool_accuracy: 1.0,
        chain_score: 1.0,
        pass_rate: pass,
        pass_k_rate: pass,
        regression_pass_k: pass,
        latency_p50_ms: 100,
        latency_p95_ms: 200,
        mean_total_tokens: 1000,
        mean_cost_usd: None,
        token_breakdown: Default::default(),
        per_case,
    }
}

/// Rust 侧的三档结论，折成 Python 侧的字符串。
fn rust_verdict(baseline: &[bool], candidate: &[bool]) -> String {
    let decision = decide(&metrics("base", baseline), &metrics("cand", candidate), 3);
    match decision {
        Decision::Accept { .. } => "accept".to_owned(),
        Decision::Reject { .. } => "reject".to_owned(),
        Decision::NeedsMoreEvidence { .. } => "needs_more_evidence".to_owned(),
    }
}

/// 调 Python 侧的门禁，返回它的结论。
///
/// Python 侧的输入形状是 `[用例][该用例的第几次运行]`——
/// 每个用例是一个**运行序列**，不是单个布尔值。
/// Rust 侧只关心「每条用例是否全对」，所以这里把每条用例铺成 3 次
/// 全 True / 全 False 的序列。
fn python_verdict(baseline: &[bool], candidate: &[bool]) -> String {
    let runs = |reliable: &[bool]| -> Vec<Vec<bool>> {
        reliable.iter().map(|ok| vec![*ok; 3]).collect::<Vec<_>>()
    };
    let payload = serde_json::json!({
        "baseline_runs": runs(baseline),
        "candidate_runs": runs(candidate),
        "min_trials": 3,
        "significance": 0.05,
    });
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("eval/promotion_gate.py");
    let output = Command::new("python3")
        .arg(&script)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child
                .stdin
                .as_mut()
                .ok_or_else(|| std::io::Error::other("no stdin"))?
                .write_all(payload.to_string().as_bytes())?;
            child.wait_with_output()
        })
        .expect("failed to run promotion_gate.py");

    assert!(
        output.status.success(),
        "promotion_gate.py 退出码 {:?}：{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    let verdict: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("promotion_gate.py 必须输出纯 JSON");
    verdict["verdict"]
        .as_str()
        .expect("verdict 必须是字符串")
        .to_owned()
}

/// 断言两侧对同一组输入给出同一个结论。
fn assert_same_verdict(baseline: &[bool], candidate: &[bool]) {
    let rust = rust_verdict(baseline, candidate);
    let python = python_verdict(baseline, candidate);
    assert_eq!(
        rust, python,
        "两侧结论不一致：Rust={rust}，Python={python}（基线 {baseline:?}，候选 {candidate:?}）"
    );
}

#[test]
fn a_regression_is_rejected_on_both_sides() {
    assert_same_verdict(&[true, true], &[true, false]);
}

#[test]
fn a_flat_candidate_is_rejected_on_both_sides() {
    assert_same_verdict(&[true, true], &[true, true]);
}

#[test]
fn an_improvement_without_significance_needs_more_evidence_on_both_sides() {
    // 这一档是本轮对齐的核心：修复 1 条 → p=1.000 → 「证据不足」。
    assert_same_verdict(&[false, true], &[true, true]);
}

#[test]
fn a_significant_improvement_is_accepted_on_both_sides() {
    // 修复 6 条 → p=0.031 < 0.05 → 通过。
    let baseline = [false, false, false, false, false, false, true, true];
    let candidate = [true, true, true, true, true, true, true, true];
    assert_same_verdict(&baseline, &candidate);
}

#[test]
fn many_small_fixes_are_judged_the_same_on_both_sides() {
    // 4 条修复 → p=0.125，不显著 → 两边都应报「证据不足」。
    let baseline = [false, false, false, false, true, true];
    let candidate = [true, true, true, true, true, true];
    assert_same_verdict(&baseline, &candidate);
}

/// 第 13 轮真实进化的数据，锁死这个场景的判定结论。
///
/// 基线 `g4-prompt-14942540067505487404` 与候选
/// `g8-prompt-16402293292695475550` 的逐用例通过情况（来自
/// `.zephyr/evolution.db` 的 `evaluations` 表）：
///
/// | 用例                        | 基线        | 候选        |
/// |-----------------------------|-------------|-------------|
/// | `capability:multi-hop-retrieval` | 1,1,1    | 1,1,1       |
/// | `capability:reflect-before-calc` | 1,1,1    | 1,1,1       |
/// | `regression:calculator-basic`    | 1,1,1    | 1,1,1       |
/// | `regression:knowledge-search`    | 1,1,**0** | 1,1,**1**   |
/// | `regression:multi-tool-chain`    | 1,1,1    | 1,1,1       |
/// | `regression:structured-output`   | 0,0,0    | 0,0,0       |
///
/// 候选修好了 `regression:knowledge-search`（3 次全过 → 全对），
/// 其余用例完全一致，整体 14/18 → 15/18、质量 0.825 → 0.925。
///
/// 但**只有 1 条用例**的可靠状态变了，McNemar p=1.000，远未达显著。
///
/// 判定必须是「证据不足」而不是「拒绝」——
/// 候选确实更好，只是证据不足以确认。
/// 报成「拒绝」会把「有希望但样本不够」与「完全没进展」混在一起。
#[test]
fn the_thirteenth_round_candidate_is_needs_more_evidence_not_reject() {
    // 逐用例的「是否全对」标记（pass^k 口径）。
    let baseline = [true, true, true, false, true, false];
    let candidate = [true, true, true, true, true, false];

    assert_eq!(
        rust_verdict(&baseline, &candidate),
        "needs_more_evidence",
        "第 13 轮的真实候选必须报「证据不足」"
    );
    assert_same_verdict(&baseline, &candidate);
}
