//! RSI 循环的端到端测试：提案 → 评估 → 提升 → 回滚。
//!
//! # 为什么需要集成测试
//!
//! 单元测试只能证明每个零件单独能用。RSI 的核心风险在**接缝**上：
//!
//! - 提案登记了但提升查不到？
//! - 提升后生效的内容不是提案里的内容？
//! - 回滚之后内容真的回去了？
//! - 状态能不能跨进程存活？
//!
//! 这些都不是单个函数能保证的，必须走完整链路。
//!
//! # 覆盖的范围
//!
//! 本测试**不涉及** LLM 调用。Proposal 的 LLM 生成属于下一期，
//! 这里用手工构造的候选替代——验证的是**状态继承机制**，
//! 而不是提案的智能水平。

use std::collections::BTreeMap;

use zephyr::{
    app::improve_runner,
    improve::{Candidate, EditableTarget, ImprovementStore, PromptStore, Verdict, validate},
};

/// 造一个带证据的候选。
fn candidate(content: &str, evidence: &str) -> Candidate {
    Candidate {
        content: content.to_owned(),
        rationale: format!("because {evidence} showed the agent failed"),
        evidence_refs: vec![evidence.to_owned()],
        parent_version: None,
    }
}

/// 登记一次评估。
fn record_evaluation(
    store: &ImprovementStore,
    proposal_id: &str,
    metric_value: f64,
    baseline_value: Option<f64>,
    verdict: Verdict,
) {
    store
        .add_evaluation(&zephyr::improve::EvaluationRecord {
            proposal_id: proposal_id.to_owned(),
            run_id: format!("run-{metric_value}"),
            metric_name: "tool_correctness".to_owned(),
            metric_value,
            baseline_value,
            verdict,
            evidence_ref: Some(format!("trace-{metric_value}")),
            evaluated_at: "2026-01-01T00:00:00Z".to_owned(),
        })
        .expect("record evaluation");
}

#[test]
fn the_full_improvement_cycle_works_end_to_end() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("improve.db");
    let store = ImprovementStore::open(db_path.to_str().unwrap())?;
    let target = EditableTarget::prompt("assistant");

    // ---- Proposal：登记一个候选改动 ----
    let candidate = candidate("改进后的提示词：计算必须走 calculator", "case-calc-42");
    validate(&candidate).expect("候选必须通过校验");
    store.add_proposal("p1", &target, &candidate)?;

    // ---- Feedback：记录评估证据 ----
    record_evaluation(&store, "p1", 0.9, Some(0.5), Verdict::Accept);

    // ---- Optimization：提升为生效版本 ----
    let active = store.promote("p1")?;
    assert_eq!(active.version, 1);
    assert_eq!(
        store.active_content(&target)?,
        Some("改进后的提示词：计算必须走 calculator".to_owned())
    );

    // 评估记录与提案关联得上——这是"可追溯"的要求。
    let evaluations = store.list_evaluations("p1")?;
    assert_eq!(evaluations.len(), 1);
    assert_eq!(evaluations[0].verdict, Verdict::Accept);
    assert_eq!(evaluations[0].baseline_value, Some(0.5));

    // ---- Rollback：回滚到旧版本 ----
    let rolled = store.rollback_to("p1")?;
    assert_eq!(rolled.version, 2, "回滚也要留下版本记录");
    assert_eq!(
        store.active_content(&target)?,
        Some("改进后的提示词：计算必须走 calculator".to_owned())
    );

    Ok(())
}

#[test]
fn a_rejected_candidate_never_becomes_active() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = ImprovementStore::open(dir.path().join("improve.db").to_str().unwrap())?;
    let target = EditableTarget::prompt("math");

    store.add_proposal("bad", &target, &candidate("更差的提示词", "case-bad-1"))?;
    record_evaluation(&store, "bad", 0.2, Some(0.8), Verdict::Reject);

    // 拒绝的候选没有提升，生效版本仍然为空。
    assert!(store.active_version(&target)?.is_none());
    assert!(store.active_content(&target)?.is_none());

    // 证据仍然留着——"为什么没采纳"本身是有价值的记录。
    assert_eq!(store.list_evaluations("bad")?.len(), 1);
    Ok(())
}

