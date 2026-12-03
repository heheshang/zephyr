//! 改进层的应用层接入：把可版本化的提示词接进 agent 组装流程。
//!
//! # 为什么放在 `src/app/` 而不是 `src/improve/`
//!
//! `src/agent/` 是**库层**——不打印、不做应用组装。
//! 改进循环需要知道"当前该用哪份提示词"，这是**应用层**的决策，
//! 因此接线放在这里，而 `src/improve/` 只提供纯能力
//! （可编辑目标、状态仓库、提示词读写）。
//!
//! # 组装顺序
//!
//! ```text
//!   1. 提示词默认值        ── src/app/prompts.rs 的内置常量
//!   2. 磁盘提示词          ── .zephyr/prompts/<agent>.md
//!   3. 生效版本            ── ImprovementStore 里被接受的改动
//!   4. agent 树            ── 用最终提示词构造
//! ```
//!
//! 第 3 步压过第 2 步：被评估接受的改进是**有证据支撑**的状态继承，
//! 不能被一次未经评估的手工编辑覆盖——否则改进循环随时会断。

use std::collections::BTreeMap;

use crate::improve::{
    EditableTarget, ImprovementStore, MetaStore, MetaTarget, PromptStore, TargetContents,
    resolve_prompts,
};

/// 提示词解析结果。
pub struct ResolvedPrompts {
    /// 最终生效的提示词（agent 名 → 内容）。
    pub contents: TargetContents,
    /// 哪些 agent 用了非内置默认值。
    pub customized: Vec<String>,
}

impl ResolvedPrompts {
    /// 取某个 agent 的提示词；没有就返回 `None`。
    pub fn get(&self, agent_name: &str) -> Option<&str> {
        self.contents.get(agent_name).map(String::as_str)
    }
}

/// 解析最终生效的提示词。
///
/// # 参数
///
/// - `defaults`：内置默认提示词（通常来自 `src/app/prompts.rs::defaults()`）。
/// - `store`：改进状态仓库。为 `None` 时只用默认值 + 磁盘内容。
/// - `prompt_store`：磁盘提示词目录。
///
/// # 失败策略
///
/// 磁盘读失败**不静默**——那说明文件存在但有问题（比如权限），
/// 应当让调用方知道。数据库读失败同理。
pub fn resolve(
    defaults: &BTreeMap<String, String>,
    store: Option<&ImprovementStore>,
    prompt_store: &PromptStore,
) -> anyhow::Result<ResolvedPrompts> {
    let disk = prompt_store.load_all()?;

    let mut active = TargetContents::new();
    if let Some(store) = store {
        for key in defaults.keys() {
            let target = EditableTarget::prompt(key);
            if let Some(content) = store.active_content(&target)? {
                active.insert(key.clone(), content);
            }
        }
    }

    let (contents, customized) = resolve_prompts(defaults, &disk, &active);
    Ok(ResolvedPrompts {
        contents,
        customized,
    })
}

/// 元改进的生效配置。
///
/// # 字段
///
/// - `proposal_template`：提案提示词模板（\(P_k\)）。
///   没有生效版本时是内置默认模板。
/// - `budget_rounds`：每轮改进的试验次数（\(B_k\)）。
///   没有生效版本时是内置默认预算。
///
/// # 为什么元改进**不**参与提示词解析
///
/// 元改进改的是"改进机制怎么工作"，不是"agent 的系统提示词"。
/// 两者是完全不同的作用域，混在一起会让 `/status` 的展示失真。
#[derive(Debug, Clone)]
pub struct ResolvedMeta {
    /// 提案提示词模板。
    pub proposal_template: String,
    /// 预算轮数。
    pub budget_rounds: usize,
}

impl ResolvedMeta {
    /// 只用内置默认值。
    pub fn defaults() -> Self {
        Self {
            proposal_template: crate::improve::DEFAULT_PROPOSAL_PROMPT.to_owned(),
            budget_rounds: crate::improve::DEFAULT_BUDGET_ROUNDS,
        }
    }
}

/// 解析元改进的生效配置。
///
/// # 失败策略
///
/// 元状态仓库不可用时回退到**内置默认值**——不是报错。
/// 元改进是可选能力，它的缺失不该影响 agent 的正常运行。
///
/// # 预算的容错
///
/// 生效版本里的预算值如果非法（超出上下界），**回退到默认值**
/// 而不是 clamp。理由见 [`crate::improve::meta::parse_budget`]——
/// 非法预算比默认预算更危险。
pub fn resolve_meta(store: Option<&MetaStore>) -> ResolvedMeta {
    let mut resolved = ResolvedMeta::defaults();

    let Some(store) = store else {
        return resolved;
    };

    // 提案模板。
    let template_target = MetaTarget::proposal_prompt("default");
    if let Ok(Some(content)) = store.active_content(&template_target)
        && !content.trim().is_empty()
    {
        resolved.proposal_template = content;
    }

    // 预算。
    let budget_target = MetaTarget::budget("default");
    if let Ok(Some(content)) = store.active_content(&budget_target)
        && let Some(rounds) = crate::improve::meta::parse_budget(&content)
    {
        resolved.budget_rounds = rounds;
    }

    resolved
}

/// 打开元改进状态仓库。
///
/// 与 [`open_store`] 一样：失败只 warning，不阻止启动。
pub fn open_meta_store(db_path: &str) -> Option<MetaStore> {
    if let Some(parent) = std::path::Path::new(db_path).parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        tracing::warn!("failed to create improve directory: {error:#}");
        return None;
    }

    match MetaStore::open(db_path) {
        Ok(store) => Some(store),
        Err(error) => {
            tracing::warn!("meta improvement store unavailable: {error:#}");
            None
        }
    }
}

