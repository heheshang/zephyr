//! 策略规则记忆的集成测试。
//!
//! # 保护什么
//!
//! 建议 8 的核心是「记忆从任务事实升级为策略规则」（对齐 Expel）。
//! 这组测试保护三件事：
//!
//! 1. **规则与事实是两种东西**——存储、注入形态、冲突处理都不同；
//! 2. **规则冲突必须判优**——不能直接追加（矛盾比冗余更糟）；
//! 3. **规则会过时**——TTL 与条数上限必须真的生效。
//!
//! 特别注意第 2 条：事实冲突可以跳过（冗余无害），
//! 规则冲突**必须**处理——因为规则注入 instructions，
//! 矛盾会**直接改变行为**。

use zephyr::memory::{
    strategy::{ConflictCheckResult, StrategyDecision, StrategyRule},
    strategy_store::{MAX_STRATEGY_RULES, StrategyRuleStore},
};

// ---------------------------------------------------------------------------
// 规则与事实的语义差别
// ---------------------------------------------------------------------------

#[test]
fn a_rule_is_rendered_as_an_instruction_not_as_a_fact() -> anyhow::Result<()> {
    // 规则注入 instructions，要像**指令**。
    //
    // 如果它长得像"别人的做法"（参考片段的样子），
    // 模型会当成别人的经验而不是自己要遵守的规则——
    // 那 Expel 想要的"蒸馏成通用指引"就落空了。
    let rule = StrategyRule::new("math", "多位数乘法先用竖式验算一遍", "多步算术");
    let line = rule.to_instruction_line();

    assert!(line.contains("多步算术"), "scope 要在里面");
    assert!(line.contains("先"), "规则要读起来像指令");
    Ok(())
}

#[test]
fn a_rule_embeds_its_scope_so_it_can_be_recalled_by_situation() -> anyhow::Result<()> {
    // 只匹配 rule 正文会召回一堆不相关的规则——
    // 查规则时要能按场景召回。
    let rule = StrategyRule::new("math", "先验算", "多步算术");
    let text = rule.to_embedding_text();

    assert!(text.contains("多步算术"));
    assert!(text.contains("先验算"));
    Ok(())
}

#[test]
fn the_four_update_decisions_are_distinguishable() -> anyhow::Result<()> {
    // Add / Skip / Update / Delete 四态各有各的语义，
    // 不能混用——事实只有 Add/Skip，规则多两个。
    assert_ne!(StrategyDecision::Add, StrategyDecision::Skip);
    assert_ne!(StrategyDecision::Update, StrategyDecision::Skip);
    assert_ne!(StrategyDecision::Delete, StrategyDecision::Skip);

    // Update 与 Delete 都会**改动**已存在的规则。
    let update = ConflictCheckResult {
        decision: StrategyDecision::Update,
        target_id: Some("old".to_owned()),
        reason: String::new(),
    };
    assert!(update.mutates_existing());
    assert!(!update.is_skip());

    let delete = ConflictCheckResult {
        decision: StrategyDecision::Delete,
        target_id: Some("old".to_owned()),
        reason: String::new(),
    };
    assert!(delete.mutates_existing());

    // Add 不改动任何旧规则。
    let add = ConflictCheckResult {
        decision: StrategyDecision::Add,
        target_id: None,
        reason: String::new(),
    };
    assert!(!add.mutates_existing());
    Ok(())
}

// ---------------------------------------------------------------------------
// 存储：生效规则、被取代规则、TTL、上限
// ---------------------------------------------------------------------------

fn store_with(dir: &std::path::Path) -> anyhow::Result<StrategyRuleStore> {
    StrategyRuleStore::open(dir.join("strategy.db"))
}

#[test]
fn rules_are_stored_and_read_back_by_agent() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = store_with(dir.path())?;

    store.add(
        "r1",
        &StrategyRule::new("math", "多位数乘法先验算", "多步算术"),
        &[1.0, 0.0, 0.0],
    )?;

    let rules = store.active_rules("math")?;
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].rule, "多位数乘法先验算");
    assert_eq!(rules[0].id.as_deref(), Some("r1"));
    Ok(())
}

#[test]
fn rules_are_bucketed_by_agent() -> anyhow::Result<()> {
    // 提示词按 agent 分——数学 agent 的经验不该进 coder 的提示词。
    let dir = tempfile::tempdir()?;
    let store = store_with(dir.path())?;

    store.add(
        "r1",
        &StrategyRule::new("math", "先验算", "多步算术"),
        &[1.0, 0.0, 0.0],
    )?;
    store.add(
        "r2",
        &StrategyRule::new("coder", "先读接口定义", "接口开发"),
        &[0.0, 1.0, 0.0],
    )?;

    assert_eq!(store.active_rules("math")?.len(), 1);
    assert_eq!(store.active_rules("coder")?.len(), 1);
    assert_eq!(store.active_rules("researcher")?.len(), 0);
    Ok(())
}