#[test]
fn an_accepted_change_survives_a_restart_and_reaches_the_prompt() -> anyhow::Result<()> {
    // "可重载"是 RSI 对继承状态的硬要求：进程重启后仍能取回，
    // 并且真正作用到下一次运行的提示词上。
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("improve.db");
    let db_str = db_path.to_str().unwrap();

    {
        let store = ImprovementStore::open(db_str)?;
        let target = EditableTarget::prompt("assistant");
        store.add_proposal(
            "p1",
            &target,
            &candidate("重启后仍然生效的提示词", "case-1"),
        )?;
        store.promote("p1")?;
    }

    // 重新打开（模拟进程重启），并解析提示词。
    let store = ImprovementStore::open(db_str)?;
    let defaults = BTreeMap::from([("assistant".to_owned(), "内置默认".to_owned())]);
    let prompt_store = PromptStore::new(dir.path());

    let resolved = improve_runner::resolve(&defaults, Some(&store), &prompt_store)?;
    assert_eq!(resolved.get("assistant"), Some("重启后仍然生效的提示词"));
    assert_eq!(resolved.customized, vec!["assistant".to_owned()]);

    Ok(())
}

#[test]
fn a_candidate_without_evidence_never_reaches_the_store() -> anyhow::Result<()> {
    // 证据门槛在**写入之前**就该拦住——不能让无证据的候选
    // 污染提案表和后续的评估流水线。
    let dir = tempfile::tempdir()?;
    let store = ImprovementStore::open(dir.path().join("improve.db").to_str().unwrap())?;
    let target = EditableTarget::prompt("assistant");

    let no_evidence = Candidate {
        content: "凭空的改动".to_owned(),
        rationale: "我觉得这样更好".to_owned(),
        evidence_refs: Vec::new(),
        parent_version: None,
    };
    assert!(validate(&no_evidence).is_err());

    // 校验失败 → 不落库。
    if validate(&no_evidence).is_ok() {
        store.add_proposal("bad", &target, &no_evidence)?;
    }
    assert!(store.list_proposals(&target)?.is_empty());

    Ok(())
}

#[test]
fn the_prompt_precedence_is_defaults_then_disk_then_accepted_change() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("improve.db");
    let store = ImprovementStore::open(db_path.to_str().unwrap())?;

    let target = EditableTarget::prompt("assistant");
    let defaults = BTreeMap::from([("assistant".to_owned(), "内置默认".to_owned())]);
    let prompt_store = PromptStore::new(dir.path());

    // 1) 只有默认值。
    let resolved = improve_runner::resolve(&defaults, Some(&store), &prompt_store)?;
    assert_eq!(resolved.get("assistant"), Some("内置默认"));
    assert!(resolved.customized.is_empty());

    // 2) 磁盘覆盖默认值。
    prompt_store.store("assistant", "磁盘上的提示词")?;
    let resolved = improve_runner::resolve(&defaults, Some(&store), &prompt_store)?;
    assert_eq!(resolved.get("assistant"), Some("磁盘上的提示词"));

    // 3) 被接受的改进压过磁盘。
    store.add_proposal("p1", &target, &candidate("被接受的提示词", "case-1"))?;
    store.promote("p1")?;
    let resolved = improve_runner::resolve(&defaults, Some(&store), &prompt_store)?;
    assert_eq!(resolved.get("assistant"), Some("被接受的提示词"));

    Ok(())
}

#[test]
fn the_resolved_prompt_actually_reaches_the_agent_instructions() -> anyhow::Result<()> {
    // 前面几个测试验证的是「解析结果对不对」；
    // 这个测试验证的是「解析结果真的送进了模型」。
    //
    // 缺了它，可能出现这种情况：解析层一切正常，
    // 但 builder 里忘了用解析结果，agent 仍然跑在旧提示词上——
    // 而所有解析层测试都是绿的。
    use std::sync::Arc;
    use zephyr::{agent::model::Agent, tool::ToolBox};

    let dir = tempfile::tempdir()?;
    let prompt_store = PromptStore::new(dir.path());
    prompt_store.store("assistant", "这段提示词必须送进模型")?;

    let defaults = BTreeMap::from([("assistant".to_owned(), "内置默认".to_owned())]);
    let resolved = improve_runner::resolve(&defaults, None, &prompt_store)?;

    let agent = Agent::new(
        "test-model".to_owned(),
        vec![resolved.get("assistant").unwrap_or_default().to_owned()],
        Arc::new(ToolBox::new()),
    )
    .with_name("assistant".to_owned());

    assert_eq!(agent.instructions(), ["这段提示词必须送进模型"]);
    Ok(())
}

