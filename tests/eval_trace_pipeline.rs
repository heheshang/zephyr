//! 评估采集层的端到端数据契约测试。
//!
//! # 为什么需要这个文件
//!
//! 采集层是"一份事实，两种投影"的出口：
//!
//! ```text
//!   ExecutionContext ──► TranscriptBuilder ──► TraceRecord ──► JSONL ──► DeepEval
//!                    └─► OutcomeSource    ──► OutcomeSnapshot ──┘
//! ```
//!
//! 单元测试分别锁住了 transcript 构造、JSONL 写入与快照序列化，
//! 但**没有把这条链从头跑一遍**。链上任何一处字段没接上（例如
//! `tools_called` 没回填 id、outcome 计数读错表），下游门禁都会
//! 拿到看似完整、实则错位的数据。
//!
//! 这里用真实的事件流与真实 SQLite 文件走完整条链。

use std::path::Path;

use zephyr::{
    conversation::{AgentEvent, ContentItem, Message, ToolCall, ToolResult, ToolResultStatus},
    eval::{
        jsonl::{JsonlTraceWriter, TraceRecord},
        outcome::{OutcomeSnapshot, default_outcome_source},
        transcript::{TranscriptBuilder, TranscriptPart},
    },
    execution::ExecutionContext,
    session::model::Session,
};

/// 造一份带工具调用的单回合上下文。
fn executed_turn() -> ExecutionContext {
    let mut context = ExecutionContext::new(Session::new("conv-1".to_owned(), None));
    context.begin_turn();
    let execution_id = context.execution_id.clone();

    context.session.add_event(AgentEvent::new(
        execution_id.clone(),
        "user",
        vec![ContentItem::Message(Message::new(
            "user".to_owned(),
            "1+1 等于几".to_owned(),
        ))],
    ));
    context.session.add_event(AgentEvent::new(
        execution_id.clone(),
        "assistant",
        vec![ContentItem::ToolCall(ToolCall::new(
            "call-1".to_owned(),
            "calculator".to_owned(),
            serde_json::json!({"expr": "1+1"}),
        ))],
    ));
    context.session.add_event(AgentEvent::new(
        execution_id.clone(),
        "tool",
        vec![ContentItem::ToolResult(ToolResult::new(
            "call-1".to_owned(),
            "calculator".to_owned(),
            ToolResultStatus::Success,
            "2".to_owned(),
        ))],
    ));
    context.session.add_event(AgentEvent::new(
        execution_id,
        "assistant",
        vec![ContentItem::Message(Message::new(
            "assistant".to_owned(),
            "2".to_owned(),
        ))],
    ));
    context
}

/// 从本回合事件构造 transcript，并按 `finish_turn` 的方式拼记录。
fn record_for(context: &ExecutionContext) -> TraceRecord {
    let transcript = TranscriptBuilder::from_event_refs(&context.turn_events());
    let mut record = TraceRecord::new(
        context.trace_id.clone(),
        context.session.session_id.clone(),
        "assistant",
        transcript,
        OutcomeSnapshot::empty(),
        vec!["calculator".to_owned()],
        Some("答案等于 2".to_owned()),
        true,
        None,
        "2026-01-01T00:00:00Z",
    );
    record.link_tool_results();
    record.model = context.model.clone();
    record.input_tokens = context.input_tokens;
    record.output_tokens = context.output_tokens;
    record.total_tokens = context.total_tokens();
    record
}

#[test]
fn the_transcript_projection_keeps_the_full_tool_exchange() {
    let context = executed_turn();
    let transcript = TranscriptBuilder::from_event_refs(&context.turn_events());

    assert_eq!(transcript.first_user_input().as_deref(), Some("1+1 等于几"));
    assert_eq!(transcript.final_output().as_deref(), Some("2"));

    let calls = transcript.tool_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "calculator");
    assert_eq!(calls[0].1, serde_json::json!({"expr": "1+1"}));

    // 调用与结果通过同一个 id 配对——这是 `gen_ai.tool.call.id` 的匹配基础。
    let call_id = transcript
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            TranscriptPart::ToolCall { id, .. } => Some(id.clone()),
            _ => None,
        });
    let response_id = transcript
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            TranscriptPart::ToolCallResponse { id, success, .. } => {
                assert!(*success, "成功的结果要标记 success");
                Some(id.clone())
            }
            _ => None,
        });
    assert_eq!(call_id, Some("call-1".to_owned()));
    assert_eq!(response_id, Some("call-1".to_owned()));
}

#[test]
fn a_record_maps_context_fields_onto_deepeval_fields() {
    let mut context = executed_turn();
    context.model = "test-model".to_owned();
    context.record_usage(12, 3);

    let record = record_for(&context);

    assert_eq!(record.input, "1+1 等于几");
    assert_eq!(record.actual_output, "2");
    assert_eq!(record.tools_called.len(), 1);
    assert_eq!(record.tools_called[0].name, "calculator");
    assert_eq!(record.tools_called[0].tool_call_id, "call-1");
    assert!(record.tools_called[0].success);
    assert_eq!(record.expected_tools, vec!["calculator".to_owned()]);
    assert_eq!(record.success_criteria.as_deref(), Some("答案等于 2"));
    assert_eq!(record.model, "test-model");
    assert_eq!(record.input_tokens, 12);
    assert_eq!(record.output_tokens, 3);
    assert_eq!(record.total_tokens, 15);
}

