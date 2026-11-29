//! 采集层在终端应用里的组装与回合收尾。
//!
//! # 职责边界
//!
//! 这里只做三件事：
//!
//! 1. 进程启动时初始化 OTel 导出器（可选能力，失败只 warning）；
//! 2. 回合结束后把 Transcript 与 Outcome 落成 JSONL；
//! 3. 进程退出前 flush，保证最后一批 span 被送出。
//!
//! **不打分、不判断"好不好"**——那是外部评估框架的事。
//!
//! # 数据流
//!
//! ```text
//!   run_turn()
//!     │
//!     ├─▶ agent 执行（span 树同步形成 → OTLP → Langfuse）
//!     │
//!     └─▶ 回合结束
//!          ├─▶ Transcript ← 会话事件
//!          ├─▶ Outcome   ← 环境终态快照
//!          └─▶ JSONL     → .zephyr/traces/*.jsonl（DeepEval 消费）
//! ```

use std::sync::{Arc, Mutex};

use crate::{
    agent::observer::SharedObserver,
    constant::{EVAL_TRACE_DIR, ZEPHYR_EVAL_TRACE_ENABLED_ENV},
    eval::{
        jsonl::{JsonlTraceWriter, TraceRecord},
        observer::OtelObserver,
        outcome::{OutcomeSnapshot, OutcomeSource},
        telemetry::{Telemetry, TelemetryConfig},
        transcript::TranscriptBuilder,
    },
};

/// 采集层句柄。
///
/// # 为什么用内部可变性
///
/// 采集器需要被 `App` 持有，同时在每个回合结束时被写入。
/// 用 `Arc<Evaluator>` + 内部 `Mutex` 就能同时满足"共享"和"可变"，
/// 不必把 `&mut App` 一路传下去。
///
/// # 生命周期
///
/// ```text
///   Evaluator::init()
///       ├─▶ Telemetry::init()     ── OTLP 导出（可选）
///       └─▶ JsonlTraceWriter     ── JSONL 落盘（可选）
///
///   Evaluator::finish_turn()      ── 每个回合写一行 JSONL
///   Evaluator::shutdown()        ── 进程退出前 flush
/// ```
///
/// # 观测器
///
/// 采集层持有 [`SharedObserver`]——它是**唯一知道 OTel 细节的地方**。
/// agent 树拿到的是同一个共享实例，因此所有 agent 的 span 都落在同一棵树上。
pub struct Evaluator {
    telemetry: Telemetry,
    writer: Mutex<Option<JsonlTraceWriter>>,
    outcome_source: Option<OutcomeSource>,
    observer: SharedObserver,
}

impl Evaluator {
    /// 初始化采集层。
    ///
    /// # 开关
    ///
    /// - `ZEPHYR_OTEL_ENABLED=1` —— 开启 OTLP 导出到 Langfuse；
    /// - `ZEPHYR_EVAL_TRACE_ENABLED=1` —— 开启 JSONL 轨迹落盘。
    ///
    /// 两者都是**可选能力**：没开就什么都不做，不影响正常对话。
    pub fn init(memory_db: Option<&str>, knowledge_db: Option<&str>) -> anyhow::Result<Self> {
        // 配置来源统一在 `TelemetryConfig::from_env()`：三个开关
        // （导出开关 / 内容录制 / 指定 trace id）都在那里读，
        // 避免同一个环境变量在两处各读一遍、各自解析一遍。
        let telemetry_config = TelemetryConfig::from_env();

        let telemetry = match Telemetry::init(telemetry_config) {
            Ok(telemetry) => telemetry,
            Err(error) => {
                eprintln!(
                    "{} OTel 导出未启用: {error:#}",
                    crate::app::render::styled("!", "1;33")
                );
                Telemetry::init(TelemetryConfig {
                    enabled: false,
                    record_content: true,
                    trace_id: None,
                })?
            }
        };

        // 观测器必须在 `Telemetry::init()` **之后**构造：
        // 它捕获的是全局 tracer 的快照，顺序反了会拿到 no-op tracer。
        let observer: SharedObserver = Arc::new(OtelObserver::from_telemetry(&telemetry));

        let writer = if env_flag(ZEPHYR_EVAL_TRACE_ENABLED_ENV, false) {
            match JsonlTraceWriter::new(EVAL_TRACE_DIR) {
                Ok(writer) => {
                    tracing::info!("JSONL trace writer: {}", writer.path().display());
                    Some(writer)
                }
                Err(error) => {
                    eprintln!(
                        "{} JSONL 轨迹落盘未启用: {error:#}",
                        crate::app::render::styled("!", "1;33")
                    );
                    None
                }
            }
        } else {
            None
        };

        let outcome_source = Some(crate::eval::outcome::default_outcome_source(
            memory_db,
            knowledge_db,
        ));

        Ok(Self {
            telemetry,
            writer: Mutex::new(writer),
            outcome_source,
            observer,
        })
    }

