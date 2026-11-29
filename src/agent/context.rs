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
    agent::observer::ObserverContext,
    session::model::Session,
};

#[derive(Debug, Default, Clone)]
pub struct ExecutionContext {
    pub execution_id: String,
    pub current_step: usize,
    pub final_result: Option<String>,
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
            final_result: None,
            session,
            transfer_to: None,
            transfer_count: 0,
            transfer_history: Vec::new(),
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
}
