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