#[test]
fn the_improve_layer_can_be_disabled_by_env_flag() -> anyhow::Result<()> {
    // 关掉之后，磁盘上的提示词文件**不应该**再生效——
    // "关掉一定不生效"必须可验证，否则这个开关形同虚设。
    //
    // 这里直接测 `env_flag` 的语义，而不是跑整个应用
    // （跑整个应用要起 A2A 服务端，代价与收益不成比例）。
    use zephyr::constant::ZEPHYR_IMPROVE_ENABLED_ENV;
    use zephyr::env::env_flag;

    // 默认开启。
    assert!(env_flag(ZEPHYR_IMPROVE_ENABLED_ENV, true));

    // 显式关闭时读出 false——`env_flag` 是唯一的环境变量解析实现，
    // 所有开关都走它，因此这里的行为就是全项目的行为。
    unsafe {
        std::env::set_var(ZEPHYR_IMPROVE_ENABLED_ENV, "0");
    }
    assert!(!env_flag(ZEPHYR_IMPROVE_ENABLED_ENV, true));
    unsafe {
        std::env::remove_var(ZEPHYR_IMPROVE_ENABLED_ENV);
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// 第二期：Proposal + Feedback
// ---------------------------------------------------------------------------

#[test]
fn a_tree_can_be_derived_with_a_candidate_prompt() -> anyhow::Result<()> {
    // 候选提示词必须能**整树**替换——只替换根节点会得到断链的树，
    // 子 agent 消失、转移能力静默失效。
    use std::sync::Arc;
    use zephyr::{agent::model::Agent, agent::tree::derive_tree, tool::ToolBox};

    let make = |name: &str| {
        Arc::new(
            Agent::new(
                "test-model".to_owned(),
                vec![format!("{name} 的原始提示词")],
                Arc::new(ToolBox::new()),
            )
            .with_name(name.to_owned()),
        )
    };

    let root = make("assistant");
    let math = make("math");
    let coder = make("coder");
    root.set_sub_agents(vec![math.clone(), coder.clone()])?;

    // 只替换 math 的提示词。
    let overrides = std::collections::HashMap::from([(
        "math".to_owned(),
        vec!["math 的候选提示词".to_owned()],
    )]);
    let derived = derive_tree(&root, &overrides)?;

    // 替换生效。
    assert_eq!(derived.instructions(), ["assistant 的原始提示词"]);
    let derived_math = derived
        .sub_agents()
        .iter()
        .find(|agent| agent.name() == "math")
        .expect("math 子节点存在");
    assert_eq!(derived_math.instructions(), ["math 的候选提示词"]);

    // 关键：树结构**没有被破坏**——子节点还在，转移目标还在。
    assert_eq!(derived.sub_agents().len(), 2);
    assert_eq!(
        derived
            .sub_agents()
            .iter()
            .map(|agent| agent.name().to_owned())
            .collect::<Vec<_>>(),
        ["math", "coder"]
    );
    // 转移能力保持可用。
    assert!(derived.find_transfer_target("math").is_some());

    // 原树未被污染。
    assert_eq!(math.instructions(), ["math 的原始提示词"]);

    Ok(())
}

#[test]
fn a_derived_tree_preserves_toolbox_model_and_callbacks() -> anyhow::Result<()> {
    // 变量隔离：评估候选提示词时，差异必须只能来自提示词。
    // 工具箱不同、模型不同，指标就不可比了。
    use std::sync::Arc;
    use zephyr::{agent::model::Agent, agent::tree::derive_tree, tool::ToolBox};

    let toolbox = Arc::new(ToolBox::new());
    let root = Arc::new(
        Agent::new(
            "test-model".to_owned(),
            vec!["原始提示词".to_owned()],
            toolbox.clone(),
        )
        .with_name("assistant".to_owned())
        .with_description("原始描述")
        .with_max_steps(42),
    );

    let derived = derive_tree(
        &root,
        &std::collections::HashMap::from([("assistant".to_owned(), vec!["候选提示词".to_owned()])]),
    )?;

    assert_eq!(derived.instructions(), ["候选提示词"]);
    assert_eq!(derived.model(), "test-model");
    assert_eq!(derived.description(), "原始描述");
    assert_eq!(derived.max_steps(), 42);
    // 工具箱是**共享**的同一个实例，不是副本。
    assert!(Arc::ptr_eq(&derived.toolbox(), &toolbox));

    Ok(())
}

#[test]
fn the_gate_script_correctly_fails_on_the_known_badcases() -> anyhow::Result<()> {
    // 端到端验证：真实的 badcase 必须被判定为失败。
    // 如果这条挂了，说明"证据"根本证明不了失败——改进循环就没有地基。
    use std::process::Command;

    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let gate = repo_root.join("eval/feedback_gate.py");
    if !gate.exists() {
        anyhow::bail!("gate script missing at {}", gate.display());
    }

    let evidences: Vec<serde_json::Value> = std::fs::read_to_string(
        repo_root.join("eval/cases/examples/known_bad.jsonl"),
    )?
    .lines()
    .filter(|line| !line.trim().is_empty())
    .map(|line| {
        let raw: serde_json::Value = serde_json::from_str(line).expect("valid json");
        serde_json::json!({
            "id": raw["case_id"],
            "agent_name": raw["agent_name"],
            "input": raw["input"],
            "tools_called": raw["tools_called"],
            "expected_tools": raw["expected_tools"],
            "expected_tool_arguments": raw.get("expected_tool_arguments").cloned().unwrap_or(serde_json::json!({})),
            "actual_output": raw["actual_output"],
            "success_criteria": raw["success_criteria"],
            "source_trace_id": raw.get("source_trace_id").cloned().unwrap_or(serde_json::json!("")),
        })
    })
    .collect();

    let payload = serde_json::json!({
        "evidences": evidences,
        "candidate_instructions": "任意候选提示词",
    });

    let output = Command::new("python3")
        .arg(&gate)
        .current_dir(repo_root.join("eval"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child
                .stdin
                .take()
                .unwrap()
                .write_all(payload.to_string().as_bytes())?;
            child.wait_with_output()
        })?;

    let parsed: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("gate returns valid json");

    // 三条 badcase 都应该判失败——它们**确实**都是失败案例。
    assert_eq!(
        parsed["passed"],
        serde_json::json!(false),
        "known badcases must not pass the gate"
    );
    assert_eq!(parsed["score"], serde_json::json!(0.0));
    assert!(!parsed["metrics"].as_array().unwrap().is_empty());

    Ok(())
}

#[test]
fn the_gate_script_passes_a_case_whose_expectation_is_met() -> anyhow::Result<()> {
    // 反向验证：判定器不能"永远判失败"，否则它无法区分好坏。
    use std::process::Command;

    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let gate = repo_root.join("eval/feedback_gate.py");

    // 一条**期望被满足**的用例：调用了期望的工具，入参也对。
    let evidences = serde_json::json!([{
        "id": "regression:calculator-ok",
        "agent_name": "math",
        "input": "计算 127 * 89",
        "tools_called": [{
            "name": "calculator",
            "arguments": {"first_number": 127, "operator": "*", "second_number": 89},
        }],
        "expected_tools": ["calculator"],
        "expected_tool_arguments": {
            "calculator": {"first_number": 127, "operator": "*", "second_number": 89},
        },
        "actual_output": "11303",
        "success_criteria": "calculator 的 operator 必须是 '*'",
        "source_trace_id": "trace-ok-1",
    }]);

    let payload = serde_json::json!({
        "evidences": evidences,
        "candidate_instructions": "候选提示词",
    });

    let output = Command::new("python3")
        .arg(&gate)
        .current_dir(repo_root.join("eval"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child
                .stdin
                .take()
                .unwrap()
                .write_all(payload.to_string().as_bytes())?;
            child.wait_with_output()
        })?;

    let parsed: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("gate returns valid json");

    assert_eq!(
        parsed["passed"],
        serde_json::json!(true),
        "a satisfied case must pass; got {parsed}"
    );
    assert_eq!(parsed["score"], serde_json::json!(1.0));

    Ok(())
}

#[test]
fn the_gate_verdict_depends_on_the_candidate_not_just_the_history() -> anyhow::Result<()> {
    // 这是第二期的一个致命缺陷的回归测试。
    //
    // 曾经的实现把**历史失败轨迹**直接喂给判定器。历史轨迹里的工具调用
    // 是已经发生的事实，重新判定它与候选提示词完全无关——
    // 于是判定器变成一盏永远亮的红灯，无法区分好候选与坏候选。
    //
    // 现在判定器吃的是「用候选跑出来的回放结果」，
    // 所以同样的证据下，候选不同 → 判定不同。
    use std::process::Command;

    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let gate = repo_root.join("eval/feedback_gate.py");

    // 一条**期望被满足**的证据。
    let satisfied = serde_json::json!([{
        "id": "regression:calculator-ok",
        "agent_name": "math",
        "input": "计算 127 * 89",
        "tools_called": [{
            "name": "calculator",
            "arguments": {"first_number": 127, "operator": "*", "second_number": 89},
        }],
        "expected_tools": ["calculator"],
        "expected_tool_arguments": {
            "calculator": {"first_number": 127, "operator": "*", "second_number": 89},
        },
        "actual_output": "11303",
        "success_criteria": "calculator 的 operator 必须是 '*'",
        "source_trace_id": "trace-ok-1",
    }]);

    // 同样的证据，但工具调用**错了**（模拟候选提示词导致的退化）。
    let degraded = serde_json::json!([{
        "id": "regression:calculator-ok",
        "agent_name": "math",
        "input": "计算 127 * 89",
        "tools_called": [{
            "name": "calculator",
            "arguments": {"first_number": 127, "operator": "+", "second_number": 89},
        }],
        "expected_tools": ["calculator"],
        "expected_tool_arguments": {
            "calculator": {"first_number": 127, "operator": "*", "second_number": 89},
        },
        "actual_output": "216",
        "success_criteria": "calculator 的 operator 必须是 '*'",
        "source_trace_id": "trace-ok-1",
    }]);

    let run = |cases: &serde_json::Value| -> anyhow::Result<serde_json::Value> {
        let payload = serde_json::json!({
            "evidences": cases,
            "candidate_instructions": "候选提示词",
        });
        let output = Command::new("python3")
            .arg(&gate)
            .current_dir(repo_root.join("eval"))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write;
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(payload.to_string().as_bytes())?;
                child.wait_with_output()
            })?;
        Ok(serde_json::from_slice(&output.stdout)?)
    };

    let good = run(&satisfied)?;
    let bad = run(&degraded)?;

    assert_eq!(good["passed"], serde_json::json!(true), "满足期望 → 通过");
    assert_eq!(bad["passed"], serde_json::json!(false), "违反期望 → 不通过");
    assert_ne!(
        good["score"], bad["score"],
        "判定结果必须随实际轨迹变化，而不是恒定"
    );

    Ok(())
}

