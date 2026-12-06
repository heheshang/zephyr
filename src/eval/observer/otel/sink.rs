//! `OtelSpanSink`：`ScopeSink` 的 OpenTelemetry 实现。

use opentelemetry::trace::{Span as _, Status, TraceContextExt};
use opentelemetry::{Context as OtelContext, KeyValue};

use crate::{
    eval::{genai, observer::otel::content::root_span_content_attributes},
    execution::AgentStatus,
    observation::{AgentOutcome, ScopeSink},
};

/// OTel 版的作用域 sink：持有一个带 span 的上下文，按需设置属性 / 状态，然后结束。
///
/// # 为什么持有 `OtelContext` 而不是 span 本身
///
/// `Context` 内部是 `Arc<SynchronizedSpan>`，克隆是共享的。所以 sink 与
/// [`crate::observation::ObserverContext`] 拿到的是**同一个 span**——sink 补的
/// 属性会出现在同一个 span 上，父上下文里的 span 也能被正常看到。
pub struct OtelSpanSink {
    context: Option<OtelContext>,
    record_content: bool,
}

impl OtelSpanSink {
    /// 构造一个 sink。
    pub fn new(context: OtelContext, record_content: bool) -> Self {
        Self {
            context: Some(context),
            record_content,
        }
    }
}

impl ScopeSink for OtelSpanSink {
    fn end(&mut self) {
        let Some(context) = self.context.as_ref() else {
            return;
        };
        context.span().end();
        // take 掉：重复结束是幂等的，但不必依赖后端的幂等性。
        self.context = None;
    }

    fn set_status(&mut self, status: AgentStatus, error: Option<&anyhow::Error>) {
        let Some(context) = self.context.as_ref() else {
            return;
        };
        let span = context.span();

        match error {
            Some(error) => {
                // 失败 span：status = ERROR + error.type。
                span.set_status(Status::Error {
                    description: format!("{error:#}").into(),
                });
                span.set_attributes(genai::build_error_span_attributes(error));
            }
            None => {
                // 只有"确实完成"才标 Ok；待审批（PendingConfirmation）
                // 不算完成，状态保持 Unset。
                if matches!(status, AgentStatus::Complete) {
                    span.set_status(Status::Ok);
                }
            }
        }
    }

    fn set_tool_error(&mut self, description: &str) {
        let Some(context) = self.context.as_ref() else {
            return;
        };
        let span = context.span();
        // 工具失败时 span 标记为 ERROR，让外部框架能识别异常路径。
        span.set_status(Status::Error {
            description: description.to_owned().into(),
        });
        span.set_attributes(vec![genai::error_type("tool_execution_failed")]);
    }

    fn record_agent_content(&mut self, outcome: &AgentOutcome<'_>) {
        if !self.record_content {
            return;
        }
        let Some(context) = self.context.as_ref() else {
            return;
        };

        context.span().set_attributes(root_span_content_attributes(
            outcome.context,
            outcome.output,
            outcome.error.is_some(),
        ));
    }

    fn record_chat_output(&mut self, output: Option<&str>, usage: Option<(u32, u32)>) {
        if !self.record_content {
            return;
        }
        let Some(context) = self.context.as_ref() else {
            return;
        };

        context
            .span()
            .set_attributes(genai::build_inference_output(output, usage));
    }

    fn record_tool_result(&mut self, result: &str) {
        if !self.record_content {
            return;
        }
        let Some(context) = self.context.as_ref() else {
            return;
        };

        context
            .span()
            .set_attributes(vec![genai::tool_call_result(result)]);
    }
}
