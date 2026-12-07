//! 斜杠命令分发测试。
//!
//! 这些测试**真实调用** [`handle_command`]，而不是复制一份解析规则。
//!
//! # 为什么必须真调
//!
//! 解析规则如果只在测试里写一遍，改分发逻辑时两处会漂移，
//! 而漂移不会被任何测试发现——测试仍然全绿，但命令不响应了。
//! 真调用是唯一能保证"分发行为"与"被分发行为"同源的写法。

use std::sync::{Arc, atomic::AtomicBool};

use crate::{
    agent::model::Agent,
    app::commands::handle_command,
    app::{App, Features, evaluation::Evaluator},
    constant::{FINAL_ANSWER_TOOL_NAME, REFLECTION_TOOL_NAME},
    evolution::LiveTree,
    execution::ExecutionContext,
    session::{model::Session, session_manager::InMemorySessionManager},
    tool::{ToolBox, final_answer::FinalAnswerTool, reflection::ReflectionTool},
};

/// 造一个能离线跑命令的 `App`。
///
/// 刻意**不连 LLM、不开数据库、不起 A2A**：
/// 命令分发本身不需要那些能力，缺了它们反而能暴露
/// "某个命令偷偷依赖了不该依赖的东西"。
fn test_app() -> App {
    let session_manager = Arc::new(InMemorySessionManager::new());

    let mut toolbox = ToolBox::new();
    toolbox.insert(Box::new(FinalAnswerTool::<serde_json::Value>::new()));
    toolbox.insert(Box::new(ReflectionTool));
    let toolbox = Arc::new(toolbox);

    let root = Arc::new(
        Agent::new(
            "test-model".to_owned(),
            vec!["你是测试用助手。".to_owned()],
            toolbox.clone(),
        )
        .with_name("assistant".to_owned())
        .with_description("测试根 agent"),
    );

    let session = Session::new("chat-test".to_owned(), None);
    let context = ExecutionContext::new(session);

    let live = LiveTree::new(root.clone(), session_manager.clone(), None)
        .expect("baseline tree should build");

    let evaluator =
        Arc::new(Evaluator::init_with(None, None, false).expect("evaluator should init offline"));

    App {
        model: "test-model".to_owned(),
        session_id: "chat-test".to_owned(),
        root: root.clone(),
        agents: std::collections::HashMap::from([("assistant".to_owned(), root)]),
        context,
        memory: None,
        knowledge: None,
        features: Features::default(),
        a2a_addr: None,
        a2a_peer_names: Vec::new(),
        evaluator,
        one_shot: false,
        live: Arc::new(live),
        evolution_store: None,
        evolution_auto: false,
        evolution_every_turns: 0,
        turns_since_evolution: 0,
        evolution_running: Arc::new(AtomicBool::new(false)),
        customized_prompts: Vec::new(),
    }
}

#[tokio::test]
async fn quit_like_commands_stop_the_repl() {
    for command in ["/quit", "/exit", "/q"] {
        let mut app = test_app();
        assert!(
            !handle_command(&mut app, command).await.unwrap(),
            "{command} 应该让主循环退出"
        );
    }
}

#[tokio::test]
async fn every_other_command_keeps_the_repl_running() {
    // 查询类命令都不该终止主循环——包括未知命令。
    //
    // ⚠️ 这里**不含** `/evolve run` 与 `/remember`：
    // 前者会真的跑一轮评估（要调 LLM、要花 token），后者要调嵌入接口。
    // 这两条各自在自己的测试里用替身覆盖。
    for command in [
        "/help",
        "/status",
        "/agents",
        "/tools",
        "/history",
        "/knowledge",
        "/a2a",
        "/eval",
        "/evolve",
        "/evolve-log",
        "/clear",
        "/definitely-not-a-command",
    ] {
        let mut app = test_app();
        assert!(
            handle_command(&mut app, command).await.unwrap(),
            "{command} 不该让主循环退出"
        );
    }
}

#[tokio::test]
async fn an_empty_input_is_treated_as_an_unknown_command() {
    let mut app = test_app();
    assert!(handle_command(&mut app, "").await.unwrap());
}

#[tokio::test]
async fn new_switches_to_a_fresh_session() {
    let mut app = test_app();
    let original = app.session_id.clone();

    handle_command(&mut app, "/new").await.unwrap();

    assert_ne!(app.session_id, original, "/new 应该换一个新的会话 id");
    assert!(
        app.session_id.starts_with("chat-"),
        "会话 id 应该有 chat- 前缀，实际是 {}",
        app.session_id
    );
    // 新会话必须是空的——旧会话的事件不能串过来。
    assert!(
        app.context.session.events.is_empty(),
        "/new 之后上下文里不该有旧会话的事件"
    );
}

#[tokio::test]
async fn history_limit_falls_back_to_the_default_when_not_a_number() {
    let mut app = test_app();
    // 非法 limit 不能让命令失败——降级到默认值。
    assert!(handle_command(&mut app, "/history abc").await.unwrap());
    assert!(handle_command(&mut app, "/history").await.unwrap());
    assert!(handle_command(&mut app, "/history 5").await.unwrap());
    assert!(handle_command(&mut app, "/history 0").await.unwrap());
}

#[tokio::test]
async fn evolve_accepts_its_subcommands_without_a_subcommand() {
    // `/evolve` 的子命令分发：无参=状态，`run` / `rollback` / `meta` 各走各的。
    // 没有进化仓库时这些都应优雅降级，而不是报错退出。
    //
    // ⚠️ 不含 `/evolve run`：那会真的调 LLM 跑一轮评估。
    for command in ["/evolve", "/evolve rollback", "/evolve meta"] {
        let mut app = test_app();
        assert!(
            handle_command(&mut app, command).await.unwrap(),
            "{command} 应该能正常处理"
        );
    }
}

#[tokio::test]
async fn evolve_log_accepts_an_optional_limit() {
    let mut app = test_app();
    assert!(handle_command(&mut app, "/evolve-log").await.unwrap());
    assert!(handle_command(&mut app, "/evolve-log 10").await.unwrap());
}

#[tokio::test]
async fn the_toolbox_exposes_the_control_flow_tools() {
    let app = test_app();
    let names = app.root.toolbox().names();
    assert!(
        names.contains(&FINAL_ANSWER_TOOL_NAME.to_owned()),
        "工具箱里应该有 final_answer，实际是 {names:?}"
    );
    assert!(
        names.contains(&REFLECTION_TOOL_NAME.to_owned()),
        "工具箱里应该有 reflection，实际是 {names:?}"
    );
}
