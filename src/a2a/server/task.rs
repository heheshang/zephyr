//! 任务准备：把客户端消息变成"进入工作状态"的 A2A 任务。
//!
//! # 为什么单独一层
//!
//! 阻塞式 `SendMessage` 与流式 `SendStreamingMessage` 在**执行前**要做同一组
//! 决策：
//!
//! ```text
//!   消息校验
//!     │
//!     ├── message.taskId 指定任务？──► 取该任务（不存在则 TaskNotFound）
//!     ├── message.contextId 存在？ ──► 取该上下文里历史最长的任务
//!     └── 都没有 ────────────────────► 新建任务
//!     │
//!     ▼
//!   合并消息进 history ──► 补齐 contextId ──► 置为 WORKING
//! ```
//!
//! 这两条路径此前各写一份，且选择规则不一致（阻塞式取"历史最长"，
//! 流式取"第一个非终态"）。收敛到这里之后，规则只有一处定义。

use crate::a2a::{
    error::A2AError,
    server::{A2AServerState, executor},
    task_store::{TaskLifecycle, merge_or_create_task},
    types::{Message, Task},
};

/// 校验客户端消息是否可用于执行。
///
/// 规范 4.1.2 节要求消息至少包含一个 part，否则 agent 无从知道要处理什么。
pub fn validate_message(message: &Message) -> Result<(), A2AError> {
    if message.parts.is_empty() {
        Err(A2AError::InvalidParams(
            "message must contain at least one part".to_owned(),
        ))
    } else {
        Ok(())
    }
}

/// 找到这条消息应当延续的任务。
///
/// 选择顺序（规范 3.4.2 节的"任务标识语义"）：
///
/// 1. `message.taskId` 指定了任务：直接取它；不存在则报 `TaskNotFound`，
///    而不是悄悄新建一个任务——那会让客户端误以为在续接原任务。
/// 2. `message.contextId` 存在：取该上下文里**历史最长**的任务，即最近
///    进行到最深的一轮。
/// 3. 都没有：`None`，由调用方新建。
pub async fn resolve_existing(
    state: &A2AServerState,
    message: &Message,
) -> Result<Option<Task>, A2AError> {
    if let Some(task_id) = &message.task_id {
        return state
            .task_store
            .get(task_id)
            .await
            .map(Some)
            .ok_or_else(|| A2AError::TaskNotFound(task_id.clone()));
    }

    let Some(context_id) = message.context_id.as_deref() else {
        return Ok(None);
    };

    Ok(state
        .task_store
        .list_by_context(context_id)
        .await
        .into_iter()
        .max_by_key(|task| task.history.len()))
}

/// 把一条客户端消息合并成"工作状态"的任务。
///
/// 返回的任务已经：
///
/// - 追加了本次消息（新建任务时为第一条历史）；
/// - 补齐了 `contextId`（首条消息由服务端分配）；
/// - 状态置为 `TASK_STATE_WORKING`。
pub async fn prepare_task(state: &A2AServerState, message: Message) -> Result<Task, A2AError> {
    validate_message(&message)?;

    let existing = resolve_existing(state, &message).await?;
    let context_id = message.context_id.clone();
    let mut task = merge_or_create_task(existing, message, context_id);

    executor::ensure_context_id(&mut task);
    task.status = TaskLifecycle::working();

    Ok(task)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{
        a2a::{
            card::AgentCard,
            task_store::InMemoryTaskStore,
            types::{Role, TaskState},
        },
        agent::model::Agent,
        session::session_manager::InMemorySessionManager,
        tool::ToolBox,
    };

    fn state() -> A2AServerState {
        let agent = Arc::new(Agent::new(
            "test-model".to_owned(),
            vec!["test".to_owned()],
            Arc::new(ToolBox::new()),
        ));
        let card = AgentCard::from_agent(&agent, "http://127.0.0.1/rpc", "1.0");
        A2AServerState::new(
            agent,
            card,
            Arc::new(InMemoryTaskStore::new()),
            Arc::new(InMemorySessionManager::new()),
        )
    }

    fn message(text: &str, context_id: Option<&str>, task_id: Option<&str>) -> Message {
        let mut message = Message::new_text(Role::User, text, context_id.map(str::to_owned), None);
        message.task_id = task_id.map(str::to_owned);
        message
    }

    #[test]
    fn empty_message_is_rejected() {
        let mut message = Message::new_text(Role::User, "x", None, None);
        message.parts.clear();
        let error = validate_message(&message).unwrap_err();
        assert_eq!(error.code(), -32602);
    }

    #[tokio::test]
    async fn prepare_task_creates_a_working_task_with_context() {
        let state = state();
        let task = prepare_task(&state, message("hello", None, None))
            .await
            .unwrap();

        assert_eq!(task.state(), TaskState::Working);
        assert!(task.context_id.is_some());
        assert_eq!(task.history.len(), 1);
        // 最后一条历史消息也带上服务端分配的 contextId。
        assert_eq!(task.history[0].context_id, task.context_id);
    }

    #[tokio::test]
    async fn prepare_task_prefers_the_task_id() {
        let state = state();

        let mut longer = Task::new_submitted(Some("ctx".into()));
        longer.history.push(message("old", Some("ctx"), None));
        longer.history.push(message("older", Some("ctx"), None));
        state.task_store.save(longer).await.unwrap();

        let mut target = Task::new_submitted(Some("ctx".into()));
        state.task_store.save(target.clone()).await.unwrap();

        let task = prepare_task(&state, message("next", Some("ctx"), Some(&target.id)))
            .await
            .unwrap();

        assert_eq!(task.id, target.id);
        assert_eq!(task.history.len(), 1);
        target.history.push(message("next", Some("ctx"), None));
        assert_eq!(task.history.len(), target.history.len());
    }

    #[tokio::test]
    async fn prepare_task_continues_the_deepest_task_in_context() {
        let state = state();

        let mut shallow = Task::new_submitted(Some("ctx".into()));
        shallow.history.push(message("one", Some("ctx"), None));
        state.task_store.save(shallow).await.unwrap();

        let mut deep = Task::new_submitted(Some("ctx".into()));
        deep.history.push(message("one", Some("ctx"), None));
        deep.history.push(message("two", Some("ctx"), None));
        state.task_store.save(deep.clone()).await.unwrap();

        let task = prepare_task(&state, message("three", Some("ctx"), None))
            .await
            .unwrap();

        assert_eq!(task.id, deep.id);
        assert_eq!(task.history.len(), 3);
    }

    #[tokio::test]
    async fn prepare_task_reports_missing_explicit_task() {
        let state = state();
        let error = prepare_task(&state, message("hi", Some("ctx"), Some("missing")))
            .await
            .unwrap_err();
        assert_eq!(error.code(), -32001);
    }
}
