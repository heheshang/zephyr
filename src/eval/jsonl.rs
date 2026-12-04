//! JSONL 轨迹落盘 —— DeepEval 的输入契约。
//!
//! # 为什么同时落 OTLP 和 JSONL
//!
//! 两个下游消费的是**同一份事实的两种投影**：
//!
//! ```text
//!   Transcript ──┬── OTLP ──▶ Langfuse：线上 Judge / Badcase 固化
//!                └── JSONL ─▶ DeepEval：CI 确定性门禁 / pass^k
//! ```
//!
//! OTLP 是给**人看**的（trace 树、时间线、延迟），适合发现"哪里慢"、
//! "哪一步错了"。JSONL 是给**机器读**的（一行一次运行、字段扁平），
//! 适合断言"工具调对了吗"、"终态对了吗"。
//!
//! # 一行包含什么
//!
//! | 字段                     | 对应 DeepEval 概念        |
//! |--------------------------|--------------------------|
//! | `input`                  | `LLMTestCase.input`      |
//! | `actual_output`          | `LLMTestCase.actual_output` |
//! | `tools_called`           | `LLMTestCase.tools_called` |
//! | `expected_tools`         | `LLMTestCase.expected_tools` |
//! | `outcome_snapshot`       | 终态断言的输入           |
//! | `success_criteria`       | 终态验收条件             |
//!
//! # success_criteria 而不是 expected_trajectory
//!
//! 回归用例必须携带**终态验收条件**，而不是"应该按什么顺序调什么工具"。
//! 前者稳定，后者会随着实现演进不断失效——修复的是 agent 的实现，
//! 而验收条件保持不变。

use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    eval::{outcome::OutcomeSnapshot, transcript::Transcript},
    execution::TokenBreakdown,
};

/// 一次运行的 JSONL 记录。
///
/// # 字段命名对齐 DeepEval
///
/// `tools_called` 与 `expected_tools` 直接对应 DeepEval 的
/// `LLMTestCase.tools_called` / `LLMTestCase.expected_tools`，
/// 这样构造 `LLMTestCase` 时不需要字段名映射表。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TraceRecord {
    /// 本次运行的唯一 id（与 OTel trace id 对应）。
    pub trace_id: String,
    /// 会话 id。
    pub conversation_id: String,
    /// 执行中的 agent 名。
    pub agent_name: String,
    /// 本次运行使用的模型名（模型路由后取最后执行的 agent）。
    #[serde(default)]
    pub model: String,
    /// 本回合累计输入 token。
    #[serde(default)]
    pub input_tokens: u64,
    /// 本回合累计输出 token。
    #[serde(default)]
    pub output_tokens: u64,
    /// 输入 + 输出 token。成本由消费方按模型单价换算。
    #[serde(default)]
    pub total_tokens: u64,
    /// 估算成本（美元）。只有显式配置了单价时才有值。
    #[serde(default)]
    pub estimated_cost_usd: Option<f64>,
    /// 本回合实际执行的步骤数（跨 agent 转移累计）。
    #[serde(default)]
    pub steps: usize,
    /// 转移路径，例如 `assistant -> math`。
    #[serde(default)]
    pub transfer_history: Vec<String>,
    /// 用户输入。
    pub input: String,
    /// 最终输出。
    pub actual_output: String,
    /// 实际调用的工具（按顺序）。
    pub tools_called: Vec<ToolCallRecord>,
    /// 期望调用的工具。由评测用例声明，可为空。
    #[serde(default)]
    pub expected_tools: Vec<String>,
    /// 环境终态快照。
    pub outcome_snapshot: OutcomeSnapshot,
    /// 终态验收条件。
    ///
    /// 回归用例的核心断言。描述"任务完成后环境应该是什么样"，
    /// 而不是"应该按什么顺序调什么工具"。
    #[serde(default)]
    pub success_criteria: Option<String>,
    /// 完整轨迹。
    pub transcript: Transcript,
    /// 本次运行是否成功结束。
    pub success: bool,
    /// 失败原因（成功时为空）。
    #[serde(default)]
    pub error: Option<String>,
    /// 起始时间（ISO-8601）。
    pub started_at: String,
    /// 端到端耗时（毫秒）。旧轨迹没有该字段时按 0 读。
    #[serde(default)]
    pub latency_ms: u64,
    /// 本次运行使用的进化基因 id。
    #[serde(default)]
    pub genome_id: String,
    /// 基因代数。
    #[serde(default)]
    pub generation: u64,
    /// token 结构（估算）：指令/记忆/策略/历史/工具调用/结果/schema。
    #[serde(default)]
    pub token_breakdown: TokenBreakdown,
}

/// 一次工具调用的记录。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolCallRecord {
    /// 工具名。
    pub name: String,
    /// 入参。
    pub arguments: serde_json::Value,
    /// 调用 id。
    pub tool_call_id: String,
    /// 执行是否成功。
    pub success: bool,
}

