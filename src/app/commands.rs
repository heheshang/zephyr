//! 斜杠命令处理。
//!
//! 命令分三类：
//!
//! - **查询类**（`/status` `/agents` `/tools` `/history` `/knowledge` `/a2a` `/evolve`）——只读；
//! - **变更类**（`/new` `/remember` `/clear`）——改会话状态；
//! - **控制类**（`/quit`）——返回 `false` 让主循环退出。
//!
//! # 子模块
//!
//! ```text
//!   app/commands.rs      ── 模块门面：分发 + re-export
//!   app/commands/
//!   ├── session.rs   ── 会话类命令：/new /history /clear /remember
//!   ├── inspect.rs   ── 查询类命令：/status /agents /tools /knowledge /a2a /eval
//!   ├── evolution.rs ── 进化类命令：/evolve /evolve-log
//!   └── tests.rs     ── 命令分发测试
//! ```

pub mod evolution;
pub mod inspect;
pub mod session;

#[cfg(test)]
mod tests;

use crate::app::{
    App,
    render::{
        agents_markdown, print_banner, print_history, render_markdown, status_text, tools_markdown,
    },
};

/// 默认展示的历史条数。
const HISTORY_LIMIT: usize = 20;

/// 处理一条斜杠命令。
///
/// 返回 `false` 表示"退出 REPL"。
pub async fn handle_command(app: &mut App, input: &str) -> anyhow::Result<bool> {
    let mut parts = input.split_whitespace();
    let command = parts.next().unwrap_or_default();

    match command {
        "/quit" | "/exit" | "/q" => return Ok(false),
        "/help" => render_markdown(crate::app::help::HELP),
        "/new" => {
            let session_id = format!("chat-{}", uuid::Uuid::new_v4());
            let session = app
                .root
                .session_manager()
                .get_or_create(&session_id, None)
                .await?;
            app.context = crate::execution::ExecutionContext::new(session);
            app.session_id = session_id;
            println!("new session: {}", app.session_id);
        }
        "/status" => println!("{}", status_text(app)),
        "/agents" => render_markdown(&agents_markdown(app)),
        "/tools" => render_markdown(&tools_markdown(app)),
        "/history" => {
            let limit = parts
                .next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(HISTORY_LIMIT);
            print_history(app, limit);
        }
        "/remember" | "/save" => session::remember(app).await?,
        "/knowledge" => inspect::print_knowledge(app)?,
        "/a2a" => inspect::print_a2a(app)?,
        "/eval" => inspect::print_eval(app),
        "/evolve" => evolution::evolve(app, parts.next()).await?,
        "/evolve-log" => evolution::print_evolution_log(app, parts.next()),
        "/clear" => {
            print!("\x1b[2J\x1b[H");
            crate::app::render::flush()?;
            print_banner(app);
        }
        other => println!("unknown command: {other}. Type /help for help."),
    }

    Ok(true)
}
