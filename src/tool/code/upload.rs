use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::constant::UPLOAD_FILE_TOOL_NAME;
use crate::execution::ExecutionContext;
use crate::sandbox::{CodeExecutor, WorkspacePath};
use crate::tool::Tool;

/// Whitelist for host files the LLM may upload: only files under `allowed_root`
/// (after resolving symlinks) can be read.
#[derive(Debug, Clone)]
pub struct UploadPolicy {
    pub allowed_root: PathBuf,
}

impl UploadPolicy {
    /// Returns the canonical path if allowed, or a message for the LLM if not.
    pub fn check(&self, local: &Path) -> Result<PathBuf, String> {
        let root = self
            .allowed_root
            .canonicalize()
            .map_err(|e| e.to_string())?;
        let real = local
            .canonicalize()
            .map_err(|_| format!("Local file not found: {}", local.display()))?;
        if !real.starts_with(&root) {
            return Err(format!(
                "Path is outside the allowed upload root: {}",
                local.display()
            ));
        }
        if !real.is_file() {
            return Err(format!("Path is not a file: {}", local.display()));
        }
        Ok(real)
    }
}

#[derive(serde::Deserialize)]
struct Args {
    local_path: String,
    #[serde(default)]
    sandbox_path: Option<String>,
}

/// Copies an allowed host file into the sandbox workspace.
pub struct UploadFileTool {
    executor: Arc<dyn CodeExecutor>,
    policy: UploadPolicy,
}

impl UploadFileTool {
    pub fn new(executor: Arc<dyn CodeExecutor>, policy: UploadPolicy) -> Self {
        Self { executor, policy }
    }
}

#[async_trait]
impl Tool for UploadFileTool {
    fn name(&self) -> &str {
        UPLOAD_FILE_TOOL_NAME
    }

