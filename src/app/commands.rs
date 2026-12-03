//! 斜杠命令处理。
//!
//! 命令分三类：
//!
//! - **查询类**（`/status` `/agents` `/tools` `/history` `/knowledge` `/a2a`）——只读；
//! - **变更类**（`/new` `/remember` `/clear`）——改会话状态；
//! - **控制类**（`/quit`）——返回 `false` 让主循环退出。

use crate::{
    app::{
        App,
        render::{
            agents_markdown, print_banner, print_history, render_markdown, status_text,
            tools_markdown,
        },
    },
    constant::A2A_CARD_PATH,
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
            app.context = crate::agent::context::ExecutionContext::new(session);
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
        "/remember" | "/save" => remember(app).await?,
        "/knowledge" => print_knowledge(app)?,
        "/a2a" => print_a2a(app)?,
        "/eval" => print_eval(app),
        "/improve" => print_improve()?,
        "/clear" => {
            print!("\x1b[2J\x1b[H");
            crate::app::render::flush()?;
            print_banner(app);
        }
        other => println!("unknown command: {other}. Type /help for help."),
    }

    Ok(true)
}

/// 把当前会话提取为长期记忆。
async fn remember(app: &mut App) -> anyhow::Result<()> {
    let Some(memory) = &app.memory else {
        println!("long-term memory is disabled");
        return Ok(());
    };

    println!("extracting long-term memory...");
    match memory.save(&app.context.session.events).await {
        Ok(Some(id)) => println!("saved memory: {id}"),
        Ok(None) => println!("nothing saved (duplicate, empty, or extraction failed)"),
        Err(err) => println!("memory save failed: {err:#}"),
    }
    Ok(())
}

/// 列出知识库里的文档。
///
/// 知识库可以被 Agent 通过 `add_knowledge` 写入，运维视角需要能确认
/// "库里现在到底有哪些资料"。
fn print_knowledge(app: &App) -> anyhow::Result<()> {
    let Some(knowledge) = &app.knowledge else {
        println!("knowledge base is disabled");
        return Ok(());
    };

    let documents = knowledge.list_documents()?;
    let total_chunks = knowledge.total_chunks()?;
    if documents.is_empty() {
        println!("knowledge base is empty ({total_chunks} chunks)");
        return Ok(());
    }

    println!(
        "knowledge base: {} documents, {total_chunks} chunks",
        documents.len()
    );
    for doc in documents {
        let source = if doc.source.is_empty() {
            String::new()
        } else {
            format!(" — {}", doc.source)
        };
        println!(
            "  [{}] {}{} ({} chars)",
            &doc.id[..doc.id.len().min(8)],
            doc.title,
            source,
            doc.content.chars().count()
        );
    }

    Ok(())
}

/// 打印 A2A 集成状态。
///
/// 运维视角需要知道两件事：
/// - 本机对外暴露了什么（服务端地址 + Agent Card 地址）；
/// - 本机能向谁委派活儿（已接入的远端 peer）。
fn print_a2a(app: &App) -> anyhow::Result<()> {
    println!("== A2A 服务端 ==");
    match &app.a2a_addr {
        Some(addr) => {
            println!("  状态      : 运行中");
            println!("  监听      : {addr}");
            println!("  Agent Card: {addr}{A2A_CARD_PATH}");
            println!("  JSON-RPC  : {addr}/rpc");
            // 用 `a2a_auth_enabled` 而不是裸的 `features.a2a_auth`——
            // 服务端没起时说"已启用鉴权"是误导。横幅用的是同一个方法，
            // 两处说法必须一致。
            println!(
                "  鉴权      : {}",
                if app.features.a2a_auth_enabled(app.a2a_addr.as_ref()) {
                    "已启用（Bearer Token）"
                } else {
                    "未启用"
                }
            );
        }
        None => {
            if app.one_shot {
                println!("  状态      : 未启动（一次性模式：进程退出即结束，无需对外暴露）");
            } else {
                println!("  状态      : 未启动");
            }
        }
    }

    println!("\n== 已接入的远端 A2A agent ==");
    if app.a2a_peer_names.is_empty() {
        println!("  (无)");
    } else {
        for name in &app.a2a_peer_names {
            println!("  · {name}");
        }
    }

    println!("\n配置: ZEPHYR_A2A_HOST / ZEPHYR_A2A_PORT / ZEPHYR_A2A_PEERS");

    Ok(())
}

