use super::*;

fn context() -> ExecutionContext {
    ExecutionContext::new(Session::new("s1".to_owned(), None))
}

#[test]
fn a_new_context_has_no_transfer_target() {
    assert_eq!(context().last_transfer_target(), None);
}

#[tokio::test]
async fn cancellation_wakes_a_waiter_and_is_idempotent() {
    let cancellation = Arc::new(Cancellation::new());
    assert!(!cancellation.is_cancelled());

    let waiter = cancellation.clone();
    let handle = tokio::spawn(async move { waiter.cancelled().await });

    cancellation.cancel();
    cancellation.cancel();

    tokio::time::timeout(std::time::Duration::from_secs(1), handle)
        .await
        .expect("cancellation should wake the waiter")
        .expect("waiter task should not panic");
    assert!(cancellation.is_cancelled());
}

#[tokio::test]
async fn cancelled_is_immediate_when_the_signal_already_fired() {
    let cancellation = Cancellation::new();
    cancellation.cancel();

    tokio::time::timeout(
        std::time::Duration::from_millis(10),
        cancellation.cancelled(),
    )
    .await
    .expect("an already-cancelled token must return immediately");
}

#[test]
fn empty_observer_context_has_no_parent() {
    let ctx = ObserverContext::default();
    assert!(ctx.is_empty());
    assert!(ctx.downcast_ref::<String>().is_none());
}

#[test]
fn observer_context_round_trips_the_backend_payload() {
    let ctx = ObserverContext::with_inner(42u32);
    assert!(!ctx.is_empty());
    assert_eq!(ctx.downcast_ref::<u32>(), Some(&42));
    // 类型不匹配时返回 None：后端应把它当作"没有父 span"。
    assert!(ctx.downcast_ref::<String>().is_none());

    // Clone 共享同一份内部状态（Arc 语义）。
    let cloned = ctx.clone();
    assert_eq!(cloned.downcast_ref::<u32>(), Some(&42));
}

#[test]
fn record_transfer_writes_a_readable_hop_and_resets_steps() {
    let mut context = context();
    context.increment_step();
    context.increment_step();

    let count = context.record_transfer("assistant", "math");

    assert_eq!(count, 1);
    assert_eq!(context.current_step, 0, "新 agent 从零开始计步");
    assert_eq!(context.transfer_history, vec!["assistant -> math"]);
    assert_eq!(context.last_transfer_target(), Some("math"));
}

#[test]
fn the_last_hop_wins_when_control_moves_twice() {
    let mut context = context();
    context.record_transfer("assistant", "math");
    context.record_transfer("math", "coder");

    assert_eq!(context.transfer_count, 2);
    assert_eq!(context.last_transfer_target(), Some("coder"));
}

#[test]
fn begin_turn_resets_every_per_run_counter() {
    let mut context = context();
    context.increment_step();
    context.record_transfer("assistant", "math");
    context.transfer_to = Some("coder".to_owned());
    context.request_replan();
    context.record_usage(10, 5);
    let breakdown = TokenBreakdown {
        instructions: 12,
        total: 12,
        ..Default::default()
    };
    context.record_token_breakdown(&breakdown);
    // 上一回合已经从根 span 拿到过 trace id。
    context.set_trace_id("trace-of-the-previous-turn");
    context.model = "test-model".to_owned();

    context.begin_turn();

    assert_eq!(context.current_step, 0);
    assert_eq!(context.total_steps, 0);
    assert_eq!(context.transfer_count, 0);
    assert!(context.transfer_history.is_empty());
    assert_eq!(context.transfer_to, None);
    assert!(!context.replan_requested);
    assert_eq!(
        context.replan_count, 0,
        "重规划额度按回合复位，不能被上一轮吃掉"
    );
    assert_eq!(context.input_tokens, 0);
    assert_eq!(context.output_tokens, 0);
    assert_eq!(context.total_tokens(), 0);
    assert_eq!(
        context.token_breakdown,
        TokenBreakdown::default(),
        "token 结构与用量都是回合级数据，不能跨回合累计"
    );
    assert!(
        context.trace_id.is_empty(),
        "新回合的 trace id 必须由新的根 span 重新确定"
    );
    assert!(context.model.is_empty());
}

#[test]
fn token_usage_accumulates_across_calls() {
    let mut context = context();
    context.record_usage(10, 5);
    context.record_usage(3, 2);

    assert_eq!(context.input_tokens, 13);
    assert_eq!(context.output_tokens, 7);
    assert_eq!(context.total_tokens(), 20);
}

#[test]
fn total_steps_are_not_reset_by_transfer() {
    let mut context = context();
    context.increment_step();
    context.record_transfer("assistant", "math");
    context.increment_step();

    assert_eq!(context.current_step, 1, "新 agent 的步数预算");
    assert_eq!(context.total_steps, 2, "整回合累计步数");
}

