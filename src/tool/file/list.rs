use std::fs;

use schemars::JsonSchema;
use serde::Deserialize;

use crate::constant::LIST_FILES_TOOL_NAME;
use crate::{
    agent::context::ExecutionContext,
    tool::{Tool, file::policy::Workspace},
};

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListFilesArgs {
    #[serde(default = "default_path")]
    pub path: String,
}

fn default_path() -> String {
    ".".to_string()
}

pub struct ListFileTool;

#[async_trait::async_trait]
impl Tool for ListFileTool {
    fn name(&self) -> &str {
        LIST_FILES_TOOL_NAME
    }

    fn description(&self) -> &str {
        "List files and directories at a given path, directories listed first."
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::to_value(schemars::schema_for!(ListFilesArgs))
            .expect("schema is always serializable")
    }

    async fn execute(
        &self,
        args_json: &str,
        _context: &ExecutionContext,
    ) -> anyhow::Result<String> {
        let args: ListFilesArgs = serde_json::from_str(args_json)?;
        match list_files(&args.path) {
            Ok(listing) => Ok(listing),
            Err(err) => Ok(format!("Error: {err}")),
        }
    }
}

pub fn list_files(path: &str) -> anyhow::Result<String> {
    let workspace = Workspace::from_env()?;
    let resolved = workspace.resolve_existing(path)?;
    let path = resolved.as_path();
    if !path.is_dir() {
        anyhow::bail!("Path is not a directory: {}", path.display());
    }
    // 描述里承诺「directories listed first」：目录与文件各自排序后再拼接，
    // 不能把所有条目混在一起按路径字符串排（那样 `a.txt` 会排在 `sub/` 前）。
    let mut directories = Vec::new();
    let mut files = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let item_path = entry.path();

        if item_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name.starts_with("."))
        {
            continue;
        }

        if item_path.is_dir() {
            directories.push(format!("{}/", item_path.display()));
        } else {
            files.push(item_path.display().to_string());
        }
    }

    directories.sort();
    files.sort();
    directories.extend(files);
    let mut result = format!("Directory: {}\n", path.display());
    for item in directories {
        result.push_str(&format!("\t{}\n", item));
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::list_files;
    use crate::tool::file::test_support::ScopedRoot;

    /// 目录列表：文件与子目录都要出现，目录带尾斜杠。
    #[test]
    fn lists_files_and_directories() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        std::fs::write(dir.path().join("a.txt"), "x").unwrap();
        std::fs::write(dir.path().join("b.md"), "x").unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();

        let out = list_files(".").unwrap();
        assert!(out.contains("a.txt"), "实际输出: {out}");
        assert!(out.contains("b.md"), "实际输出: {out}");
        assert!(out.contains("sub/"), "实际输出: {out}");
        assert!(out.starts_with("Directory:"), "实际输出: {out}");
    }

    /// 工具描述承诺目录优先：只断言「三者都出现」会掩盖排序错误。
    #[test]
    fn directories_are_listed_before_files() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        std::fs::write(dir.path().join("a.txt"), "x").unwrap();
        std::fs::write(dir.path().join("b.md"), "x").unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();

        let out = list_files(".").unwrap();
        let lines: Vec<&str> = out.lines().skip(1).collect();

        assert_eq!(lines.len(), 3, "实际输出: {out}");
        assert!(lines[0].contains("sub/"), "目录必须排在最前: {out}");
        assert!(lines[1].contains("a.txt"), "同组内按名字排序: {out}");
        assert!(lines[2].contains("b.md"), "同组内按名字排序: {out}");
    }

    /// 隐藏文件（以 `.` 开头）必须被过滤掉。
    ///
    /// 隐藏文件通常是配置与状态（`.env`、`.git`、`.zephyr`）；
    /// 把它们列给模型等于主动提供越界读取的目标清单。
    #[test]
    fn filters_out_hidden_entries() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        std::fs::write(dir.path().join("visible.txt"), "x").unwrap();
        std::fs::write(dir.path().join(".env"), "SECRET=1").unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();

        let out = list_files(".").unwrap();
        assert!(out.contains("visible.txt"), "实际输出: {out}");
        assert!(!out.contains(".env"), "隐藏文件不应出现在列表里: {out}");
        assert!(!out.contains(".git"), "隐藏目录不应出现在列表里: {out}");
    }

    /// 传文件而非目录时必须报错。
    ///
    /// 这条错误会回给模型，让它改用 `read_file`；
    /// 静默返回空列表会让模型以为目录是空的。
    #[test]
    fn errors_when_the_path_is_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        std::fs::write(dir.path().join("a.txt"), "x").unwrap();

        let error = list_files("a.txt").unwrap_err();
        assert!(
            error.to_string().contains("not a directory"),
            "实际错误: {error}"
        );
    }

    /// 越界路径必须在读目录之前被拦下。
    #[test]
    fn refuses_to_list_outside_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());

        let error = list_files("../").unwrap_err();
        assert!(
            error.to_string().contains("escapes the workspace"),
            "实际错误: {error}"
        );
    }

    /// 不存在的目录应报错而不是返回空列表。
    #[test]
    fn errors_when_the_directory_does_not_exist() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());

        let error = list_files("missing").unwrap_err();
        assert!(
            error.to_string().contains("not accessible"),
            "实际错误: {error}"
        );
    }
}
