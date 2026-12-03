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
    EditableTarget, ImprovementStore, PromptStore, TargetContents, resolve_prompts,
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
