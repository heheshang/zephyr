//! 分层边界守卫。
//!
//! 这些断言不是"风格偏好"，而是**依赖方向**的编译期约束补充：
//! Rust 允许同一 crate 内模块互相引用，编译器不会阻止下层反向依赖上层。
//!
//! 规则与 `src/lib.rs` 的模块文档一致：
//!
//! ```text
//!   app → 编排层 → 能力层 → 共享内核
//! ```
//!
//! 只扫描**代码行**（跳过 `//` 注释），避免文档里的路径引用造成误报。

use std::fs;
use std::path::{Path, PathBuf};

/// 递归收集目录下的 `.rs` 文件。
fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return files;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(rust_files(&path));
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            files.push(path);
        }
    }

    files
}

/// 返回文件里的代码行（去掉行注释与空行）。
fn code_lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("//"))
        .map(str::to_owned)
        .collect()
}

fn assert_no_dependency(file: &Path, forbidden: &[&str]) {
    for line in code_lines(file) {
        for needle in forbidden {
            assert!(
                !line.contains(needle),
                "{} 出现了禁止的依赖 `{needle}`：{}",
                file.display(),
                line
            );
        }
    }
}

/// 能力层不得依赖编排层/应用层。
///
/// 编排层包括 `agent` / `evolution` / `a2a` / `multi_agent` / `gaia`；
/// 应用层是 `app`。能力层之间允许按需依赖（例如 `knowledge → search`），
/// 但不得反向引用更上层。
#[test]
fn capability_layers_do_not_depend_on_orchestration_or_app() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let forbidden = [
        "crate::agent",
        "crate::app",
        "crate::evolution",
        "crate::a2a",
        "crate::multi_agent",
        "crate::gaia",
    ];

    for module in ["llm", "session", "memory", "eval", "tool", "knowledge"] {
        for file in rust_files(&root.join("src").join(module)) {
            assert_no_dependency(&file, &forbidden);
        }
    }
}

/// 共享内核不得依赖任何上层模块。
///
/// `observation` 可以依赖 `execution`（契约需要读执行上下文），
/// `execution` 可以依赖 `conversation` / `session`；
/// 但三者都不得回头依赖编排层或应用层。
#[test]
fn the_shared_kernel_does_not_depend_on_upper_layers() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let forbidden = [
        "crate::agent",
        "crate::app",
        "crate::eval",
        "crate::evolution",
        "crate::a2a",
        "crate::multi_agent",
        "crate::gaia",
        "crate::tool",
    ];

    for file in ["conversation.rs", "execution.rs", "observation.rs"] {
        assert_no_dependency(&root.join("src").join(file), &forbidden);
    }

    for file in rust_files(&root.join("src").join("session")) {
        assert_no_dependency(&file, &forbidden);
    }
}

/// 采集层只依赖观测契约，不依赖 `agent`。
///
/// 这是重构前最隐蔽的一处分层违规：`eval` 定义/实现 span 时顺手用了
/// `agent::event` / `agent::context`，于是"采集后端"反过来依赖了编排层。
#[test]
fn the_collection_layer_depends_on_the_contract_not_the_agent() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));

    for file in rust_files(&root.join("src").join("eval")) {
        assert_no_dependency(&file, &["crate::agent"]);
    }
}

/// 会话层不持有厂商 SDK 类型。
///
/// `PendingToolCall` 曾经直接持有 `async_openai` 的
/// `ChatCompletionMessageToolCall`。那是把基础设施 DTO 放进领域模型：
/// 换供应商就要改会话层。现在只保留 id / name / arguments / 提示文本。
#[test]
fn the_session_layer_keeps_vendor_types_out() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));

    for file in rust_files(&root.join("src").join("session")) {
        assert_no_dependency(&file, &["async_openai"]);
    }
}
