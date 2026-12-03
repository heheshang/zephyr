//! 提示词仓库 —— 可编辑目标 τ1（系统提示词）的读写实现。
//!
//! # 设计目标
//!
//! 让系统提示词从「代码里的常量」变成「**可版本化的磁盘资源**」，
//! 同时保证：
//!
//! - 磁盘没有对应文件时，**行为与今天完全一致**（回退到内置常量）；
//! - 生效版本由 [`crate::improve::store::ImprovementStore`] 决定，
//!   磁盘文件只是"候选内容"的存放处；
//!
//! # 目录布局
//!
//! ```text
//!   .zephyr/prompts/
//!     ├── assistant.md      # 根助手的系统提示词
//!     ├── researcher.md
//!     ├── math.md
//!     └── coder.md
//! ```
//!
//! 文件名就是 agent 名（`target.key`）。
//!
//! # 为什么磁盘与数据库要分家
//!
//! - **磁盘**：人可读、可手改、是"候选内容"的自然形态；
//! - **数据库**：版本、provenance、评估证据的权威记录。
//!
//! 两者各有分工：只看磁盘文件无法回答"这版是什么时候、基于哪版改的"；
//! 只看数据库无法方便地浏览和编辑内容。

use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::improve::target::TargetContents;

/// 提示词仓库的默认目录名。
pub const PROMPTS_DIR_NAME: &str = "prompts";

/// 提示词文件扩展名。
pub const PROMPT_FILE_EXTENSION: &str = "md";

/// 磁盘上的提示词目录。
#[derive(Debug, Clone)]
pub struct PromptStore {
    root: PathBuf,
}

impl PromptStore {
    /// 用一个根目录构造（通常是 `.zephyr`）。
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            root: root.join(PROMPTS_DIR_NAME),
        }
    }

    /// 提示词目录的完整路径。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 某个 agent 的提示词文件路径。
    pub fn path_for(&self, key: &str) -> PathBuf {
        self.root.join(format!("{key}.{PROMPT_FILE_EXTENSION}"))
    }

    /// 读取一个 agent 的磁盘提示词。
    ///
    /// 返回 `None` 表示"磁盘上没有这个文件"——调用方应当回退到内置常量。
    /// 文件存在但读不出来（权限、编码）**返回错误**，因为那是真问题，
    /// 不该被当成"没有"。
    pub fn load(&self, key: &str) -> anyhow::Result<Option<String>> {
        let path = self.path_for(key);
        match std::fs::read_to_string(&path) {
            Ok(content) => Ok(Some(content)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error)
                .with_context(|| format!("failed to read prompt file '{}'", path.display())),
        }
    }

    /// 写入一个 agent 的磁盘提示词。
    ///
    /// 目录不存在时会被创建。
    pub fn store(&self, key: &str, content: &str) -> anyhow::Result<()> {
        std::fs::create_dir_all(&self.root)?;
        std::fs::write(self.path_for(key), content)?;
        Ok(())
    }

    /// 读取磁盘上的**全部**提示词。
    ///
    /// 用于启动时一次性载入。缺失的目录返回空表——
    /// 「还没有任何磁盘提示词」是一种正常状态，不是错误。
    pub fn load_all(&self) -> anyhow::Result<TargetContents> {
        let mut contents = TargetContents::new();

        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return Ok(contents);
        };

        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some(PROMPT_FILE_EXTENSION) {
                continue;
            }
            let Some(key) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            contents.insert(key.to_owned(), content);
        }

        Ok(contents)
    }
}

