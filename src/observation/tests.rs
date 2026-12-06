//! 观测契约的跨概念集成测试。
//!
//! 单个概念的测试放在各自模块内（`trace_id.rs`）；这里放需要
//! **多个概念配合**的测试（scope + sink + outcome）。

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use crate::{
    execution::{AgentStatus, ExecutionContext},
    observation::{
        AgentObserver, AgentOutcome, AgentScope, NullObserver, ScopeSink, local_trace_id,
    },
};

#[test]
fn null_observer_scopes_are_inert() {
    let observer = NullObserver::new();
    let mut ctx = crate::observation::ObserverContext::default();

    let mut agent = observer.start_agent(&mut ctx, "chat-abc", "assistant");
    assert!(agent.trace_id().starts_with("local-"));
    agent.end_early();
    // 重复结束不会 panic（sink 已被 take）。
    agent.end_early();

    let mut chat = observer.start_chat(&ctx, "qwen-plus", "[]");
    chat.finish(Some("[]"), None, None);

    let mut tool = observer.start_tool(&ctx, "call-1", "calculator", &serde_json::json!({}));
    tool.finish("2", false);
}

#[test]
fn scope_drop_ends_the_sink_once() {
    struct CountingSink(Arc<AtomicUsize>);

    impl ScopeSink for CountingSink {
        fn end(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }

        fn set_status(&mut self, _status: AgentStatus, _error: Option<&anyhow::Error>) {}
    }

    let counter = Arc::new(AtomicUsize::new(0));

    {
        let _scope = AgentScope::new(
            Box::new(CountingSink(counter.clone())),
            "trace-1".to_owned(),
        );
        assert_eq!(counter.load(Ordering::SeqCst), 0, "Drop 之前不该结束");
    }
    assert_eq!(counter.load(Ordering::SeqCst), 1, "Drop 应该结束一次");

    let mut scope = AgentScope::new(
        Box::new(CountingSink(counter.clone())),
        "trace-2".to_owned(),
    );
    let context = ExecutionContext::default();
    scope.finish(&AgentOutcome {
        context: &context,
        output: None,
        error: None,
        status: AgentStatus::Complete,
    });
    assert_eq!(scope.trace_id(), "trace-2");
    drop(scope);
    assert_eq!(
        counter.load(Ordering::SeqCst),
        2,
        "finish 之后 Drop 不应重复结束"
    );
}

#[test]
fn the_local_trace_id_is_reachable_from_the_facade() {
    // 门面 re-export 必须保持 `observation::local_trace_id` 可用——
    // 这是「搬文件不影响引用」承诺的一部分。
    assert_eq!(local_trace_id("chat-abc"), local_trace_id("chat-abc"));
}
