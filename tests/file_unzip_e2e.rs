//! 文件工具链路的端到端测试：`unzip_file` → `list_files` → `read_file`。
//!
//! # 为什么需要这个文件
//!
//! `unzip` 的单测覆盖了 `safe_join` 的各种拒绝形态，但都是**直接调用
//! `unzip()` 函数**。真实路径有若干单测看不到的环节：
//!
//! ```text
//!   模型给参数 → Tool::execute → 参数反序列化 → unzip()
//!              → 结果包进 <tool_output> → 回给模型
//! ```
//!
//! 尤其是三处：
//!
//! 1. **参数反序列化**：模型给的 `zip_path` / `extract_to` 走的是
//!    `UnzipFileArgs`，字段名写错会整个失败；
//! 2. **错误措辞**：解压失败时工具**返回的是一段普通文本**（`Error: ...`），
//!    不是 `Err`——模型看到的是"工具执行了，但内容是错误信息"。
//!    这条语义一旦变了，模型会以为解压成功了；
//! 3. **工具联动**：解压完的目录必须能被 `list_files` 列出、
//!    被 `read_file` 读出内容——这才是"解压可用"的真正含义。
//!
//! zip-slip 防护本身也有 e2e 价值：它挡下的是**模型驱动的**解压，
//! 而压缩包通常来自网页或用户上传。
//!
//! # 环境变量串行
//!
//! `ZEPHYR_WORKSPACE_ROOT` 是进程级的。所有用例共用一把锁，
//! 并在守卫析构时恢复原值——测试失败也不会污染后续用例。

use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

use zephyr::{
    agent::context::ExecutionContext,
    constant::{LIST_FILES_TOOL_NAME, READ_FILE_TOOL_NAME, UNZIP_FILE_TOOL_NAME},
    session::model::Session,
    tool::{
        Tool,
        file::{list::ListFileTool, read::ReadFileTool, unzip::UnzipFileTool},
    },
};

// ---------------------------------------------------------------------------
// 环境变量守卫
// ---------------------------------------------------------------------------

static ENV_LOCK: Mutex<()> = Mutex::new(());

/// 把工作区根临时指向一个目录，并在析构时恢复原值。
struct ScopedRoot {
    _guard: MutexGuard<'static, ()>,
    previous: Option<String>,
}

impl ScopedRoot {
    fn set(root: &Path) -> Self {
        let guard = ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let canonical = root.canonicalize().expect("root must exist");
        let previous = std::env::var("ZEPHYR_WORKSPACE_ROOT").ok();
        // SAFETY: 持有进程级 ENV_LOCK，所有写该变量的测试都走这里。
        unsafe { std::env::set_var("ZEPHYR_WORKSPACE_ROOT", &canonical) };
        Self {
            _guard: guard,
            previous,
        }
    }
}

impl Drop for ScopedRoot {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => unsafe { std::env::set_var("ZEPHYR_WORKSPACE_ROOT", value) },
            None => unsafe { std::env::remove_var("ZEPHYR_WORKSPACE_ROOT") },
        }
    }
}

// ---------------------------------------------------------------------------
// 夹具
// ---------------------------------------------------------------------------

/// 一个工具执行所需的上下文。
///
/// 文件工具不读上下文里的任何状态，但 `Tool::execute` 的契约要求它。
fn context() -> ExecutionContext {
    ExecutionContext::new(Session::new("unzip-e2e".to_owned(), None))
}

/// 造一个只含普通文件的 zip。
fn write_zip(path: &Path, entries: &[(&str, &str)]) {
    let file = std::fs::File::create(path).expect("create zip");
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    for (name, content) in entries {
        zip.start_file(*name, options).expect("start file");
        zip.write_all(content.as_bytes()).expect("write entry");
    }
    zip.finish().expect("finish zip");
}

/// 执行一次工具调用，返回原始输出。
async fn run(tool: &dyn Tool, args: &str) -> String {
    tool.execute(args, &context())
        .await
        .expect("工具执行本身不应返回 Err")
}

