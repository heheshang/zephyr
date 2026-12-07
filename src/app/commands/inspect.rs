//! 查询类命令：`/knowledge` `/a2a` `/eval`。

use crate::{app::App, constant::A2A_CARD_PATH};

/// 列出知识库里的文档。
///
/// 知识库可以被 Agent 通过 `add_knowledge` 写入，运维视角需要能确认
/// "库里现在到底有哪些资料"。
pub fn print_knowledge(app: &App) -> anyhow::Result<()> {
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
            doc.id.chars().take(8).collect::<String>(),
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
pub fn print_a2a(app: &App) -> anyhow::Result<()> {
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
pub fn print_eval(app: &App) {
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
