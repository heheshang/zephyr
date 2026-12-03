//! 执行上下文：一次 agent 运行的全部状态。
//!
//! # 职责
//!
//! 承载"这次运行发生了什么"：会话与事件、步数、转移路径、待审批工具调用。
//!
//! # 与观测的关系
//!
//! 本模块**不认识**任何具体遥测后端。原来这里直接持有
//! `opentelemetry::Context`（`otel_context` 字段），导致 `agent` 模块对
//! OTel 有编译期依赖。现在换成 [`ObserverContext`]——agent 层的中立载体，
//! 由后端自己 downcast 出自己的父子上下文。
//!
//! `trace_id` 仍然留在本模块：它是**纯字符串**，且 JSONL 轨迹格式与后端无关，
//! 采集层直接读它，那条路径零改动。

use uuid::Uuid;

use crate::{
    agent::{event::ContentItem, observer::ObserverContext},
    session::model::Session,
};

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
}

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
        }
    }

    pub fn increment_step(&mut self) {
        self.current_step += 1;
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
