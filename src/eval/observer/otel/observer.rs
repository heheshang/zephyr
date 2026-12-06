//! `OtelObserver`：`AgentObserver` 的 OpenTelemetry 实现。

use std::sync::Arc;

use opentelemetry::trace::{Span as _, TraceContextExt, Tracer};
use opentelemetry::{Context as OtelContext, KeyValue};

use crate::{
    constant::ZEPHYR_TRACER_NAME,
    eval::{genai, observer::otel::sink::OtelSpanSink},
    execution::ObserverContext,
    observation::{AgentObserver, AgentScope, ChatScope, ToolScope},
};

/// OTel 观测器：把运行时事件翻译成 OTel span。
///
/// # 字段
///
/// - `tracer`：全局 tracer 的快照。**必须在 `Telemetry::init()` 之后**构造，
///   否则拿到的会是 no-op tracer。
/// - `record_content`：是否录制 `gen_ai.input.messages` / `gen_ai.output.messages`。
pub struct OtelObserver {
    tracer: Arc<opentelemetry::global::BoxedTracer>,
    record_content: bool,
}

impl OtelObserver {
    /// 构造一个 OTel 观测器。
    ///
    /// # 参数
    ///
    /// - `record_content`：是否录制完整输入/输出消息。
    ///   默认 `true`：内容录制是 LLM-as-Judge 评分的前提，
    ///   关掉它在线评估环节会直接失效。
    pub fn new(record_content: bool) -> Self {
        Self {
            tracer: Arc::new(opentelemetry::global::tracer(ZEPHYR_TRACER_NAME)),
            record_content,
        }
    }

    /// 从 `Telemetry` 句柄构造（读取它的 `record_content` 开关）。
    pub fn from_telemetry(telemetry: &crate::eval::telemetry::Telemetry) -> Self {
        Self::new(telemetry.record_content())
    }

    /// 建 span，并算出"父上下文 + 新 span"的新上下文。
    ///
    /// # 返回
    ///
    /// `(新上下文, trace id)`。新上下文里已经带上了新 span，
    /// 后续 chat / tool 挂在它下面就是正确的父子关系。
    fn start_span(
        &self,
        ctx: &ObserverContext,
        name: &'static str,
        attributes: Vec<KeyValue>,
    ) -> (OtelContext, String) {
        let parent = ctx
            .downcast_ref::<OtelContext>()
            .cloned()
            .unwrap_or_default();

        let mut span = self.tracer.start_with_context(name, &parent);
        span.set_attributes(attributes);

        let span_context = span.span_context().clone();
        let trace_id = if span_context.trace_id() == opentelemetry::trace::TraceId::INVALID {
            // 未启用 OTel 导出时 global tracer 是 no-op，它的 trace id 是全零的
            // 无效值。此时退回本地派生 id，避免"看起来像真的却永远对不上"。
            String::new()
        } else {
            span_context.trace_id().to_string()
        };

        (parent.with_span(span), trace_id)
    }
}

impl AgentObserver for OtelObserver {
    fn start_agent(
        &self,
        ctx: &mut ObserverContext,
        session_id: &str,
        agent_name: &str,
    ) -> AgentScope {
        let attributes = genai::build_agent_span(session_id, agent_name);
        let (child_context, trace_id) = self.start_span(
            ctx,
            genai::operation_span_name(genai::GenAiOperation::InvokeAgent),
            attributes,
        );

        // 写回：后续 chat / tool 挂在 agent span 之下。
        *ctx = ObserverContext::with_inner(child_context.clone());

        // trace id 为空说明后端是 no-op（未启用 OTel 导出），
        // 退回本地派生 id。
        let trace_id = if trace_id.is_empty() {
            crate::observation::local_trace_id(session_id)
        } else {
            trace_id
        };

        AgentScope::new(
            Box::new(OtelSpanSink::new(child_context, self.record_content)),
            trace_id,
        )
    }

    fn start_chat(&self, ctx: &ObserverContext, model: &str, input: &str) -> ChatScope {
        let attributes =
            genai::build_inference_span(model, self.record_content.then_some(input), None, None);
        let (child_context, _trace_id) = self.start_span(
            ctx,
            genai::operation_span_name(genai::GenAiOperation::Chat),
            attributes,
        );

        ChatScope::new(Box::new(OtelSpanSink::new(
            child_context,
            self.record_content,
        )))
    }

    fn start_tool(
        &self,
        ctx: &ObserverContext,
        call_id: &str,
        name: &str,
        arguments: &serde_json::Value,
    ) -> ToolScope {
        let attributes =
            genai::build_tool_span(call_id, name, arguments, None, self.record_content);
        let (child_context, _trace_id) = self.start_span(
            ctx,
            genai::operation_span_name(genai::GenAiOperation::ExecuteTool),
            attributes,
        );

        ToolScope::new(Box::new(OtelSpanSink::new(
            child_context,
            self.record_content,
        )))
    }
}