#[test]
fn a_replan_resets_the_step_budget_but_not_the_total() {
    // 被丢弃的步骤是**白走的**——产出已经被丢掉，模型不会再参考。
    // 不复位的话，它们照样吃掉 `max_steps` 预算：
    // 一个 `max_steps = 6` 的 agent 反思两次就只剩 4 步可用，
    // 而实际只干了 2 步有效工作，最后却以「超出最大步数」失败。
    let mut context = context();
    context.increment_step();
    context.increment_step();

    context.replan();

    assert_eq!(context.current_step, 0, "被丢弃的步骤不该继续占预算");
    assert_eq!(context.total_steps, 2, "实际走过的步数是事实，不能篡改");
}

#[test]
fn begin_turn_starts_a_new_execution_id() {
    // 回合边界：事件按 `execution_id` 归属回合。
    // 不换 id 就分不出「本回合的事件」与「上一回合的事件」。
    let mut context = context();
    let first = context.execution_id.clone();

    context.begin_turn();

    assert_ne!(first, context.execution_id);
}

#[test]
fn turn_events_only_returns_the_current_turn() {
    // 会话事件是跨回合累积的，因此「本回合的事件」必须按
    // `execution_id` 过滤，而不是按索引截断。
    let mut context = context();

    // --- 第 1 回合 ---
    context.begin_turn();
    let turn_1 = context.execution_id.clone();
    context
        .session
        .add_event(crate::conversation::AgentEvent::new(
            turn_1,
            "user".to_owned(),
            Vec::new(),
        ));

    // --- 第 2 回合 ---
    context.begin_turn();
    let turn_2 = context.execution_id.clone();
    context
        .session
        .add_event(crate::conversation::AgentEvent::new(
            turn_2.clone(),
            "user".to_owned(),
            Vec::new(),
        ));

    let events = context.turn_events();
    assert_eq!(events.len(), 1, "只应返回本回合的事件");
    assert_eq!(events[0].execution_id, turn_2);
}

#[test]
fn turn_events_is_empty_when_nothing_matches() {
    // 「没有匹配」比「全都匹配」更安全：
    // 宁可漏掉轨迹，也不要把别的回合的历史冒充成本回合的产出。
    let mut context = context();
    context.begin_turn();

    // 事件属于别的 execution_id。
    context
        .session
        .add_event(crate::conversation::AgentEvent::new(
            "other-turn".to_owned(),
            "user".to_owned(),
            Vec::new(),
        ));

    assert!(context.turn_events().is_empty());
}

/// 造一条 assistant 文本消息事件。
fn assistant_event(execution_id: &str, text: &str) -> crate::conversation::AgentEvent {
    crate::conversation::AgentEvent::new(
        execution_id.to_owned(),
        "assistant".to_owned(),
        vec![crate::conversation::ContentItem::Message(
            crate::conversation::Message::new("assistant".to_owned(), text.to_owned()),
        )],
    )
}

/// 造一条 user 文本消息事件。
fn user_event(execution_id: &str, text: &str) -> crate::conversation::AgentEvent {
    crate::conversation::AgentEvent::new(
        execution_id.to_owned(),
        "user".to_owned(),
        vec![crate::conversation::ContentItem::Message(
            crate::conversation::Message::new("user".to_owned(), text.to_owned()),
        )],
    )
}

#[test]
fn a_replan_only_clears_the_current_turn() {
    // 回归：早先这里对**整个会话**做 `retain`，于是第 2 回合的一次
    // 重规划会把第 1 回合的 assistant/tool 历史一起抹掉。
    //
    // 但第 1 回合早已结束、答案早已交付——那些历史不该被追溯删除。
    // 更糟的是 user 消息按规则保留，于是会话里留下「有问无答」的孤儿消息。
    let mut context = context();

    // --- 第 1 回合：user + assistant ---
    context.begin_turn();
    let turn_1 = context.execution_id.clone();
    context.session.add_event(user_event(&turn_1, "第一轮"));
    context
        .session
        .add_event(assistant_event(&turn_1, "第一轮的回答"));

    // --- 第 2 回合：user + assistant ---
    context.begin_turn();
    let turn_2 = context.execution_id.clone();
    context.session.add_event(user_event(&turn_2, "第二轮"));
    context
        .session
        .add_event(assistant_event(&turn_2, "第二轮走错的想法"));

    context.replan();

    let has_message = |execution_id: &str, text: &str| {
        context.session.events.iter().any(|event| {
            event.execution_id == execution_id
                && event.content.iter().any(
                    |item| matches!(item, crate::conversation::ContentItem::Message(message) if message.content == text),
                )
        })
    };

    assert!(
        has_message(&turn_1, "第一轮的回答"),
        "上一回合的回答不该被追溯删除"
    );
    assert!(
        !has_message(&turn_2, "第二轮走错的想法"),
        "本回合的 assistant 消息必须被丢掉"
    );
    assert!(has_message(&turn_2, "第二轮"), "本回合的用户请求必须保留");
}

