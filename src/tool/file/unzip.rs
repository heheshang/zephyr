use std::{fs, io, path::PathBuf};

use schemars::JsonSchema;
use serde::Deserialize;

use crate::constant::UNZIP_FILE_TOOL_NAME;
use crate::{
    agent::context::ExecutionContext,
    tool::{Tool, file::policy::Workspace},
};

#[derive(Deserialize, Debug, JsonSchema)]
pub struct UnzipFileArgs {
    pub zip_path: String,

    #[serde(default)]
    pub extract_to: Option<String>,
}

pub struct UnzipFileTool;

#[async_trait::async_trait]
impl Tool for UnzipFileTool {
    fn name(&self) -> &str {
        UNZIP_FILE_TOOL_NAME
    }

    fn description(&self) -> &str {
        "Extract a zip archive so its contents can be explored with list_files and read_file."
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::to_value(schemars::schema_for!(UnzipFileArgs))
            .expect("schema is always serializable")
    }

    async fn execute(
        &self,
        args_json: &str,
        _context: &ExecutionContext,
    ) -> anyhow::Result<String> {
        let args: UnzipFileArgs = serde_json::from_str(args_json)?;
        match unzip(&args.zip_path, args.extract_to.as_deref()) {
            Ok(summary) => Ok(summary),
            Err(err) => Ok(format!("Error: {err}")),
        }
    }
}