    fn description(&self) -> &str {
        "Upload a local file into the sandbox workspace (/workspace). Only files under the configured upload folder are allowed."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "local_path": { "type": "string", "description": "Absolute path of the local file" },
                "sandbox_path": { "type": "string", "description": "Destination path under /workspace (optional, defaults to the file name)" }
            },
            "required": ["local_path"]
        })
    }

    async fn execute(
        &self,
        args_json: &str,
        _context: &ExecutionContext,
    ) -> anyhow::Result<String> {
        let args: Args = serde_json::from_str(args_json)?;
        // Policy denials go back to the LLM as a tool result, not as a hard error.
        let real = match self.policy.check(Path::new(&args.local_path)) {
            Ok(p) => p,
            Err(msg) => return Ok(format!("Error: {msg}")),
        };
        let dest_raw = match &args.sandbox_path {
            Some(p) => p.clone(),
            None => real
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        };
        let dest = WorkspacePath::parse(&dest_raw)?;
        let bytes = tokio::fs::read(&real).await?;
        self.executor.write_file(&dest, &bytes).await?;
        Ok(format!(
            "Successfully uploaded '{}' to '/workspace/{}'",
            args.local_path,
            dest.as_path().display()
        ))
    }

    fn requires_confirmation(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::ExecutionContext;
    use crate::tool::code::test_support::FakeExecutor;

    fn tool_for(root: &std::path::Path, fake: Arc<FakeExecutor>) -> UploadFileTool {
        UploadFileTool::new(
            fake,
            UploadPolicy {
                allowed_root: root.to_path_buf(),
            },
        )
    }

    #[test]
    fn policy_allows_files_under_the_root() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("data.xlsx"), b"123").unwrap();
        let policy = UploadPolicy {
            allowed_root: root.path().to_path_buf(),
        };
        assert!(policy.check(&root.path().join("data.xlsx")).is_ok());
    }

    #[test]
    fn policy_rejects_files_outside_the_root() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), b"x").unwrap();
        let policy = UploadPolicy {
            allowed_root: root.path().to_path_buf(),
        };
        let err = policy.check(&outside.path().join("secret")).unwrap_err();
        assert!(err.starts_with("Path is outside"));
    }

    #[cfg(unix)]
    #[test]
    fn policy_rejects_a_symlink_that_points_outside_the_root() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), b"x").unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret"), root.path().join("link"))
            .unwrap();
        let policy = UploadPolicy {
            allowed_root: root.path().to_path_buf(),
        };
        assert!(policy.check(&root.path().join("link")).is_err());
    }

    /// 根下的**目录**必须被拒。
    ///
    /// 目录虽然也在允许根内，但把它当文件读会在 `read` 时拿到
    /// `EISDIR`；更重要的是，若这里放行，模型就能用目录路径
    /// 探测根内的目录结构——错误信息会泄露布局。
    #[test]
    fn policy_rejects_a_directory_under_the_root() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("subdir")).unwrap();
        let policy = UploadPolicy {
            allowed_root: root.path().to_path_buf(),
        };

        let err = policy.check(&root.path().join("subdir")).unwrap_err();
        assert!(err.starts_with("Path is not a file"), "实际错误: {err}");
    }

    /// 允许根本身是个目录时，它同样不是文件。
    #[test]
    fn policy_rejects_the_root_itself() {
        let root = tempfile::tempdir().unwrap();
        let policy = UploadPolicy {
            allowed_root: root.path().to_path_buf(),
        };

        let err = policy.check(root.path()).unwrap_err();
        assert!(err.starts_with("Path is not a file"), "实际错误: {err}");
    }

    /// 允许根**不存在**时应报错而不是放行。
    ///
    /// `canonicalize` 失败必须变成错误；若被吞掉，后续的
    /// `starts_with` 检查会拿一个空路径做比较，语义就乱了。
    #[test]
    fn policy_rejects_a_missing_allowed_root() {
        let root = tempfile::tempdir().unwrap();
        let policy = UploadPolicy {
            allowed_root: root.path().join("does-not-exist"),
        };

        assert!(policy.check(root.path()).is_err());
    }

    /// 允许根下的**缺失文件**应报「未找到」而不是「不在允许根内」。
    ///
    /// 两种错误的含义不同：前者是路径写错，后者是越权。
    /// 模型据此决定是换个文件名重试还是放弃。
    #[test]
    fn policy_reports_a_missing_file_as_not_found() {
        let root = tempfile::tempdir().unwrap();
        let policy = UploadPolicy {
            allowed_root: root.path().to_path_buf(),
        };

        let err = policy.check(&root.path().join("missing.txt")).unwrap_err();
        assert!(err.starts_with("Local file not found"), "实际错误: {err}");
    }

    #[tokio::test]
    async fn uploads_an_allowed_file_into_the_workspace_by_name() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("data.xlsx"), b"123").unwrap();
        let fake = Arc::new(FakeExecutor::new());
        let tool = tool_for(root.path(), fake.clone());
        let args = serde_json::json!({ "local_path": root.path().join("data.xlsx") }).to_string();
        let out = tool
            .execute(&args, &ExecutionContext::default())
            .await
            .unwrap();
        assert!(out.starts_with("Successfully uploaded"));
        let writes = fake.writes.lock().unwrap();
        assert_eq!(writes[0], ("data.xlsx".to_string(), b"123".to_vec()));
    }

    #[tokio::test]
    async fn denied_upload_is_returned_to_the_llm_not_raised() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), b"x").unwrap();
        let fake = Arc::new(FakeExecutor::new());
        let tool = tool_for(root.path(), fake.clone());
        let args = serde_json::json!({ "local_path": outside.path().join("secret") }).to_string();
        let out = tool
            .execute(&args, &ExecutionContext::default())
            .await
            .unwrap();
        assert!(out.starts_with("Error: Path is outside"));
        assert!(fake.writes.lock().unwrap().is_empty());
    }

    #[test]
    fn requires_confirmation_because_it_reads_host_files() {
        let root = tempfile::tempdir().unwrap();
        let tool = tool_for(root.path(), Arc::new(FakeExecutor::new()));
        assert!(tool.requires_confirmation());
        assert_eq!(tool.name(), UPLOAD_FILE_TOOL_NAME);
    }
}
