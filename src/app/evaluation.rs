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
    env::env_flag,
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
    /// - `ZEPHYR_OTEL_ENABLED=0` —— 关闭 OTLP 导出到 Langfuse；
    /// - `ZEPHYR_EVAL_TRACE_ENABLED=0` —— 关闭 JSONL 轨迹落盘。
    ///
    /// 两者都**默认开启**：采集层是"装了就能用"的能力。
    /// 关闭它们需要显式设成 `0`，而不是"不设就等于关"。
    ///
    /// # 缺配置不报错
    ///
    /// 遥测依赖外部环境（Langfuse 是否在跑、目录是否可写）。
    /// 这类外部依赖不该让主进程起不来——那会把"没配采集层"
    /// 放大成"整个 agent 不可用"。因此这里的失败一律降级：
    /// 打一条 warning，采集层退化成"什么都不记"，对话照常。
    pub fn init(memory_db: Option<&str>, knowledge_db: Option<&str>) -> anyhow::Result<Self> {
        Self::init_with(memory_db, knowledge_db, true)
    }

    /// 初始化采集层，并决定是否把 tracer provider 注册为**全局** provider。
    ///
    /// # 为什么要能跳过全局注册
    ///
    /// `global::set_tracer_provider` 是**进程级单例**。
    /// 测试里若在持有 `OTEL_TEST_LOCK` 的临界区内初始化采集层，
    /// 它会把全局 provider 换成真实 provider；
    /// 并行跑的另一个 OTel 测试正依赖自己装上的测试 provider——
    /// 它的 span 会被导到别人的 exporter 里，断言随机失败。
    ///
    /// 这类"测试之间互相踩"的失败最难查：单独跑永远绿，
    /// 跑全量就偶发红。因此测试用 [`Self::init_with`] 传 `false`，
    /// 只验证采集层逻辑，不动全局状态。
    ///
    /// 生产路径一律走 [`Self::init`]（等价于 `install_global = true`）。
    pub fn init_with(
        memory_db: Option<&str>,
        knowledge_db: Option<&str>,
        install_global: bool,
    ) -> anyhow::Result<Self> {
        // 配置来源统一在 `TelemetryConfig::from_env()`：三个开关
        // （导出开关 / 内容录制 / 指定 trace id）都在那里读，
        // 避免同一个环境变量在两处各读一遍、各自解析一遍。
        let telemetry_config = TelemetryConfig::from_env();

        // `Telemetry::init` 内部已经会把"缺配置/端点不可达"降级成
        // "不导出"，这里的 `Err` 分支只是兜底——真出错了也不该
        // 让整个 agent 起不来。
        let telemetry = match Telemetry::init_with(telemetry_config, install_global) {
            Ok(telemetry) => telemetry,
            Err(error) => {
                eprintln!(
                    "{} OTel 导出未启用: {error:#}",
                    crate::app::render::styled("!", "1;33")
                );
                Telemetry::init_with(
                    TelemetryConfig {
                        enabled: false,
                        record_content: true,
                        trace_id: None,
                    },
                    install_global,
                )?
            }
        };

        // 观测器必须在 `Telemetry::init()` **之后**构造：
        // 它捕获的是全局 tracer 的快照，顺序反了会拿到 no-op tracer。
        let observer: SharedObserver = Arc::new(OtelObserver::from_telemetry(&telemetry));

        let writer = if env_flag(ZEPHYR_EVAL_TRACE_ENABLED_ENV, true) {
            match JsonlTraceWriter::new(EVAL_TRACE_DIR) {
                Ok(writer) => {
                    tracing::info!("JSONL trace writer: {}", writer.path().display());
                    Some(writer)
                }
                Err(error) => {
                    // 目录不可写等原因不该阻断启动：轨迹落盘是附加能力。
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
    /// # 一条轨迹 = 一个回合
    ///
    /// Transcript 只取**本回合**的事件（按 `execution_id` 过滤）。
    /// 会话事件是跨回合累积的，若取整个会话：
    ///
    /// - `input` 会是第一轮的问题，而不是当前这轮的；
    /// - `tools_called` 会累积所有轮次的工具调用；
    /// - `actual_output` 仍能对上，但与 `input` 不属于同一次运行。
    ///
    /// 这会直接污染门禁判定——第二轮的轨迹会声称自己调用了第一轮的工具。
    ///
    /// # 为什么失败也要记
    ///
    /// **失败 trace 是 Badcase 回流的入口**。只记成功轨迹的话，
    /// 评估集就只剩"已经做对的事"，永远长不出回归用例。
    pub fn finish_turn(
        &self,
        context: &crate::execution::ExecutionContext,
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

        let transcript = TranscriptBuilder::from_event_refs(&context.turn_events());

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

        // 执行轨迹与用量：让"跑了多少步 / 换了几个 agent / 花了多少 token"
        // 在 JSONL 里可查。成本由消费方按 model 单价换算。
        record.model = context.model.clone();
        record.input_tokens = context.input_tokens;
        record.output_tokens = context.output_tokens;
        record.total_tokens = context.total_tokens();
        record.estimated_cost_usd =
            crate::eval::cost::estimate_from_env(context.input_tokens, context.output_tokens);
        record.steps = context.total_steps;
        record.transfer_history = context.transfer_history.clone();
        record.genome_id = context.genome_id.clone();
        record.generation = context.generation;
        record.token_breakdown = context.token_breakdown.clone();
        record.latency_ms = chrono::DateTime::parse_from_rfc3339(started_at)
            .map(|started| {
                (chrono::Utc::now() - started.with_timezone(&chrono::Utc))
                    .num_milliseconds()
                    .max(0) as u64
            })
            .unwrap_or(0);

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

/// 供 `App` 持有的共享采集器。
pub type SharedEvaluator = Arc<Evaluator>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_evaluator_records_nothing() {
        // 这条测试**不装全局 provider**：OTel 的全局 provider 是进程级单例，
        // 换成真实 provider 会把并行跑的 OTel 测试的 span 导走，
        // 让它们的断言随机失败。
        let _guard = crate::eval::OTEL_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());

        let evaluator = Evaluator::init_with(None, None, false).unwrap();
        let context = crate::execution::ExecutionContext::new(crate::session::model::Session::new(
            "test-session".to_owned(),
            None,
        ));

        // 没有开 `ZEPHYR_EVAL_TRACE_ENABLED` 时 writer 为 None，这里只验证不 panic。
        evaluator.finish_turn(&context, "assistant", true, None, "2026-01-01T00:00:00Z");
    }
}
