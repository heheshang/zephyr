//! 终端输入读取。
//!
//! # 为什么从 `main.rs` 挪出来
//!
//! `main.rs` 只该负责**进程生命周期**（解析参数 → 启动 → REPL → 退出）。
//! "怎么读一行用户输入"是终端交互的**实现细节**，属于应用层，
//! 归到 [`crate::app`] 下更合适：
//!
//! - `main.rs` 保持在 50 行左右，一眼看完进程在干什么；
//! - 输入逻辑可被测试（`main.rs` 里的私有函数没法被集成测试覆盖）；
//! - 未来的 GUI / HTTP 入口可以复用 `App`，只替换输入源。

use std::io::{self, IsTerminal, Write};

/// 读取一行用户输入。
///
/// # 续行约定
///
/// 以 `\` 结尾表示续行（多行输入拼成一次提问）。
/// 续行时提示符从 `you>` 变成 `...>`，让用户看得出"还在输入中"。
///
/// # 返回
///
/// `None` 表示**输入流已结束**（EOF，典型的是 Ctrl-D 或管道关闭）。
/// 这不是错误——是"该退出了"的正常信号，调用方据此跳出 REPL 循环。
///
/// # 管道模式
///
/// 非终端环境（管道、文件重定向）下不打印提示符，
/// 避免把 ANSI 转义序列混进被重定向的输出里。
pub fn read_input() -> anyhow::Result<Option<String>> {
    let mut buffer = String::new();
    let terminal = io::stdout().is_terminal();

    loop {
        if terminal {
            if buffer.is_empty() {
                print!("\x1b[1;36myou>\x1b[0m ");
            } else {
                print!("\x1b[1;36m...>\x1b[0m ");
            }
            io::stdout().flush()?;
        }

        let mut line = String::new();
        if io::stdin().read_line(&mut line)? == 0 {
            // EOF：缓冲里还有内容说明用户正在续行，那就把已有内容交出去。
            if buffer.is_empty() {
                return Ok(None);
            }
            break;
        }

        let line = line.trim_end_matches(['\r', '\n']);
        if let Some(prefix) = line.strip_suffix('\\') {
            buffer.push_str(prefix);
            buffer.push('\n');
            continue;
        }

        buffer.push_str(line);
        break;
    }

    Ok(Some(buffer))
}
