use schemars::JsonSchema;
use serde::Deserialize;

use crate::constant::DELETE_FILE_TOOL_NAME;
use crate::{
    agent::context::ExecutionContext,
    tool::{Tool, file::policy::Workspace},
};

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DeleteFileArgs {
    pub file_path: String,
}

pub struct DeleteFileTool;

#[async_trait::async_trait]
impl Tool for DeleteFileTool {
    fn name(&self) -> &str {
        DELETE_FILE_TOOL_NAME
    }

    fn description(&self) -> &str {
        "Deletes a file. This action cannot be undone."
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::to_value(schemars::schema_for!(DeleteFileArgs))
            .expect("schema is always serializable")
    }

    fn requires_confirmation(&self) -> bool {
        true
    }

    fn get_confirmation_message(&self, arguments: &serde_json::Value) -> String {
        let file_path = serde_json::from_value::<DeleteFileArgs>(arguments.clone())
            .map(|r| r.file_path)
            .unwrap_or_else(|_| arguments.to_string());

        format!(
            "The agent wants to delete '{file_path}'. \
            This action cannot be undone. Do you approve?"
        )
    }

    async fn execute(
        &self,
        args_json: &str,
        _context: &ExecutionContext,
    ) -> anyhow::Result<String> {
        let args: DeleteFileArgs = serde_json::from_str(args_json)?;
        let workspace = Workspace::from_env()?;
        let path = workspace.resolve_existing(&args.file_path)?;

        tracing::info!("🗑️  Attempting to delete: {}", path.display());
        match std::fs::remove_file(&path) {
            Ok(()) => {
                tracing::info!("✅ Deleted: {}", path.display());
                Ok(format!("File {} has been deleted.", path.display()))
            }
            Err(e) => {
                tracing::error!("❌ Failed to delete {}: {e}", path.display());
                Err(anyhow::anyhow!("Failed to delete {}: {e}", path.display()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::DeleteFileTool;
    use crate::execution::ExecutionContext;
    use crate::tool::Tool;
    use crate::tool::file::test_support::ScopedRoot;

    /// 正常删除：文件消失，且返回信息里带上真实路径。
    #[tokio::test]
    async fn deletes_a_file_inside_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        let target = dir.path().join("doomed.txt");
        std::fs::write(&target, "x").unwrap();

        let tool = DeleteFileTool;
        let out = tool
            .execute(
                r#"{"file_path":"doomed.txt"}"#,
                &ExecutionContext::default(),
            )
            .await
            .unwrap();

        assert!(out.contains("has been deleted"), "实际输出: {out}");
        assert!(!target.exists(), "目标文件应已被删除");
    }

    /// 越界路径必须在删除**之前**被拒绝。
    ///
    /// 删除是不可逆操作：路径没校验就等于给模型一把任意删文件的
    /// 钥匙。这是本文件里最需要测试的一条。
    #[tokio::test]
    async fn refuses_to_delete_outside_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        let victim = outside.path().join("keep.txt");
        std::fs::write(&victim, "x").unwrap();

        let tool = DeleteFileTool;
        let error = tool
            .execute(
                &format!(r#"{{"file_path":"{}"}}"#, victim.to_str().unwrap()),
                &ExecutionContext::default(),
            )
            .await
            .unwrap_err();

        assert!(
            error.to_string().contains("escapes the workspace"),
            "实际错误: {error}"
        );
        assert!(victim.exists(), "工作区外的文件绝不能被删掉");
    }

    /// 相对路径的 `..` 逃逸同样要挡住。
    #[tokio::test]
    async fn refuses_to_delete_through_a_parent_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        std::fs::write(outside.path().join("keep.txt"), "x").unwrap();

        let tool = DeleteFileTool;
        let error = tool
            .execute(
                r#"{"file_path":"../keep.txt"}"#,
                &ExecutionContext::default(),
            )
            .await
            .unwrap_err();

        assert!(
            error.to_string().contains("not accessible"),
            "实际错误: {error}"
        );
    }

    /// 删除不存在的文件应报错，而不是静默成功。
    ///
    /// 静默成功会让模型以为文件已清理，下一轮重试时更困惑。
    #[tokio::test]
    async fn errors_when_the_file_does_not_exist() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());

        let tool = DeleteFileTool;
        let error = tool
            .execute(
                r#"{"file_path":"missing.txt"}"#,
                &ExecutionContext::default(),
            )
            .await
            .unwrap_err();

        assert!(
            error.to_string().contains("not accessible"),
            "实际错误: {error}"
        );
    }

    /// 删除目录应失败——`remove_file` 对目录会报错。
    ///
    /// 即便将来改成递归删除，也必须由 `delete_file` 显式确认，
    /// 不能悄悄扩大"删一个目录"的语义。
    #[tokio::test]
    async fn refuses_to_delete_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        std::fs::create_dir(dir.path().join("sub")).unwrap();

        let tool = DeleteFileTool;
        let error = tool
            .execute(r#"{"file_path":"sub"}"#, &ExecutionContext::default())
            .await
            .unwrap_err();

        assert!(
            error.to_string().contains("Failed to delete"),
            "实际错误: {error}"
        );
        assert!(dir.path().join("sub").exists(), "目录不应被删掉");
    }

    /// 确认文案要把 `file_path` 替换成真实路径。
    ///
    /// 用户只看到这段文案就决定批不批——里面必须是他要批的那个
    /// 路径，不能是参数 JSON 或占位符。
    #[test]
    fn confirmation_message_substitutes_the_file_path() {
        let tool = DeleteFileTool;
        let message = tool.get_confirmation_message(&serde_json::json!({
            "file_path": "reports/2024.csv"
        }));

        assert!(message.contains("reports/2024.csv"), "实际文案: {message}");
        assert!(!message.contains("{"), "占位符未被替换: {message}");
        assert!(message.contains("cannot be undone"), "实际文案: {message}");
    }

    /// 参数不合法时退回成参数原文，而不是丢掉信息。
    #[test]
    fn confirmation_message_falls_back_to_raw_arguments() {
        let tool = DeleteFileTool;
        let message = tool.get_confirmation_message(&serde_json::json!({ "wrong": 1 }));

        assert!(message.contains("wrong"), "实际文案: {message}");
    }

    /// 删除是有副作用的操作，必须走确认流程。
    #[test]
    fn requires_confirmation() {
        assert!(DeleteFileTool.requires_confirmation());
    }
}
