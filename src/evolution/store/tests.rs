use super::*;
use crate::evolution::{genome::Genome, metrics::RunMetrics};

fn genome() -> Genome {
    Genome {
        id: "g1".to_owned(),
        parent_id: None,
        generation: 1,
        created_at: now_iso8601(),
        rationale: "test".to_owned(),
        evidence: vec!["c1".to_owned()],
        cost: Default::default(),
        agents: Default::default(),
    }
}

fn run() -> RunMetrics {
    RunMetrics {
        genome_id: "g1".to_owned(),
        case_id: "c1".to_owned(),
        tier: "regression".to_owned(),
        trial: 0,
        pass: true,
        success: true,
        answer_accuracy: 1.0,
        tool_accuracy: 1.0,
        chain_score: 1.0,
        latency_ms: 42,
        input_tokens: 10,
        output_tokens: 5,
        total_tokens: 15,
        cost_usd: None,
        steps: 1,
        tools_called: vec!["calculator".to_owned()],
        error: None,
        actual_output: "4".to_owned(),
        judge_reason: Some("answer contains 4".to_owned()),
        token_breakdown: Default::default(),
    }
}

#[test]
fn genomes_and_runs_round_trip() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = EvolutionStore::open(dir.path().join("evolve.db").to_str().unwrap())?;
    let genome = genome();
    store.save_genome(&genome)?;
    store.save_run(&run())?;
    store.activate(&genome)?;

    assert_eq!(store.latest_genome()?.unwrap().id, "g1");
    assert_eq!(store.active_genome()?.unwrap().generation, 1);
    let runs = store.load_runs("g1")?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].actual_output, "4");
    assert_eq!(runs[0].judge_reason.as_deref(), Some("answer contains 4"));
    assert_eq!(store.current_generation()?, 1);

    store.set_meta_active("proposal_template", "template-v1", "because")?;
    assert_eq!(
        store.meta_active("proposal_template")?.as_deref(),
        Some("template-v1")
    );
    Ok(())
}

fn audit(generation: u64, auto: bool) -> ActivationAudit {
    ActivationAudit {
        generation,
        genome_id: format!("g{generation}"),
        dimension: "prompt".to_owned(),
        rationale: "把工具结果先总结再回答".to_owned(),
        decision: "accept".to_owned(),
        decision_reason: "质量 0.825 -> 0.925".to_owned(),
        quality_before: 0.825,
        quality_after: 0.925,
        auto,
        activated_at: now_iso8601(),
    }
}

#[test]
fn an_activation_is_audited_with_its_evidence() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = EvolutionStore::open(dir.path().join("evolve.db").to_str().unwrap())?;
    store.record_activation(&audit(1, true))?;

    let audits = store.list_activation_audit(10)?;
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0].generation, 1);
    assert_eq!(audits[0].dimension, "prompt");
    assert_eq!(audits[0].rationale, "把工具结果先总结再回答");
    assert_eq!(audits[0].decision_reason, "质量 0.825 -> 0.925");
    assert!((audits[0].quality_before - 0.825).abs() < 1e-9);
    assert!((audits[0].quality_after - 0.925).abs() < 1e-9);
    assert!(audits[0].auto, "后台自动提升必须标记为自动");
    Ok(())
}

#[test]
fn automatic_and_manual_promotions_are_distinguishable() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = EvolutionStore::open(dir.path().join("evolve.db").to_str().unwrap())?;
    store.record_activation(&audit(1, true))?;
    store.record_activation(&audit(2, false))?;

    let audits = store.list_activation_audit(10)?;
    assert_eq!(audits.len(), 2);
    // 最新的在前。
    assert_eq!(audits[0].generation, 2);
    assert!(!audits[0].auto, "/evolve 是人工触发");
    assert!(audits[1].auto, "后台进化是自动触发");
    Ok(())
}

#[test]
fn the_audit_survives_reopening_the_store() -> anyhow::Result<()> {
    // 审计账的意义在于「事后可查」——
    // 进程重启后必须还在，否则查不到上一轮到底改了什么。
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("evolve.db");
    {
        let store = EvolutionStore::open(path.to_str().unwrap())?;
        store.record_activation(&audit(7, true))?;
    }
    let store = EvolutionStore::open(path.to_str().unwrap())?;
    let audits = store.list_activation_audit(10)?;
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0].generation, 7);
    assert!(audits[0].auto);
    Ok(())
}

#[test]
fn the_last_activation_audit_is_the_most_recent_one() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = EvolutionStore::open(dir.path().join("evolve.db").to_str().unwrap())?;
    assert!(store.last_activation_audit()?.is_none());
    store.record_activation(&audit(1, true))?;
    store.record_activation(&audit(5, true))?;
    assert_eq!(store.last_activation_audit()?.unwrap().generation, 5);
    Ok(())
}

#[test]
fn the_rejected_hint_list_survives_a_restart() -> anyhow::Result<()> {
    // 淘汰清单必须**跨轮**存活：
    // 被证伪的规则恰恰是上一轮产生的，
    // 清单只在内存里的话，下一轮开始时就是空的。
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("evolve.db");
    {
        let store = EvolutionStore::open(path.to_str().unwrap())?;
        store.record_rejected_hint("math", "规则A")?;
    }
    let store = EvolutionStore::open(path.to_str().unwrap())?;
    let hints = store.load_rejected_hints()?;
    assert_eq!(hints.len(), 1);
    assert_eq!(hints[0].agent, "math");
    assert_eq!(hints[0].hint, "规则A");
    Ok(())
}

#[test]
fn a_pruned_hint_is_cleared_from_the_list() -> anyhow::Result<()> {
    // 淘汰后必须清账：不清理的话，下一轮又会把同一条
    // 当待淘汰项反复尝试删除——它已经不在 instructions 里了，
    // 每次都是「删不掉」的空转。
    let dir = tempfile::tempdir()?;
    let store = EvolutionStore::open(dir.path().join("evolve.db").to_str().unwrap())?;
    store.record_rejected_hint("math", "规则A")?;
    store.record_rejected_hint("math", "规则B")?;
    assert_eq!(store.load_rejected_hints()?.len(), 2);

    store.clear_rejected_hint("math", "规则A")?;
    let hints = store.load_rejected_hints()?;
    assert_eq!(hints.len(), 1);
    assert_eq!(hints[0].hint, "规则B");
    Ok(())
}
