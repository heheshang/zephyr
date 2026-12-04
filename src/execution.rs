//! 执行上下文：一次 agent 运行的全部状态。
//!
//! # 职责
//!
//! 承载"这次运行发生了什么"：会话与事件、步数、转移路径、待审批工具调用。
//!
//! # 与观测的关系
//!
//! 本模块**不认识**任何具体遥测后端。原来这里直接持有
//! `opentelemetry::Context`（`otel_context` 字段），导致基础层对
//! OTel 有编译期依赖。现在换成 [`ObserverContext`]——基础层的中立载体，
//! 由后端自己 downcast 出自己的父子上下文。
//!
//! # 为什么不是 `agent` 的私有类型
//!
//! 工具（[`crate::tool::Tool`]）与采集层（[`crate::eval`]）都要读执行上下文，
//! 但它又依赖会话与观测载体。放在 `agent` 里会让 `tool` / `eval`
//! 反向依赖编排层；放在这里则形成单向的 `execution → session/conversation`。
//! 观测契约（[`crate::observation`]）反过来依赖本模块，方向仍然单向。
//!
//! `trace_id` 仍然留在本模块：它是**纯字符串**，且 JSONL 轨迹格式与后端无关，
//! 采集层直接读它，那条路径零改动。

use std::any::Any;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use uuid::Uuid;

use crate::{conversation::ContentItem, session::model::Session};

/// 一次执行的取消信号。
///
/// # 为什么不用 `tokio_util::CancellationToken`
///
/// 只多一个依赖解决一个很小的问题。`watch` 已经能表达"一次性广播 +
/// 后来者仍能读到已取消状态"，且 `tokio` 已是必需依赖。
///
/// # 语义
///
/// - 取消是**单向且幂等**的：第一次 `cancel()` 之后，所有等待者都会被唤醒；
/// - `cancelled()` 在已取消时立即返回，不会漏掉"取消发生在等待之前"的竞态；
/// - 它只负责**通知**。真正中止 LLM/工具 future 由调用方用
///   `tokio::select!` 落实。
#[derive(Debug)]
pub struct Cancellation {
    sender: watch::Sender<bool>,
    receiver: watch::Receiver<bool>,
}

impl Cancellation {
    pub fn new() -> Self {
        let (sender, receiver) = watch::channel(false);
        Self { sender, receiver }
    }

    /// 发出取消信号（幂等）。
    pub fn cancel(&self) {
        // 没有接收者时 send 会失败；我们始终持有 receiver，因此忽略即可。
        let _ = self.sender.send(true);
    }

    /// 当前是否已取消。
    pub fn is_cancelled(&self) -> bool {
        *self.receiver.borrow()
    }

    /// 等待取消；若已经取消则立即返回。
    pub async fn cancelled(&self) {
        let mut receiver = self.receiver.clone();
        if *receiver.borrow() {
            return;
        }
        while receiver.changed().await.is_ok() {
            if *receiver.borrow() {
                return;
            }
        }
        // 发送端被丢弃等价于"不会再有人发取消信号"。
        // 调用方通常持有 Arc，因此这条路径实际上不会发生；
        // 真发生了就当作永远不取消。
        std::future::pending::<()>().await;
    }
}

impl Default for Cancellation {
    fn default() -> Self {
        Self::new()
    }
}

/// 取消错误的标准文案。
///
/// A2A 层用 `Cancellation::is_cancelled()` 区分"取消"与"真正失败"，
/// 不靠解析错误文本来判断。
pub const CANCELLED_MESSAGE: &str = "agent run cancelled";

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

/// 执行结果的终态。
///
/// 定义在基础层而不是 `agent`：观测契约（[`crate::observation`]）与
/// 采集层都要读取它，若留在 `agent` 会让契约层反向依赖编排层。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentStatus {
    Complete,
    PendingConfirmation,
    Error,
}

/// 观测上下文：承载父子 span 关系的**后端中立**载体。
///
/// # 为什么和执行上下文放在一起
///
/// 它是 `ExecutionContext.observer` 字段的类型。放在观测契约模块里会让
/// `execution → observation`、`observation → execution` 互相依赖；
/// 放在这里，依赖方向是单向的：观测契约（[`crate::observation`]）读取执行上下文，
/// 执行上下文不反向依赖观测契约。
///
/// 后端需要携带自己的父子上下文（OTel 是 `opentelemetry::Context`）。
/// 用 `Arc<dyn Any + Send + Sync>` 做 type erasure 是妥协，换来的是
/// 基础层对具体遥测后端零编译期依赖。
///
/// # 为什么是 `Arc` 而不是 `Box`
///
/// `ExecutionContext` 需要 `Clone`（转移给子 agent 时要克隆）。`Arc` 让克隆
/// 共享同一份父上下文，符合"子 agent 继承父 span 树"的语义。
#[derive(Clone)]
pub struct ObserverContext {
    /// 后端私有的父子上下文（OTel 的 `Context`、Datadog 的 payload……）。
    ///
    /// `None` 表示"没有后端上下文"，即把新 span 当作 trace 的根。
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
    /// - `Some(&T)`：载体里恰好是类型 `T`；
    /// - `None`：载体为空，或装的是别的后端的类型（应视为"没有父 span"）。
    pub fn downcast_ref<T: Any>(&self) -> Option<&T> {
        self.inner.as_ref()?.downcast_ref::<T>()
    }

