//! 固定 trace id 生成器。
//!
//! SDK 的 `SpanBuilder` **没有**"指定 trace id"的字段——trace id 由
//! provider 的 [`IdGenerator`] 产生。所以外部指定 trace id 的能力
//! 只能通过自定义 [`IdGenerator`] 实现。

use opentelemetry::trace::TraceId;
use opentelemetry_sdk::trace::{IdGenerator, RandomIdGenerator};

/// "第一次生成时用指定值"的 trace id 生成器。
///
/// # 为什么是"一次性"
///
/// `IdGenerator` 是 **provider 级**配置：`new_trace_id()` 在每条新 trace
/// 开始时都会被调用。如果每次都返回同一个值，那么**整个进程的所有 trace
/// 会被合并成一条**，不同会话的数据会混在一起。
///
/// 所以语义是：第一次调用取出配置值（`Mutex<Option<TraceId>>` 的 `take`），
/// 之后回退到随机生成。
///
/// # span id 不受影响
///
/// span id 始终随机——同一 trace 下的 span id 必须互不相同。
#[derive(Debug)]
pub struct FixedTraceIdGenerator {
    /// 一次性取用的配置值。
    fixed: std::sync::Mutex<Option<TraceId>>,
    /// 回退用的随机生成器。
    random: RandomIdGenerator,
}

impl FixedTraceIdGenerator {
    /// 新建一个生成器。第一次取 trace id 时用 `trace_id`。
    pub fn new(trace_id: TraceId) -> Self {
        Self {
            fixed: std::sync::Mutex::new(Some(trace_id)),
            random: RandomIdGenerator::default(),
        }
    }
}

impl IdGenerator for FixedTraceIdGenerator {
    fn new_trace_id(&self) -> TraceId {
        // `take` 是原子的"取旧值并置空"：天然防重入。
        if let Ok(mut guard) = self.fixed.lock()
            && let Some(trace_id) = guard.take()
        {
            return trace_id;
        }
        self.random.new_trace_id()
    }

    fn new_span_id(&self) -> opentelemetry::trace::SpanId {
        self.random.new_span_id()
    }
}

/// 解析 trace id 字符串（32 位十六进制）。
///
/// 非法值返回 `None`：宁可回退到随机 id，也不要让一条坏配置把整个进程带崩。
pub fn parse_trace_id(value: &str) -> Option<TraceId> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    match TraceId::from_hex(trimmed) {
        Ok(trace_id) if trace_id != TraceId::INVALID => Some(trace_id),
        _ => {
            tracing::warn!("invalid trace id '{trimmed}', falling back to a random one");
            None
        }
    }
}