/// 打印评估采集层状态。
///
/// 运维视角需要确认"采集层是否在工作"：
/// - OTLP 是否在导出（导出失败会让 Langfuse 侧看不到 trace）；
/// - JSONL 轨迹文件写到哪里（DeepEval 的输入）。
fn print_eval(app: &App) {
    println!("== 评估采集层 ==");

    let exporting = app.evaluator.is_exporting();
    println!(
        "  OTLP 导出 : {}",
        if exporting {
            "已开启（span → Langfuse）"
        } else {
            "未开启（凭据缺失或已用 ZEPHYR_OTEL_ENABLED=0 关闭）"
        }
    );

    match app.evaluator.trace_path() {
        Some(path) => println!("  JSONL 轨迹: {}", path.display()),
        None => {
            println!("  JSONL 轨迹: 未开启（目录不可写或已用 ZEPHYR_EVAL_TRACE_ENABLED=0 关闭）")
        }
    }

    println!("\n采集层只产出 Transcript 与 Outcome；评分与门禁由外部框架负责：");
    println!("  · Langfuse — 线上 Judge 评分、Badcase 固化");
    println!("  · DeepEval — CI 确定性门禁、pass^k 稳定性门禁");
}

/// 打印改进层状态。
///
/// # 为什么只读
///
/// 这个命令**不触发**改进循环。改进循环要调 LLM、要跑评估，
/// 是有成本也有副作用的动作——不该被一条随手敲的命令触发。
///
/// 触发改进循环应该有明确的入口（下一期的 CLI 子命令），
/// 并且默认**不自动提升**。
fn print_improve() -> anyhow::Result<()> {
    println!("== RSI 改进层 ==");

    let store = crate::app::improve_runner::open_store(crate::constant::IMPROVE_DB);
    let Some(store) = store else {
        println!("  状态仓库: 不可用（.zephyr/improve.db 打不开）");
        return Ok(());
    };

    let defaults = crate::app::prompts::defaults();
    println!("  状态仓库: {}", crate::constant::IMPROVE_DB);

    for key in defaults.keys() {
        let target = crate::improve::EditableTarget::prompt(key);
        match store.active_version(&target)? {
            Some(active) => println!(
                "  {key}: 第 {} 版（提案 {}，生效于 {}）",
                active.version, active.proposal_id, active.activated_at
            ),
            None => println!("  {key}: 使用内置默认提示词"),
        }
    }

    let evidence_count = crate::improve::load_all_evidence(
        crate::constant::EVAL_REGRESSION_CASES,
        crate::constant::EVAL_KNOWN_BAD_CASES,
    )?
    .len();
    println!("  可用证据: {evidence_count} 条");
    println!(
        "  判定脚本: {}",
        if crate::improve::feedback::gate_available(crate::constant::IMPROVE_GATE_SCRIPT) {
            crate::constant::IMPROVE_GATE_SCRIPT
        } else {
            "(缺失——改进循环无法评估)"
        }
    );

    println!("\n改进循环默认不自动提升：评估通过的候选需要人工确认后才会生效。");
    println!(
        "  promotion 门槛: {}",
        if crate::improve::PromotionGate::new().is_available() {
            "可用（三档判定：accept / needs_more_evidence / reject）"
        } else {
            "(缺失——无法做 promotion 门槛判定)"
        }
    );

    // 元改进（第四期）：改进机制自身的生效状态。
    if let Some(meta_store) =
        crate::app::improve_runner::open_meta_store(crate::constant::IMPROVE_DB)
    {
        println!("\n== 改进机制自身 ==");
        for (label, target) in [
            (
                "提案提示词",
                crate::improve::MetaTarget::proposal_prompt("default"),
            ),
            ("预算轮数", crate::improve::MetaTarget::budget("default")),
        ] {
            match meta_store.active_version(&target)? {
                Some(active) => println!(
                    "  {label}: 第 {} 版（提案 {}，生效于 {}）",
                    active.version, active.proposal_id, active.activated_at
                ),
                None => println!("  {label}: 使用内置默认值"),
            }
        }
        println!("  元改进一律需人工确认——改进机制不能自己给自己发奖牌。");
    }

    Ok(())
}
