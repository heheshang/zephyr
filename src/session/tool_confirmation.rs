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

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::session::model::Session;

/// 挂起项定义在会话模型里；这里 re-export，保持审批模块的导入入口完整。
pub use crate::session::model::PendingToolCall;

/// 会话状态里存放审批结果的键。
pub const TOOL_CONFIRMATIONS_KEY: &str = "tool_confirmations";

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
/// `Ok(None)` 表示会话里没有待处理的审批结果——这是**正常情况**。
///
/// 反序列化失败返回 `Err`：损坏的审批数据不能静默当成「用户拒绝」，
/// 那会让所有挂起工具都变成未批准，真正的原因却消失了。
/// 因此解析成功后才删键，损坏的数据留在会话里便于排查。
pub fn take_tool_confirmations(
    session: &mut Session,
) -> anyhow::Result<Option<Vec<ToolConfirmation>>> {
    let Some(value) = session.state.get(TOOL_CONFIRMATIONS_KEY).cloned() else {
        return Ok(None);
    };
    let confirmations =
        serde_json::from_value(value).context("corrupted tool confirmations in session state")?;
    session.state.remove(TOOL_CONFIRMATIONS_KEY);
    Ok(Some(confirmations))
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

        let taken = take_tool_confirmations(&mut session)
            .expect("读取审批结果不应失败")
            .expect("应当取出审批结果");
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].tool_call_id, "call-1");
        assert!(taken[0].approved);
    }

    #[test]
    fn taking_confirmations_clears_the_key() {
        // 一次性语义：取出后键必须消失，否则下一轮会重复执行已批过的工具。
        let mut session = Session::new("s1".to_owned(), None);
        set_tool_confirmations(&mut session, &[confirmation("call-1", true)]).unwrap();

        assert!(take_tool_confirmations(&mut session).unwrap().is_some());
        assert!(!has_tool_confirmations(&session));
        assert!(take_tool_confirmations(&mut session).unwrap().is_none());
    }

    #[test]
    fn missing_confirmations_return_none_instead_of_panicking() {
        // 没有审批是**正常情况**，不是错误——调用方据此走"没有审批"分支。
        let mut session = Session::new("s1".to_owned(), None);
        assert!(take_tool_confirmations(&mut session).unwrap().is_none());
    }

    #[test]
    fn corrupted_confirmations_are_an_error_and_are_not_silently_discarded() {
        let mut session = Session::new("s1".to_owned(), None);
        session.state.insert(
            TOOL_CONFIRMATIONS_KEY.to_owned(),
            serde_json::json!({ "not": "an array" }),
        );

        assert!(
            take_tool_confirmations(&mut session).is_err(),
            "损坏的审批数据必须报错，不能当成「用户拒绝」"
        );
        assert!(
            has_tool_confirmations(&session),
            "解析失败时保留原值，避免故障原因被抹掉"
        );
    }
}
