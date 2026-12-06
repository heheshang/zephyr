//! 观测契约：`AgentObserver`（运行时只报告发生了什么）与
//! `ScopeSink`（作用域对象的内部契约）。

use crate::{
    execution::AgentStatus,
    observation::{AgentOutcome, AgentScope, ChatScope, ObserverContext, ToolScope},
};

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
/// 回填方法给的是**默认空实现**：不记录内容的后端（如
/// [`crate::observation::NullObserver`]）直接用默认行为即可，不需要写样板代码。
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
    ///（`tool_execution_failed`），不应从错误文本里推导。
    fn set_tool_error(&mut self, _description: &str) {}

    /// 回填根 span 的输入/输出内容（`invoke_agent` 作用域专用）。
    fn record_agent_content(&mut self, _outcome: &AgentOutcome<'_>) {}

    /// 回填推理输出与 token 用量（`chat` 作用域专用）。
    fn record_chat_output(&mut self, _output: Option<&str>, _usage: Option<(u32, u32)>) {}

    /// 回填工具返回值（`execute_tool` 作用域专用）。
    fn record_tool_result(&mut self, _result: &str) {}
}
