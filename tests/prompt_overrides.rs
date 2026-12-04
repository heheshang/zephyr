//! 「在指定提示词版本下跑一次」的集成测试。
//!
//! # 保护什么
//!
//! 建议 5 的核心是**变量隔离**：候选树与基线树**只有 instructions 不同**。
//! 若别处也不同，"差异来自 prompt"这个归因就不成立——
//! 那改进循环的判定就没有意义。
//!
//! 这组测试保护三件事：
//!
//! 1. **整树一起派生**——只派生一个节点会得到断链的树，
//!    转移能力静默失效；
//! 2. **变量隔离**——工具箱、观察器、callbacks 都是**同一份**；
//! 3. **基线不被修改**——候选与基线必须能并存。

use std::collections::HashMap;
use std::sync::Arc;

use zephyr::{
    agent::{model::Agent, tree::derive_tree},
    tool::{Tool, ToolBox},
};

// ---------------------------------------------------------------------------
// 整树派生：不能断链
// ---------------------------------------------------------------------------

/// 一个什么都不做的工具——用来验证工具箱是共享的。
struct NoopTool;

#[async_trait::async_trait]
impl Tool for NoopTool {
    fn name(&self) -> &str {
        "noop"
    }

    fn description(&self) -> &str {
        "什么都不做"
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({"type": "object", "properties": {}})
    }

    async fn execute(
        &self,
        _args_json: &str,
        _context: &zephyr::agent::context::ExecutionContext,
    ) -> anyhow::Result<String> {
        Ok("ok".to_owned())
    }
}

/// 建一棵两层的树：root → math。
fn build_tree() -> anyhow::Result<(Arc<Agent>, Arc<Agent>)> {
    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(NoopTool));
    let toolbox = Arc::new(toolbox);

    let math = Arc::new(
        Agent::new(
            "test-model".to_owned(),
            vec!["math original".to_owned()],
            toolbox.clone(),
        )
        .with_name("math".to_owned()),
    );

    let root = Arc::new(
        Agent::new(
            "test-model".to_owned(),
            vec!["root original".to_owned()],
            toolbox.clone(),
        )
        .with_name("root".to_owned()),
    );
    root.set_sub_agents(vec![math.clone()])?;

    Ok((root, math))
}

#[tokio::test]
async fn deriving_the_tree_keeps_the_parent_child_link_intact() -> anyhow::Result<()> {
    // 只派生一个节点会得到一棵**断链的树**——
    // 转移能力静默失效（子 agent 还在，但 coordinator 不认识它）。
    let (root, _math) = build_tree()?;

    let overrides = HashMap::from([("math".to_owned(), vec!["math candidate".to_owned()])]);
    let derived = derive_tree(&root, &overrides)?;

    // 整棵树都在。
    assert_eq!(derived.sub_agents().len(), 1);
    assert_eq!(derived.sub_agents()[0].name(), "math");

    // 子节点的提示词被替换了。
    assert_eq!(derived.sub_agents()[0].instructions(), ["math candidate"]);

    // 根节点**没**被替换（overrides 里没有它）。
    assert_eq!(derived.instructions(), ["root original"]);

    // 父子关系没断——根节点的子 agent 就是那个派生出来的副本。
    //
    // 这一点是"整树派生"的核心保证：只派生子节点会让
    // coordinator 仍指向**旧**的 math，转移调用会跑到旧提示词上。
    let sub = &derived.sub_agents()[0];
    let parent_name = sub.parent().map(|p| p.name().to_owned());
    assert_eq!(parent_name.as_deref(), Some("root"));
    assert_eq!(sub.instructions(), ["math candidate"]);
    Ok(())
}

#[tokio::test]
async fn the_derived_tree_shares_the_toolbox_with_the_baseline() -> anyhow::Result<()> {
    // 变量隔离的关键：**工具箱是同一份**。
    //
    // 若候选与基线用不同的工具箱，差异就混进了"工具变化"，
    // 无法归因到 prompt。
    let (root, _math) = build_tree()?;

    let overrides = HashMap::from([("math".to_owned(), vec!["math candidate".to_owned()])]);
    let derived = derive_tree(&root, &overrides)?;

    assert!(
        Arc::ptr_eq(&derived.toolbox(), &root.toolbox()),
        "工具箱必须是共享的同一份"
    );
    Ok(())
}

#[tokio::test]
async fn the_baseline_tree_is_not_modified_by_derivation() -> anyhow::Result<()> {
    // 派生是**不可变**操作——基线必须原封不动。
    //
    // 理由：改进循环要**同时**跑基线与候选，两个版本必须能并存。
    let (root, math) = build_tree()?;

    let overrides = HashMap::from([("math".to_owned(), vec!["math candidate".to_owned()])]);
    let _derived = derive_tree(&root, &overrides)?;

    assert_eq!(root.instructions(), ["root original"]);
    assert_eq!(math.instructions(), ["math original"]);
    Ok(())
}

#[tokio::test]
async fn deriving_with_no_overrides_yields_an_equivalent_tree() -> anyhow::Result<()> {
    // 基线对照要走同一条派生路径（overrides 为空），
    // 保证基线与候选**除了 instructions 以外完全一致**。
    let (root, _math) = build_tree()?;

    let derived = derive_tree(&root, &HashMap::new())?;

    assert_eq!(derived.instructions(), root.instructions());
    assert_eq!(derived.sub_agents().len(), root.sub_agents().len());
    assert_eq!(
        derived.sub_agents()[0].instructions(),
        root.sub_agents()[0].instructions()
    );
    assert!(Arc::ptr_eq(&derived.toolbox(), &root.toolbox()));
    Ok(())
}

#[tokio::test]
async fn several_agents_can_be_overridden_at_once() -> anyhow::Result<()> {
    // 这是 `run_with_instructions` 与 `ReplayRunner` 的关键差别：
    // 后者只能换一个 agent，通用入口要能**同时**换多个。
    let (root, _math) = build_tree()?;

    let overrides = HashMap::from([
        ("root".to_owned(), vec!["root candidate".to_owned()]),
        ("math".to_owned(), vec!["math candidate".to_owned()]),
    ]);
    let derived = derive_tree(&root, &overrides)?;

    assert_eq!(derived.instructions(), ["root candidate"]);
    assert_eq!(derived.sub_agents()[0].instructions(), ["math candidate"]);
    Ok(())
}

// ---------------------------------------------------------------------------
// 工具注册：共享工具箱意味着两边看到同样的工具
// ---------------------------------------------------------------------------

#[tokio::test]
async fn both_versions_see_the_same_tools() -> anyhow::Result<()> {
    let (root, _math) = build_tree()?;

    let overrides = HashMap::from([("math".to_owned(), vec!["candidate".to_owned()])]);
    let derived = derive_tree(&root, &overrides)?;

    assert_eq!(derived.toolbox().names(), root.toolbox().names());
    assert!(derived.toolbox().contains("noop"));
    Ok(())
}
