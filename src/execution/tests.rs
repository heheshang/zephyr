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