#[test]
fn the_promotion_gate_distinguishes_the_three_verdicts() -> anyhow::Result<()> {
    // 三档结论必须真的分得开：
    // - 样本不足 → needs_more_evidence（不是通过，也不是拒绝）
    // - 引入退化 / 持平 → reject
    // - 修复足够多且显著 → accept
    use std::process::Command;

    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let gate = repo_root.join("eval/promotion_gate.py");

    let run = |base: &serde_json::Value, cand: &serde_json::Value, min_trials: usize| {
        let payload = serde_json::json!({
            "baseline_runs": base,
            "candidate_runs": cand,
            "min_trials": min_trials,
        });
        let output = Command::new("python3")
            .arg(&gate)
            .current_dir(repo_root.join("eval"))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write;
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(payload.to_string().as_bytes())?;
                child.wait_with_output()
            })?;
        Ok::<serde_json::Value, anyhow::Error>(serde_json::from_slice(&output.stdout)?)
    };

    // 1. 样本不足。
    let out = run(
        &serde_json::json!([[true], [true]]),
        &serde_json::json!([[true], [true]]),
        3,
    )?;
    assert_eq!(out["verdict"], serde_json::json!("needs_more_evidence"));
    assert_eq!(out["needed_trials"], serde_json::json!(2));

    // 2. 候选引入退化（基线全对、候选有一次失败）。
    let out = run(
        &serde_json::json!([[true, true, true], [true, true, true]]),
        &serde_json::json!([[true, false, true], [true, true, true]]),
        3,
    )?;
    assert_eq!(out["verdict"], serde_json::json!("reject"));

    // 3. 持平——"不比原来差"不等于"更好"。
    let out = run(
        &serde_json::json!([[true, true, true]]),
        &serde_json::json!([[true, true, true]]),
        3,
    )?;
    assert_eq!(out["verdict"], serde_json::json!("reject"));

    // 4. 修复足够多 → 显著 → accept。
    let out = run(
        &serde_json::json!([
            [false, false, false],
            [false, false, false],
            [false, false, false],
            [false, false, false],
            [false, false, false],
            [false, false, false]
        ]),
        &serde_json::json!([
            [true, true, true],
            [true, true, true],
            [true, true, true],
            [true, true, true],
            [true, true, true],
            [true, true, true]
        ]),
        3,
    )?;
    assert_eq!(out["verdict"], serde_json::json!("accept"));

    // 5. 修复数量太少 → 还不显著 → 需要更多证据。
    let out = run(
        &serde_json::json!([
            [false, false, false],
            [true, true, true],
            [true, true, true]
        ]),
        &serde_json::json!([[true, true, true], [true, true, true], [true, true, true]]),
        3,
    )?;
    assert_eq!(out["verdict"], serde_json::json!("needs_more_evidence"));

    Ok(())
}

