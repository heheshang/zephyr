//! 文件工具的工作区边界。
//!
//! # 为什么需要它
//!
//! `read_file` / `list_files` / `delete_file` 直接接收模型生成的路径。
//! 模型可能被网页、MCP 或文件内容里的指令诱导，去读 `.env`、`~/.ssh`
//! 等敏感文件。**确认框能提示路径，但不能替代边界**——尤其是
//! `read_file` 本来就不需要确认。
//!
//! 策略只有一条：**所有路径必须落在工作区根目录内**。
//!
//! - 根目录默认是当前目录，可用 `ZEPHYR_WORKSPACE_ROOT` 覆盖；
//! - 解析时先 `canonicalize`，因此 `..` 与 symlink 逃逸都会被拦下；
//! - 写入路径允许叶子不存在，但**父目录**必须已在根内。
//!
//! 这不是"沙箱"——宿主侧代码仍在同一进程里跑。它只是把"文件工具
//! 能碰哪里"从"整个文件系统"收窄到"工作区"，给 prompt injection
//! 一个明确的失败边界。

use std::path::{Component, Path, PathBuf};

use crate::constant::WORKSPACE_ROOT_ENV;

/// 一个已规范化的工作区根目录。
#[derive(Debug, Clone)]
pub struct Workspace {
    root: PathBuf,
}

impl Workspace {
    /// 从 `ZEPHYR_WORKSPACE_ROOT` 读取根目录；未设置时用当前目录。
    pub fn from_env() -> anyhow::Result<Self> {
        let root = std::env::var(WORKSPACE_ROOT_ENV).unwrap_or_else(|_| ".".to_owned());
        Self::new(root)
    }

    /// 以指定目录为根。根必须真实存在。
    pub fn new(root: impl Into<PathBuf>) -> anyhow::Result<Self> {
        let root = root.into();
        let root = root.canonicalize().map_err(|error| {
            anyhow::anyhow!(
                "workspace root '{}' is not accessible: {error}",
                root.display()
            )
        })?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 解析一个**必须已存在**的路径（读、列目录、删除、解压源文件）。
    pub fn resolve_existing(&self, raw: &str) -> anyhow::Result<PathBuf> {
        let candidate = self.candidate(raw);
        let resolved = candidate
            .canonicalize()
            .map_err(|error| anyhow::anyhow!("path '{}' is not accessible: {error}", raw))?;
        self.ensure_inside(&resolved)?;
        Ok(resolved)
    }

    /// 解析一个**允许尚不存在**的写入路径（例如解压目标目录）。
    ///
    /// 叶子不存在时，要求它的父目录存在且在根内；这样 `../` 与
    /// 指向根外的 symlink 仍然会被挡下。
    pub fn resolve_for_write(&self, raw: &str) -> anyhow::Result<PathBuf> {
        let candidate = self.candidate(raw);
        if candidate.exists() {
            let resolved = candidate.canonicalize()?;
            self.ensure_inside(&resolved)?;
            return Ok(resolved);
        }

        let parent = candidate
            .parent()
            .ok_or_else(|| anyhow::anyhow!("path '{}' has no parent directory", raw))?;
        let parent = parent
            .canonicalize()
            .map_err(|error| anyhow::anyhow!("parent of '{}' is not accessible: {error}", raw))?;
        self.ensure_inside(&parent)?;

        let name = candidate
            .file_name()
            .ok_or_else(|| anyhow::anyhow!("path '{}' has no file name", raw))?;
        Ok(parent.join(name))
    }

    /// 把压缩包里的条目安全地拼到解压目录下。
    ///
    /// 只接受普通路径片段：`../evil`、`/etc/passwd`、`a/../../b`
    /// 全部拒绝（zip-slip）。此外逐层检查**已存在**的路径：
    /// 组件名合法不代表最终路径安全，`out/link/evil.txt` 里的 `link`
    /// 若是预置 symlink，`create_dir_all` / `File::create` 会跟着它写到根外。
    pub fn safe_join(&self, base: &Path, entry: &str) -> anyhow::Result<PathBuf> {
        self.ensure_inside(base)?;

        let entry = Path::new(entry);
        if entry
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
        {
            anyhow::bail!("unsafe archive entry: {entry:?}");
        }

        let joined = base.join(entry);
        let mut current = base.to_path_buf();
        for component in entry.components() {
            current.push(component.as_os_str());
            match std::fs::symlink_metadata(&current) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    anyhow::bail!("unsafe archive entry: symlink at {}", current.display());
                }
                Ok(_) => {}
                // 再往下都还不存在，不可能藏着已建立的链接。
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                Err(error) => return Err(error.into()),
            }
        }

