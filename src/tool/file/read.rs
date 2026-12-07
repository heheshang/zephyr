use std::path::Path;

use schemars::JsonSchema;
use serde::Deserialize;

use crate::constant::READ_FILE_TOOL_NAME;
use crate::{
    agent::context::ExecutionContext,
    tool::{
        Tool,
        file::{
            policy::Workspace,
            read::{csv_file::read_csv, spreadsheet::read_spreadsheet, text_file::read_text_file},
        },
    },
};

pub mod csv_file;
pub mod spreadsheet;
pub mod text_file;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReadFileArgs {
    pub file_path: String,

    #[serde(default = "default_start")]
    pub start_line: usize,

    #[serde(default)]
    pub end_line: Option<usize>,
}

fn default_start() -> usize {
    1
}

pub struct ReadFileTool;

#[async_trait::async_trait]
impl Tool for ReadFileTool {
    fn name(&self) -> &str {
        READ_FILE_TOOL_NAME
    }

    fn description(&self) -> &str {
        "Read a text file (returned with line numbers, optionally a range) or a CSV file (returned as a markdown table)."
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::to_value(schemars::schema_for!(ReadFileArgs))
            .expect("schema is always serializable")
    }

    async fn execute(
        &self,
        args_json: &str,
        _context: &ExecutionContext,
    ) -> anyhow::Result<String> {
        let args: ReadFileArgs = serde_json::from_str(args_json)?;
        read_file(&args.file_path, args.start_line, args.end_line)
    }
}

const TEXT_EXTENSIONS: &[&str] = &[
    "txt", "py", "js", "json", "md", "html", "css", "xml", "yaml", "yml", "log", "sh",
];
const SPREADSHEET_EXTENSIONS: &[&str] = &["xlsx", "xls", "csv"];

pub fn read_file(
    file_path: &str,
    start_line: usize,
    end_line: Option<usize>,
) -> anyhow::Result<String> {
    // 先过工作区边界，再做任何文件系统操作。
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

    if TEXT_EXTENSIONS.contains(&ext.as_str()) {
        read_text_file(file_path, start_line, end_line)
    } else if ext == "csv" {
        read_csv(file_path)
    } else if SPREADSHEET_EXTENSIONS.contains(&ext.as_str()) {
        read_spreadsheet(file_path)
    } else {
        anyhow::bail!("Unsupported file type: {}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::Path;

    use super::read_file;
    use crate::tool::file::test_support::ScopedRoot;

    /// 造一个最小的合法 xlsx（本质是个 zip 容器）。
    ///
    /// 项目里没有 xlsx 写入库，而 `read_spreadsheet` 走 `calamine`，
    /// 因此这里手工拼出 OOXML 必需的几个部件。只放一个 sheet、
    /// 一行数据，足以覆盖「xlsx 分支能被正确识别并解析」。
    fn write_minimal_xlsx(path: &Path) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();

        zip.start_file("[Content_Types].xml", options).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
<Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
        )
        .unwrap();

        zip.start_file("_rels/.rels", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
        )
        .unwrap();

        zip.start_file("xl/workbook.xml", options).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#,
        )
        .unwrap();

        zip.start_file("xl/_rels/workbook.xml.rels", options)
            .unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#,
        )
        .unwrap();

        zip.start_file("xl/worksheets/sheet1.xml", options).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>alpha</t></is></c><c r="B1" t="inlineStr"><is><t>beta</t></is></c></row></sheetData>