#[test]
fn the_rust_promotion_gate_agrees_with_the_python_one() -> anyhow::Result<()> {
    // Rust 侧是薄壳：判定口径只在 Python 一份。
    // 这条测试锁定两侧结论一致。
    use zephyr::improve::{PromotionGate, store::Verdict};

    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let gate = PromotionGate::new().with_script(repo_root.join("eval/promotion_gate.py"));

    // 样本不足。
    let decision = gate.decide(&[vec![true]], &[vec![true]])?;
    assert_eq!(decision.verdict, Verdict::NeedsMoreEvidence);
    assert_eq!(decision.needed_trials, 2);

    // 持平 → 拒绝。
    let decision = gate.decide(&[vec![true, true, true]], &[vec![true, true, true]])?;
    assert_eq!(decision.verdict, Verdict::Reject);

    // 引入退化 → 拒绝。
    let decision = gate.decide(
        &[vec![true, true, true], vec![true, true, true]],
        &[vec![true, false, true], vec![true, true, true]],
    )?;
    assert_eq!(decision.verdict, Verdict::Reject);

    // 修复 6 条 → 显著 → 接受。
    let decision = gate.decide(&vec![vec![false; 3]; 6], &vec![vec![true; 3]; 6])?;
    assert_eq!(decision.verdict, Verdict::Accept);
    assert_eq!(decision.baseline_score, 0.0);
    assert_eq!(decision.candidate_score, 1.0);

    Ok(())
}

