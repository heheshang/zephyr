//! 流式 token 的接收端与可克隆句柄。

use std::sync::Arc;

/// 流式 token 的接收端。
///
/// 运行时只负责把模型吐出的文本增量交出去；怎么显示（终端、SSE、GUI）
/// 由应用层决定。**工具调用参数不经过这里**——它们不是给人看的文本。
pub trait TokenSink: Send + Sync {
    /// 一个 agent 开始执行。终端 sink 可以据此切换发言者前缀。
    fn on_agent_start(&self, _agent_name: &str) {}

    /// 收到一段文本增量。
    fn on_token(&self, delta: &str);

    /// 本轮是否已经实际吐出过文本。
    ///
    /// 流式请求在**未吐字之前**失败时，运行时可以安全地回退到一次性
    /// 请求；已经吐过字再回退会导致终端出现重复内容。
    fn has_emitted(&self) -> bool {
        false
    }
}

/// 可克隆、可 `Debug` 的 [`TokenSink`] 句柄。
///
/// `ExecutionContext` 需要 `Debug` 与 `Clone`；`dyn TokenSink` 本身不满足，
/// 因此用这层薄包装承载 `Arc`，并手工实现 `Debug`。
#[derive(Clone)]
pub struct SharedTokenSink(Arc<dyn TokenSink>);

impl SharedTokenSink {
    pub fn new(sink: Arc<dyn TokenSink>) -> Self {
        Self(sink)
    }

    pub fn on_agent_start(&self, agent_name: &str) {
        self.0.on_agent_start(agent_name);
    }

    pub fn on_token(&self, delta: &str) {
        self.0.on_token(delta);
    }

    pub fn has_emitted(&self) -> bool {
        self.0.has_emitted()
    }
}

impl std::fmt::Debug for SharedTokenSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedTokenSink").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Mutex;

    /// 记录收到的增量，并自己实现 `has_emitted`。
    ///
    /// 这模拟真实 sink（终端 / SSE）的行为：**收到过非空文本就说明吐过字**。
    #[derive(Default)]
    struct RecordingSink {
        agent_starts: Mutex<Vec<String>>,
        tokens: Mutex<Vec<String>>,
        emitted: Mutex<bool>,
    }

    impl TokenSink for RecordingSink {
        fn on_agent_start(&self, agent_name: &str) {
            self.agent_starts
                .lock()
                .expect("锁未被毒化")
                .push(agent_name.to_owned());
        }

        fn on_token(&self, delta: &str) {
            self.tokens
                .lock()
                .expect("锁未被毒化")
                .push(delta.to_owned());
            if !delta.is_empty() {
                *self.emitted.lock().expect("锁未被毒化") = true;
            }
        }

        fn has_emitted(&self) -> bool {
            *self.emitted.lock().expect("锁未被毒化")
        }
    }

    /// 只实现必需方法的 sink：`has_emitted` 走 trait 默认实现。
    #[derive(Default)]
    struct MinimalSink;

    impl TokenSink for MinimalSink {
        fn on_token(&self, _delta: &str) {}
    }

    #[test]
    fn the_default_has_emitted_is_false() {
        // 默认实现返回 false —— 这是"从未吐字"的语义。
        // 若默认返回 true，流式请求一开始就会被判为"已吐字"，
        // 于是**永远**不会回退到一次性请求，流式失败即整轮失败。
        let sink = MinimalSink;
        assert!(!sink.has_emitted());
    }

    #[test]
    fn a_sink_reports_true_after_receiving_text() {
        // 自实现 sink 上报后必须返回 true，
        // 否则流式中途失败会错误地回退到一次性请求，终端出现重复内容。
        let sink = RecordingSink::default();
        assert!(!sink.has_emitted(), "还没收到任何 token");

        sink.on_token("你好");

        assert!(sink.has_emitted());
    }

    #[test]
    fn an_empty_delta_does_not_count_as_emitted() {
        // 空增量不产生可见内容，不应被算作"已吐字"。
        let sink = RecordingSink::default();
        sink.on_token("");

        assert!(!sink.has_emitted());
    }

    #[test]
    fn a_shared_sink_forwards_agent_start_and_tokens() {
        // `SharedTokenSink` 只是转发层，转错一次就会让终端显示不出任何内容。
        let sink = Arc::new(RecordingSink::default());
        let shared = SharedTokenSink::new(sink.clone());

        shared.on_agent_start("助手");
        shared.on_token("你好");

        // 通过原始 sink 断言，确认事件确实到达了实现方。
        assert_eq!(
            sink.agent_starts.lock().expect("锁未被毒化").as_slice(),
            ["助手".to_owned()]
        );
        assert_eq!(
            sink.tokens.lock().expect("锁未被毒化").as_slice(),
            ["你好".to_owned()]
        );
    }

    #[test]
    fn a_shared_sink_delegates_has_emitted_to_the_inner_sink() {
        let sink = RecordingSink::default();
        let shared = SharedTokenSink::new(Arc::new(sink));

        assert!(!shared.has_emitted());

        shared.on_token("开始说话");

        assert!(shared.has_emitted());
    }

    #[test]
    fn a_shared_sink_wraps_the_default_has_emitted() {
        // 未覆盖 `has_emitted` 的实现经由 `SharedTokenSink` 后依然是 false。
        let shared = SharedTokenSink::new(Arc::new(MinimalSink));

        shared.on_token("一些内容");

        assert!(!shared.has_emitted());
    }

    #[test]
    fn several_subscribers_share_one_sink() {
        // 同一个 sink 被多个订阅者（终端 + 观测 + 远程）共享时，
        // 任何一个订阅者看到文本都意味着"已吐字"。
        let sink = Arc::new(RecordingSink::default());
        let first = SharedTokenSink::new(sink.clone());
        let second = SharedTokenSink::new(sink.clone());

        assert!(!first.has_emitted());
        assert!(!second.has_emitted());

        first.on_token("共享");

        // 两个句柄看到的是同一份状态。
        assert!(first.has_emitted());
        assert!(second.has_emitted());
    }

    #[test]
    fn a_shared_sink_is_cloneable_and_keeps_the_same_target() {
        // `ExecutionContext` 需要 `Clone`；克隆后必须仍指向同一个 sink，
        // 否则克隆出来的上下文会与原上下文各说各话。
        let sink = RecordingSink::default();
        let shared = SharedTokenSink::new(Arc::new(sink));
        let cloned = shared.clone();

        cloned.on_token("来自克隆");

        assert!(shared.has_emitted());
        assert!(cloned.has_emitted());
    }
}