pub fn unzip(zip_file_path: &str, extract_to: Option<&str>) -> anyhow::Result<String> {
    let workspace = Workspace::from_env()?;
    let zip_file_path = workspace.resolve_existing(zip_file_path)?;

    let extract_to: PathBuf = match extract_to {
        Some(dir) => workspace.resolve_for_write(dir)?,
        None => {
            let default = zip_file_path.with_extension("");
            workspace.resolve_for_write(&default.to_string_lossy())?
        }
    };

    fs::create_dir_all(&extract_to)?;

    let file = fs::File::open(&zip_file_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let mut names = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;

        // zip-slip：条目名里的 `..` / 绝对路径会让解压写到工作区外。
        let out_path = workspace.safe_join(&extract_to, entry.name())?;
        names.push(entry.name().to_string());
        if entry.is_dir() {
            fs::create_dir_all(&out_path)?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out_file = fs::File::create(&out_path)?;
            io::copy(&mut entry, &mut out_file)?;
        }
    }

    let mut summary = format!(
        "Extracted {} files to {}/\n\nContents:\n",
        names.len(),
        extract_to.display()
    );
    for name in names.iter().take(20) {
        summary.push_str(&format!("{}\n", name));
    }
    if names.len() > 20 {
        summary.push_str(&format!("  ... and {} more files\n", names.len() - 20));
    }

    Ok(summary)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::unzip;
    use crate::tool::file::test_support::ScopedRoot;

    /// zip-slip 的另一种形态：条目名本身合法，但解压目录里**预置**了
    /// 指向根外的 symlink。只检查 `..` / 绝对路径挡不住这条路径，
    /// 而 `File::create` 会跟随链接写到工作区外。
    #[cfg(unix)]
    #[test]
    fn a_pre_existing_symlink_cannot_redirect_an_entry_outside() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        write_zip(&dir.path().join("a.zip"), &[("link/evil.txt", "pwned")]);
        std::fs::create_dir(dir.path().join("out")).unwrap();
        symlink(outside.path(), dir.path().join("out/link")).unwrap();

        let error = unzip("a.zip", Some("out")).expect_err("预置 symlink 必须让解压失败");

        assert!(error.to_string().contains("symlink"), "实际错误: {error:#}");
        assert!(
            !outside.path().join("evil.txt").exists(),
            "根外不应留下任何解压产物"
        );
    }

    /// 造一个只含普通文件的 zip。
    fn write_zip(path: &std::path::Path, entries: &[(&str, &str)]) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        for (name, content) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    /// 造一个含**目录条目**的 zip。
    ///
    /// 目录条目名带尾斜杠，`ZipFile::is_dir()` 依赖这一点；
    /// 解压时目录应被建成目录而不是文件。
    fn write_zip_with_a_directory(path: &std::path::Path) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        zip.add_directory("nested/", options).unwrap();
        zip.start_file("nested/inner.txt", options).unwrap();
        zip.write_all(b"inner").unwrap();
        zip.finish().unwrap();
    }

    /// 正常解压：文件落到目标目录，内容一致。
    #[test]
    fn extracts_a_zip_into_the_target_directory() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        write_zip(
            &dir.path().join("a.zip"),
            &[("one.txt", "first"), ("two.txt", "second")],
        );

        let summary = unzip("a.zip", Some("out")).unwrap();
        assert!(summary.contains("Extracted 2 files"), "实际输出: {summary}");

        let out = dir.path().join("out");
        assert_eq!(
            std::fs::read_to_string(out.join("one.txt")).unwrap(),
            "first"
        );
        assert_eq!(
            std::fs::read_to_string(out.join("two.txt")).unwrap(),
            "second"
        );
    }

    /// `extract_to` 为 `None` 时，用 zip 的同名目录（去掉扩展名）。
    #[test]
    fn defaults_the_target_to_a_directory_named_after_the_archive() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        write_zip(&dir.path().join("bundle.zip"), &[("one.txt", "first")]);

        unzip("bundle.zip", None).unwrap();

        let out = dir.path().join("bundle");
        assert!(out.is_dir(), "默认解压目录应为 bundle/");
        assert_eq!(
            std::fs::read_to_string(out.join("one.txt")).unwrap(),
            "first"
        );
    }

    /// **zip-slip 防护**：条目名含 `../` 必须被拒绝。
    ///
    /// 这是整个文件工具里最危险的一条路径——压缩包通常来自
    /// 网页或用户上传，攻击者只要构造 `../../.ssh/authorized_keys`
    /// 就能写到工作区之外。防护必须**失败即中止**，
    /// 不能只跳过坏条目后继续解压其余内容。
    #[test]
    fn rejects_a_zip_slip_entry() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        write_zip(
            &dir.path().join("evil.zip"),
            &[("../escaped.txt", "pwned"), ("ok.txt", "fine")],
        );

        let error = unzip("evil.zip", Some("out")).unwrap_err();
        assert!(
            error.to_string().contains("unsafe archive entry"),
            "实际错误: {error}"
        );

        // 越界文件绝不能落到工作区外。
        let escaped = dir.path().parent().unwrap().join("escaped.txt");
        assert!(!escaped.exists(), "zip-slip 必须被完全挡住");
        // 防护触发后不应留下部分解压产物。
        assert!(
            !dir.path().join("out").join("ok.txt").exists(),
            "zip-slip 失败后不应继续解压剩余条目"
        );
    }

    /// 条目名是**绝对路径**同样必须被拒绝。
    #[test]
    fn rejects_an_absolute_entry_name() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        write_zip(&dir.path().join("evil.zip"), &[("/etc/passwd", "root:x")]);

        let error = unzip("evil.zip", Some("out")).unwrap_err();
        assert!(
            error.to_string().contains("unsafe archive entry"),
            "实际错误: {error}"
        );
    }

    /// 条目名里**中间**含 `..`（`a/../../b`）也要被拒绝。
    ///
    /// 只检查首尾组件的实现会漏掉这一形态。
    #[test]
    fn rejects_traversal_in_the_middle_of_an_entry_name() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        write_zip(&dir.path().join("evil.zip"), &[("a/../../b.txt", "pwned")]);

        let error = unzip("evil.zip", Some("out")).unwrap_err();
        assert!(
            error.to_string().contains("unsafe archive entry"),
            "实际错误: {error}"
        );
    }

    /// 超过 20 个文件时，摘要被截断但**文件仍然全部解压**。
    ///
    /// 截断只影响给模型看的清单；若连解压也一起截断，
    /// 用户会发现文件"少了"——那比截断摘要严重得多。
    #[test]
    fn truncates_the_listing_but_extracts_every_file() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());

        let entries: Vec<(String, String)> = (0..25)
            .map(|i| (format!("file{i:02}.txt"), format!("body{i}")))
            .collect();
        let borrowed: Vec<(&str, &str)> = entries
            .iter()
            .map(|(name, body)| (name.as_str(), body.as_str()))
            .collect();
        write_zip(&dir.path().join("many.zip"), &borrowed);

        let summary = unzip("many.zip", Some("out")).unwrap();
        assert!(
            summary.contains("Extracted 25 files"),
            "实际输出: {summary}"
        );
        assert!(
            summary.contains("... and 5 more files"),
            "摘要应说明还有 5 个文件未列出: {summary}"
        );
        // 清单里只列前 20 个。
        assert!(summary.contains("file00.txt"), "实际输出: {summary}");
        assert!(
            !summary.contains("file24.txt"),
            "清单不应列出第 21 个之后: {summary}"
        );

        let out = dir.path().join("out");
        for i in 0..25 {
            assert!(
                out.join(format!("file{i:02}.txt")).exists(),
                "第 {i} 个文件应已解压"
            );
        }
    }

    /// zip 条目是**目录**时，应建成目录而不是文件。
    #[test]
    fn creates_directories_for_directory_entries() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        write_zip_with_a_directory(&dir.path().join("d.zip"));

        unzip("d.zip", Some("out")).unwrap();

        let nested = dir.path().join("out").join("nested");
        assert!(nested.is_dir(), "目录条目应被建成目录");
        assert_eq!(
            std::fs::read_to_string(nested.join("inner.txt")).unwrap(),
            "inner"
        );
    }

    /// 目标目录不存在时应被自动创建。
    ///
    /// 注意：`resolve_for_write` 只规范化**直接父目录**，而直接父目录
    /// 必须**已经存在**。所以本用例先建好 `deep/`，再解压到 `deep/out`
    /// ——`out` 本身不存在，会由 `create_dir_all` 补上。
    /// 父目录也不存在的情况（`deep/nested/out`）当前会被拒绝，
    /// 见 `nested_targets_are_rejected_by_the_write_resolver`。
    #[test]
    fn creates_the_target_directory_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        // `resolve_for_write` 只规范化**直接父目录**，而直接父目录
        // 必须**已经存在**。因此先建好 `deep/`，再解压到 `deep/out`——
        // `out` 本身不存在，由 `create_dir_all` 补上。
        std::fs::create_dir(dir.path().join("deep")).unwrap();
        write_zip(&dir.path().join("a.zip"), &[("one.txt", "x")]);

        unzip("a.zip", Some("deep/out")).unwrap();

        assert!(dir.path().join("deep/out/one.txt").exists());
    }

    /// 多层缺失的目标目录当前**会被拒绝**。
    ///
    /// 这是已知的产品限制，不是期望行为：`unzip` 紧接着就调用
    /// `fs::create_dir_all`，说明它本意是要支持多层目录的，
    /// 但 `resolve_for_write` 先一步失败。
    ///
    /// 这条测试的作用是把现状钉住：一旦有人修好
    /// `resolve_for_write`，它会失败并提醒同步更新断言，
    /// 而不是让限制悄悄存在。
    #[test]
    fn nested_targets_are_rejected_by_the_write_resolver() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        write_zip(&dir.path().join("a.zip"), &[("one.txt", "x")]);

        let error = unzip("a.zip", Some("deep/nested/out")).unwrap_err();
        assert!(
            error.to_string().contains("not accessible"),
            "实际错误: {error}"
        );
    }

    /// 解压目标逃出工作区时必须被拒绝。
    ///
    /// 否则模型可以让 `unzip` 把内容写到任意可写路径，
    /// 等于绕开了 `read_file` 的读取边界去做写入。
    #[test]
    fn refuses_to_extract_outside_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        write_zip(&dir.path().join("a.zip"), &[("one.txt", "x")]);

        let error = unzip("a.zip", Some("../escape")).unwrap_err();
        assert!(
            error.to_string().contains("escapes the workspace"),
            "实际错误: {error}"
        );
    }

    /// 源 zip 不在工作区内时必须被拒绝。
    #[test]
    fn refuses_to_read_an_archive_outside_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        write_zip(&outside.path().join("a.zip"), &[("one.txt", "x")]);

        let error = unzip("../a.zip", Some("out")).unwrap_err();
        assert!(
            error.to_string().contains("not accessible"),
            "实际错误: {error}"
        );
    }
}
