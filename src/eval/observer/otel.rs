//! `OtelObserver`：`AgentObserver` 的 OpenTelemetry 实现。
//!
//! # 职责
//!
//! 这是**整个项目里唯一知道 `opentelemetry` 细节的编排相关模块**。
//! `src/agent/` 里的代码只认识 [`AgentObserver`] 契约。
//!
//! # span 树形状
//!
//! ```text
//!   invoke_agent（根 span，或转移时的子 span）
//!     ├── chat（推理 span）
//!     ├── execute_tool（工具 span）
//!     └── invoke_agent（转移给子 agent 时，仍是子节点）
//! ```
//!
//! `chat` 与 `execute_tool` 是**兄弟**（都挂在当前 agent span 之下），
//! 这与重构前的形状完全一致。
//!
//! # 父子关系怎么保证
//!
//! OTel 的父子关系默认走**线程局部**的"当前 span"。本项目的 agent 循环是
//! `async` 的——线程在 await 点被调度走之后，"当前 span"就不再指向正确的
//! 父节点。症状是 trace 树碎成一片平铺的 span，而**没有任何报错**。
//!
//! 所以这里**显式**传递父上下文：每次建 span 时都从 [`ObserverContext`] 里
//! 取出父上下文，建好之后把新上下文写回去。
//!
//! # span 的持有方式
//!
//! 建好 span 之后，span 被塞进 `opentelemetry::Context`（`with_span`）。
//! `Context` 是 `Clone` 的，内部是 `Arc`，所以**上下文和 sink 拿到的是同一个 span**：
//! sink 通过 `Context::span()` 拿到 `SpanRef`，随时可以补属性 / 设状态 / 结束。

use std::sync::Arc;

use opentelemetry::trace::{Span as _, Status, TraceContextExt, Tracer};
use opentelemetry::{Context as OtelContext, KeyValue};