    /// 是否携带后端上下文。
    pub fn is_empty(&self) -> bool {
        self.inner.is_none()
    }
}

/// 默认 = 没有父 span。
impl Default for ObserverContext {
    fn default() -> Self {
        Self::empty()
    }
}

/// `dyn Any` 打不出来，只报告"有没有父上下文"。
impl std::fmt::Debug for ObserverContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObserverContext")
            .field("has_parent", &self.inner.is_some())
            .finish()
    }
}

/// 一次 agent 运行的 token 结构。
///
/// `total` 是各项之和；API 返回的 usage 仍是权威总量，这里用于回答
/// “token 到底花在哪”：系统指令、记忆、策略、历史、工具调用/结果/schema。
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct TokenBreakdown {
    /// 基础 instructions（含安全线与链路提示）。
    pub instructions: u64,
    /// 记忆注入。
    pub memory: u64,
    /// 策略规则注入。
    pub strategy: u64,
    /// 历史消息。
    pub history: u64,
    /// 工具调用参数。
    pub tool_calls: u64,
    /// 工具结果。
    pub tool_results: u64,
    /// 工具 schema。
    pub tool_schema: u64,
    /// 合计。
    pub total: u64,
}

impl TokenBreakdown {
    pub fn merge(&mut self, other: &Self) {
        self.instructions += other.instructions;
        self.memory += other.memory;
        self.strategy += other.strategy;
        self.history += other.history;
        self.tool_calls += other.tool_calls;
        self.tool_results += other.tool_results;
        self.tool_schema += other.tool_schema;
        self.total += other.total;
    }

