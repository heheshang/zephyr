//! 观测器契约：让编排层**只说"发生了什么"**，不决定"怎么记录"。
//!
//! # 为什么要这一层
//!
//! `ep17` 之后，评测/可观测性能力曾被直接写进 agent 运行时，造成三处耦合：
//!
//! 1. `runtime.rs` 里躺着几十行纯评测逻辑（事件流 → Transcript → span 属性）；
//! 2. `ExecutionContext` 直接持有 `opentelemetry::Context`，`agent` 模块
//!    因此对具体遥测后端有编译期依赖；
//! 3. span 生命周期散落在 `runtime.rs` / `think.rs` / `act.rs` 三处，
//!    早退路径（`?` 提前返回、before-callback 短路）很容易漏掉 `end()`。
//!
//! 本模块把契约抽出来，**依赖方向翻转为「后端 → agent」**：
//!
//! ```text
//!   src/agent/            ← 只认识 AgentObserver / Scope / ObserverContext
//!        ▲
//!        │ 实现 trait
//!   src/eval/observer/otel.rs  ← 唯一知道 opentelemetry 的地方
//! ```
//!
//! # 为什么不用 callback 机制
//!
//! 项目已有 `BeforeToolCallback` / `AfterToolCallback` / `BeforeLlmCallback`，
//! 但它们承载不了 span 语义，三个硬限制：
//!
//! | 限制 | 说明 |
//! |------|------|
//! | 单时刻 | callback 是"事件发生后的一个点"，span 需要"开始"与"结束"两个时刻配对 |
//! | 无法包裹 | `Option<String>` 的返回值不能表达"包住这段调用"，测耗时/异常路径结束 span 必须能包住 |
//! | 无状态 | `&self` 拿不到调用开始时的快照 |
//!
//! 一句话：span 需要的是**作用域（scope）**语义，不是**拦截点（hook）**语义。
//!
//! # 模块组成
//!
//! ```text
//!   AgentObserver        —— 唯一的扩展点（三个 start_* 方法）
//!   ObserverContext      —— agent 层的中立载体，承载父子 span 关系（type erase）
//!   AgentScope           —— invoke_agent 作用域（RAII，Drop 自动 end）
//!   ChatScope            —— 推理作用域
//!   ToolScope            —— 工具作用域
//!   AgentOutcome         —— finish() 的输入（成功与否 + 最终输出 + 上下文快照）
//!   NullObserver         —— 默认实现：什么都不记，只给本地 trace id
//! ```

use std::any::Any;
use std::sync::Arc;

use crate::agent::{context::ExecutionContext, model::AgentStatus};

/// 一次 agent 调用的结果摘要（agent 层语义）。
///
/// # 为什么不让后端直接看 `AgentResult`
///
/// `finish()` 需要知道"这次运行成功还是失败、输出是什么"。这些信息 agent 层
/// 一定有，但**格式是 agent 语义**（`AgentResult<serde_json::Value>` +
/// `ExecutionContext`），后端不认。所以这里把答案压成一个与后端无关的摘要。
///
/// # 字段
///
/// - `context`：执行结束后的上下文。后端从这里取会话事件重建 Transcript。
/// - `output`：最终输出。`None` 表示没有产出（失败或未完成）。
/// - `error`：失败原因。`Some` 表示异常终止。
/// - `status`：本次运行的状态。后端据此决定 span 的 status。
pub struct AgentOutcome<'a> {
    /// 执行上下文（提供会话事件，用于重建 Transcript）。
    pub context: &'a ExecutionContext,
    /// 最终输出。`None` 表示没有产出（失败或未完成）。
    pub output: Option<&'a serde_json::Value>,
    /// 失败原因。`Some` 表示异常终止。
    pub error: Option<&'a anyhow::Error>,
    /// 本次运行的状态。
    pub status: AgentStatus,
}

/// 观测上下文：agent 层的中立载体，**不依赖任何具体遥测后端**。
///
/// # 为什么用 `Arc<dyn Any>`
///
/// 后端需要携带自己的父子上下文（OTel 是 `opentelemetry::Context`，
/// Datadog 是别的 payload）。如果让 `ExecutionContext` 直接持有
/// `opentelemetry::Context`，`agent` 模块就对 OTel 有编译期依赖——
/// 这正是本次重构要消灭的东西。
///
/// 用 `Arc<dyn Any + Send + Sync>` 做 type erasure 是妥协：它不如直接持有
/// 具体类型安全。但换来的是**整个 `agent` 模块对 `opentelemetry` 零编译期依赖**。
///
/// # 为什么是 `Arc` 而不是 `Box`
///
/// `ExecutionContext` 需要 `Clone`（转移给子 agent 时要克隆）。`Arc` 让克隆
/// 共享同一份父上下文，符合"子 agent 继承父 span 树"的语义。
///
/// # 写回语义
///
/// [`AgentObserver::start_agent`] 接收 `&mut Self`：新 span 建立后要把
/// "当前节点是 agent span"这一事实写回载体，后续 chat / tool 才会挂在
/// 正确的父节点下。
#[derive(Clone)]
pub struct ObserverContext {
    /// 后端私有的父子上下文（OTel 的 `Context`、Datadog 的 payload……）。
    ///
    /// `None` 表示"没有后端上下文"，即把新 span 当作 trace 的根。
    /// 用 `Option` 而不是哨兵类型，后端只需一句 `and_then(|inner| inner.downcast_ref())`。
    inner: Option<Arc<dyn Any + Send + Sync>>,
}