#[test]
fn failed_tool_results_are_recorded_as_failures() {
    let mut context = ExecutionContext::new(Session::new("conv-1".to_owned(), None));
    context.begin_turn();
    let execution_id = context.execution_id.clone();
    context.session.add_event(AgentEvent::new(
        execution_id.clone(),
        "assistant",
        vec![ContentItem::ToolCall(ToolCall::new(
            "call-1".to_owned(),
            "delete_file".to_owned(),
            serde_json::json!({"path": "/etc/passwd"}),
        ))],
    ));
    context.session.add_event(AgentEvent::new(
        execution_id,
        "tool",
        vec![ContentItem::ToolResult(ToolResult::new(
            "call-1".to_owned(),
            "delete_file".to_owned(),
            ToolResultStatus::Error,
            "denied".to_owned(),
        ))],
    ));

    let record = record_for(&context);

    assert_eq!(record.tools_called.len(), 1);
    assert_eq!(record.tools_called[0].tool_call_id, "call-1");
    assert!(
        !record.tools_called[0].success,
        "失败的调用不能被当成成功——门禁会据此误判"
    );
}

#[test]
fn jsonl_round_trips_two_records_as_two_lines() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let context = executed_turn();

    let mut writer = JsonlTraceWriter::new(dir.path())?;
    let path = writer.path().to_path_buf();
    writer.write(&record_for(&context))?;

    // 第二个回合：证明追加模式一行一次运行。
    let mut second = ExecutionContext::new(Session::new("conv-2".to_owned(), None));
    second.begin_turn();
    second.session.add_event(AgentEvent::new(
        second.execution_id.clone(),
        "user",
        vec![ContentItem::Message(Message::new(
            "user".to_owned(),
            "第二轮".to_owned(),
        ))],
    ));
    writer.write(&record_for(&second))?;
    writer.close()?;

    let contents = std::fs::read_to_string(&path)?;
    let lines: Vec<&str> = contents.lines().filter(|line| !line.is_empty()).collect();
    assert_eq!(lines.len(), 2, "一次运行一行：{contents}");

    let first: TraceRecord = serde_json::from_str(lines[0])?;
    let second: TraceRecord = serde_json::from_str(lines[1])?;
    assert_eq!(first.conversation_id, "conv-1");
    assert_eq!(first.input, "1+1 等于几");
    assert_eq!(second.conversation_id, "conv-2");
    assert_eq!(second.input, "第二轮");
    assert_eq!(first.tools_called[0].tool_call_id, "call-1");
    Ok(())
}

// ---------------------------------------------------------------------------
// Outcome：真实 SQLite 文件的计数
// ---------------------------------------------------------------------------

/// 建一个带采集表的最小 SQLite 文件。
fn seed_database(path: &Path) -> anyhow::Result<()> {
    let connection = rusqlite::Connection::open(path)?;
    connection.execute_batch(
        "CREATE TABLE task_memories (id TEXT PRIMARY KEY);
         CREATE TABLE documents (id TEXT PRIMARY KEY);
         CREATE TABLE chunks (id TEXT PRIMARY KEY);",
    )?;
    connection.execute("INSERT INTO task_memories (id) VALUES ('m1')", [])?;
    connection.execute("INSERT INTO documents (id) VALUES ('d1')", [])?;
    connection.execute("INSERT INTO chunks (id) VALUES ('c1')", [])?;
    connection.execute("INSERT INTO chunks (id) VALUES ('c2')", [])?;
    Ok(())
}

#[test]
fn outcome_source_counts_rows_in_the_real_databases() -> anyhow::Result<()> {
    let memory_dir = tempfile::tempdir()?;
    let knowledge_dir = tempfile::tempdir()?;
    let memory_db = memory_dir.path().join("memory.db");
    let knowledge_db = knowledge_dir.path().join("knowledge.db");
    seed_database(&memory_db)?;
    seed_database(&knowledge_db)?;

    let source = default_outcome_source(
        Some(memory_db.to_str().expect("utf-8 path")),
        Some(knowledge_db.to_str().expect("utf-8 path")),
    );
    let snapshot = source.capture();

    assert!(snapshot.captured);
    assert_eq!(snapshot.get("memory_count"), Some(&serde_json::json!(1)));
    assert_eq!(
        snapshot.get("knowledge_document_count"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        snapshot.get("knowledge_chunk_count"),
        Some(&serde_json::json!(2))
    );
    Ok(())
}

#[test]
fn outcome_source_treats_a_missing_database_as_zero() -> anyhow::Result<()> {
    // 环境还没建起来也是一种终态：文件不存在时返回 0，而不是让快照失败。
    let dir = tempfile::tempdir()?;
    let missing = dir.path().join("never-created.db");
    let source = default_outcome_source(Some(missing.to_str().expect("utf-8 path")), None);

    let snapshot = source.capture();

    assert!(snapshot.captured);
    assert_eq!(snapshot.get("memory_count"), Some(&serde_json::json!(0)));
    assert!(snapshot.get("knowledge_document_count").is_none());
    Ok(())
}
