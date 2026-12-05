//! 遗忘机制（Contextual Drag 防线）的集成测试。
//!
//! # 为什么需要这个文件
//!
//! 单元测试（`src/evolution/forgetting.rs`）锁的是**淘汰策略本身**；
//! 这里锁的是**整条链路**：
//!
//! ```text
//! 候选加规则 → 门槛明确拒绝 → 落库待淘汰清单
//!            → 下一轮轮首淘汰 → 提示词变短 → 原始提示词一条不少
//! ```
//!
//! 链路上任何一环没接上，单元测试照样全绿——
//! 但进化会静悄悄地继续堆积规则，正是 Contextual Drag。

use zephyr::evolution::{
    forgetting::ForgettingPolicy,
    genome::{AgentGenome, Genome},
    store::EvolutionStore,
};

/// 造一个 agent 基因组。
fn gene(instructions: Vec<String>, evolved: Vec<String>) -> AgentGenome {
    AgentGenome {
        agent: "math".to_owned(),
        instructions,
        model: "qwen-plus".to_owned(),
        max_steps: 5,
        max_tokens: 2048,
        temperature: None,
        available_tools: Default::default(),
        enabled_tools: None,
        tool_chain: Vec::new(),
        evolved_hints: evolved,
    }
}

/// 造一个只含 math 一个 agent 的基因组。
fn genome(instructions: Vec<String>, evolved: Vec<String>) -> Genome {
    Genome {
        id: "g1".to_owned(),
        parent_id: None,
        generation: 1,
        created_at: "now".to_owned(),
        rationale: String::new(),
        evidence: Vec::new(),
        cost: Default::default(),
        agents: [("math".to_owned(), gene(instructions, evolved))]
            .into_iter()
            .collect(),
    }
}

#[test]
fn a_rejected_hint_is_pruned_on_the_next_round() -> anyhow::Result<()> {
    // 第一轮：候选加了一条规则，被门槛**明确拒绝**。
    let dir = tempfile::tempdir()?;
    let store = EvolutionStore::open(dir.path().join("evolution.db").to_str().unwrap())?;

    let baseline = genome(vec!["你是数学专家。".to_owned()], Vec::new());
    let with_hint = genome(
        vec![
            "你是数学专家。".to_owned(),
            "回答前先调用 calculator。".to_owned(),
        ],
        vec!["回答前先调用 calculator。".to_owned()],
    );

    // 拒绝 → 进待淘汰清单。
    store.record_rejected_hint("math", "回答前先调用 calculator。")?;
    let pending = store.load_rejected_hints()?;
    assert_eq!(pending.len(), 1);

    // 第二轮：轮首淘汰。
    let mut current = with_hint.clone();
    let pruned = ForgettingPolicy::default().prune(&mut current, &baseline, &pending);
    assert_eq!(pruned, vec!["回答前先调用 calculator。".to_owned()]);

    // 原始提示词一条不少，进化产物被清掉。
    assert_eq!(
        current.agents["math"].instructions,
        vec!["你是数学专家。".to_owned()],
        "原始提示词必须完整保留"
    );
    assert!(current.agents["math"].evolved_hints.is_empty());
    Ok(())
}

#[test]
fn the_pending_list_does_not_grow_without_bound() -> anyhow::Result<()> {
    // 淘汰后必须清账：不清理的话，同一条规则会被反复尝试淘汰，
    // 而它已经不在 instructions 里了——每次都是「删不掉」的空转。
    let dir = tempfile::tempdir()?;
    let store = EvolutionStore::open(dir.path().join("evolution.db").to_str().unwrap())?;

    let baseline = genome(vec!["基础。".to_owned()], Vec::new());
    let mut current = genome(
        vec!["基础。".to_owned(), "规则A".to_owned()],
        vec!["规则A".to_owned()],
    );

    store.record_rejected_hint("math", "规则A")?;
    let pending = store.load_rejected_hints()?;
    let pruned = ForgettingPolicy::default().prune(&mut current, &baseline, &pending);
    assert_eq!(pruned.len(), 1);

    for entry in &pending {
        store.clear_rejected_hint(&entry.agent, &entry.hint)?;
    }
    assert!(
        store.load_rejected_hints()?.is_empty(),
        "淘汰后清单必须清空"
    );

    // 再来一轮：已经没有待淘汰项，不该再动提示词。
    let mut current2 = current.clone();
    let pruned2 =
        ForgettingPolicy::default().prune(&mut current2, &baseline, &store.load_rejected_hints()?);
    assert!(pruned2.is_empty());
    assert_eq!(
        current2.agents["math"].instructions,
        vec!["基础。".to_owned()]
    );
    Ok(())
}

