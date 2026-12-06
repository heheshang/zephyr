//! 默认观测器：**完全空实现**——不建 span、不分配、不记录。

use crate::observation::{
    AgentObserver, AgentScope, ChatScope, ObserverContext, ToolScope, local_trace_id,
};

/// # 为什么它住在共享内核而不是 `src/eval/`
///
/// `Agent::new()` 的默认值必须能被 agent 层自己满足，否则
/// `agent` → `eval` → `agent` 形成依赖环。所以默认实现由契约层自带。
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
