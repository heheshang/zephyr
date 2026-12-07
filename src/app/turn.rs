//! 执行一个用户回合。
//!
//! # 一个回合是什么
//!
//! 一次用户输入 → agent 循环（想 → 做 → 看结果）→ 最终答案。
//! 期间可能夹杂**工具审批**：agent 请求执行危险工具时暂停，
//! 等用户确认后继续。
//!
//! # 状态机
//!
//! ```text
//!   用户输入
//!     │
//!     ▼
//!   run_in_context()
//!     │
//!     ├── Complete ──────────────▶ 打印答案，保存会话，结束
//!     │
//!     ├── PendingConfirmation ───▶ 询问用户 → 写确认结果 → 继续跑
//!     │        ▲                          │
//!     │        └──────────────────────────┘
//!     │
//!     └── Error ─────────────────▶ 中断
//! ```

use std::{
    collections::HashMap,
    io,
    io::Write,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::{
    agent::{
        context::ExecutionContext,
        model::{Agent, AgentStatus},
        runtime::push_user_message,
        tool_confirmation::{ToolConfirmation, set_tool_confirmations},
    },
    app::{App, render::styled},
    execution::{SharedTokenSink, TokenSink},
};

/// 审批轮次上限。
///
/// 防止"确认一次又请求一次"的无限循环把会话卡死。
const MAX_APPROVAL_ROUNDS: usize = 5;

/// 执行一个回合。
pub async fn run_turn(app: &mut App, input: String) -> anyhow::Result<()> {
    // 回显用户输入。
    //
    // 库层（`src/agent/`）不打印任何东西——终端回显属于应用层职责。
    // 这样 `zephyr` 既能当终端程序跑，也能安静地嵌进服务或测试。
    println!("\n{}", styled(&format!("you> {input}"), "1;36"));

    // 进化在回合边界生效：先看仓库里是否有更新版本，再取一次快照。
    // 整个回合（包括工具审批续跑）固定使用这份快照，避免中途换版本。
    if let Err(error) = app.live.refresh() {
        tracing::warn!("evolution refresh failed: {error:#}");
    }
    let snapshot = app.live.current();
    app.root = snapshot.root.clone();
    app.agents = snapshot.agents.clone();
    app.context.genome_id = snapshot.genome_id.clone();
    app.context.generation = snapshot.generation;
    crate::session::cost::set_cost_config(&mut app.context.session, &snapshot.genome.cost);
    let defaults = crate::app::prompts::defaults();
    app.customized_prompts = snapshot
        .genome
        .agents
        .iter()
        .filter_map(|(name, gene)| {
            let default = defaults.get(name)?;
            (default != &gene.instructions.join("\n\n")).then(|| name.clone())
        })
        .collect();

    // 每个用户回合都是新的一次执行：预算与路径统一在上下文里复位。
    //
    // 顺序很重要：`begin_turn()` 会换新的 `execution_id`，
    // 而事件按 `execution_id` 归属回合。因此**必须先复位再推进用户消息**，
    // 否则这条用户消息会落在上一回合的 execution_id 上，
    // 本回合的 transcript 就会丢掉用户输入。
    app.context.begin_turn();
    push_user_message(&mut app.context, &input);

    // 终端回合默认启用流式输出：模型吐 token 的过程直接可见。
    // 需要完整 Markdown 渲染时可设 `ZEPHYR_STREAMING=0`。
    let streaming = crate::env::env_flag(crate::constant::ZEPHYR_STREAMING_ENABLED_ENV, true);
    let token_sink = streaming.then(|| Arc::new(TerminalTokenSink::new()));
    if let Some(sink) = &token_sink {
        app.context.token_sink = Some(SharedTokenSink::new(sink.clone()));
    }

    let started_at = chrono::Utc::now().to_rfc3339();

    // 执行失败也要留下轨迹：失败 trace 是 Badcase 回流的入口。
    let mut result = match app.root.run_in_context(app.context.clone()).await {
        Ok(result) => result,
        Err(error) => {
            app.evaluator.finish_turn(
                &app.context,
                app.root.name(),
                false,
                Some(format!("{error:#}")),
                &started_at,
            );
            return Err(error);
        }
    };
    let mut approval_rounds = 0;

    loop {
        match result.status {
            AgentStatus::Complete => {
                let speaker = current_speaker(&result.context, &app.root);

                if let Some(output) = result.output {
                    let text = output_text(&output);
                    let streamed = token_sink
                        .as_ref()
                        .map(|sink| sink.streamed_text())
                        .unwrap_or_default();
                    let already_rendered =
                        !streamed.trim().is_empty() && streamed.trim() == text.trim();

                    if already_rendered {
                        // 流式已经把同一段文字打出来了，别再重复渲染一遍。
                        println!();
                    } else {
                        render_answer(&speaker, &text);
                    }
                }

                app.context = result.context;
                app.root
                    .session_manager()
                    .save(app.context.session.clone())
                    .await?;

                // 采集层收尾：把本次回合的 Transcript + Outcome 落成 JSONL。
                app.evaluator
                    .finish_turn(&app.context, &speaker, true, None, &started_at);

                // 全自动进化：后台跑，不阻塞当前回合。
                app.schedule_evolution_if_due();

                return Ok(());
            }
            AgentStatus::PendingConfirmation => {
                approval_rounds += 1;
                if approval_rounds > MAX_APPROVAL_ROUNDS {
                    anyhow::bail!("too many tool approval rounds");
                }

                let active = active_agent(&result.context, &app.root, &app.agents);
                let confirmations = prompt_confirmations(&result.context)?;
                let mut context = result.context;
                set_tool_confirmations(&mut context.session, &confirmations)?;

                result = active.run_in_context(context).await?;
            }
            AgentStatus::Error => anyhow::bail!("agent stopped with an error"),
        }
    }
}

/// 把最终输出转成终端文本。
///
/// 字符串原样返回；结构化输出用 JSON 代码块包一层，
/// 避免模型给出的对象被终端压成一行看不清。
fn output_text(output: &serde_json::Value) -> String {
    match output {
        serde_json::Value::String(text) => text.clone(),
        other => format!(
            "```json\n{}\n```",
            serde_json::to_string_pretty(other).unwrap_or_default()
        ),
    }
}

/// 打印最终答案。
fn render_answer(speaker: &str, text: &str) {
    println!();
    println!("{}", styled(&format!("{speaker}>"), "1;32"));
    crate::app::render::render_markdown(text);
}

/// 终端流式接收端。
///
/// 只在**第一次拿到 token** 时打印 `agent>` 前缀，避免工具调用步骤
/// 也吐一个空前缀。`on_agent_start` 会切换当前 agent 并清空本轮文本，
/// 这样回合结束时可以判断"最终答案是否已经流式打印过"。
#[derive(Debug, Default)]
struct TerminalTokenSink {
    agent: Mutex<String>,
    started: AtomicBool,
    streamed: Mutex<String>,
}

impl TerminalTokenSink {
    fn new() -> Self {
        Self::default()
    }

    fn streamed_text(&self) -> String {
        self.streamed
            .lock()
            .map(|text| text.clone())
            .unwrap_or_default()
    }
}

impl TokenSink for TerminalTokenSink {
    fn on_agent_start(&self, agent_name: &str) {
        if let Ok(mut agent) = self.agent.lock() {
            *agent = agent_name.to_owned();
        }
        if let Ok(mut text) = self.streamed.lock() {
            text.clear();
        }
        self.started.store(false, Ordering::SeqCst);
    }

    fn has_emitted(&self) -> bool {
        self.started.load(Ordering::SeqCst)
    }

    fn on_token(&self, delta: &str) {
        if !self.started.swap(true, Ordering::SeqCst) {
            let agent = self
                .agent
                .lock()
                .map(|agent| agent.clone())
                .unwrap_or_default();
            print!("\n{}> ", styled(&agent, "1;32"));
        }

        print!("{delta}");
        let _ = io::stdout().flush();

        if let Ok(mut text) = self.streamed.lock() {
            text.push_str(delta);
        }
    }
}

/// 找出当前实际在跑的 agent。
///
/// 转移发生后，最后一条转移路径的终点就是当前执行者。
/// 路径的解析统一交给 [`ExecutionContext::last_transfer_target`]，
/// 这里不再重复拆字符串。
fn active_agent(
    context: &ExecutionContext,
    root: &Arc<Agent>,
    agents: &HashMap<String, Arc<Agent>>,
) -> Arc<Agent> {
    context
        .last_transfer_target()
        .and_then(|name| agents.get(name))
        .cloned()
        .unwrap_or_else(|| root.clone())
}

/// 当前回合的"发言人"名字。
///
/// 转移发生后，答案是子 agent 给的——署名应该写子 agent 而不是根助手，
/// 否则用户看到"assistant>"却不知道实际是谁在答。
fn current_speaker(context: &ExecutionContext, root: &Agent) -> String {
    context
        .last_transfer_target()
        .unwrap_or_else(|| root.name())
        .to_owned()
}

/// 逐个询问用户是否批准待执行的工具调用。
///
/// 支持 `[y]` 批准、`[n]` 拒绝、`[a]` 全部批准。
fn prompt_confirmations(context: &ExecutionContext) -> anyhow::Result<Vec<ToolConfirmation>> {
    let pending = &context.session.pending_tool_calls;
    if pending.is_empty() {
        return Ok(Vec::new());
    }

    println!("\n{}", styled("tool approval required", "1;33"));
    let mut approve_all = false;
    let mut confirmations = Vec::with_capacity(pending.len());

    for call in pending {
        let approved = if approve_all {
            true
        } else {
            println!("{}", call.confirmation_message);
            print!("[y] approve  [n] deny  [a] approve all: ");
            io::stdout().flush()?;

            let mut reply = String::new();
            if io::stdin().read_line(&mut reply)? == 0 {
                false
            } else {
                match reply.trim().to_lowercase().as_str() {
                    "y" | "yes" => true,
                    "a" | "all" => {
                        approve_all = true;
                        true
                    }
                    _ => false,
                }
            }
        };

        confirmations.push(ToolConfirmation {
            tool_call_id: call.tool_call_id.clone(),
            reason: Some(if approved {
                "approved in terminal".to_owned()
            } else {
                "denied in terminal".to_owned()
            }),
            approved,
            modified_arguments: None,
        });
    }

    Ok(confirmations)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::model::Session;

    fn root() -> Arc<Agent> {
        Arc::new(
            Agent::new(
                "test-model".to_owned(),
                vec![],
                Arc::new(crate::tool::ToolBox::new()),
            )
            .with_name("assistant".to_owned()),
        )
    }

    #[test]
    fn a_plain_string_is_rendered_as_is() {
        let output = serde_json::json!("最终答案");
        assert_eq!(output_text(&output), "最终答案");
    }

    #[test]
    fn structured_output_is_wrapped_in_a_json_code_block() {
        // 结构化输出直接打印会挤成一行，终端里没法读。
        let output = serde_json::json!({"answer": 42});
        let text = output_text(&output);
        assert!(text.starts_with("```json\n"), "{text}");
        assert!(text.ends_with("\n```"), "{text}");
        assert!(text.contains("\"answer\": 42"), "{text}");
    }

    #[test]
    fn without_a_transfer_the_root_agent_speaks() {
        let context = ExecutionContext::new(Session::new("s1".to_owned(), None));
        let root = root();
        assert_eq!(current_speaker(&context, &root), "assistant");
        assert!(Arc::ptr_eq(
            &active_agent(&context, &root, &HashMap::new()),
            &root
        ));
    }

    #[test]
    fn after_a_transfer_the_target_agent_speaks() {
        // 转移后答案是子 agent 给的，署名不能还是根助手。
        let mut context = ExecutionContext::new(Session::new("s1".to_owned(), None));
        context.record_transfer("assistant", "math");

        let root = root();
        let math = Arc::new(
            Agent::new(
                "test-model".to_owned(),
                vec![],
                Arc::new(crate::tool::ToolBox::new()),
            )
            .with_name("math".to_owned()),
        );
        let agents = HashMap::from([("math".to_owned(), math.clone())]);

        assert_eq!(current_speaker(&context, &root), "math");
        assert!(Arc::ptr_eq(&active_agent(&context, &root, &agents), &math));
    }

    #[test]
    fn an_unknown_transfer_target_still_names_the_target_but_runs_the_root() {
        // 路径记录与 agent 表不一致时，署名按事实（路径）来，
        // 执行只能回退到根助手，不能 panic。
        let mut context = ExecutionContext::new(Session::new("s1".to_owned(), None));
        context.record_transfer("assistant", "ghost");

        let root = root();
        assert_eq!(current_speaker(&context, &root), "ghost");
        assert!(Arc::ptr_eq(
            &active_agent(&context, &root, &HashMap::new()),
            &root
        ));
    }
}