// ---------------------------------------------------------------------------
// 第四期：改进机制自身可改进
// ---------------------------------------------------------------------------

#[test]
fn the_proposal_template_can_be_replaced() -> anyhow::Result<()> {
    // $P_k$（提案机制）可编辑——这是第四期的核心能力。
    use zephyr::improve::proposal::ProposalGenerator;

    let default = ProposalGenerator::new("test-model");
    assert_eq!(default.template(), zephyr::improve::DEFAULT_PROPOSAL_PROMPT);

    let customized = ProposalGenerator::new("test-model")
        .with_template("自定义模板 {evidence_text} {current_instructions}");
    assert_eq!(
        customized.template(),
        "自定义模板 {evidence_text} {current_instructions}"
    );

    Ok(())
}

#[test]
fn a_meta_proposal_cannot_be_promoted_without_human_confirmation() -> anyhow::Result<()> {
    // 关键不变量：元改进永远走人工确认。
    //
    // 一个能被自动采纳的元改进，会让"改进通过了门槛"在下一轮
    // 变成"改进自己声明自己通过"——裁判给自己发奖牌。
    use zephyr::improve::{MetaStore, MetaTarget};

    let store = MetaStore::open(":memory:")?;
    let target = MetaTarget::proposal_prompt("default");
    store.add_proposal(
        "meta-p1",
        &target,
        "新模板",
        "因为 case-1 提案质量不够高",
        &["case-1".to_owned()],
        None,
    )?;

    // 未确认 → 拒绝。
    assert!(store.promote("meta-p1", false).is_err());
    assert!(store.active_version(&target)?.is_none());

    // 确认 → 生效。
    store.promote("meta-p1", true)?;
    assert!(store.active_version(&target)?.is_some());

    Ok(())
}

#[test]
fn no_meta_target_kind_allows_auto_promotion() -> anyhow::Result<()> {
    // 逐个种类验证，而不只是验证一个。
    use zephyr::improve::MetaTargetKind;

    assert!(!MetaTargetKind::ProposalPrompt.allows_auto_promote());
    assert!(!MetaTargetKind::Budget.allows_auto_promote());

    Ok(())
}

#[test]
fn an_accepted_meta_change_survives_a_restart_and_changes_the_template() -> anyhow::Result<()> {
    // 状态继承：元改进的生效版本必须能跨重启加载——
    // 否则它就不是"可版本化的继承状态"，只是临时状态。
    use zephyr::improve::{MetaStore, MetaTarget};

    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("improve.db");
    let db = db_path.to_str().unwrap();

    let target = MetaTarget::proposal_prompt("default");
    {
        let store = MetaStore::open(db)?;
        store.add_proposal(
            "meta-p1",
            &target,
            "重启后仍生效的模板 {evidence_text}",
            "因为 case-1 提案质量不够高",
            &["case-1".to_owned()],
            None,
        )?;
        store.promote("meta-p1", true)?;
    }

    // 重新打开（模拟重启）。
    let store = MetaStore::open(db)?;
    let resolved = zephyr::app::improve_runner::resolve_meta(Some(&store));
    assert_eq!(
        resolved.proposal_template,
        "重启后仍生效的模板 {evidence_text}"
    );

    Ok(())
}

#[test]
fn the_gate_target_cannot_be_edited_through_the_meta_layer() -> anyhow::Result<()> {
    // $V_k$（验证器 / promotion 门槛）**不开放**编辑。
    //
    // 改门槛 = 改裁判。裁判可以自己给自己发奖牌的话，
    // "改进通过了门槛"这句话就失去意义。
    use zephyr::improve::MetaTargetKind;

    // 元目标只有两种：提案提示词与预算。没有门槛。
    let kinds = [MetaTargetKind::ProposalPrompt, MetaTargetKind::Budget];
    assert_eq!(kinds.len(), 2);

    // 且门槛不属于可编辑目标的种类集合。
    assert_eq!(MetaTargetKind::from_str("meta.promotion_gate"), None);
    assert_eq!(MetaTargetKind::from_str("meta.verifier"), None);

    Ok(())
}

