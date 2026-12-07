//! 长期记忆（事实 + 策略规则）的端到端测试。
//!
//! # 为什么需要这个文件
//!
//! `memory/` 下已有一些单元测试，但缺两条真正会出事的链路：
//!
//! 1. **任务事实的检索排序与脏数据回退**：库里有一条 embedding 损坏时，
//!    不能整次检索失败，也不能把它当 0 分混进结果；
//! 2. **策略规则注入**：规则要按 agent 分桶、以 instructions 身份出现，
//!    而且注入回调的缓存不能让"别的 agent 的规则"漏进来。
//!
//! 这两条都不需要 LLM 或网络，因此可以完整跑真实 SQLite。

use std::sync::Arc;

use zephyr::{
    agent::callback::before_llm_callback::{
        BeforeLlmCallback, strategy_injection::StrategyInjectionCallback,
    },
    conversation::{ContentItem, Message},
    llm::llm_request::LlmRequest,
    memory::{
        prompt::STRATEGY_INJECTION_HEADER, store::TaskMemoryStore, strategy::StrategyRule,
        strategy_manager::StrategyRuleManager, strategy_store::StrategyRuleStore,
        task_memory::TaskMemory,
    },
    session::model::Session,
};

fn memory(summary: &str, answer: &str) -> TaskMemory {
    TaskMemory {
        task_summary: summary.to_owned(),
        approach: "used calculator".to_owned(),
        final_answer: answer.to_owned(),
        is_correct: true,
        error_analysis: None,
    }
}

// ---------------------------------------------------------------------------
// 任务事实
// ---------------------------------------------------------------------------

#[test]
fn facts_are_ranked_by_cosine_similarity() -> anyhow::Result<()> {
    let store = TaskMemoryStore::open(":memory:")?;

    store.add("near", &memory("圆的面积怎么算", "78.5"), &[1.0, 0.0, 0.0])?;
    store.add("far", &memory("苹果有多少种", "很多"), &[0.0, 1.0, 0.0])?;

    let results = store.query(&[0.9, 0.1, 0.0], 5)?;

    assert_eq!(results.len(), 2);
    assert_eq!(results[0].1.task_summary, "圆的面积怎么算");
    assert!(
        results[0].0 > results[1].0,
        "相似度必须降序排列：{} vs {}",
        results[0].0,
        results[1].0
    );
    Ok(())
}

#[test]
fn top_k_zero_returns_nothing_without_touching_the_database() -> anyhow::Result<()> {
    let store = TaskMemoryStore::open(":memory:")?;
    store.add("m1", &memory("任意", "任意"), &[1.0])?;

    assert!(store.query(&[1.0], 0)?.is_empty());
    Ok(())
}

#[test]
fn a_corrupt_embedding_is_skipped_instead_of_failing_the_query() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("memory.db");
    let store = TaskMemoryStore::open(path.to_str().expect("utf-8 path"))?;
    store.add("good", &memory("正常记录", "1"), &[1.0, 0.0])?;

    // 绕过 store 直接写一条坏 embedding：模拟旧版本或磁盘损坏。
    {
        let connection = rusqlite::Connection::open(&path)?;
        connection.execute(
            "INSERT INTO task_memories
             (id, task_summary, approach, final_answer, is_correct, error_analysis,
              embedding_text, embedding, created_at)
             VALUES ('bad', '损坏记录', 'x', '0', 1, NULL, 'Task: 损坏记录', 'not-json', 0)",
            [],
        )?;
    }

    let results = store.query(&[1.0, 0.0], 5)?;

    // 坏数据被跳过，好数据照常返回——不能整次检索失败。
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].1.task_summary, "正常记录");
    Ok(())
}

#[test]
fn the_embedding_text_is_the_task_summary() {
    let mem = memory("圆的面积怎么算", "78.5");
    assert_eq!(mem.to_embedding_text(), "Task: 圆的面积怎么算");
}

#[test]
fn a_fact_round_trips_through_json() -> anyhow::Result<()> {
    let mem = TaskMemory {
        task_summary: "任务".to_owned(),
        approach: "方法".to_owned(),
        final_answer: "答案".to_owned(),
        is_correct: false,
        error_analysis: Some("错因".to_owned()),
    };

    let json = serde_json::to_string(&mem)?;
    let parsed: TaskMemory = serde_json::from_str(&json)?;

    assert_eq!(parsed.task_summary, mem.task_summary);
    assert!(!parsed.is_correct);
    assert_eq!(parsed.error_analysis.as_deref(), Some("错因"));
    Ok(())
}

// ---------------------------------------------------------------------------
// 策略规则注入
// ---------------------------------------------------------------------------