impl ObserverContext {
    /// 空的观测上下文：没有父 span。
    pub fn empty() -> Self {
        Self { inner: None }
    }

    /// 放入后端私有的上下文，返回新的载体。
    pub fn with_inner<T: Any + Send + Sync>(inner: T) -> Self {
        Self {
            inner: Some(Arc::new(inner)),
        }
    }

    /// 取出后端私有的上下文。
    ///
    /// # 返回
    ///
    /// - `Some(&T)`：载体里恰好是类型 `T`；
    /// - `None`：载体为空，或装的是别的后端的类型（说明这个上下文不属于当前后端，
    ///   后者应当按"没有父 span"处理）。
    pub fn downcast_ref<T: Any>(&self) -> Option<&T> {
        self.inner.as_ref()?.downcast_ref::<T>()
    }

    /// 是否携带后端上下文。
    pub fn is_empty(&self) -> bool {
        self.inner.is_none()
    }
}

/// 手工实现 `Default`。
///
/// `Option<Arc<dyn Any + Send + Sync>>` 其实有 `Default`，这里显式写出来是为了
/// 让"默认 = 没有父 span"的语义在代码里可见，而不是靠读者去推 `Option` 的默认值。
impl Default for ObserverContext {
    fn default() -> Self {
        Self::empty()
    }
}

/// 手工实现 `Debug`：`dyn Any` 打不出来，只报告"有没有父上下文"。
impl std::fmt::Debug for ObserverContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObserverContext")
            .field("has_parent", &self.inner.is_some())
            .finish()
    }
}

/// 观测器：运行时只报告"发生了什么"，不决定"怎么记录"。
///
/// # 三个作用域
///
/// ```text
///   start_agent  ── invoke_agent（根 span，或转移时的子 span）
///     ├── start_chat  ── chat（与模型的一次往返）
///     └── start_tool  ── execute_tool（一次工具执行）
/// ```
///
/// # 父子关系由谁决定
///
/// 只有 [`AgentObserver::start_agent`] 会**写回** [`ObserverContext`]：
/// 它建立的是"当前 agent 的作用域"，后续 chat / tool 都挂在它下面。
///
/// chat / tool 的父节点因此始终是**当前 agent 的 span**，彼此是兄弟——
/// 这与重构前的 span 树形状完全一致（`chat` 与 `execute_tool` 同级，
/// 共同挂在 `invoke_agent` 之下）。
///
/// # 线程安全
///
/// 实现会被多个 agent 共享（A2A 服务端并发处理请求），因此必须是 `Send + Sync`。
/// 有状态的后端请注意：**不要**在 observer 上缓存"最近一次"的 trace id 之类
/// 的每运行数据，那会在并发下串号——这类数据应该挂在作用域对象上。
pub trait AgentObserver: Send + Sync {
    /// 开始一次 agent 调用作用域。
    ///
    /// `ctx` 是**可变**的：新 span 的父上下文要写回它，后续的 chat / tool
    /// 作用域才能挂在正确的父节点下。
    ///
    /// `session_id` 用于两件事：会话标识属性（`gen_ai.conversation.id`）
    /// 与未启用遥测时的本地 trace id 派生。
    fn start_agent(
        &self,
        ctx: &mut ObserverContext,
        session_id: &str,
        agent_name: &str,
    ) -> AgentScope;

    /// 开始一次推理作用域。
    ///
    /// `input` 是发给模型的完整上下文（JSON 字符串），`model` 是请求模型名。
    fn start_chat(&self, ctx: &ObserverContext, model: &str, input: &str) -> ChatScope;

    /// 开始一次工具作用域。
    ///
    /// `call_id` 必须与对应的 tool_call 请求/响应匹配，否则外部框架无法配对。
    fn start_tool(
        &self,
        ctx: &ObserverContext,
        call_id: &str,
        name: &str,
        arguments: &serde_json::Value,
    ) -> ToolScope;
}

/// 作用域对象的内部契约。
///
/// 三个 scope 类型共用同一种形态：**持有 span 所有权，`Drop` 时自动结束**。
/// 这消灭了一整类 bug——"早退路径漏调 `end()`"。
///
/// # 为什么回填方法也在这里
///
/// 作用域结束后要往 span 上补属性（推理输出、工具结果、根 span 的输入输出）。
/// 这些动作必须发生在 span 结束**之前**，所以它们和 `end()` 属于同一个生命周期。
///
/// 回填方法给的是**默认空实现**：不记录内容的后端（如 [`NullObserver`]）
/// 直接用默认行为即可，不需要写样板代码。
pub trait ScopeSink: Send + Sync {
    /// 结束底层 span。
    fn end(&mut self);