#[test]
fn meta_state_is_separate_from_regular_improvement_state() -> anyhow::Result<()> {
    // 两类状态的**安全等级不同**，必须分表存——
    // 否则"能不能自动生效"就变成一个容易漏掉的运行时判断。
    use zephyr::improve::{MetaStore, MetaTarget};

    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("improve.db");
    let db = db_path.to_str().unwrap();

    {
        let _regular = zephyr::improve::ImprovementStore::open(db)?;
        let meta = MetaStore::open(db)?;
        meta.add_proposal(
            "meta-p1",
            &MetaTarget::budget("default"),
            "7",
            "因为 case-1 需要更多轮次",
            &["case-1".to_owned()],
            None,
        )?;
        meta.promote("meta-p1", true)?;
    }

    let conn = rusqlite::Connection::open(db)?;
    let meta_count: i64 =
        conn.query_row("SELECT COUNT(*) FROM meta_active_versions", [], |row| {
            row.get(0)
        })?;
    let regular_count: i64 =
        conn.query_row("SELECT COUNT(*) FROM active_versions", [], |row| row.get(0))?;

    assert_eq!(meta_count, 1);
    assert_eq!(regular_count, 0);

    Ok(())
}

// ---------------------------------------------------------------------------
// 集成：CLI 入口与 CI 门禁回写
// ---------------------------------------------------------------------------

#[test]
fn the_gate_json_output_is_machine_parseable() -> anyhow::Result<()> {
    // `--json` 的 stdout 必须是**纯 JSON**。
    //
    // 之前有三条 print 混进了 stdout（"已加载 N 条回归用例"、
    // "跳过不存在的用例文件"、"门禁通过。"），让 CI 的回写步骤
    // 解析失败。这条测试锁定 stdout 的纯净性。
    use std::process::Command;

    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let output = Command::new("python3")
        .arg(repo_root.join("eval/test_deepeval_gate.py"))
        .arg("--tool-threshold")
        .arg("0.8")
        .arg("--json")
        .current_dir(&repo_root)
        .output()?;

    let stdout = String::from_utf8(output.stdout)?;

    // 必须能整体解析成一个 JSON 值。
    let parsed: serde_json::Value = serde_json::from_str(&stdout)
        .map_err(|error| anyhow::anyhow!("stdout is not valid JSON: {error}\n---\n{stdout}"))?;

    assert!(
        parsed.get("deterministic_passed").is_some(),
        "JSON must carry the deterministic verdict"
    );
    assert!(parsed.get("cases").is_some(), "JSON must carry the cases");

    Ok(())
}

#[test]
fn the_gate_writeback_lands_in_the_evaluation_history() -> anyhow::Result<()> {
    // 端到端：门禁 JSON → 回写 → 能从状态仓库读回来。
    use zephyr::improve::ImprovementStore;

    let dir = tempfile::tempdir()?;
    let report_path = dir.path().join("gate.json");
    std::fs::write(
        &report_path,
        r#"{
            "deterministic_passed": false,
            "cases": [
                {"trace_id": "t1", "success": false,
                 "metrics": [{"name": "tool_correctness", "passed": false, "score": 0.0}]},
                {"trace_id": "t2", "success": true,
                 "metrics": [{"name": "tool_correctness", "passed": true, "score": 1.0}]}
            ]
        }"#,
    )?;

    let store = ImprovementStore::open(":memory:")?;
    let records = zephyr::app::gate_writeback::write_back(
        &store,
        &report_path,
        "proposal-math-1",
        "ci-run-1",
    )?
    .expect("the report should be written back");

    assert_eq!(records.len(), 1);
    assert_eq!(records[0].metric_name, "deterministic");
    // 一半通过 → 通过率 0.5，门禁整体判负 → Reject。
    assert_eq!(records[0].metric_value, 0.5);
    assert_eq!(records[0].verdict, zephyr::improve::store::Verdict::Reject);

    // 落库了——改进历史与 CI 历史对得上账。
    let stored = store.list_evaluations("proposal-math-1")?;
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].run_id, "ci-run-1");

    Ok(())
}