#[test]
fn the_prompt_shrinks_over_generations_instead_of_growing_forever() -> anyhow::Result<()> {
    // 这条锁的是 Contextual Drag 的**核心不变量**：
    // 连续多轮「加了又被证伪」的进化，提示词长度必须**有界**，
    // 而不是每轮 +1 无限增长。
    let dir = tempfile::tempdir()?;
    let store = EvolutionStore::open(dir.path().join("evolution.db").to_str().unwrap())?;

    let baseline = genome(vec!["基础。".to_owned()], Vec::new());
    let mut current = baseline.clone();

    for round in 0..8 {
        // 每轮加一条新规则。
        let hint = format!("第 {round} 轮的规则。");
        current
            .agents
            .get_mut("math")
            .unwrap()
            .instructions
            .push(hint.clone());
        current
            .agents
            .get_mut("math")
            .unwrap()
            .evolved_hints
            .push(hint.clone());

        // 被明确拒绝 → 进清单。
        store.record_rejected_hint("math", &hint)?;

        // 下一轮轮首淘汰。
        let pending = store.load_rejected_hints()?;
        let mut next = current.clone();
        let pruned = ForgettingPolicy::default().prune(&mut next, &baseline, &pending);
        assert_eq!(pruned.len(), 1, "每轮淘汰一条");
        for entry in &pending {
            store.clear_rejected_hint(&entry.agent, &entry.hint)?;
        }
        current = next;

        // 关键不变量：原始提示词永远在，进化产物不累积。
        assert_eq!(
            current.agents["math"].instructions,
            vec!["基础。".to_owned()],
            "第 {round} 轮后提示词必须回到原始状态"
        );
    }
    Ok(())
}

#[test]
fn a_hint_that_was_never_rejected_is_kept() -> anyhow::Result<()> {
    // 没被证伪的规则**不删**——「不知道有没有用」不等于「已知有害」。
    let baseline = genome(vec!["基础。".to_owned()], Vec::new());
    let mut current = genome(
        vec!["基础。".to_owned(), "还在起作用的规则".to_owned()],
        vec!["还在起作用的规则".to_owned()],
    );

    let policy = ForgettingPolicy::default();
    let pruned = policy.prune(&mut current, &baseline, &[]);

    assert!(pruned.is_empty());
    assert_eq!(current.agents["math"].instructions.len(), 2);
    Ok(())
}

#[test]
fn only_explicit_rejections_enter_the_pending_list() {
    // 门槛的三档里只有 `Reject` 是「已知有害」；
    // `NeedsMoreEvidence` 是「还不知道」，不进清单。
    let reject = zephyr::evolution::gate::Decision::Reject {
        reason: "质量持平".to_owned(),
    };
    let needs_more = zephyr::evolution::gate::Decision::NeedsMoreEvidence {
        reason: "样本不足".to_owned(),
    };
    let accept = zephyr::evolution::gate::Decision::Accept {
        reason: "确实更好".to_owned(),
    };

    assert!(reject.is_reject());
    assert!(!needs_more.is_reject());
    assert!(!accept.is_reject());
}

#[test]
fn a_rejected_hint_of_one_agent_does_not_touch_another() -> anyhow::Result<()> {
    // 归因错了就删错东西。
    let dir = tempfile::tempdir()?;
    let store = EvolutionStore::open(dir.path().join("evolution.db").to_str().unwrap())?;
    store.record_rejected_hint("researcher", "共享规则")?;

    let baseline = genome(vec!["基础。".to_owned()], Vec::new());
    let mut current = genome(
        vec!["基础。".to_owned(), "共享规则".to_owned()],
        vec!["共享规则".to_owned()],
    );

    let policy = ForgettingPolicy::default();
    let pruned = policy.prune(&mut current, &baseline, &store.load_rejected_hints()?);

    assert!(pruned.is_empty(), "别的 agent 的证伪不归这里管");
    assert_eq!(current.agents["math"].instructions.len(), 2);
    Ok(())
}
