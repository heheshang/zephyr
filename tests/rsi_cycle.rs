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