#[test]
fn the_improve_cli_parses_every_documented_command() -> anyhow::Result<()> {
    // CLI 的参数解析——包括文档里承诺的那几条。
    use zephyr::app::improve_cli::{self, Command};
    use zephyr::app::prompts::defaults;

    let defaults = defaults();
    let args = |values: &[&str]| -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    };

    assert_eq!(
        improve_cli::parse(&args(&["propose", "math"]), &defaults)?,
        Command::Propose {
            agent: "math".to_owned()
        }
    );
    assert_eq!(
        improve_cli::parse(&args(&["list", "math"]), &defaults)?,
        Command::List {
            agent: "math".to_owned()
        }
    );
    assert_eq!(
        improve_cli::parse(&args(&["show", "p1"]), &defaults)?,
        Command::Show {
            proposal: "p1".to_owned()
        }
    );
    assert_eq!(
        improve_cli::parse(&args(&["promote", "p1"]), &defaults)?,
        Command::Promote {
            proposal: "p1".to_owned()
        }
    );
    assert_eq!(
        improve_cli::parse(&args(&["rollback", "math"]), &defaults)?,
        Command::Rollback {
            agent: "math".to_owned()
        }
    );
    assert_eq!(
        improve_cli::parse(&args(&["run", "math", "5"]), &defaults)?,
        Command::Run {
            agent: "math".to_owned(),
            rounds: 5
        }
    );

    // write-back 带三个参数。
    match improve_cli::parse(&args(&["write-back", "gate.json", "p1", "ci-1"]), &defaults)? {
        Command::WriteBack {
            report,
            proposal,
            run_id,
        } => {
            assert_eq!(report, "gate.json");
            assert_eq!(proposal, "p1");
            assert_eq!(run_id, "ci-1");
        }
        other => anyhow::bail!("expected WriteBack, got {other:?}"),
    }

    // write-back 的 run_id 可省——默认用时间戳。
    match improve_cli::parse(&args(&["write-back", "gate.json", "p1"]), &defaults)? {
        Command::WriteBack { run_id, .. } => assert!(run_id.starts_with("ci-")),
        other => anyhow::bail!("expected WriteBack, got {other:?}"),
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// 用例分层：证据的 tier 语义
// ---------------------------------------------------------------------------

#[test]
fn a_missing_tier_defaults_to_the_strictest_one() -> anyhow::Result<()> {
    // 字段缺失时取**最严**的一档。
    //
    // 理由：宁可把证据当成"必须修"，也不要因为漏写字段就让它降级成
    // "可以先放着"。漏修的代价大于多修。
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("cases.jsonl");
    std::fs::write(
        &path,
        r#"{"case_id":"e1","agent_name":"math","input":"问题","success_criteria":"错了"}"#,
    )?;

    let evidences = zephyr::improve::load_evidence_file(&path)?;
    assert_eq!(evidences.len(), 1);
    assert_eq!(evidences[0].tier, "regression");
    Ok(())
}

#[test]
fn an_explicit_tier_is_read_from_the_case() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("cases.jsonl");
    std::fs::write(
        &path,
        r#"{"case_id":"e1","agent_name":"math","input":"问题","success_criteria":"错了","tier":"capability"}"#,
    )?;

    let evidences = zephyr::improve::load_evidence_file(&path)?;
    assert_eq!(evidences[0].tier, "capability");
    Ok(())
}

#[test]
fn exploratory_evidence_does_not_drive_an_improvement() -> anyhow::Result<()> {
    // `exploratory` 的存在意义是"观测一下会怎样"——
    // 它**不该**驱动一次提示词改动。
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("cases.jsonl");
    std::fs::write(
        &path,
        concat!(
            r#"{"case_id":"e1","agent_name":"math","input":"a","success_criteria":"c","tier":"regression"}"#,
            "\n",
            r#"{"case_id":"e2","agent_name":"math","input":"b","success_criteria":"c","tier":"capability"}"#,
            "\n",
            r#"{"case_id":"e3","agent_name":"math","input":"c","success_criteria":"c","tier":"exploratory"}"#,
            "\n",
        ),
    )?;

    let evidences = zephyr::improve::load_evidence_file(&path)?;
    let filtered =
        zephyr::improve::filter_by_tier(evidences, zephyr::improve::DEFAULT_IMPROVEMENT_TIERS);

    let ids: Vec<&str> = filtered.iter().map(|e| e.id.as_str()).collect();
    assert!(ids.contains(&"e1"), "regression 必须保留");
    assert!(ids.contains(&"e2"), "capability 必须保留");
    assert!(!ids.contains(&"e3"), "exploratory 不该驱动改进");
    Ok(())
}

#[test]
fn an_empty_tier_filter_keeps_everything() -> anyhow::Result<()> {
    // 传空列表 = 不过滤——调用方想要"全部"时要能表达出来。
    let evidences = vec![zephyr::improve::Evidence {
        id: "e1".to_owned(),
        kind: zephyr::improve::EvidenceKind::Regression,
        input: "a".to_owned(),
        tools_called: Vec::new(),
        expected_tools: Vec::new(),
        expected_tool_arguments: serde_json::Map::new(),
        actual_output: String::new(),
        success_criteria: "c".to_owned(),
        agent_name: "math".to_owned(),
        source_trace_id: String::new(),
        tier: "exploratory".to_owned(),
    }];

    let filtered = zephyr::improve::filter_by_tier(evidences, &[]);
    assert_eq!(filtered.len(), 1);
    Ok(())
}