impl TraceRecord {
    /// 从 Transcript 与 Outcome 拼装一条记录。
    ///
    /// # 参数
    ///
    /// - `trace_id`：与 OTel trace id 对应，便于两边对账。
    /// - `conversation_id`：会话标识。
    /// - `agent_name`：执行中的 agent。
    /// - `transcript`：完整轨迹。
    /// - `outcome`：环境终态快照。
    /// - `expected_tools`：期望工具列表（评测用例声明）。
    /// - `success_criteria`：终态验收条件。
    /// - `success`：本次运行是否成功结束。
    /// - `error`：失败原因。
    /// - `started_at`：起始时间。
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        trace_id: impl Into<String>,
        conversation_id: impl Into<String>,
        agent_name: impl Into<String>,
        transcript: Transcript,
        outcome: OutcomeSnapshot,
        expected_tools: Vec<String>,
        success_criteria: Option<String>,
        success: bool,
        error: Option<String>,
        started_at: impl Into<String>,
    ) -> Self {
        let tools_called = transcript
            .tool_calls()
            .into_iter()
            .map(|(name, arguments)| ToolCallRecord {
                name,
                arguments,
                tool_call_id: String::new(),
                success: true,
            })
            .collect();

        let input = transcript.first_user_input().unwrap_or_default();
        let actual_output = transcript.final_output().unwrap_or_default();

        Self {
            trace_id: trace_id.into(),
            conversation_id: conversation_id.into(),
            agent_name: agent_name.into(),
            model: String::new(),
            input_tokens: 0,
            output_tokens: 0,
            total_tokens: 0,
            estimated_cost_usd: None,
            steps: 0,
            transfer_history: Vec::new(),
            input,
            actual_output,
            tools_called,
            expected_tools,
            outcome_snapshot: outcome,
            success_criteria,
            transcript,
            success,
            error,
            started_at: started_at.into(),
            latency_ms: 0,
            genome_id: String::new(),
            generation: 0,
            token_breakdown: TokenBreakdown::default(),
        }
    }

    /// 用 Transcript 的工具调用填充 `tool_call_id` 与成功标记。
    ///
    /// Transcript 里工具调用和结果是分开的两条消息，这里把它们配对：
    /// 调用 id 从调用侧取，成功标记从结果侧取。
    pub fn link_tool_results(&mut self) {
        let mut results: BTreeMap<String, bool> = BTreeMap::new();
        for message in &self.transcript.messages {
            for part in &message.parts {
                if let crate::eval::transcript::TranscriptPart::ToolCallResponse {
                    id,
                    success,
                    ..
                } = part
                {
                    results.insert(id.clone(), *success);
                }
            }
        }

        let mut calls: Vec<(String, bool)> = Vec::new();
        for message in &self.transcript.messages {
            for part in &message.parts {
                if let crate::eval::transcript::TranscriptPart::ToolCall { id, .. } = part {
                    calls.push((id.clone(), results.get(id).copied().unwrap_or(true)));
                }
            }
        }

        // 按调用出现顺序回填。
        for (record, call) in self.tools_called.iter_mut().zip(calls.iter()) {
            record.tool_call_id = call.0.clone();
            record.success = call.1;
        }
    }
}

/// JSONL 轨迹写入器。
///
/// # 为什么用追加模式
///
/// CI 里同一份代码要跑 k 次（pass^k 稳定性门禁），每次追加一行。
/// 追加模式天然满足这个需求；覆盖模式反而会让 k 次运行互相抹掉。
pub struct JsonlTraceWriter {
    path: PathBuf,
    file: File,
}

impl JsonlTraceWriter {
    /// 在指定目录下创建写入器。
    ///
    /// 文件名带时间戳与随机后缀，避免多次运行互相覆盖。
    pub fn new(dir: impl AsRef<Path>) -> anyhow::Result<Self> {
        let dir = dir.as_ref();
        std::fs::create_dir_all(dir)?;

        let path = dir.join(format!(
            "trace-{}-{}.jsonl",
            chrono::Utc::now().format("%Y%m%dT%H%M%S"),
            uuid::Uuid::new_v4().simple()
        ));

        let file = OpenOptions::new().create(true).append(true).open(&path)?;

        Ok(Self { path, file })
    }

    /// 轨迹文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 追加一条记录。
    pub fn write(&mut self, record: &TraceRecord) -> anyhow::Result<()> {
        let line = serde_json::to_string(record)?;
        writeln!(self.file, "{line}")?;
        // 每行写完就刷盘：CI 可能紧接着读这个文件。
        self.file.flush()?;
        Ok(())
    }

