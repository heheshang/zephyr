//! span 树形状与属性测试。

use opentelemetry::trace::{SpanId, Status};
use opentelemetry_sdk::trace::{
    InMemorySpanExporter, InMemorySpanExporterBuilder, SdkTracerProvider, SimpleSpanProcessor,
};

use crate::{
    eval::{genai, observer::otel::OtelObserver},
    execution::{AgentStatus, ExecutionContext},
    observation::{AgentObserver, AgentOutcome, ObserverContext},
};

/// 串行化 OTel 测试的锁。
///
/// `opentelemetry::global::set_tracer_provider` 设置的是**进程级全局单例**。
/// 多个测试并行跑时，后设的 provider 会顶掉先设的，导致某个测试的 span
/// 被导出到别人的 exporter 里——断言随机失败。
///
/// 所以这里用一把静态锁把"设置 provider + 跑断言"整个临界区串起来。
/// 拿到锁并安装测试 provider，返回 (guard, provider, exporter)。
///
/// guard 必须活到测试结束——它保证 provider 不会被别的测试换掉。
fn test_provider() -> (
    std::sync::MutexGuard<'static, ()>,
    SdkTracerProvider,
    InMemorySpanExporter,
) {
    let guard = crate::eval::OTEL_TEST_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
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
        context: &ExecutionContext::default(),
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
        context: &ExecutionContext::default(),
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
        context: &ExecutionContext::default(),
        output: Some(&serde_json::json!("2")),
        error: None,
        status: AgentStatus::Complete,
    });
    root_scope.finish(&AgentOutcome {
        context: &ExecutionContext::default(),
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
        context: &ExecutionContext::default(),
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
