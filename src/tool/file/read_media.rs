use std::path::Path;

use schemars::JsonSchema;
use serde::Deserialize;

use crate::constant::READ_MEDIA_TOOL_NAME;
use crate::{
    agent::context::ExecutionContext,
    constant,
    tool::{
        Tool,
        file::{
            policy::Workspace,
            read_media::{audio::analyze_audio, image::analyze_image, pdf::analyze_pdf},
        },
    },
};

pub mod audio;
pub mod image;
pub mod pdf;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReadMediaArgs {
    pub file_path: String,
    pub query: String,
}

pub struct ReadMediaTool;

#[async_trait::async_trait]
impl Tool for ReadMediaTool {
    fn name(&self) -> &str {
        READ_MEDIA_TOOL_NAME
    }

    fn description(&self) -> &str {
        "Analyze an image, audio, or PDF file with an appropriate AI model to answer a question about its content."
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::to_value(schemars::schema_for!(ReadMediaArgs))
            .expect("schema is always serializable")
    }

    async fn execute(
        &self,
        args_json: &str,
        _context: &ExecutionContext,
    ) -> anyhow::Result<String> {
        let args: ReadMediaArgs = serde_json::from_str(args_json)?;
        read_media_file(&args.file_path, &args.query).await
    }
}

const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp"];
/// 网关的 `InputAudioFormat` 只有 wav / mp3 两种变体；白名单必须与
/// analyzer 的真实能力一致，否则模型按声明传入 `.m4a` 只会得到一个
/// 自相矛盾的「Unsupported audio format」。
const AUDIO_EXTENSIONS: &[&str] = &["mp3", "wav"];
const PDF_EXTENSIONS: &[&str] = &["pdf"];

pub async fn read_media_file(file_path: &str, query: &str) -> anyhow::Result<String> {
    let model = constant::GPT_6_LUNA_PRO_MODEL;

    // 媒体文件同样受工作区边界约束。
    let workspace = Workspace::from_env()?;
    let resolved = workspace.resolve_existing(file_path)?;
    let file_path = resolved
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("path is not valid UTF-8: {}", resolved.display()))?;
    let path = Path::new(file_path);

    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_lowercase();

    if IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        analyze_image(file_path, query, model).await
    } else if AUDIO_EXTENSIONS.contains(&ext.as_str()) {
        analyze_audio(file_path, query, model).await
    } else if PDF_EXTENSIONS.contains(&ext.as_str()) {
        analyze_pdf(file_path, query, model).await
    } else {
        anyhow::bail!("Unsupported media format: {}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::read_media_file;
    use crate::tool::file::test_support::ScopedRoot;

    /// 分派表与 analyzer 的能力必须一致。
    ///
    /// 这些扩展名在联网前就该被拒绝：否则模型按旧的声明传入 `.m4a`，
    /// 得到的却是自相矛盾的「Unsupported audio format」。
    #[tokio::test]
    async fn unsupported_formats_fail_before_any_network_call() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());

        for name in ["clip.m4a", "clip.tiff", "clip.bin"] {
            std::fs::write(dir.path().join(name), b"").unwrap();
            let error = read_media_file(name, "这是什么？")
                .await
                .expect_err("不支持的格式必须报错");
            assert!(
                error.to_string().contains("Unsupported media format"),
                "{name}: 实际错误 {error:#}"
            );
        }
    }

    /// 媒体工具与 read_file 共用同一条工作区边界。
    #[tokio::test]
    async fn media_paths_obey_the_workspace_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        let path = outside.path().join("secret.png");
        std::fs::write(&path, b"").unwrap();

        let error = read_media_file(path.to_str().unwrap(), "描述一下")
            .await
            .expect_err("根外文件必须被拒绝");

        assert!(
            error.to_string().contains("escapes the workspace"),
            "实际错误: {error:#}"
        );
    }
}