    pub fn mean(&self, divisor: u64) -> Self {
        if divisor == 0 {
            return Self::default();
        }
        Self {
            instructions: self.instructions / divisor,
            memory: self.memory / divisor,
            strategy: self.strategy / divisor,
            history: self.history / divisor,
            tool_calls: self.tool_calls / divisor,
            tool_results: self.tool_results / divisor,
            tool_schema: self.tool_schema / divisor,
            total: self.total / divisor,
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct ExecutionContext {
    pub execution_id: String,
    pub current_step: usize,
    pub session: Session,

    /// 待执行的转移目标。
    ///
    /// `transfer_to_agent` 工具只负责写入这个字段，真正的控制权交接由
    /// [`crate::agent::model::Agent::run_in_context`] 在一步结束后完成。
    pub transfer_to: Option<String>,

    /// 已经发生的转移次数，用来防止 agent 之间无限来回转移。
    pub transfer_count: usize,

    /// 转移路径，仅用于日志和调试，例如 `router -> math`。
    pub transfer_history: Vec<String>,

    /// 是否请求了重新规划。
    ///
    /// # 这��字段让「自我诊断」有了控制流后果
    ///
    /// 以前 `ReflectionTool` 的 `need_replan` 参数被解析出来，
    /// 但**没有任何代码消费它**——模型说"需要重新规划"，系统只当
    /// 成一串字符串。那时的 reflection 是**装饰性工具**。
    ///
    /// 现在它是一个真实的信号：agent 在本步结束时检查它，
    /// 若为真则**清空已积累的 assistant/tool 消息**并重新思考。
    ///
    /// # 为什么是「清空消息」而不是「加一条提示」
    ///
    /// 重规划意味着**当前这条路走不通**。若只是追加一句"请重新规划"，
    /// 模型会在旧轨迹上继续打补丁——那是修订（revision），不是重规划。
    /// 清空消息让它从"当前掌握的事实"重新出发，
    /// 这才是 reflection 描述里说的 "ERROR ANALYSIS"。
    ///
    /// # 与转移的区别
    ///
    /// - 转移（`transfer_to`）换**agent**；
    /// - 重规划（`replan_requested`）换**思路**，agent 不变。
    ///
    /// 两者可以同时发生，但重规划优先——它会让当前 agent 重新想一遍，
    /// 而不是急着把活儿丢给别人。
    pub replan_requested: bool,

    /// 已经重规划过几次。
    ///
    /// 防止"反思 → 重规划 → 又反思 → 再重规划"的死循环。
    /// 达到上限后不再重规划，改为继续走完当前路径。
    pub replan_count: usize,

    /// 观测上下文（agent 层中立载体，承载父子 span 关系）。
    ///
    /// # 为什么需要显式携带
    ///
    /// OTel 的 span 父子关系默认走**线程局部**的当前上下文。
    /// 本项目的 agent 循环是 `async` 的：一个 tokio 任务里，
    /// 线程可能在 await 点被调度到别的任务上，"当前 span"就不再可靠。
    ///
    /// 显式把上下文挂在执行上下文里传递，才能保证：
    ///
    /// ```text
    ///   invoke_agent（根 span）
    ///     ├── chat（推理 span）
    ///     ├── execute_tool（工具 span）
    ///     └── invoke_agent（转移给子 agent 时，仍是子节点）
    /// ```
    pub observer: ObserverContext,

    /// 本次运行的 trace id（十六进制字符串）。
    ///
    /// 用来把 OTel span 树和 JSONL 轨迹对账：两边说的是同一件事，
    /// 必须有共同的标识。
    pub trace_id: String,

    /// 本次运行使用的进化基因 id。
    ///
    /// 轨迹按它分组，才能回答"这个版本的准确率/延迟是多少"。
    pub genome_id: String,

    /// 基因对应的代数。回滚会生成新代数，历史只增不减。
    pub generation: u64,

    /// 本题回合累计的 token 结构（估算值，用于成本归因）。
    pub token_breakdown: TokenBreakdown,

    /// 本次回合累计的输入 token。
    pub input_tokens: u64,
    /// 本次回合累计的输出 token。
    pub output_tokens: u64,
    /// 本次回合的累计步数（**跨 agent 转移不重置**）。
    ///
    /// `current_step` 是单个 agent 的步数预算，转移时会清零；
    /// 这里记录整次用户回合真正走了多少步，供轨迹与成本观测使用。
    pub total_steps: usize,
    /// 当前执行 agent 使用的模型名（转移后取最后一个 agent）。
    pub model: String,

    /// 本次运行的取消信号（可选）。
    ///
    /// A2A 服务端会为每个任务注册一个；终端 REPL 目前不设置。
    /// 运行时在每一步、LLM 请求与工具执行处检查它。
    pub cancellation: Option<Arc<Cancellation>>,

    /// 流式文本接收端（可选）。
    ///
    /// 设置后，推理阶段会走 SSE 流，把 content delta 实时交给应用层。
    /// 未设置时保持一次性请求/响应。
    pub token_sink: Option<SharedTokenSink>,
}

/// 转移路径在字符串表示里使用的分隔符。
///
/// 只在这里定义一次：写入（[`ExecutionContext::record_transfer`]）与
/// 读取（[`ExecutionContext::last_transfer_target`]）必须使用同一个分隔符，
/// 否则解析会静默失效。
const TRANSFER_HOP_SEPARATOR: &str = " -> ";

impl ExecutionContext {
    pub fn new(session: Session) -> Self {
        Self {
            execution_id: Uuid::new_v4().to_string(),
            current_step: 0,
            session,
            transfer_to: None,
            transfer_count: 0,
            transfer_history: Vec::new(),
            replan_requested: false,
            replan_count: 0,
            observer: ObserverContext::default(),
            trace_id: String::new(),
            genome_id: "baseline".to_owned(),
            generation: 0,
            token_breakdown: TokenBreakdown::default(),
            input_tokens: 0,
            output_tokens: 0,
            total_steps: 0,
            model: String::new(),
            cancellation: None,
            token_sink: None,
        }
    }

    /// 累加一次 LLM 调用的 token 用量。
    pub fn record_usage(&mut self, input_tokens: u32, output_tokens: u32) {
        self.input_tokens += u64::from(input_tokens);
        self.output_tokens += u64::from(output_tokens);
    }

    /// 累加一次请求的 token 结构。
    pub fn record_token_breakdown(&mut self, breakdown: &TokenBreakdown) {
        self.token_breakdown.merge(breakdown);
    }

    /// 本次回合累计 token。
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens + self.output_tokens
    }

    /// 绑定一个取消信号。
    pub fn with_cancellation(mut self, cancellation: Arc<Cancellation>) -> Self {
        self.cancellation = Some(cancellation);
        self
    }

    /// 绑定流式 token 接收端。
    pub fn with_token_sink(mut self, sink: SharedTokenSink) -> Self {
        self.token_sink = Some(sink);
        self
    }

    /// 是否走流式推理。
    pub fn is_streaming(&self) -> bool {
        self.token_sink.is_some()
    }

    /// 当前是否已被取消。
    pub fn is_cancelled(&self) -> bool {
        self.cancellation
            .as_ref()
            .is_some_and(|cancellation| cancellation.is_cancelled())
    }

    pub fn increment_step(&mut self) {
        self.current_step += 1;
        self.total_steps += 1;
    }

    /// 开始一个全新的用户回合。
    ///
    /// 每个回合都是**独立的一次执行**：步数预算、转移次数、转移路径与
    /// 重规划次数都应重新计数。把这些字段的复位收在这里，而不是散在
    /// 调用点逐个清零——漏掉一个（例如曾经的 `replan_count`）会让
    /// 上一轮的预算悄悄吃掉这一轮的额度。
    pub fn begin_turn(&mut self) {
        self.current_step = 0;
        self.total_steps = 0;
        self.transfer_count = 0;
        self.transfer_history.clear();
        self.transfer_to = None;
        self.replan_requested = false;
        self.replan_count = 0;
        self.input_tokens = 0;
        self.output_tokens = 0;
        self.model.clear();
    }

    /// 记录一次 agent 转移，返回累计转移次数。
    ///
    /// 转移意味着新的执行者从零开始计步，因此这里同时复位 `current_step`。
    /// 路径以 `from -> to` 的形式保存——它对用户可读，也是 A2A 任务
    /// 元数据里的既有格式，因此不改成结构化类型。
    pub fn record_transfer(&mut self, from: &str, to: &str) -> usize {
        self.current_step = 0;
        self.transfer_count += 1;
        self.transfer_history
            .push(format!("{from}{TRANSFER_HOP_SEPARATOR}{to}"));
        self.transfer_count
    }

    /// 最后一次转移的接收方；从未转移时为 `None`。
    ///
    /// 调用方不应该自己拆 `" -> "`：分隔符与写入逻辑必须同源，
    /// 否则改了一处就会得到静默错误的 agent 名。
    pub fn last_transfer_target(&self) -> Option<&str> {
        self.transfer_history
            .last()
            .and_then(|hop| hop.rsplit_once(TRANSFER_HOP_SEPARATOR))
            .map(|(_, to)| to)
    }

    /// 记录本次运行的 trace id。
    pub fn set_trace_id(&mut self, trace_id: impl Into<String>) {
        self.trace_id = trace_id.into();
    }

    /// 丢弃已积累的 assistant / tool 消息，为重新思考做准备。
    ///
    /// # 保留什么
    ///
    /// **保留用户的原始请求**（`role == "user"` 的消息）。
    /// 它是任务的定义——把它一起丢掉，重规划就变成了"重新编一个任务"。
    ///
    /// **丢弃 assistant 与 tool 消息**。它们是当前这条路的痕迹：
    /// 走错的那几步、用错的那个工具。留着它们，模型会在旧轨迹上打补丁，
    /// 那是**修订**（revision），不是**重规划**（replan）。
    ///
    /// # 为什么不碰 `pending_tool_calls`
    ///
    /// 待审批的工具调用是**用户的事**，不是模型的事。
    /// 重规划不该让用户的审批队列消失。
    ///
    /// # 返回
    ///
    /// 被丢弃的消息条数。
    ///
    /// # 为什么放在 `ExecutionContext` 上
    ///
    /// 它操作的是**会话事件**，而事件属于上下文。
    /// 放在 `Agent` 上会让"谁能重规划"这件事依赖于 agent 树的形状——
    /// 但重规划是**上下文状态**，与谁在跑无关。
    pub fn replan(&mut self) -> usize {
        let before = self.session.events.len();

        self.session.events.retain(|event| {
            event.content.iter().all(|item| {
                match item {
                    // 用户消息是任务定义，必须留下。
                    ContentItem::Message(message) => message.role == "user",
                    // assistant 消息与工具痕迹都丢掉。
                    ContentItem::ToolCall(_) | ContentItem::ToolResult(_) => false,
                }
            })
        });

        before - self.session.events.len()
    }

    /// 请求重新规划。
    ///
    /// # 返回
    ///
    /// `true` 表示请求**被接受**；`false` 表示已达上限，请求被忽略。
    ///
    /// # 上限的作用
    ///
    /// 没有上限时，"反思 → 重规划 → 又反思 → 再重规划"会无限循环。
    /// 达到上限后**继续走完当前路径**——一个走不通但能出结果的答案，
    /// 优于一个永远走不到的答案。
    pub fn request_replan(&mut self) -> bool {
        if self.replan_count >= MAX_REPLANS {
            tracing::warn!(
                "replan limit reached ({MAX_REPLANS}); continuing with the current path"
            );
            self.replan_requested = false;
            return false;
        }
        self.replan_count += 1;
        self.replan_requested = true;
        true
    }
}

/// 单次运行内允许的最大重规划次数。
///
/// 2 次是个务实的选择：给模型两次"想清楚"的机会，
/// 又不至于让它在原地打转。
pub const MAX_REPLANS: usize = 2;

#[cfg(test)]
mod tests {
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
}