use crate::{
    agent::{
        model::AgentStatus,
        observer::{
            AgentObserver, AgentOutcome, AgentScope, ChatScope, ObserverContext, ScopeSink,
            ToolScope,
        },
    },
    constant::ZEPHYR_TRACER_NAME,
    eval::genai,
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
            crate::agent::observer::local_trace_id(session_id)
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

/// OTel 版的作用域 sink：持有一个带 span 的上下文，按需设置属性 / 状态，然后结束。
///
/// # 为什么持有 `OtelContext` 而不是 span 本身
///
/// `Context` 内部是 `Arc<SynchronizedSpan>`，克隆是共享的。所以 sink 与
/// [`ObserverContext`] 拿到的是**同一个 span**——sink 补的属性会出现在
/// 同一个 span 上，父上下文里的 span 也能被正常看到。
struct OtelSpanSink {
    context: Option<OtelContext>,
    record_content: bool,
}

impl OtelSpanSink {
    fn new(context: OtelContext, record_content: bool) -> Self {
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

/// 构造根 span 的输入/输出消息属性。
///
/// # 内容来源
///
/// 直接从**会话事件流**重建，而不是从子 span 里"拼"：
/// 事件流是唯一的事实来源，且它已经包含了工具调用与结果，
/// 用它重建出来的 Transcript 与 JSONL 轨迹完全一致——
/// 这样 OTLP 与 JSONL 两个投影不会出现"说法不一"。
///
/// # 为什么失败时也要回填
///
/// 失败 trace 是 Badcase 回流的入口。如果失败时不记录已发生的
/// 对话，Badcase 里就只剩一个错误消息，**没有任何可供归因的证据**。
fn root_span_content_attributes(
    context: &crate::agent::context::ExecutionContext,
    output: Option<&serde_json::Value>,
    failed: bool,
) -> Vec<KeyValue> {
    let transcript =
        crate::eval::transcript::TranscriptBuilder::from_events(&context.session.events);

    let input_json = serde_json::to_string(
        &transcript
            .messages
            .iter()
            .filter(|message| message.role == "user")
            .collect::<Vec<_>>(),
    )
    .unwrap_or_else(|_| "[]".to_owned());

    // 输出优先取最终答案；失败时退回到最后一条 assistant 消息，
    // 保证"跑了一半"的轨迹也能看出 agent 当时在做什么。
    let output_messages = match output {
        Some(value) => {
            let text = match value {
                serde_json::Value::String(text) => text.clone(),
                other => serde_json::to_string(other).unwrap_or_default(),
            };
            vec![serde_json::json!({
                "role": "assistant",
                "parts": [{ "type": "text", "content": text }]
            })]
        }
        None => {
            if failed {
                transcript
                    .messages
                    .iter()
                    .rev()
                    .find(|message| message.role == "assistant")
                    .map(|message| {
                        vec![serde_json::to_value(message).unwrap_or(serde_json::Value::Null)]
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            }
        }
    };

    let output_json = serde_json::to_string(&output_messages).unwrap_or_else(|_| "[]".to_owned());

    genai::build_agent_content(Some(&input_json), Some(&output_json))
}

#[cfg(test)]
mod tests {
    use opentelemetry::trace::SpanId;
    use opentelemetry_sdk::trace::{
        InMemorySpanExporter, InMemorySpanExporterBuilder, SdkTracerProvider, SimpleSpanProcessor,
    };

    use super::*;
    use crate::agent::observer::ObserverContext;

    /// 串行化 OTel 测试的锁。
    ///
    /// `opentelemetry::global::set_tracer_provider` 设置的是**进程级全局单例**。
    /// 多个测试并行跑时，后设的 provider 会顶掉先设的，导致某个测试的 span
    /// 被导出到别人的 exporter 里——断言随机失败。
    ///
    /// 所以这里用一把静态锁把"设置 provider + 跑断言"整个临界区串起来。
    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// 拿到锁并安装测试 provider，返回 (guard, provider, exporter)。
    ///
    /// guard 必须活到测试结束——它保证 provider 不会被别的测试换掉。
    fn test_provider() -> (
        std::sync::MutexGuard<'static, ()>,
        SdkTracerProvider,
        InMemorySpanExporter,
    ) {
        let guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let exporter = InMemorySpanExporterBuilder::new().build();
        let provider = SdkTracerProvider::builder()
            .with_span_processor(SimpleSpanProcessor::new(exporter.clone()))
            .build();
        // 让 global tracer 指向测试 provider。
        opentelemetry::global::set_tracer_provider(provider.clone());
        (guard, provider, exporter)
    }

    /// 从收集到的 span 找一个 span 的父 span。
    fn parent_of<'a>(
        spans: &'a [opentelemetry_sdk::trace::SpanData],
        child: &opentelemetry_sdk::trace::SpanData,
    ) -> Option<&'a opentelemetry_sdk::trace::SpanData> {
        let parent_id = child.parent_span_id;
        if parent_id == SpanId::INVALID {
            return None;
        }
        spans
            .iter()
            .find(|span| span.span_context.span_id() == parent_id)
    }

    #[test]
    fn observer_nests_chat_and_tool_under_the_agent_span() {
        let (_guard, provider, exporter) = test_provider();

        let observer = OtelObserver::new(true);
        let mut ctx = ObserverContext::default();

        let mut agent_scope = observer.start_agent(&mut ctx, "conv-1", "assistant");

        let mut chat = observer.start_chat(&ctx, "qwen-plus", "[]");
        chat.finish(Some("[]"), Some((10, 5)), None);

        let mut tool = observer.start_tool(&ctx, "call-1", "calculator", &serde_json::json!({}));
        tool.finish("2", false);

        agent_scope.finish(&AgentOutcome {
            context: &crate::agent::context::ExecutionContext::default(),
            output: Some(&serde_json::json!("done")),
            error: None,
            status: AgentStatus::Complete,
        });

        provider.force_flush().unwrap();
        let spans = exporter.get_finished_spans().unwrap();

        assert_eq!(spans.len(), 3, "应该收集到 3 个 span");

        let chat_data = spans.iter().find(|s| s.name == "chat").expect("chat span");
        let tool_data = spans
            .iter()
            .find(|s| s.name == "execute_tool")
            .expect("execute_tool span");
        let root_data = spans
            .iter()
            .find(|s| s.name == "invoke_agent")
            .expect("invoke_agent span");

        assert_eq!(
            parent_of(&spans, chat_data).map(|s| s.name.as_ref()),
            Some("invoke_agent"),
            "chat 的父节点应该是 invoke_agent"
        );
        assert_eq!(
            parent_of(&spans, tool_data).map(|s| s.name.as_ref()),
            Some("invoke_agent"),
            "execute_tool 的父节点应该是 invoke_agent"
        );
        assert!(
            parent_of(&spans, root_data).is_none(),
            "invoke_agent 应该是根 span"
        );

        // 同一棵树的 span 共享 trace id。
        let trace_ids: std::collections::HashSet<_> = spans
            .iter()
            .map(|span| span.span_context.trace_id())
            .collect();
        assert_eq!(trace_ids.len(), 1);
    }

    #[test]
    fn record_content_off_omits_message_attributes() {
        let (_guard, provider, exporter) = test_provider();

        let observer = OtelObserver::new(false);
        let mut ctx = ObserverContext::default();

        let mut agent_scope = observer.start_agent(&mut ctx, "conv-1", "assistant");
        let mut chat = observer.start_chat(&ctx, "qwen-plus", "[{\"role\":\"user\"}]");
        chat.finish(Some("[]"), Some((10, 5)), None);
        agent_scope.finish(&AgentOutcome {
            context: &crate::agent::context::ExecutionContext::default(),
            output: Some(&serde_json::json!("done")),
            error: None,
            status: AgentStatus::Complete,
        });

        provider.force_flush().unwrap();
        let spans = exporter.get_finished_spans().unwrap();

        for span in &spans {
            for attribute in &span.attributes {
                assert!(
                    attribute.key.as_str() != "gen_ai.input.messages"
                        && attribute.key.as_str() != "gen_ai.output.messages",
                    "关闭内容录制时不应出现消息属性，实际有 {}",
                    attribute.key.as_str()
                );
            }
        }
    }

    #[test]
    fn tool_failure_marks_the_span_as_error() {
        let (_guard, provider, exporter) = test_provider();

        let observer = OtelObserver::new(true);
        let ctx = ObserverContext::default();

        let mut tool = observer.start_tool(&ctx, "call-1", "calculator", &serde_json::json!({}));
        tool.finish("boom", true);

        provider.force_flush().unwrap();
        let spans = exporter.get_finished_spans().unwrap();
        let tool_data = spans
            .iter()
            .find(|s| s.name == "execute_tool")
            .expect("execute_tool span");

        assert!(
            matches!(tool_data.status, Status::Error { .. }),
            "工具失败的 span 应该是 ERROR，实际是 {:?}",
            tool_data.status
        );
        assert!(
            tool_data
                .attributes
                .iter()
                .any(|a| a.key.as_str() == "error.type"),
            "失败 span 必须带 error.type"
        );
    }

    #[test]
    fn transferred_agent_nests_under_the_calling_agent() {
        // 转移场景：子 agent 的 span 必须是调用方 span 的**后代**，
        // 而不是新的根。这一条最容易在重构中悄悄坏掉——
        // 坏掉时没有任何报错，只是 trace 树形状变了。
        let (_guard, provider, exporter) = test_provider();

        let observer = OtelObserver::new(true);
        let mut ctx = ObserverContext::default();

        // 根 agent。
        let mut root_scope = observer.start_agent(&mut ctx, "conv-1", "assistant");

        // 转移给子 agent：写回后的 ctx 已经指向 root span，
        // 子 agent 的 start_agent 因此会挂到 root 之下。
        let mut child_scope = observer.start_agent(&mut ctx, "conv-1", "math");

        // 子 agent 的 chat 挂在子 agent span 之下。
        let mut chat = observer.start_chat(&ctx, "qwen-plus", "[]");
        chat.finish(Some("[]"), None, None);

        child_scope.finish(&AgentOutcome {
            context: &crate::agent::context::ExecutionContext::default(),
            output: Some(&serde_json::json!("2")),
            error: None,
            status: AgentStatus::Complete,
        });
        root_scope.finish(&AgentOutcome {
            context: &crate::agent::context::ExecutionContext::default(),
            output: Some(&serde_json::json!("2")),
            error: None,
            status: AgentStatus::Complete,
        });

        provider.force_flush().unwrap();
        let spans = exporter.get_finished_spans().unwrap();
        assert_eq!(spans.len(), 3);

        let agent_spans: Vec<_> = spans.iter().filter(|s| s.name == "invoke_agent").collect();
        assert_eq!(agent_spans.len(), 2, "应该有两个 invoke_agent span");

        // 找出根（没有父节点的那个）。
        let root = agent_spans
            .iter()
            .find(|s| parent_of(&spans, s).is_none())
            .expect("应该有一个根 span");
        let child = agent_spans
            .iter()
            .find(|s| parent_of(&spans, s).is_some())
            .expect("应该有一个子 span");

        assert_eq!(
            root.attributes
                .iter()
                .find(|a| a.key.as_str() == "gen_ai.agent.name")
                .map(|a| a.value.to_string()),
            Some("assistant".to_owned())
        );
        assert_eq!(
            parent_of(&spans, child).map(|s| s.span_context.span_id()),
            Some(root.span_context.span_id()),
            "子 agent 的父节点应该是根 agent span"
        );

        // 子 agent 的 chat 挂在子 agent 之下。
        let chat_data = spans.iter().find(|s| s.name == "chat").expect("chat span");
        assert_eq!(
            parent_of(&spans, chat_data).map(|s| s.span_context.span_id()),
            Some(child.span_context.span_id()),
            "chat 的父节点应该是子 agent span"
        );
    }

    #[test]
    fn trace_id_is_exposed_by_the_scope() {
        let (_guard, provider, _exporter) = test_provider();
        drop(provider);

        let observer = OtelObserver::new(true);
        let mut ctx = ObserverContext::default();

        let scope = observer.start_agent(&mut ctx, "conv-1", "assistant");
        let trace_id = scope.trace_id().to_owned();

        // 真实后端：32 位十六进制，且不是全零。
        assert_eq!(trace_id.len(), 32, "实际是 {trace_id}");
        assert_ne!(
            trace_id, "00000000000000000000000000000000",
            "真实 trace id 不应全零"
        );
    }

    #[test]
    fn all_spans_of_one_tree_share_the_same_trace_id() {
        // Langfuse 靠 trace id 把 span 归到一个 trace，
        // 靠 conversation id 归到一个 run。两者都要对。
        let (_guard, provider, exporter) = test_provider();

        let observer = OtelObserver::new(true);
        let mut ctx = ObserverContext::default();

        let mut agent_scope = observer.start_agent(&mut ctx, "conv-1", "assistant");
        let mut chat = observer.start_chat(&ctx, "qwen-plus", "[]");
        chat.finish(Some("[]"), None, None);
        agent_scope.finish(&AgentOutcome {
            context: &crate::agent::context::ExecutionContext::default(),
            output: None,
            error: None,
            status: AgentStatus::Complete,
        });

        provider.force_flush().unwrap();
        let spans = exporter.get_finished_spans().unwrap();

        let trace_ids: std::collections::HashSet<_> = spans
            .iter()
            .map(|span| span.span_context.trace_id())
            .collect();
        assert_eq!(trace_ids.len(), 1, "同一棵树的 span 必须共享 trace id");
    }

    #[test]
    fn operation_names_follow_the_semantic_convention() {
        // span 名与 gen_ai.operation.name 保持一致，
        // 这样在 Langfuse 里按操作类型筛选是免费的。
        assert_eq!(
            genai::operation_span_name(genai::GenAiOperation::InvokeAgent),
            crate::constant::GEN_AI_OPERATION_INVOKE_AGENT
        );
        assert_eq!(
            genai::operation_span_name(genai::GenAiOperation::Chat),
            crate::constant::GEN_AI_OPERATION_CHAT
        );
        assert_eq!(
            genai::operation_span_name(genai::GenAiOperation::ExecuteTool),
            crate::constant::GEN_AI_OPERATION_EXECUTE_TOOL
        );
    }

    #[test]
    fn the_root_span_carries_the_conversation_id() {
        // 没有 `gen_ai.conversation.id`，Langfuse 无法把分散的 span
        // 聚合成一次 run——trace 列表里会是互不相关的条目。
        let (_guard, provider, exporter) = test_provider();

        let observer = OtelObserver::new(true);
        let mut ctx = ObserverContext::default();

        let scope = observer.start_agent(&mut ctx, "conv-42", "assistant");
        drop(scope);

        provider.force_flush().unwrap();
        let spans = exporter.get_finished_spans().unwrap();
        let root = spans
            .iter()
            .find(|s| s.name == "invoke_agent")
            .expect("invoke_agent span");

        let conversation_id = root
            .attributes
            .iter()
            .find(|a| a.key.as_str() == "gen_ai.conversation.id")
            .map(|a| a.value.to_string());
        assert_eq!(conversation_id, Some("conv-42".to_owned()));
    }
}