</worksheet>"#,
        )
        .unwrap();

        zip.finish().unwrap();
    }

    /// 文本文件按扩展名分派，带行号。
    #[test]
    fn reads_a_text_file_with_line_numbers() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        std::fs::write(dir.path().join("a.txt"), "alpha\nbeta\ngamma\n").unwrap();

        let out = read_file("a.txt", 1, None).unwrap();
        assert!(out.contains("alpha"), "实际输出: {out}");
        assert!(out.contains("beta"), "实际输出: {out}");
        // 行号是文本文件的核心价值：模型引用「第 N 行」时要能对上。
        assert!(out.contains("   1 |"), "实际输出: {out}");
        assert!(out.contains("   2 |"), "实际输出: {out}");
    }

    /// `start_line` / `end_line` 裁剪出指定行区间。
    ///
    /// 模型读长日志时只会指名要某几行；边界算错会让它拿到
    /// 错误的上下文（例如把第 50 行当成第 5 行）。
    #[test]
    fn clips_the_line_range() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        std::fs::write(dir.path().join("a.txt"), "l1\nl2\nl3\nl4\nl5\n").unwrap();

        let out = read_file("a.txt", 2, Some(3)).unwrap();
        assert!(out.contains("l2"), "实际输出: {out}");
        assert!(out.contains("l3"), "实际输出: {out}");
        assert!(!out.contains("l1"), "实际输出: {out}");
        assert!(!out.contains("l4"), "实际输出: {out}");
        // 裁剪后仍保留**原始**行号。
        assert!(out.contains("   2 |"), "实际输出: {out}");
        assert!(out.contains("   3 |"), "实际输出: {out}");
    }

    /// 区间越界时应被夹住，而不是报错。
    ///
    /// 模型常给出「从第 5 行到第 999 行」，文件却只有 10 行。
    /// 这里必须返回能读的部分，而不是把整次调用变成错误。
    #[test]
    fn clamps_a_range_that_exceeds_the_file_length() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        std::fs::write(dir.path().join("a.txt"), "l1\nl2\n").unwrap();

        let out = read_file("a.txt", 1, Some(999)).unwrap();
        assert!(out.contains("l1"), "实际输出: {out}");
        assert!(out.contains("l2"), "实际输出: {out}");
    }

    /// 起点超出文件末尾时应返回空串而不是错误。
    #[test]
    fn returns_empty_when_the_start_is_past_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        std::fs::write(dir.path().join("a.txt"), "l1\nl2\n").unwrap();

        let out = read_file("a.txt", 99, None).unwrap();
        assert!(out.is_empty(), "实际输出: {out}");
    }

    /// CSV 应渲染成 markdown 表格。
    #[test]
    fn reads_a_csv_as_a_markdown_table() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        std::fs::write(dir.path().join("a.csv"), "name,age\nalice,30\nbob,40\n").unwrap();

        let out = read_file("a.csv", 1, None).unwrap();
        assert!(out.contains("| name | age |"), "实际输出: {out}");
        assert!(out.contains("| alice | 30 |"), "实际输出: {out}");
        assert!(out.contains("| bob | 40 |"), "实际输出: {out}");
    }

    /// 表格文件（xlsx）走电子表格解析分支。
    #[test]
    fn reads_a_spreadsheet() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        write_minimal_xlsx(&dir.path().join("a.xlsx"));

        let out = read_file("a.xlsx", 1, None).unwrap();
        assert!(out.contains("Sheet1"), "实际输出: {out}");
        assert!(out.contains("alpha"), "实际输出: {out}");
        assert!(out.contains("beta"), "实际输出: {out}");
    }

    /// 不支持的扩展名必须报错，并说清是哪种类型不支持。
    ///
    /// 模型据此可以改用别的工具，而不是把二进制内容当文本硬读。
    #[test]
    fn rejects_an_unsupported_file_type() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        std::fs::write(dir.path().join("a.bin"), b"\x00\x01").unwrap();

        let error = read_file("a.bin", 1, None).unwrap_err();
        assert!(
            error.to_string().contains("Unsupported file type"),
            "实际错误: {error}"
        );
    }

    /// 没有扩展名的文件同样走「不支持」分支。
    #[test]
    fn rejects_a_file_without_an_extension() {
        let dir = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        std::fs::write(dir.path().join("README"), "hi").unwrap();

        let error = read_file("README", 1, None).unwrap_err();
        assert!(
            error.to_string().contains("Unsupported file type"),
            "实际错误: {error}"
        );
    }

    /// 越界路径必须在**任何**文件读取之前被拦下。
    ///
    /// `read_file` 不需要用户确认，因此工作区边界是它唯一的防线；
    /// 一旦被绕过，模型就能读到 `.env` 里的密钥。
    #[test]
    fn refuses_to_read_outside_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let _root = ScopedRoot::set(dir.path());
        std::fs::write(outside.path().join("secret.txt"), "top secret").unwrap();

        // 指向工作区外、且**确实存在**的绝对路径：必须被边界拦下。
        let absolute = outside.path().join("secret.txt");
        let error = read_file(absolute.to_str().unwrap(), 1, None).unwrap_err();
        assert!(
            error.to_string().contains("escapes the workspace"),
            "实际错误: {error}"
        );

        // `..` 逃逸：即使目标不存在也必须失败。这里报错点是
        // "不可访问"而不是"逃逸"——`canonicalize` 先失败，
        // 根本没走到边界检查。两种情况都不该读到内容。
        let error = read_file("../escape.txt", 1, None).unwrap_err();
        assert!(
            error.to_string().contains("not accessible")
                || error.to_string().contains("escapes the workspace"),
            "实际错误: {error}"
        );
    }
}