    /// 设置 span 状态。
    ///
    /// `status` 是 agent 层的运行状态；`error` 是失败原因（`None` 表示没有异常）。
    /// 后端决定最终写成什么 OTel status / `error.type`。
    fn set_status(&mut self, status: AgentStatus, error: Option<&anyhow::Error>);

    /// 标记"工具执行失败"。
    ///
    /// 与 [`ScopeSink::set_status`] 分开，是因为工具失败的错误类型是固定的
    /// （`tool_execution_failed`），不应从错误文本里推导。
    fn set_tool_error(&mut self, _description: &str) {}

    /// 回填根 span 的输入/输出内容（`invoke_agent` 作用域专用）。
    fn record_agent_content(&mut self, _outcome: &AgentOutcome<'_>) {}

    /// 回填推理输出与 token 用量（`chat` 作用域专用）。
    fn record_chat_output(&mut self, _output: Option<&str>, _usage: Option<(u32, u32)>) {}

    /// 回填工具返回值（`execute_tool` 作用域专用）。
    fn record_tool_result(&mut self, _result: &str) {}
}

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
    /// - [`NullObserver`]：返回 `local-` 前缀的派生 id。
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

/// 默认观测器：**完全空实现**——不建 span、不分配、不记录。
///
/// # 为什么它住在 `src/agent/` 而不是 `src/eval/`
///
/// `Agent::new()` 的默认值必须能被 agent 层自己满足，否则
/// `agent` → `eval` → `agent` 形成依赖环。所以默认实现由 agent 层自带。
///
/// # trace id
///
/// 它仍然提供 trace id：由会话 id 经 FNV-1a 派生的 `local-` 前缀 id。
/// 未启用 OTel 导出时，JSONL 轨迹里的 `trace_id` 字段因此不为空，
/// 且一眼能看出"这不是 OTel 的 trace id"，不会被拿去跟 Langfuse 对账。
#[derive(Debug, Default)]
pub struct NullObserver;

impl NullObserver {
    /// 新建一个默认观测器。
    pub fn new() -> Self {
        Self
    }
}

impl AgentObserver for NullObserver {
    fn start_agent(
        &self,
        _ctx: &mut ObserverContext,
        session_id: &str,
        _agent_name: &str,
    ) -> AgentScope {
        AgentScope::noop(local_trace_id(session_id))
    }

    fn start_chat(&self, _ctx: &ObserverContext, _model: &str, _input: &str) -> ChatScope {
        ChatScope::noop()
    }

    fn start_tool(
        &self,
        _ctx: &ObserverContext,
        _call_id: &str,
        _name: &str,
        _arguments: &serde_json::Value,
    ) -> ToolScope {
        ToolScope::noop()
    }
}

/// 从会话 id 派生一个本地 trace id。
///
/// # 什么时候用
///
/// 未启用 OTel 导出时，global tracer 是 no-op，它的 trace id 是全零的
/// 无效值。把它写进 JSONL 会让 `trace_id` 看起来像真的，却永远对不上
/// 任何上游 trace——**对账时反而更误导**。
///
/// 所以这时退回到一个由会话 id 派生的本地 id：它同样能唯一标识一次运行，
/// 只是不再声称"这是 OTel 的 trace id"。
///
/// 派生方式用 FNV-1a 而不是哈希库——它只需要稳定、不需要抗碰撞，
/// 而依赖越少越好。
pub fn local_trace_id(session_id: &str) -> String {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

    let mut hash = FNV_OFFSET;
    for byte in session_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }

    format!("local-{hash:016x}")
}

/// 供 `Agent` 字段与 builder 使用的共享观测器。
pub type SharedObserver = Arc<dyn AgentObserver>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_trace_id_is_stable_for_the_same_session() {
        // 稳定性：同一个会话 id 每次派生出的 id 必须一样，
        // 否则 JSONL 里同一次运行的多行会看起来是不同的事。
        assert_eq!(local_trace_id("chat-abc"), local_trace_id("chat-abc"));
    }

    #[test]
    fn local_trace_id_differs_between_sessions() {
        assert_ne!(local_trace_id("chat-abc"), local_trace_id("chat-xyz"));
    }

    #[test]
    fn local_trace_id_is_marked_as_local() {
        // 前缀是刻意的：读 JSONL 的人一眼能看出
        // "这不是 OTel 的 trace id"，不会拿去跟 Langfuse 对账。
        let id = local_trace_id("chat-abc");
        assert!(id.starts_with("local-"), "实际是 {id}");
        assert_eq!(id.len(), "local-".len() + 16);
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
    fn null_observer_scopes_are_inert() {
        let observer = NullObserver::new();
        let mut ctx = ObserverContext::default();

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
        use std::sync::atomic::{AtomicUsize, Ordering};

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
}