#[test]
fn a_superseded_rule_is_no_longer_active() -> anyhow::Result<()> {
    // 关键：被取代的规则**不该**再注入。
    //
    // 注入两条矛盾版本的规则，比只注入旧的更糟。
    let dir = tempfile::tempdir()?;
    let store = store_with(dir.path())?;

    store.add(
        "old",
        &StrategyRule::new("math", "用 v1 API", "接口调用"),
        &[1.0, 0.0, 0.0],
    )?;
    store.add(
        "new",
        &StrategyRule::new("math", "用 v2 API", "接口调用").superseding("old"),
        &[1.0, 0.0, 0.0],
    )?;
    store.mark_superseded("old", "new")?;

    let active = store.active_rules("math")?;
    assert_eq!(active.len(), 1, "只有新规则生效");
    assert_eq!(active[0].id.as_deref(), Some("new"));

    // 历史仍然保留——能回答"这条规则是怎么演化的"。
    assert_eq!(store.count()?, 2);
    Ok(())
}

#[test]
fn a_removed_rule_is_gone_entirely() -> anyhow::Result<()> {
    // Delete 决策：那条规则**已过时**，留着只会污染 prompt。
    let dir = tempfile::tempdir()?;
    let store = store_with(dir.path())?;

    store.add(
        "old",
        &StrategyRule::new("math", "用 v1 API", "接口调用"),
        &[1.0, 0.0, 0.0],
    )?;
    store.remove("old")?;

    assert!(store.active_rules("math")?.is_empty());
    assert_eq!(store.count()?, 0);
    Ok(())
}

#[test]
fn the_rule_count_is_capped() -> anyhow::Result<()> {
    // 记忆库跨会话累积且不清空。规则只增不减的话，
    // prompt 里会塞进几千条规则——超出上下文预算，还互相稀释。
    let dir = tempfile::tempdir()?;
    let store = store_with(dir.path())?;

    for index in 0..(MAX_STRATEGY_RULES + 10) {
        store.add(
            &format!("r{index}"),
            &StrategyRule::new("math", format!("规则 {index}"), "多步算术"),
            &[1.0, 0.0, 0.0],
        )?;
        // 让 created_at 严格递增，保证淘汰顺序确定。
        std::thread::sleep(std::time::Duration::from_millis(2));
    }

    assert!(
        store.count()? <= MAX_STRATEGY_RULES,
        "规则数必须被上限约束，实际 {}",
        store.count()?
    );
    Ok(())
}

#[test]
fn the_oldest_rule_is_evicted_first() -> anyhow::Result<()> {
    // 淘汰**最旧**的——它最可能过时。
    let dir = tempfile::tempdir()?;
    let store = store_with(dir.path())?;

    store.add(
        "oldest",
        &StrategyRule::new("math", "最早的规则", "多步算术"),
        &[1.0, 0.0, 0.0],
    )?;
    std::thread::sleep(std::time::Duration::from_millis(5));

    for index in 0..MAX_STRATEGY_RULES {
        store.add(
            &format!("r{index}"),
            &StrategyRule::new("math", format!("规则 {index}"), "多步算术"),
            &[1.0, 0.0, 0.0],
        )?;
        std::thread::sleep(std::time::Duration::from_millis(2));
    }

    assert!(store.get("oldest")?.is_none(), "最旧的规则必须先被淘汰");
    Ok(())
}

// ---------------------------------------------------------------------------
// 相似度检索：只有够相似的才该给 LLM 判优
// ---------------------------------------------------------------------------

#[test]
fn similar_rules_are_ordered_by_similarity() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = store_with(dir.path())?;

    store.add(
        "near",
        &StrategyRule::new("math", "很接近的规则", "多步算术"),
        &[1.0, 0.0, 0.0],
    )?;
    store.add(
        "far",
        &StrategyRule::new("math", "很不相关的规则", "别的领域"),
        &[0.0, 1.0, 0.0],
    )?;

    let similar = store.similar_rules("math", &[1.0, 0.0, 0.0], 5)?;
    assert_eq!(similar.len(), 2);
    assert!(similar[0].1.id.as_deref() == Some("near"), "最相似的排前面");
    assert!(similar[0].0 > similar[1].0);
    Ok(())
}

#[test]
fn a_mismatched_embedding_dimension_yields_zero_similarity() -> anyhow::Result<()> {
    // 维度不匹配说明存的是旧 embedding。
    // 返回 0（"不相似"）比返回垃圾数字安全。
    let dir = tempfile::tempdir()?;
    let store = store_with(dir.path())?;

    store.add(
        "r1",
        &StrategyRule::new("math", "规则", "多步算术"),
        &[1.0, 0.0, 0.0],
    )?;

    let similar = store.similar_rules("math", &[1.0, 0.0], 5)?;
    assert_eq!(similar.len(), 1);
    assert_eq!(similar[0].0, 0.0);
    Ok(())
}