fn manager_with_rules(
    rules: &[(&str, &str, &str)],
) -> anyhow::Result<(tempfile::TempDir, Arc<StrategyRuleManager>)> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("strategy.db");
    {
        let store = StrategyRuleStore::open(&path)?;
        for (index, (agent, rule, scope)) in rules.iter().enumerate() {
            store.add(
                &format!("r{index}"),
                &StrategyRule::new(*agent, *rule, *scope),
                &[1.0, 0.0],
            )?;
        }
    }
    let manager = StrategyRuleManager::new(
        path.to_str().expect("utf-8 path"),
        "chat-model",
        "embedding-model",
    )?;
    Ok((dir, Arc::new(manager)))
}

fn request_with_system(marker: Option<&str>) -> LlmRequest {
    let contents = match marker {
        Some(agent) => vec![ContentItem::Message(Message::new(
            "system".to_owned(),
            format!("[agent: {agent}]"),
        ))],
        None => vec![ContentItem::Message(Message::new(
            "user".to_owned(),
            "帮我算一下".to_owned(),
        ))],
    };
    LlmRequest::new(Vec::new(), contents)
}

#[tokio::test]
async fn rules_are_injected_as_instructions_for_their_agent() -> anyhow::Result<()> {
    let (_dir, manager) = manager_with_rules(&[("math", "先验算再作答", "多步算术")])?;
    let callback = StrategyInjectionCallback::new(manager, "math");

    let mut request = request_with_system(Some("math"));
    let mut session = Session::new("s1".to_owned(), None);
    callback.before_llm_call(&mut session, &mut request).await;

    assert_eq!(request.instructions.len(), 1, "规则应注入一条 instruction");
    let injected = &request.instructions[0];
    assert!(injected.contains(STRATEGY_INJECTION_HEADER), "{injected}");
    assert!(injected.contains("先验算再作答"), "{injected}");
    // 规则以「指令」出现，而不是包在参考片段标签里。
    assert!(!injected.contains("<PAST_EXPERIENCES>"), "{injected}");
    Ok(())
}

#[tokio::test]
async fn rules_are_never_injected_into_another_agent() -> anyhow::Result<()> {
    let (_dir, manager) = manager_with_rules(&[("math", "先验算再作答", "多步算术")])?;
    let callback = StrategyInjectionCallback::new(manager, "math");

    // 请求里标记的是 coder：缓存里拿到的是 math 的规则，必须拒绝注入。
    let mut request = request_with_system(Some("coder"));
    let mut session = Session::new("s1".to_owned(), None);
    callback.before_llm_call(&mut session, &mut request).await;

    assert!(
        request.instructions.is_empty(),
        "数学 agent 的经验不该进 coder 的提示词"
    );
    Ok(())
}

#[tokio::test]
async fn a_request_without_an_agent_marker_uses_the_bound_agent() -> anyhow::Result<()> {
    let (_dir, manager) = manager_with_rules(&[("math", "先验算再作答", "多步算术")])?;
    let callback = StrategyInjectionCallback::new(manager, "math");

    let mut request = request_with_system(None);
    let mut session = Session::new("s1".to_owned(), None);
    callback.before_llm_call(&mut session, &mut request).await;

    assert_eq!(request.instructions.len(), 1);
    Ok(())
}

#[tokio::test]
async fn an_agent_without_rules_gets_no_instruction() -> anyhow::Result<()> {
    let (_dir, manager) = manager_with_rules(&[("math", "先验算再作答", "多步算术")])?;
    let callback = StrategyInjectionCallback::new(manager, "researcher");

    let mut request = request_with_system(Some("researcher"));
    let mut session = Session::new("s1".to_owned(), None);
    callback.before_llm_call(&mut session, &mut request).await;

    assert!(
        request.instructions.is_empty(),
        "没有规则就不该注入任何东西"
    );
    Ok(())
}

#[tokio::test]
async fn instructions_for_renders_the_header_and_all_active_rules() -> anyhow::Result<()> {
    let (_dir, manager) = manager_with_rules(&[
        ("math", "先验算", "多步算术"),
        ("math", "写清单位", "应用题"),
        ("coder", "先读接口定义", "接口开发"),
    ])?;

    let math = manager
        .instructions_for("math")?
        .expect("数学 agent 有规则");
    assert!(math.starts_with(STRATEGY_INJECTION_HEADER), "{math}");
    assert!(math.contains("先验算"));
    assert!(math.contains("写清单位"));
    assert!(!math.contains("先读接口定义"), "规则必须按 agent 分桶");

    assert!(manager.instructions_for("researcher")?.is_none());
    Ok(())
}
