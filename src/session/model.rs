use std::collections::HashMap;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::conversation::AgentEvent;

/// 一个等待用户批准的工具调用。
///
/// # 为什么定义在会话层
///
/// 审批要跨"agent 挂起 → 用户回答 → agent 恢复"两次**独立的** agent 调用，
/// 只有 `Session` 是共同的载体。把挂起项定义在 `agent` 里，会让
/// `session` 反向依赖编排层；定义在这里，`agent` 只是它的使用者。
///
/// # 为什么不用 SDK 的 `ChatCompletionMessageToolCall`
///
/// 会话是领域层，不应持有厂商 DTO。把 OpenAI 的类型搬到这里，会让
/// `session` 对 `async-openai` 有编译期依赖，换供应商就要改领域模型。
/// 只保留审批真正需要的四个字段：id、名字、原始参数（JSON 文本）、确认提示。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingToolCall {
    /// 对应的工具调用 id。
    pub tool_call_id: String,
    /// 工具名。
    pub name: String,
    /// 模型生成的原始参数（JSON 文本），审批通过后原样交给工具。
    pub arguments: String,
    /// 展示给用户的确认提示。
    pub confirmation_message: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Session {
    pub session_id: String,
    pub user_id: Option<String>,
    pub events: Vec<AgentEvent>,
    pub state: State,
    pub created_at: chrono::DateTime<Utc>,
    pub updated_at: chrono::DateTime<Utc>,
    pub pending_tool_calls: Vec<PendingToolCall>,
}

impl Session {
    pub fn new(session_id: String, user_id: Option<String>) -> Self {
        let now = Utc::now();
        Session {
            session_id,
            user_id,
            events: Vec::new(),
            state: HashMap::new(),
            created_at: now,
            updated_at: now,
            pending_tool_calls: Vec::new(),
        }
    }

    pub fn add_event(&mut self, event: AgentEvent) {
        self.events.push(event);
        self.updated_at = Utc::now();
    }

    pub fn add_pending_tool_call(&mut self, pending_tool_call: PendingToolCall) {
        self.pending_tool_calls.push(pending_tool_call);
        self.updated_at = Utc::now();
    }
}

pub type State = HashMap<String, serde_json::Value>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutations_refresh_updated_at() {
        let mut session = Session::new("s1".to_owned(), None);
        let stale = Utc::now() - chrono::Duration::hours(1);

        session.updated_at = stale;
        session.add_event(AgentEvent::new("e1", "user", vec![]));
        assert!(session.updated_at > stale, "追加事件后时间戳必须刷新");

        session.updated_at = stale;
        session.add_pending_tool_call(PendingToolCall {
            tool_call_id: "call-1".to_owned(),
            name: "delete_file".to_owned(),
            arguments: "{}".to_owned(),
            confirmation_message: "confirm?".to_owned(),
        });
        assert!(session.updated_at > stale, "挂起审批后时间戳必须刷新");
    }
}
