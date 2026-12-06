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

use std::sync::Arc;

use uuid::Uuid;

use crate::{conversation::ContentItem, session::model::Session};

mod cancellation;
mod observer;
mod status;
mod token_sink;
mod tokens;

#[cfg(test)]
mod tests;

pub use cancellation::{CANCELLED_MESSAGE, Cancellation};
pub use observer::ObserverContext;
pub use status::AgentStatus;
pub use token_sink::{SharedTokenSink, TokenSink};
pub use tokens::TokenBreakdown;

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
    ///
    /// # 为什么还要换新的 `execution_id`
    ///
    /// 会话事件是**跨回合累积**的（`Session::events` 一直追加）。
    /// `execution_id` 是回合的天然边界标记——所有事件都带它，
    /// 因此「本回合的事件」=「`execution_id` 等于当前值的事件」。
    ///
    /// 不换新的 `execution_id`，上一回合的事件就无法与本回合区分开，
    /// 于是会出现两类静默错误：
    ///
    /// - `final_answer_output` 命中**上一回合**的 `final_answer`，
    ///   模型还没回答就把上一题的答案吐出来；
    /// - JSONL 轨迹把**整个会话**当成一次运行，
    ///   `input` 是第一轮的问题、`tools_called` 累积了所有轮次。
    ///
    /// 两者都会污染 CI 门禁的判定，所以回合边界必须可识别。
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
        self.execution_id = Uuid::new_v4().to_string();
    }

    /// 本回合的事件：按 `execution_id` 从会话事件流里筛出来的那些。
    ///
    /// # 为什么按 `execution_id` 而不是按索引
    ///
    /// 索引（`events[turn_start..]`）依赖「本回合的事件一定追加在末尾」。
    /// 而 `execution_id` 是事件**自带**的归属标记——即使某条事件被重排、
    /// 或从别处并入，归属依然成立。
    ///
    /// # 退化行为
    ///
    /// 当会话里**一条事件都没有** `execution_id` 匹配时（例如从旧版本
    /// 持久化库读出来的会话，其事件没有这个字段），返回空列表。
    /// 「没有匹配」比「全都匹配」更安全：宁可漏掉轨迹，也不要把别的
    /// 回合的历史冒充成本回合的产出。
    pub fn turn_events(&self) -> Vec<&crate::conversation::AgentEvent> {
        self.session
            .events
            .iter()
            .filter(|event| event.execution_id == self.execution_id)
            .collect()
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
    /// # 为什么只清理本回合
    ///
    /// 会话事件是跨回合累积的。早先这里对**整个会话**做 `retain`，
    /// 于是第 2 回合的一次重规划会把第 1 回合的 assistant/tool 历史
    /// 一起抹掉。
    ///
    /// 但第 1 回合早已结束、答案早已交付，那些历史不该被追溯删除。
    /// 更糟的是保留规则对 user 消息生效——第 1 回合的 user 消息还留着，
    /// 它的回答却没了，于是会话里留下「有问无答」的孤儿消息。
    ///
    /// 回合边界由 `execution_id` 标记（见 [`Self::begin_turn`]）。
    ///
    /// # 为什么复位 `current_step`
    ///
    /// 被丢弃的那些步骤是**白走的**——它们的产出已经被丢掉，模型不会再
    /// 参考。不复位的话，它们照样吃掉 `max_steps` 预算：
    /// 一个 `max_steps = 6` 的 agent 反思两次就只剩 4 步可用，
    /// 而实际只干了 2 步有效工作，最后却以「超出最大步数」失败。
    ///
    /// 这与 [`Self::record_transfer`] 的处理一致：换执行者、换思路，
    /// 都意味着「从零开始计步」。`total_steps` 不复位——它记的是
    /// 本回合**实际走过的**步数，是成本观测与轨迹的事实，不能篡改。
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
        let execution_id = self.execution_id.clone();

        self.session.events.retain(|event| {
            // 只清理**本回合**的事件。
            //
            // 早先这里对整个会话做 `retain`——于是第 2 回合的一次重规划
            // 会把第 1 回合的 assistant/tool 历史也一起抹掉。
            // 但第 1 回合早已结束、答案早已交付，那些历史不该被追溯删除；
            // 更糟的是它的 user 消息还留着（保留规则对 user 生效），
            // 于是会话里出现「有问无答」的孤儿消息。
            if event.execution_id != execution_id {
                return true;
            }
            event.content.iter().all(|item| {
                match item {
                    // 用户消息是任务定义，必须留下。
                    ContentItem::Message(message) => message.role == "user",
                    // assistant 消息与工具痕迹都丢掉。
                    ContentItem::ToolCall(_) | ContentItem::ToolResult(_) => false,
                }
            })
        });

        // 丢弃的步骤白走了，不该继续占预算。
        self.current_step = 0;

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