    /// 供 agent 树使用的观测器。
    ///
    /// # 注入时机
    ///
    /// 必须在**构造 agent 树之前**拿到——agent 一旦建好，观测器字段就固定了。
    /// 晚一步注入，agent 会带上默认的 `NullObserver`，span 全部消失。
    pub fn observer(&self) -> SharedObserver {
        self.observer.clone()
    }

    /// 遥测是否真的在导出。
    pub fn is_exporting(&self) -> bool {
        self.telemetry.is_exporting()
    }

    /// JSONL 轨迹文件路径（未开启时为 `None`）。
    pub fn trace_path(&self) -> Option<std::path::PathBuf> {
        self.writer
            .lock()
            .ok()
            .and_then(|writer| writer.as_ref().map(|w| w.path().to_path_buf()))
    }

    /// 回合结束后记录一条轨迹。
    ///
    /// # 参数
    ///
    /// - `context`：执行结束后的上下文（提供会话事件与 trace id）。
    /// - `agent_name`：最终回答的 agent 名。
    /// - `success`：本次回合是否成功完成。
    /// - `error`：失败原因。
    /// - `started_at`：回合开始时间（ISO-8601）。
    ///
    /// # 为什么失败也要记
    ///
    /// **失败 trace 是 Badcase 回流的入口**。只记成功轨迹的话，
    /// 评估集就只剩"已经做对的事"，永远长不出回归用例。
    pub fn finish_turn(
        &self,
        context: &crate::agent::context::ExecutionContext,
        agent_name: &str,
        success: bool,
        error: Option<String>,
        started_at: &str,
    ) {
        let Ok(mut guard) = self.writer.lock() else {
            tracing::warn!("JSONL trace writer mutex poisoned");
            return;
        };
        let Some(writer) = guard.as_mut() else {
            return;
        };

        let transcript = TranscriptBuilder::from_events(&context.session.events);

        let outcome = match &self.outcome_source {
            Some(source) => source.capture(),
            None => OutcomeSnapshot::empty(),
        };

        let mut record = TraceRecord::new(
            context.trace_id.clone(),
            context.session.session_id.clone(),
            agent_name.to_owned(),
            transcript,
            outcome,
            Vec::new(),
            None,
            success,
            error,
            started_at.to_owned(),
        );
        record.link_tool_results();

        if let Err(write_error) = writer.write(&record) {
            tracing::warn!("failed to write JSONL trace: {write_error:#}");
        }
    }

    /// 关闭采集层，冲刷未导出的 span。
    pub fn shutdown(&self) {
        self.telemetry.shutdown();
    }
}

impl Drop for Evaluator {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 读取布尔型环境变量。
fn env_flag(name: &str, default: bool) -> bool {
    match std::env::var(name) {
        Ok(value) => {
            let value = value.trim().to_ascii_lowercase();
            match value.as_str() {
                "1" | "true" | "yes" | "on" => true,
                "0" | "false" | "no" | "off" => false,
                _ => default,
            }
        }
        Err(_) => default,
    }
}

/// 供 `App` 持有的共享采集器。
pub type SharedEvaluator = Arc<Evaluator>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_flag_defaults_to_false() {
        // 用一个肯定不存在的环境变量名，避免受进程环境影响。
        assert!(!env_flag("ZEPHYR_TEST_FLAG_THAT_DOES_NOT_EXIST", false));
        assert!(env_flag("ZEPHYR_TEST_FLAG_THAT_DOES_NOT_EXIST", true));
    }

    #[test]
    fn disabled_evaluator_records_nothing() {
        let evaluator = Evaluator::init(None, None).unwrap();
        let context = crate::agent::context::ExecutionContext::new(
            crate::session::model::Session::new("test-session".to_owned(), None),
        );

        // 没有开 `ZEPHYR_EVAL_TRACE_ENABLED` 时 writer 为 None，这里只验证不 panic。
        evaluator.finish_turn(&context, "assistant", true, None, "2026-01-01T00:00:00Z");
    }
}
