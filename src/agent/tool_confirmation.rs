//! 工具审批：挂起项、审批结果，以及**会话状态里的存取协议**。
//!
//! # 会话状态键
//!
//! 审批结果通过 `session.state` 传递——因为它必须跨"agent 挂起 →
//! 用户回答 → agent 恢复"这条边界，而这条边界跨越的是**两次独立的
//! agent 调用**，只有会话是共同的载体。
//!
//! 键名与读写封装集中在这里，避免裸字符串散落在三个模块里
//! （agent 运行时、终端回合、AgentTool 包装器）。

use async_openai::types::chat::ChatCompletionMessageToolCall;
use serde::{Deserialize, Serialize};

use crate::session::model::Session;

/// 会话状态里存放审批结果的键。
pub const TOOL_CONFIRMATIONS_KEY: &str = "tool_confirmations";

/// 一个等待用户批准的工具调用。
#[derive(Debug, Deserialize, Clone)]
pub struct PendingToolCall {
    /// 模型发起的原始调用。
    pub tool_call: ChatCompletionMessageToolCall,
    /// 展示给用户的确认提示。
    pub confirmation_message: String,
}

impl PendingToolCall {
    pub fn new(tool_call: ChatCompletionMessageToolCall, confirmation_message: String) -> Self {
        Self {
            tool_call,
            confirmation_message,
        }
    }
}

/// 用户对一次工具调用的审批结果。
#[derive(Debug, Serialize, Deserialize)]
pub struct ToolConfirmation {
    /// 对应的工具调用 id。
    pub tool_call_id: String,
    /// 用户的理由（可选）。
    pub reason: Option<String>,
    /// 是否批准。
    pub approved: bool,
    /// 用户改写过的参数（可选）。
    ///
    /// 非空时，这些参数会**覆盖**模型原始生成的参数。
    pub modified_arguments: Option<ToolArguments>,
}

/// 工具参数。
pub type ToolArguments = serde_json::Map<String, serde_json::Value>;

/// 把审批结果写入会话状态。
///
/// 失败（序列化出错）时返回 `Err`——审批结果是**必须送达**的数据，
/// 静默丢弃会让 agent 拿到"未批准"的假象。
pub fn set_tool_confirmations(
    session: &mut Session,
    confirmations: &[ToolConfirmation],
) -> anyhow::Result<()> {
    let value = serde_json::to_value(confirmations)?;
    session
        .state
        .insert(TOOL_CONFIRMATIONS_KEY.to_owned(), value);
    Ok(())
}

/// 从会话状态取出审批结果，并**清除**该键。
///
/// # 为什么是"取出并清除"
///
/// 这是一次性数据：审批结果被消费之后必须消失，否则下一轮
/// agent 调用会**重复执行**上一轮已经批过的工具。
///
/// # 返回
///
/// `None` 表示会话里没有待处理的审批结果——
/// 这是一个**正常情况**（比如根本没发生过审批），不是错误。
/// 因此这里不用 `unwrap`：调用方据此走"没有审批"分支即可。
pub fn take_tool_confirmations(session: &mut Session) -> Option<Vec<ToolConfirmation>> {
    let value = session.state.remove(TOOL_CONFIRMATIONS_KEY)?;
    serde_json::from_value(value).ok()
}

/// 会话里是否存有待处理的审批结果。
pub fn has_tool_confirmations(session: &Session) -> bool {
    session.state.contains_key(TOOL_CONFIRMATIONS_KEY)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn confirmation(id: &str, approved: bool) -> ToolConfirmation {
        ToolConfirmation {
            tool_call_id: id.to_owned(),
            reason: None,
            approved,
            modified_arguments: None,
        }
    }

    #[test]
    fn confirmations_round_trip_through_session_state() {
        let mut session = Session::new("s1".to_owned(), None);
        assert!(!has_tool_confirmations(&session));

        set_tool_confirmations(&mut session, &[confirmation("call-1", true)]).unwrap();
        assert!(has_tool_confirmations(&session));

        let taken = take_tool_confirmations(&mut session).expect("应当取出审批结果");
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].tool_call_id, "call-1");
        assert!(taken[0].approved);
    }

    #[test]
    fn taking_confirmations_clears_the_key() {
        // 一次性语义：取出后键必须消失，否则下一轮会重复执行已批过的工具。
        let mut session = Session::new("s1".to_owned(), None);
        set_tool_confirmations(&mut session, &[confirmation("call-1", true)]).unwrap();

        assert!(take_tool_confirmations(&mut session).is_some());
        assert!(!has_tool_confirmations(&session));
        assert!(take_tool_confirmations(&mut session).is_none());
    }

    #[test]
    fn missing_confirmations_return_none_instead_of_panicking() {
        // 没有审批是**正常情况**，不是错误——调用方据此走"没有审批"分支。
        let mut session = Session::new("s1".to_owned(), None);
        assert!(take_tool_confirmations(&mut session).is_none());
    }
}