/// 打开改进状态仓库。
///
/// 目录不存在时会被创建。数据库打不开**不阻止应用启动**——
/// 改进层是可选能力，失败只 warning（与记忆库、知识库的处理一致）。
pub fn open_store(db_path: &str) -> Option<ImprovementStore> {
    if let Some(parent) = std::path::Path::new(db_path).parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        tracing::warn!("failed to create improve directory: {error:#}");
        return None;
    }

    match ImprovementStore::open(db_path) {
        Ok(store) => Some(store),
        Err(error) => {
            tracing::warn!("improvement store unavailable: {error:#}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::improve::{Candidate, EditableTarget, ImprovementStore};

    #[test]
    fn meta_defaults_are_used_when_there_is_no_store() {
        let resolved = resolve_meta(None);
        assert_eq!(
            resolved.proposal_template,
            crate::improve::DEFAULT_PROPOSAL_PROMPT
        );
        assert_eq!(
            resolved.budget_rounds,
            crate::improve::DEFAULT_BUDGET_ROUNDS
        );
    }

    #[test]
    fn an_accepted_meta_proposal_changes_the_proposal_template() -> anyhow::Result<()> {
        let store = MetaStore::open(":memory:")?;
        let target = MetaTarget::proposal_prompt("default");
        store.add_proposal(
            "meta-p1",
            &target,
            "新的提案模板 {evidence_text} {current_instructions}",
            "因为提案质量不够高",
            &["case-1".to_owned()],
            None,
        )?;
        store.promote("meta-p1", true)?;

        let resolved = resolve_meta(Some(&store));
        assert_eq!(
            resolved.proposal_template,
            "新的提案模板 {evidence_text} {current_instructions}"
        );
        Ok(())
    }

    #[test]
    fn an_accepted_meta_proposal_changes_the_budget() -> anyhow::Result<()> {
        let store = MetaStore::open(":memory:")?;
        let target = MetaTarget::budget("default");
        store.add_proposal(
            "meta-p1",
            &target,
            "7",
            "因为 case-1 需要更多轮次",
            &["case-1".to_owned()],
            None,
        )?;
        store.promote("meta-p1", true)?;

        let resolved = resolve_meta(Some(&store));
        assert_eq!(resolved.budget_rounds, 7);
        Ok(())
    }

    #[test]
    fn an_illegal_budget_falls_back_to_the_default() -> anyhow::Result<()> {
        // 非法预算比默认预算更危险——回退默认值，不 clamp。
        let store = MetaStore::open(":memory:")?;
        let target = MetaTarget::budget("default");
        store.add_proposal(
            "meta-p1",
            &target,
            "0",
            "因为 case-1 需要更多轮次",
            &["case-1".to_owned()],
            None,
        )?;
        store.promote("meta-p1", true)?;

        let resolved = resolve_meta(Some(&store));
        assert_eq!(
            resolved.budget_rounds,
            crate::improve::DEFAULT_BUDGET_ROUNDS
        );
        Ok(())
    }

    #[test]
    fn an_empty_template_falls_back_to_the_default() -> anyhow::Result<()> {
        // 空模板会让提案彻底失去上下文——回退默认值。
        let store = MetaStore::open(":memory:")?;
        let target = MetaTarget::proposal_prompt("default");
        store.add_proposal(
            "meta-p1",
            &target,
            "   ",
            "因为提案质量不够高",
            &["case-1".to_owned()],
            None,
        )?;
        store.promote("meta-p1", true)?;

        let resolved = resolve_meta(Some(&store));
        assert_eq!(
            resolved.proposal_template,
            crate::improve::DEFAULT_PROPOSAL_PROMPT
        );
        Ok(())
    }

    #[test]
    fn without_a_store_the_defaults_are_used() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let defaults = BTreeMap::from([("assistant".to_owned(), "default".to_owned())]);
        let prompt_store = PromptStore::new(dir.path());

        let resolved = resolve(&defaults, None, &prompt_store)?;
        assert_eq!(resolved.get("assistant"), Some("default"));
        assert!(resolved.customized.is_empty());
        Ok(())
    }

    #[test]
    fn disk_prompts_override_defaults() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let defaults = BTreeMap::from([("assistant".to_owned(), "default".to_owned())]);
        let prompt_store = PromptStore::new(dir.path());
        prompt_store.store("assistant", "from disk")?;

        let resolved = resolve(&defaults, None, &prompt_store)?;
        assert_eq!(resolved.get("assistant"), Some("from disk"));
        assert_eq!(resolved.customized, vec!["assistant".to_owned()]);
        Ok(())
    }

    #[test]
    fn an_accepted_change_overrides_the_disk_prompt() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let defaults = BTreeMap::from([("assistant".to_owned(), "default".to_owned())]);
        let prompt_store = PromptStore::new(dir.path());
        prompt_store.store("assistant", "from disk")?;

        let store = ImprovementStore::open(":memory:")?;
        let target = EditableTarget::prompt("assistant");
        store.add_proposal(
            "p1",
            &target,
            &Candidate {
                content: "from accepted change".to_owned(),
                rationale: "because case-1 failed".to_owned(),
                evidence_refs: vec!["case-1".to_owned()],
                parent_version: None,
            },
        )?;
        store.promote("p1")?;

        let resolved = resolve(&defaults, Some(&store), &prompt_store)?;
        assert_eq!(resolved.get("assistant"), Some("from accepted change"));
        Ok(())
    }
}