// ---------------------------------------------------------------------------
// 正常解压：工具级 → 工具联动
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_unzip_tool_extracts_an_archive_and_the_result_can_be_read_back() {
    let dir = tempfile::tempdir().expect("temp dir");
    let _root = ScopedRoot::set(dir.path());
    write_zip(
        &dir.path().join("bundle.zip"),
        &[("one.txt", "first"), ("two.txt", "second")],
    );

    let output = run(
        &UnzipFileTool,
        r#"{"zip_path": "bundle.zip", "extract_to": "out"}"#,
    )
    .await;

    assert!(
        output.contains("Extracted 2 files"),
        "工具输出应说明解压了几个文件: {output}"
    );
    assert!(output.contains("one.txt"), "工具输出应列出条目: {output}");

    // 联动 `list_files`：解压出来的文件必须真的能被列出来。
    let listing = run(&ListFileTool, r#"{"path": "out"}"#).await;
    assert!(listing.contains("one.txt"), "解压结果应能被列出: {listing}");
    assert!(listing.contains("two.txt"), "解压结果应能被列出: {listing}");

    // 联动 `read_file`：内容必须一致，且带行号。
    let content = run(&ReadFileTool, r#"{"file_path": "out/one.txt"}"#).await;
    assert!(
        content.contains("first"),
        "解压出的内容应能被读出: {content}"
    );
    assert!(content.contains("   1 |"), "文本文件应带行号: {content}");
}

#[tokio::test]
async fn the_unzip_tool_defaults_the_target_to_the_archive_name() {
    let dir = tempfile::tempdir().expect("temp dir");
    let _root = ScopedRoot::set(dir.path());
    write_zip(&dir.path().join("bundle.zip"), &[("one.txt", "first")]);

    // 不给 `extract_to`：应落到与 zip 同名的目录。
    let output = run(&UnzipFileTool, r#"{"zip_path": "bundle.zip"}"#).await;

    assert!(output.contains("Extracted 1 files"), "{output}");

    let listing = run(&ListFileTool, r#"{"path": "bundle"}"#).await;
    assert!(
        listing.contains("one.txt"),
        "默认目标目录应能被列出: {listing}"
    );
}

#[tokio::test]
async fn the_unzip_tool_reports_a_missing_archive_as_readable_text() {
    let dir = tempfile::tempdir().expect("temp dir");
    let _root = ScopedRoot::set(dir.path());

    // 关键语义：解压失败**不是** `Err`，而是返回一段错误文本。
    // 模型据此能读到"为什么失败"，从而换一条路；
    // 若这里返回 `Err`，模型只会看到一个空洞的工具结果。
    let output = run(&UnzipFileTool, r#"{"zip_path": "missing.zip"}"#).await;

    assert!(
        output.starts_with("Error:"),
        "失败应以可读文本返回: {output}"
    );
    assert!(
        output.contains("not accessible"),
        "错误应说明文件不可访问: {output}"
    );
}

#[tokio::test]
async fn the_unzip_tool_reports_malformed_arguments_as_an_error() {
    let dir = tempfile::tempdir().expect("temp dir");
    let _root = ScopedRoot::set(dir.path());

    // 参数缺失（`zip_path` 是必填字段）→ 反序列化失败。
    //
    // 注意语义差别：**参数本身不合法**走的是 `Err`（连工具都没启动），
    // 而「参数合法但解压失败」走的是 `Ok("Error: ...")`。
    // 两者都在 agent 层被翻译成给模型看的可读文本，
    // 这里断言的是工具契约本身。
    let error = UnzipFileTool
        .execute(r#"{"extract_to": "out"}"#, &context())
        .await
        .expect_err("参数缺字段必须失败");

    assert!(
        error.to_string().contains("zip_path"),
        "错误应说明缺哪个字段: {error}"
    );
}

// ---------------------------------------------------------------------------
// zip-slip：模型驱动的解压必须挡在边界内
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_zip_slip_entry_is_refused_and_nothing_escapes_the_workspace() {
    let dir = tempfile::tempdir().expect("temp dir");
    let outside = tempfile::tempdir().expect("temp dir");
    let _root = ScopedRoot::set(dir.path());
    write_zip(
        &dir.path().join("evil.zip"),
        &[("../escaped.txt", "pwned"), ("ok.txt", "fine")],
    );

    let output = run(
        &UnzipFileTool,
        r#"{"zip_path": "evil.zip", "extract_to": "out"}"#,
    )
    .await;

    assert!(
        output.contains("unsafe archive entry"),
        "zip-slip 必须被拒绝: {output}"
    );

    // 根外不能留下任何产物。
    assert!(
        !outside.path().join("escaped.txt").exists(),
        "根外不应留下解压产物"
    );
    // 防护触发后不应继续解压其余条目。
    assert!(
        !dir.path().join("out").join("ok.txt").exists(),
        "拒绝后不应继续解压剩余条目"
    );
}

#[tokio::test]
async fn an_absolute_entry_name_is_refused() {
    let dir = tempfile::tempdir().expect("temp dir");
    let _root = ScopedRoot::set(dir.path());
    write_zip(&dir.path().join("evil.zip"), &[("/etc/passwd", "root:x")]);

    let output = run(
        &UnzipFileTool,
        r#"{"zip_path": "evil.zip", "extract_to": "out"}"#,
    )
    .await;

    assert!(
        output.contains("unsafe archive entry"),
        "绝对路径条目必须被拒绝: {output}"
    );
}

#[tokio::test]
async fn a_traversal_in_the_middle_of_an_entry_name_is_refused() {
    let dir = tempfile::tempdir().expect("temp dir");
    let _root = ScopedRoot::set(dir.path());
    write_zip(&dir.path().join("evil.zip"), &[("a/../../b.txt", "pwned")]);

    let output = run(
        &UnzipFileTool,
        r#"{"zip_path": "evil.zip", "extract_to": "out"}"#,
    )
    .await;

    assert!(
        output.contains("unsafe archive entry"),
        "中间含 `..` 的条目必须被拒绝: {output}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_pre_existing_symlink_cannot_redirect_an_entry_outside() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().expect("temp dir");
    let outside = tempfile::tempdir().expect("temp dir");
    let _root = ScopedRoot::set(dir.path());
    write_zip(&dir.path().join("a.zip"), &[("link/evil.txt", "pwned")]);
    std::fs::create_dir(dir.path().join("out")).expect("create out dir");
    symlink(outside.path(), dir.path().join("out/link")).expect("create symlink");

    let output = run(
        &UnzipFileTool,
        r#"{"zip_path": "a.zip", "extract_to": "out"}"#,
    )
    .await;

    assert!(
        output.contains("symlink"),
        "预置 symlink 必须让解压失败: {output}"
    );
    assert!(
        !outside.path().join("evil.txt").exists(),
        "根外不应留下任何解压产物"
    );
}

// ---------------------------------------------------------------------------
// 工作区边界
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_unzip_tool_refuses_an_archive_outside_the_workspace() {
    let dir = tempfile::tempdir().expect("temp dir");
    let outside = tempfile::tempdir().expect("temp dir");
    let _root = ScopedRoot::set(dir.path());
    write_zip(&outside.path().join("a.zip"), &[("one.txt", "x")]);

    let output = run(&UnzipFileTool, r#"{"zip_path": "../a.zip"}"#).await;

    assert!(
        output.starts_with("Error:"),
        "根外的压缩包必须被拒绝: {output}"
    );
}

#[tokio::test]
async fn the_unzip_tool_refuses_to_extract_outside_the_workspace() {
    let dir = tempfile::tempdir().expect("temp dir");
    let _root = ScopedRoot::set(dir.path());
    write_zip(&dir.path().join("a.zip"), &[("one.txt", "x")]);

    let output = run(
        &UnzipFileTool,
        r#"{"zip_path": "a.zip", "extract_to": "../escape"}"#,
    )
    .await;

    assert!(
        output.contains("escapes the workspace"),
        "解压目标越界必须被拒绝: {output}"
    );
}

// ---------------------------------------------------------------------------
// 工具身份
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_unzip_tool_declares_its_own_name_and_schema() {
    let tool = UnzipFileTool;

    assert_eq!(tool.name(), UNZIP_FILE_TOOL_NAME);

    // 工具箱以工具自己的名字为键；名字写错时工具会"插进去但找不到"。
    let schema = tool.parameters();
    let properties = schema["properties"]
        .as_object()
        .expect("参数 schema 必须是对象");
    assert!(
        properties.contains_key("zip_path"),
        "schema 必须声明 zip_path: {schema}"
    );
    assert!(
        properties.contains_key("extract_to"),
        "schema 必须声明 extract_to: {schema}"
    );
}

#[tokio::test]
async fn the_unzip_tool_does_not_require_confirmation() {
    // 解压只写工作区内，不改外部状态——不该弹确认框。
    assert!(!UnzipFileTool.requires_confirmation());
}

#[tokio::test]
async fn the_file_tools_are_registered_under_their_own_names() {
    let dir = tempfile::tempdir().expect("temp dir");
    let _root = ScopedRoot::set(dir.path());

    let mut toolbox = zephyr::tool::ToolBox::new();
    toolbox.insert(Box::new(UnzipFileTool));
    toolbox.insert(Box::new(ListFileTool));
    toolbox.insert(Box::new(ReadFileTool));

    assert!(toolbox.contains(UNZIP_FILE_TOOL_NAME));
    assert!(toolbox.contains(LIST_FILES_TOOL_NAME));
    assert!(toolbox.contains(READ_FILE_TOOL_NAME));
    assert_eq!(
        toolbox.names(),
        vec![
            LIST_FILES_TOOL_NAME.to_owned(),
            READ_FILE_TOOL_NAME.to_owned(),
            UNZIP_FILE_TOOL_NAME.to_owned(),
        ],
        "工具名必须按字典序稳定输出"
    );
}

#[tokio::test]
async fn a_directory_entry_becomes_a_directory_that_can_be_listed() {
    let dir = tempfile::tempdir().expect("temp dir");
    let _root = ScopedRoot::set(dir.path());

    let file = std::fs::File::create(dir.path().join("d.zip")).expect("create zip");
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    zip.add_directory("nested/", options)
        .expect("add directory");
    zip.start_file("nested/inner.txt", options)
        .expect("start file");
    zip.write_all(b"inner").expect("write");
    zip.finish().expect("finish zip");

    let output = run(
        &UnzipFileTool,
        r#"{"zip_path": "d.zip", "extract_to": "out"}"#,
    )
    .await;
    // 目录条目也计入摘要里的条目数（`names` 收集所有条目）。
    assert!(output.contains("Extracted 2 files"), "{output}");
    assert!(output.contains("nested/"), "摘要应列出目录条目: {output}");

    // 目录条目要建成目录，`list_files` 才能把它列成目录。
    let listing = run(&ListFileTool, r#"{"path": "out/nested"}"#).await;
    assert!(
        listing.contains("inner.txt"),
        "嵌套目录应能被列出: {listing}"
    );
}

/// 造一个 zip，条目名固定。
///
/// 与 `write_zip` 的区别：这里显式保留条目名里的 `..`，
/// 用于验证防护——`zip` crate 写入时不会清洗名字。
#[test]
fn a_zip_with_a_traversal_entry_keeps_the_name_verbatim() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("evil.zip");
    write_zip(&path, &[("../escaped.txt", "pwned")]);

    let file = std::fs::File::open(&path).expect("open zip");
    let mut archive = zip::ZipArchive::new(file).expect("read zip");
    let entry = archive.by_index(0).expect("first entry");
    let name: PathBuf = entry.name().into();
    assert_eq!(name, PathBuf::from("../escaped.txt"));
}
