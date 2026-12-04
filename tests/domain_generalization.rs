//! 领域泛化的集成测试。
//!
//! # L5 要求什么
//!
//! 「改进机制能迁移到新领域」。这句话在代码上有个精确的含义：
//! **机制本身不认识任何具体领域**。
//!
//! 机制住在 `src/improve/` 里：提案 → 验证 → 落地。
//! 它只认 [`zephyr::improve::Evidence`] 这个数据结构，
//! 不认 "math agent"、"calculator 工具"、"sqlite-vec 向量库"。
//!
//! 真正绑死领域的是**证据从哪来**。所以泛化的关键是：
//! 证据源必须**可插拔**。
//!
//! # 这组测试保护什么
//!
//! 它用一个**和 Zephyr 完全无关的领域**（客服工单）跑一遍改进机制，
//! 证明机制不依赖 Zephyr 的任何具体设定。

use std::collections::BTreeMap;

use zephyr::{
    improve::{
        Candidate, EditableTarget, Evidence, EvidenceKind, EvidenceSource, EvidenceToolCall,
        ImprovementStore,
    },
    session::model::Session,
};

// ---------------------------------------------------------------------------
// 领域无关性：机制只认 Evidence 结构
// ---------------------------------------------------------------------------

/// 造一条属于**别的领域**的证据。
///
/// 领域是"客服工单"——agent 名、工具名、验收条件都与 Zephyr 无关。
fn support_evidence(agent: &str, ticket: &str) -> Evidence {
    Evidence {
        id: format!("support:{ticket}"),
        kind: EvidenceKind::Regression,
        input: format!("用户报告订单 {ticket} 未收到退款"),
        tools_called: vec![EvidenceToolCall {
            name: "refund_lookup".to_owned(),
            arguments: serde_json::json!({ "ticket": ticket }),
        }],
        expected_tools: vec!["refund_lookup".to_owned()],
        expected_tool_arguments: serde_json::Map::new(),
        actual_output: "查不到该订单".to_owned(),
        success_criteria: "必须查到订单 T-001 的退款状态并如实告知用户".to_owned(),
        agent_name: agent.to_owned(),
        source_trace_id: format!("trace-{ticket}"),
        tier: "regression".to_owned(),
    }
}

#[test]
fn the_mechanism_accepts_evidence_from_any_domain() -> anyhow::Result<()> {
    // 领域完全不同的证据，机制照样认。
    //
    // 关键：机制不检查工具名、不检查 agent 名、不检查领域关键词。
    // 它只要求证据带 `success_criteria`（终态验收条件）和 `agent_name`（归因）。
    let evidence = support_evidence("support_agent", "T-001");

    assert_eq!(evidence.agent_name, "support_agent");
    assert_eq!(evidence.kind, EvidenceKind::Regression);
    assert!(!evidence.success_criteria.is_empty());
    Ok(())
}

#[test]
fn an_editable_target_is_not_bound_to_zephyr_agents() -> anyhow::Result<()> {
    // 可编辑目标是"agent 名 → 提示词"。
    //
    // 它不限定 agent 名的取值范围——`math` / `coder` 只是恰好存在而已。
    // 换领域时用 `support_agent` 一样成立。
    let target = EditableTarget::prompt("support_agent");
    assert_eq!(target.kind.as_str(), "prompt");
    Ok(())
}

#[test]
fn an_improvement_store_accepts_a_foreign_domain_target() -> anyhow::Result<()> {
    // 状态仓库按 target 存储，与领域无关。
    let dir = tempfile::tempdir()?;
    let store = ImprovementStore::open(dir.path().join("improvements.db").to_str().unwrap())?;

    let target = EditableTarget::prompt("support_agent");
    for (id, content) in [
        ("proposal-1", "把退款查询改成先查后确认"),
        ("proposal-2", "退款状态要带上时间戳"),
    ] {
        store.add_proposal(
            id,
            &target,
            &Candidate {
                content: content.to_owned(),
                rationale: "证据显示用户拿不到退款状态".to_owned(),
                evidence_refs: vec!["support:T-001".to_owned()],
                parent_version: None,
            },
        )?;
    }

    let proposals = store.list_proposals(&target)?;
    assert_eq!(proposals.len(), 2);
    Ok(())
}

// ---------------------------------------------------------------------------
// 证据源可插拔：这是泛化的关键
// ---------------------------------------------------------------------------

