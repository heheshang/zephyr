//! 作用域对象：`AgentScope` / `ChatScope` / `ToolScope`。
//!
//! 三者共用同一种形态：**持有 span 所有权，`Drop` 时自动结束**。
//! 这消灭了一整类 bug——"早退路径漏调 `end()`"。

use crate::{
    execution::AgentStatus,
    observation::{AgentOutcome, ScopeSink},
};

/// 用 trait object 承载"结束动作"，让 scope 类型不必关心后端。
type BoxedSink = Box<dyn ScopeSink>;

/// `invoke_agent` 作用域。
///
/// # 用法
///
/// ```ignore
/// let mut scope = observer.start_agent(&mut context.observer, &session_id, &agent.name);
/// let result = agent.run_loop(&mut context).await;
/// scope.finish(&AgentOutcome { context: &context, output, error, status });
/// // ↑ 内部的 sink 已被 take 掉，Drop 时无操作
/// ```
pub struct AgentScope {
    sink: Option<BoxedSink>,
    trace_id: String,
}

impl AgentScope {
    /// 后端构造 scope 用。
    pub fn new(sink: Box<dyn ScopeSink>, trace_id: String) -> Self {
        Self {
            sink: Some(sink),
            trace_id,
        }
    }

    /// 一个"什么都不做"的作用域。
    pub fn noop(trace_id: String) -> Self {
        Self {
            sink: None,
            trace_id,
        }
    }

    /// 正常结束：设置状态 + 回填内容。
    ///
    /// # 内容从哪来
    ///
    /// 后端应当从 `outcome.context.session.events` 重建 Transcript。
    /// 事件流是唯一的事实来源，且它已经包含了工具调用与结果——
    /// 用它重建出来的内容与 JSONL 轨迹完全一致，两个投影不会"说法不一"。
    pub fn finish(&mut self, outcome: &AgentOutcome<'_>) {
        let Some(sink) = self.sink.as_mut() else {
            return;
        };
        sink.record_agent_content(outcome);
        sink.set_status(outcome.status, outcome.error);
        sink.end();
        // take 掉：Drop 时不再重复结束。
        self.sink = None;
    }

    /// 提前结束（例如审批挂起），只设状态、不带内容回填。
    ///
    /// 与 [`AgentScope::finish`] 的差别只在"后端要不要回填内容"。
    /// 稀疏记录的后端可以把它实现成完全一样。
    pub fn end_early(&mut self) {
        let Some(sink) = self.sink.as_mut() else {
            return;
        };
        sink.end();
        self.sink = None;
    }

    /// 本次作用域所属的 trace id。
    ///
    /// # 为什么挂在 scope 上而不是 observer 上
    ///
    /// 作用域对象是**每次运行独有**的，所以 trace id 天然无并发串号问题
    /// （A2A 服务端可以并发处理多个请求，observer 是共享的）。
    ///
    /// # 取值约定
    ///
    /// - 真后端：返回真实 trace id（十六进制）；
    /// - [`crate::observation::NullObserver`]：返回 `local-` 前缀的派生 id。
    pub fn trace_id(&self) -> &str {
        &self.trace_id
    }
}

impl Drop for AgentScope {
    fn drop(&mut self) {
        if let Some(sink) = self.sink.as_mut() {
            sink.end();
        }
    }
}

/// 推理（`chat`）作用域。
pub struct ChatScope {
    sink: Option<BoxedSink>,
}

impl ChatScope {
    /// 后端构造 scope 用。
    pub fn new(sink: Box<dyn ScopeSink>) -> Self {
        Self { sink: Some(sink) }
    }

    /// 一个"什么都不做"的作用域。
    pub fn noop() -> Self {
        Self { sink: None }
    }

    /// 记录模型响应与结束。
    ///
    /// - `output`：模型返回的完整响应（JSON 字符串）。
    /// - `usage`：`(input_tokens, output_tokens)`。
    /// - `error`：失败原因。`Some` 时状态标为 ERROR。
    pub fn finish(
        &mut self,
        output: Option<&str>,
        usage: Option<(u32, u32)>,
        error: Option<&anyhow::Error>,
    ) {
        let Some(sink) = self.sink.as_mut() else {
            return;
        };
        sink.record_chat_output(output, usage);
        let status = if error.is_some() {
            AgentStatus::Error
        } else {
            AgentStatus::Complete
        };
        sink.set_status(status, error);
        sink.end();
        self.sink = None;
    }
}

impl Drop for ChatScope {
    fn drop(&mut self) {
        if let Some(sink) = self.sink.as_mut() {
            sink.end();
        }
    }
}

/// 工具（`execute_tool`）作用域。
pub struct ToolScope {
    sink: Option<BoxedSink>,
}

impl ToolScope {
    /// 后端构造 scope 用。
    pub fn new(sink: Box<dyn ScopeSink>) -> Self {
        Self { sink: Some(sink) }
    }

    /// 一个"什么都不做"的作用域。
    pub fn noop() -> Self {
        Self { sink: None }
    }

    /// 记录工具结果并结束。
    ///
    /// - `result`：工具返回内容。
    /// - `failed`：工具是否执行失败。失败时状态标为 ERROR。
    pub fn finish(&mut self, result: &str, failed: bool) {
        let Some(sink) = self.sink.as_mut() else {
            return;
        };
        sink.record_tool_result(result);
        if failed {
            sink.set_tool_error(result);
        } else {
            sink.set_status(AgentStatus::Complete, None);
        }
        sink.end();
        self.sink = None;
    }
}

impl Drop for ToolScope {
    fn drop(&mut self) {
        if let Some(sink) = self.sink.as_mut() {
            sink.end();
        }
    }
}