/// 把「磁盘内容」与「内置默认」合并成最终生效的提示词。
///
/// # 优先级
///
/// 1. 生效版本的内容（来自 `ImprovementStore`，即被**接受**的改进）；
/// 2. 磁盘文件的内容（人工编辑或候选内容）；
/// 3. 内置常量（最终兜底）。
///
/// # 为什么磁盘优先于内置常量
///
/// 磁盘上的文件是人直接编辑的，改了就应该立刻生效——
/// 否则"我改了文件但没生效"会成为最常见的困惑来源。
///
/// # 为什么生效版本优先于磁盘
///
/// 被接受的改进是**有证据支撑**的状态继承，它必须压过未经评估的
/// 手工编辑——否则"改进"随时会被一次手改覆盖，RSI 循环就断了。
///
/// # 报告哪些 agent 用了非默认值
///
/// 返回值是「哪些 key 没有走兜底」。这在启动横幅里有用：
/// 用户能看到"哪些 agent 正在用改过的提示词"。
pub fn resolve_prompts(
    defaults: &TargetContents,
    disk: &TargetContents,
    active: &TargetContents,
) -> (TargetContents, Vec<String>) {
    let mut resolved = defaults.clone();
    let mut customized = Vec::new();

    // 先叠磁盘，再叠生效版本——后者优先级更高。
    for (key, content) in disk {
        resolved.insert(key.clone(), content.clone());
        customized.push(key.clone());
    }
    for (key, content) in active {
        resolved.insert(key.clone(), content.clone());
        if !customized.contains(key) {
            customized.push(key.clone());
        }
    }

    customized.sort();
    (resolved, customized)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> TargetContents {
        TargetContents::from([
            ("assistant".to_owned(), "default assistant".to_owned()),
            ("math".to_owned(), "default math".to_owned()),
        ])
    }

    #[test]
    fn missing_directory_yields_no_prompts() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = PromptStore::new(dir.path().join("does-not-exist"));
        assert!(store.load_all()?.is_empty());
        assert!(store.load("assistant")?.is_none());
        Ok(())
    }

    #[test]
    fn storing_and_loading_round_trips() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = PromptStore::new(dir.path());
        store.store("assistant", "custom instructions")?;

        assert_eq!(
            store.load("assistant")?,
            Some("custom instructions".to_owned())
        );
        Ok(())
    }

    #[test]
    fn load_all_collects_every_markdown_file() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = PromptStore::new(dir.path());
        store.store("assistant", "a")?;
        store.store("math", "m")?;
        // 非 .md 文件应被忽略。
        std::fs::write(store.root().join("notes.txt"), "ignore me")?;

        let all = store.load_all()?;
        assert_eq!(all.len(), 2);
        assert_eq!(all.get("assistant").map(String::as_str), Some("a"));
        assert!(!all.contains_key("notes"));
        Ok(())
    }

    #[test]
    fn defaults_are_used_when_nothing_else_exists() {
        let (resolved, customized) =
            resolve_prompts(&defaults(), &TargetContents::new(), &TargetContents::new());
        assert_eq!(
            resolved.get("assistant").map(String::as_str),
            Some("default assistant")
        );
        assert!(customized.is_empty());
    }

    #[test]
    fn disk_content_overrides_defaults() {
        let disk = TargetContents::from([("assistant".to_owned(), "from disk".to_owned())]);
        let (resolved, customized) = resolve_prompts(&defaults(), &disk, &TargetContents::new());
        assert_eq!(
            resolved.get("assistant").map(String::as_str),
            Some("from disk")
        );
        assert_eq!(customized, vec!["assistant".to_owned()]);
    }

    #[test]
    fn active_version_overrides_disk_content() {
        // 被接受的改进必须压过未经评估的手工编辑。
        let disk = TargetContents::from([("assistant".to_owned(), "from disk".to_owned())]);
        let active =
            TargetContents::from([("assistant".to_owned(), "from accepted change".to_owned())]);
        let (resolved, customized) = resolve_prompts(&defaults(), &disk, &active);
        assert_eq!(
            resolved.get("assistant").map(String::as_str),
            Some("from accepted change")
        );
        assert_eq!(customized, vec!["assistant".to_owned()]);
    }

    #[test]
    fn a_target_missing_from_defaults_still_gets_a_resolved_value() {
        let disk = TargetContents::from([("newcomer".to_owned(), "hello".to_owned())]);
        let (resolved, customized) = resolve_prompts(&defaults(), &disk, &TargetContents::new());
        assert_eq!(resolved.get("newcomer").map(String::as_str), Some("hello"));
        assert_eq!(customized, vec!["newcomer".to_owned()]);
    }
}