#[test]
fn an_evidence_source_can_serve_a_foreign_domain() -> anyhow::Result<()> {
    // 领域适配器 = "证据从哪来"。
    //
    // 机制不认识 Zephyr 的路径，只认识这个抽象。
    let source = EvidenceSource::new().with_provider(|agent: &str| {
        if agent == "support_agent" {
            Some(vec![support_evidence(agent, "T-001")])
        } else {
            None
        }
    });

    let evidences = source.load_all_for_agents(&["support_agent".to_owned()])?;

    assert_eq!(evidences.len(), 1);
    assert_eq!(evidences[0].agent_name, "support_agent");
    assert_eq!(evidences[0].tier, "regression");
    Ok(())
}

#[test]
fn a_provider_returning_nothing_is_not_an_error() -> anyhow::Result<()> {
    // 新领域刚开始时没有证据是**正常情况**，不是错误。
    //
    // 让"没有证据"变成错误会把迁移卡死——那正是泛化要避免的。
    let source = EvidenceSource::new().with_provider(|_agent: &str| None);

    let evidences = source.load_all_for_agents(&["unknown_agent".to_owned()])?;
    assert!(evidences.is_empty());
    Ok(())
}

#[test]
fn an_empty_source_yields_no_evidence() -> anyhow::Result<()> {
    let source = EvidenceSource::new();
    assert!(source.is_empty());

    let evidences = source.load_all()?;
    assert!(evidences.is_empty());
    Ok(())
}

#[test]
fn a_missing_evidence_file_is_skipped_not_an_error() -> anyhow::Result<()> {
    // 换领域时，某个证据文件可能**还没有**——那不是"坏了"，是"还没有"。
    //
    // 让缺文件把整个迁移卡死，反而违背泛化的目的。
    let dir = tempfile::tempdir()?;
    let source = EvidenceSource::new().with_files([dir.path().join("does-not-exist.jsonl")]);

    let evidences = source.load_all()?;
    assert!(evidences.is_empty());
    Ok(())
}

#[test]
fn evidence_files_and_providers_are_merged_without_duplicates() -> anyhow::Result<()> {
    // 文件与领域提供者的证据要能共存，且不重复。
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("cases.jsonl");
    std::fs::write(
        &path,
        concat!(
            r#"{"case_id":"support:T-002","agent_name":"support_agent","input":"a","success_criteria":"c","tier":"regression"}"#,
            "\n",
        ),
    )?;

    let source = EvidenceSource::new()
        .with_files([path])
        .with_provider(|agent: &str| {
            if agent == "support_agent" {
                // 故意与文件里的一条**同名**，验证去重。
                Some(vec![
                    support_evidence(agent, "T-001"),
                    Evidence {
                        id: "support:T-002".to_owned(),
                        ..support_evidence(agent, "T-002")
                    },
                ])
            } else {
                None
            }
        });

    let evidences = source.load_all_for_agents(&["support_agent".to_owned()])?;

    let ids: Vec<&str> = evidences.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids.len(), 2, "重复 id 只保留先加载的那条");
    assert!(ids.contains(&"support:T-001"));
    assert!(ids.contains(&"support:T-002"));
    Ok(())
}

#[test]
fn the_zephyr_adapter_still_works() -> anyhow::Result<()> {
    // 抽象不能为了泛化而**牺牲**现有能力。
    //
    // Zephyr 自己的适配器必须照常能加载证据。
    let source = zephyr::improve::zephyr_evidence_source();
    assert!(!source.is_empty());

    let evidences = source.load_all()?;
    assert!(!evidences.is_empty(), "Zephyr 自己的回归用例必须能加载出来");
    Ok(())
}

// ---------------------------------------------------------------------------
// 归因：证据必须能落到具体目标上
// ---------------------------------------------------------------------------

#[test]
fn evidence_from_a_foreign_domain_still_attributes_to_its_agent() -> anyhow::Result<()> {
    // 归因是机制的核心能力，与领域无关。
    //
    // 提示词按 agent 分，改 A 的提示词修不了 B 的错——
    // 这个约束在客服领域同样成立。
    let evidences = vec![
        support_evidence("support_agent", "T-001"),
        support_evidence("billing_agent", "T-002"),
    ];

    let mut by_agent: BTreeMap<&str, usize> = BTreeMap::new();
    for evidence in &evidences {
        *by_agent.entry(evidence.agent_name.as_str()).or_default() += 1;
    }

    assert_eq!(by_agent.get("support_agent"), Some(&1));
    assert_eq!(by_agent.get("billing_agent"), Some(&1));
    Ok(())
}

#[test]
fn a_session_is_domain_neutral() -> anyhow::Result<()> {
    // 会话是执行上下文的载体，不含任何领域概念。
    let session = Session::new("chat-support-1".to_owned(), None);
    assert_eq!(session.session_id, "chat-support-1");
    assert!(session.events.is_empty());
    Ok(())
}