/// 一个只实现必需方法的 sink。
///
/// `has_emitted` 走 trait 默认实现（永远 false），
/// 用来验证「默认实现不会误判成已吐字」。
struct SilentSink;

impl crate::execution::TokenSink for SilentSink {
    fn on_token(&self, _delta: &str) {}
}

#[test]
fn a_new_context_is_not_streaming() {
    // 没有绑定 sink 就必须保持一次性请求路径。
    // 误判成流式会让运行时去找一个不存在的流，推理结果直接丢失。
    assert!(!context().is_streaming());
}

#[test]
fn binding_a_token_sink_switches_to_streaming() {
    let mut context = context();
    assert!(!context.is_streaming());

    context = context.with_token_sink(SharedTokenSink::new(Arc::new(SilentSink)));

    assert!(context.is_streaming());
    assert!(
        context.token_sink.is_some(),
        "绑定后句柄必须留在上下文里，否则运行时拿不到"
    );
}

#[test]
fn a_bound_sink_is_reachable_through_the_context() {
    // 运行时通过 `context.token_sink` 拿句柄转发增量；
    // 若绑定的是另一个副本，这里就拿不到真正的那个 sink。
    struct CountingSink(std::sync::atomic::AtomicUsize);

    impl crate::execution::TokenSink for CountingSink {
        fn on_token(&self, _delta: &str) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    let sink = Arc::new(CountingSink(std::sync::atomic::AtomicUsize::new(0)));
    let context = context().with_token_sink(SharedTokenSink::new(sink.clone()));

    context
        .token_sink
        .as_ref()
        .expect("绑定后应有句柄")
        .on_token("一段");

    assert_eq!(sink.0.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn record_token_breakdown_accumulates_every_bucket() {
    // 成本归因依赖这份结构：任一桶漏加都会让归因结论偏。
    let mut context = context();

    context.record_token_breakdown(&TokenBreakdown {
        instructions: 10,
        memory: 20,
        strategy: 30,
        history: 40,
        tool_calls: 50,
        tool_results: 60,
        tool_schema: 70,
        total: 280,
    });
    context.record_token_breakdown(&TokenBreakdown {
        instructions: 1,
        memory: 2,
        strategy: 3,
        history: 4,
        tool_calls: 5,
        tool_results: 6,
        tool_schema: 7,
        total: 28,
    });

    let breakdown = &context.token_breakdown;
    assert_eq!(breakdown.instructions, 11);
    assert_eq!(breakdown.memory, 22);
    assert_eq!(breakdown.strategy, 33);
    assert_eq!(breakdown.history, 44);
    assert_eq!(breakdown.tool_calls, 55);
    assert_eq!(breakdown.tool_results, 66);
    assert_eq!(breakdown.tool_schema, 77);
    assert_eq!(breakdown.total, 308);
}

#[test]
fn recording_an_empty_breakdown_changes_nothing() {
    let mut context = context();
    context.record_token_breakdown(&TokenBreakdown::default());

    assert_eq!(context.token_breakdown, TokenBreakdown::default());
}

#[test]
fn total_tokens_sums_input_and_output() {
    // `total_tokens` 是轨迹里报的总用量。
    // 漏算一边会让成本归因系统性偏低。
    let mut context = context();
    assert_eq!(context.total_tokens(), 0);

    context.record_usage(120, 45);

    assert_eq!(context.input_tokens, 120);
    assert_eq!(context.output_tokens, 45);
    assert_eq!(context.total_tokens(), 165);
}

#[test]
fn set_trace_id_accepts_anything_string_like() {
    // trace id 是纯字符串，来源可能是 UUID 也可能是外部传入，
    // 因此接受 `impl Into<String>`。
    let mut context = context();
    assert!(context.trace_id.is_empty(), "新建上下文没有 trace id");

    context.set_trace_id("abc-123");
    assert_eq!(context.trace_id, "abc-123");

    context.set_trace_id(String::from("def-456"));
    assert_eq!(context.trace_id, "def-456");
}

#[test]
fn set_trace_id_overwrites_the_previous_value() {
    // 覆盖而非追加：同一次运行里 trace id 只会确定一次，
    // 追加会产出 "abc" + "def" 这种没人能对账的字符串。
    let mut context = context();
    context.set_trace_id("first");
    context.set_trace_id("second");

    assert_eq!(context.trace_id, "second");
}