        // 目标本身已存在时再 canonicalize 一次，防止解析结果落到根外。
        if joined.exists() {
            self.ensure_inside(&joined.canonicalize()?)?;
        }
        Ok(joined)
    }

    fn candidate(&self, raw: &str) -> PathBuf {
        let path = Path::new(raw);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.root.join(path)
        }
    }

    fn ensure_inside(&self, path: &Path) -> anyhow::Result<()> {
        if path.starts_with(&self.root) {
            Ok(())
        } else {
            anyhow::bail!(
                "path '{}' escapes the workspace root '{}'",
                path.display(),
                self.root.display()
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `safe_join` 不能只看条目名：一个**已存在**的 symlink 目录
    /// 会让 `File::create("link/evil.txt")` 写到工作区外。
    #[cfg(unix)]
    #[test]
    fn safe_join_refuses_an_existing_symlink_parent() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(root.path()).unwrap();
        // base 必须取自规范化后的根：macOS 上 `/var` 与 `/private/var`
        // 指向同一目录，直接用 tempdir 的路径会被误判成越界。
        let base = workspace.root().join("out");
        std::fs::create_dir(&base).unwrap();
        symlink(outside.path(), base.join("link")).unwrap();

        let error = workspace
            .safe_join(&base, "link/evil.txt")
            .expect_err("预置 symlink 必须被拒绝");

        assert!(error.to_string().contains("symlink"), "实际错误: {error:#}");
    }

    fn workspace() -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().expect("temp dir");
        let workspace = Workspace::new(dir.path()).expect("workspace root");
        (dir, workspace)
    }

    #[test]
    fn resolves_a_file_inside_the_workspace() {
        let (dir, workspace) = workspace();
        std::fs::write(dir.path().join("a.txt"), "hello").unwrap();

        let resolved = workspace.resolve_existing("a.txt").unwrap();
        assert_eq!(resolved, dir.path().canonicalize().unwrap().join("a.txt"));
    }

    #[test]
    fn rejects_parent_dir_escape() {
        let (_dir, workspace) = workspace();
        let error = workspace.resolve_existing("../escape.txt").unwrap_err();
        assert!(error.to_string().contains("not accessible"));
    }

    #[test]
    fn rejects_absolute_path_outside_the_workspace() {
        let (_dir, workspace) = workspace();
        let outside = tempfile::tempdir().unwrap();
        let file = outside.path().join("secret");
        std::fs::write(&file, "x").unwrap();

        let error = workspace
            .resolve_existing(file.to_str().unwrap())
            .unwrap_err();
        assert!(error.to_string().contains("escapes the workspace"));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_a_symlink_that_points_outside() {
        use std::os::unix::fs::symlink;

        let (dir, workspace) = workspace();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), "x").unwrap();
        symlink(outside.path(), dir.path().join("link")).unwrap();

        let error = workspace.resolve_existing("link/secret").unwrap_err();
        assert!(error.to_string().contains("escapes the workspace"));
    }

    #[test]
    fn write_paths_may_not_exist_but_must_stay_inside() {
        let (dir, workspace) = workspace();
        std::fs::create_dir(dir.path().join("sub")).unwrap();

        let resolved = workspace.resolve_for_write("sub/new.txt").unwrap();
        assert!(resolved.starts_with(dir.path().canonicalize().unwrap()));

        let error = workspace.resolve_for_write("../escape.txt").unwrap_err();
        assert!(error.to_string().contains("escapes the workspace"));
    }

    #[test]
    fn archive_entries_cannot_escape() {
        let (_dir, workspace) = workspace();
        let base = workspace.root();

        assert!(workspace.safe_join(base, "ok/file.txt").is_ok());
        assert!(workspace.safe_join(base, "../evil.txt").is_err());
        assert!(workspace.safe_join(base, "/etc/passwd").is_err());
        assert!(workspace.safe_join(base, "a/../../b").is_err());
    }

    /// `resolve_for_write` 命中「路径已存在」分支。
    ///
    /// 存在的路径会先 `canonicalize`，因此根内绝对路径、指向根内的
    /// symlink 都应解析成真实路径；指向根外的 symlink 必须被拒。
    #[test]
    fn resolve_for_write_canonicalizes_an_existing_path() {
        let (dir, workspace) = workspace();
        std::fs::write(dir.path().join("existing.txt"), "x").unwrap();

        let resolved = workspace.resolve_for_write("existing.txt").unwrap();
        assert_eq!(
            resolved,
            dir.path().canonicalize().unwrap().join("existing.txt")
        );
    }

    /// 根内的**绝对路径**应被接受。
    ///
    /// `candidate` 对绝对路径直接返回，不拼接根目录；这是给
    /// `unzip` 计算「zip 同名目录」用的——它传进来的就是绝对路径。
    /// 若这条分支被误改成无条件 `root.join(path)`，绝对路径会被拼成
    /// `<root>/<root>/...` 而静默失效。
    #[test]
    fn accepts_an_absolute_path_inside_the_workspace() {
        let (dir, workspace) = workspace();
        let absolute = dir.path().canonicalize().unwrap().join("inside.txt");
        std::fs::write(&absolute, "x").unwrap();

        let resolved = workspace
            .resolve_for_write(absolute.to_str().unwrap())
            .unwrap();
        assert_eq!(resolved, absolute);
    }

    /// 根内绝对路径指向**尚不存在**的叶子也应被接受。
    ///
    /// 解压目标目录常常还不存在，这是 `resolve_for_write` 的主场景。
    #[test]
    fn accepts_an_absolute_path_for_a_not_yet_existing_leaf() {
        let (dir, workspace) = workspace();
        let absolute = dir.path().canonicalize().unwrap().join("new-dir");

        let resolved = workspace
            .resolve_for_write(absolute.to_str().unwrap())
            .unwrap();
        assert_eq!(resolved, absolute);
    }

    /// 根外的绝对路径，即使**已存在**，也必须被拒。
    #[test]
    fn rejects_an_absolute_path_outside_the_workspace_even_when_it_exists() {
        let (_dir, workspace) = workspace();
        let outside = tempfile::tempdir().unwrap();
        let file = outside.path().join("secret.txt");
        std::fs::write(&file, "x").unwrap();

        let error = workspace
            .resolve_for_write(file.to_str().unwrap())
            .unwrap_err();
        assert!(error.to_string().contains("escapes the workspace"));
    }

    /// `safe_join` 的 base 必须在根内。
    ///
    /// base 是解压目录，由调用方保证；一旦传入根外目录，
    /// zip-slip 防护就形同虚设——条目名再"安全"也会写到工作区之外。
    #[test]
    fn safe_join_rejects_a_base_outside_the_workspace() {
        let (_dir, workspace) = workspace();
        let outside = tempfile::tempdir().unwrap();
        let base = outside.path().canonicalize().unwrap();

        let error = workspace.safe_join(&base, "ok.txt").unwrap_err();
        assert!(error.to_string().contains("escapes the workspace"));
    }

    /// `safe_join` 的 base 在根内时，条目名里的 `..` 依然被拒。
    ///
    /// 这里覆盖的是 `a/../../b` 这种**中间**含 `..` 的形态——
    /// 只看首尾组件的实现会漏掉它。
    #[test]
    fn safe_join_rejects_traversal_in_the_middle_of_an_entry() {
        let (_dir, workspace) = workspace();
        let base = workspace.root();

        assert!(workspace.safe_join(base, "a/../../b").is_err());
        assert!(workspace.safe_join(base, "nested/dir/file.txt").is_ok());
    }
}