    /// 关闭并落盘。
    pub fn close(mut self) -> anyhow::Result<()> {
        self.file.flush()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{
        AgentEvent, ContentItem, Message, ToolCall, ToolResult, ToolResultStatus,
    };
    use crate::eval::transcript::{TranscriptBuilder, TranscriptPart};

    fn sample_transcript() -> Transcript {
        let events = vec![
            AgentEvent::new(
                "exec-1",
                "user",
                vec![ContentItem::Message(Message::new(
                    "user".to_owned(),
                    "1+1 等于几".to_owned(),
                ))],
            ),
            AgentEvent::new(
                "exec-1",
                "assistant",
                vec![ContentItem::ToolCall(ToolCall::new(
                    "call-1".to_owned(),
                    "calculator".to_owned(),
                    serde_json::json!({"expr": "1+1"}),
                ))],
            ),
            AgentEvent::new(
                "exec-1",
                "assistant",
                vec![ContentItem::ToolResult(ToolResult::new(
                    "call-1".to_owned(),
                    "calculator".to_owned(),
                    ToolResultStatus::Success,
                    "2".to_owned(),
                ))],
            ),
            AgentEvent::new(
                "exec-1",
                "assistant",
                vec![ContentItem::Message(Message::new(
                    "assistant".to_owned(),
                    "2".to_owned(),
                ))],
            ),
        ];
        TranscriptBuilder::from_events(&events)
    }

    #[test]
    fn record_exposes_deepeval_facing_fields() {
        let record = TraceRecord::new(
            "trace-1",
            "conv-1",
            "assistant",
            sample_transcript(),
            OutcomeSnapshot::empty(),
            vec!["calculator".to_owned()],
            Some("记忆库新增 1 条记录".to_owned()),
            true,
            None,
            "2026-01-01T00:00:00Z",
        );

        assert_eq!(record.input, "1+1 等于几");
        assert_eq!(record.actual_output, "2");
        assert_eq!(record.tools_called.len(), 1);
        assert_eq!(record.tools_called[0].name, "calculator");
        assert_eq!(record.expected_tools, vec!["calculator".to_owned()]);
        assert_eq!(
            record.success_criteria,
            Some("记忆库新增 1 条记录".to_owned())
        );
    }

    #[test]
    fn link_tool_results_fills_ids_and_success_flags() {
        let mut record = TraceRecord::new(
            "trace-1",
            "conv-1",
            "assistant",
            sample_transcript(),
            OutcomeSnapshot::empty(),
            vec![],
            None,
            true,
            None,
            "2026-01-01T00:00:00Z",
        );

        record.link_tool_results();

        assert_eq!(record.tools_called[0].tool_call_id, "call-1");
        assert!(record.tools_called[0].success);
    }

    #[test]
    fn writer_appends_one_json_object_per_line() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = JsonlTraceWriter::new(dir.path()).unwrap();
        let path = writer.path().to_path_buf();

        let record = TraceRecord::new(
            "trace-1",
            "conv-1",
            "assistant",
            sample_transcript(),
            OutcomeSnapshot::empty(),
            vec![],
            None,
            true,
            None,
            "2026-01-01T00:00:00Z",
        );
        writer.write(&record).unwrap();
        writer.write(&record).unwrap();
        writer.close().unwrap();

        let content = std::fs::read_to_string(path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2);
        for line in lines {
            let parsed: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(parsed["trace_id"], "trace-1");
        }
    }

    #[test]
    fn failed_tool_call_is_marked_unsuccessful_after_linking() {
        let events = vec![
            AgentEvent::new(
                "exec-1",
                "assistant",
                vec![ContentItem::ToolCall(ToolCall::new(
                    "call-9".to_owned(),
                    "bash_tool".to_owned(),
                    serde_json::json!({}),
                ))],
            ),
            AgentEvent::new(
                "exec-1",
                "assistant",
                vec![ContentItem::ToolResult(ToolResult::new(
                    "call-9".to_owned(),
                    "bash_tool".to_owned(),
                    ToolResultStatus::Error,
                    "boom".to_owned(),
                ))],
            ),
        ];
        let transcript = TranscriptBuilder::from_events(&events);

        let mut record = TraceRecord::new(
            "trace-2",
            "conv-2",
            "assistant",
            transcript,
            OutcomeSnapshot::empty(),
            vec![],
            None,
            false,
            Some("boom".to_owned()),
            "2026-01-01T00:00:00Z",
        );
        record.link_tool_results();

        assert!(!record.tools_called[0].success);
        assert_eq!(record.tools_called[0].tool_call_id, "call-9");
    }

    #[test]
    fn transcript_part_serialization_keeps_genai_type_tag() {
        let part = TranscriptPart::ToolCall {
            id: "call-1".to_owned(),
            name: "calculator".to_owned(),
            arguments: serde_json::json!({"expr": "1+1"}),
        };
        let value = serde_json::to_value(&part).unwrap();

        assert_eq!(value["type"], "tool_call");
        assert_eq!(value["id"], "call-1");
    }
}
