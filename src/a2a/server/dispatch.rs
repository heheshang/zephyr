//! A2A 服务端的方法分派。
//!
//! # 分派流程
//!
//! ```text
//!   JSON-RPC 请求
//!     │
//!     ├──▶ 校验 jsonrpc 版本 + A2A-Version 头（规范 9.3 / 3.6）
//!     │
//!     └──▶ 按 method 匹配
//!            ├── SendMessage           ──▶ handle_send_message
//!            ├── GetTask               ──▶ handle_get_task
//!            ├── ListTasks             ──▶ handle_list_tasks
//!            ├── CancelTask            ──▶ handle_cancel_task
//!            ├── SubscribeToTask       ──▶ UnsupportedOperation（暂未实现）
//!            ├── GetExtendedAgentCard  ──▶ 直接回卡片
//!            └── 其他                  ──▶ MethodNotFound（-32601）
//! ```
//!
//! 业务逻辑按方法拆成独立函数。任务定位/合并/校验由 [`task`]
//! 统一提供，阻塞与流式两条路径共用同一套规则。

use std::sync::Arc;

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;

use crate::a2a::{
    error::A2AError,
    jsonrpc::{JsonRpcRequest, JsonRpcResponse, ServiceParams, method, validate_request},
    server::{A2AServerState, task},
    task_store::{TaskLifecycle, ensure_cancelable, truncate_history},
    types::{SendMessageRequest, SendMessageResponse},
};

/// 把 JSON-RPC 响应包成 HTTP 响应。
pub fn json_response(response: JsonRpcResponse, status: StatusCode) -> Response {
    (status, Json(response)).into_response()
}

/// 按 `method` 分派到具体处理逻辑。
pub async fn dispatch(
    state: &Arc<A2AServerState>,
    request: JsonRpcRequest,
    service_params: ServiceParams,
) -> JsonRpcResponse {
    let id = request.id.clone();

    if let Err(error) = validate_request(&request, &service_params) {
        return JsonRpcResponse::failure(id, error);
    }

    let params = request.params.clone().unwrap_or(serde_json::Value::Null);

    match request.method.as_str() {
        method::SEND_MESSAGE => handle_send_message(state, id, params).await,
        method::GET_TASK => handle_get_task(state, id, params).await,
        method::LIST_TASKS => handle_list_tasks(state, id, params).await,
        method::CANCEL_TASK => handle_cancel_task(state, id, params).await,
        method::SUBSCRIBE_TO_TASK => JsonRpcResponse::failure(
            id,
            A2AError::UnsupportedOperation("SubscribeToTask".to_owned()),
        ),
        method::GET_EXTENDED_AGENT_CARD => {
            JsonRpcResponse::success(id, serde_json::to_value(&state.card).unwrap_or_default())
        }
        other => JsonRpcResponse::failure(id, A2AError::MethodNotFound(other.to_owned())),
    }
}

/// `SendMessage` 的处理逻辑。
pub async fn handle_send_message(
    state: &Arc<A2AServerState>,
    id: Option<serde_json::Value>,
    params: serde_json::Value,
) -> JsonRpcResponse {
    let request: SendMessageRequest = match serde_json::from_value(params) {
        Ok(request) => request,
        Err(error) => {
            return JsonRpcResponse::failure(
                id,
                A2AError::InvalidParams(format!("invalid SendMessage params: {error}")),
            );
        }
    };

    let message = request.message;
    let mut task = match task::prepare_task(state, message.clone()).await {
        Ok(task) => task,
        Err(error) => return JsonRpcResponse::failure(id, error),
    };

    let return_immediately = request
        .configuration
        .as_ref()
        .and_then(|config| config.return_immediately)
        .unwrap_or(false);
    let history_length = request
        .configuration
        .as_ref()
        .and_then(|config| config.history_length);

    if let Err(error) = state.task_store.save(task.clone()).await {
        return JsonRpcResponse::failure(id, A2AError::Internal(error.to_string()));
    }

    // 立即返回模式：任务已经在工作状态，**后台真正执行**，客户端随后轮询。
    //
    // 取消信号必须在 `spawn` 之前注册：客户端拿到响应后可能立刻发
    // `CancelTask`，晚了就会错过正在执行的 future。
    if return_immediately {
        let background_state = state.clone();
        let mut background_task = task.clone();
        let background_message = message.clone();
        let task_id = background_task.id.clone();

        background_state.register_cancellation(&task_id);
        tokio::spawn(async move {
            let outcome = crate::a2a::server::executor::run_agent(
                &background_state,
                &background_task,
                &background_message,
            )
            .await;
            let _ = crate::a2a::server::executor::finalize_task(
                &background_state,
                &mut background_task,
                outcome,
                history_length,
            )
            .await;
            background_state.clear_cancellation(&task_id);
        });

        let response = SendMessageResponse::from_task(task);
        return JsonRpcResponse::success(id, serde_json::to_value(response).unwrap_or_default());
    }

    // 阻塞模式：跑完 agent 再返回。
    state.register_cancellation(&task.id);
    let outcome = crate::a2a::server::executor::run_agent(state, &task, &message).await;
    let finalization =
        crate::a2a::server::executor::finalize_task(state, &mut task, outcome, history_length)
            .await;
    state.clear_cancellation(&task.id);

    match finalization {
        // 完成与取消都返回任务本身：取消是调用方的意图，不是协议错误。
        crate::a2a::server::executor::TaskFinalization::Applied
        | crate::a2a::server::executor::TaskFinalization::Canceled => {
            let response = SendMessageResponse::from_task(task);
            JsonRpcResponse::success(id, serde_json::to_value(response).unwrap_or_default())
        }
        crate::a2a::server::executor::TaskFinalization::Failed(message) => {
            JsonRpcResponse::failure(id, A2AError::Internal(message))
        }
    }
}

/// `GetTask` 的处理逻辑。
pub async fn handle_get_task(
    state: &Arc<A2AServerState>,
    id: Option<serde_json::Value>,
    params: serde_json::Value,
) -> JsonRpcResponse {
    #[derive(Deserialize)]
    struct GetTaskParams {
        id: String,
        #[serde(default)]
        history_length: Option<usize>,
    }

    let params: GetTaskParams = match serde_json::from_value(params) {
        Ok(params) => params,
        Err(error) => {
            return JsonRpcResponse::failure(
                id,
                A2AError::InvalidParams(format!("invalid GetTask params: {error}")),
            );
        }
    };

    match state.task_store.get(&params.id).await {
        Some(mut task) => {
            truncate_history(&mut task, params.history_length);
            JsonRpcResponse::success(id, serde_json::to_value(task).unwrap_or_default())
        }
        None => JsonRpcResponse::failure(id, A2AError::TaskNotFound(params.id)),
    }
}

/// `ListTasks` 的处理逻辑。
pub async fn handle_list_tasks(
    state: &Arc<A2AServerState>,
    id: Option<serde_json::Value>,
    params: serde_json::Value,
) -> JsonRpcResponse {
    #[derive(Debug, Default, Deserialize)]
    struct ListTasksParams {
        #[serde(default)]
        context_id: Option<String>,
        #[serde(default)]
        status: Option<String>,
    }

    let params: ListTasksParams = serde_json::from_value(params).unwrap_or_default();

    let mut tasks = match &params.context_id {
        Some(context) => state.task_store.list_by_context(context).await,
        None => state.task_store.list_all().await,
    };

    if let Some(status) = params.status {
        tasks.retain(|task| task.status.state.as_str() == status);
    }

    JsonRpcResponse::success(id, serde_json::to_value(tasks).unwrap_or_default())
}

/// `CancelTask` 的处理逻辑。
pub async fn handle_cancel_task(
    state: &Arc<A2AServerState>,
    id: Option<serde_json::Value>,
    params: serde_json::Value,
) -> JsonRpcResponse {
    #[derive(Deserialize)]
    struct CancelTaskParams {
        id: String,
    }

    let params: CancelTaskParams = match serde_json::from_value(params) {
        Ok(params) => params,
        Err(error) => {
            return JsonRpcResponse::failure(
                id,
                A2AError::InvalidParams(format!("invalid CancelTask params: {error}")),
            );
        }
    };

    let task = match state.task_store.get(&params.id).await {
        Some(task) => task,
        None => return JsonRpcResponse::failure(id, A2AError::TaskNotFound(params.id)),
    };

    if let Err(error) = ensure_cancelable(&task) {
        return JsonRpcResponse::failure(id, error);
    }

    // 先触发执行中的取消信号，再落状态。顺序反了会出现
    // "客户端看见已取消，但 agent 还在跑"的窗口。
    state.cancel_execution(&task.id);

    let mut canceled = task;
    canceled.status = TaskLifecycle::canceled();
    if let Err(error) = state.task_store.save(canceled.clone()).await {
        return JsonRpcResponse::failure(id, A2AError::Internal(error.to_string()));
    }

    JsonRpcResponse::success(id, serde_json::to_value(canceled).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::{
        a2a::{
            card::AgentCard,
            server::A2AServerState,
            task_store::{InMemoryTaskStore, TaskLifecycle},
            types::{Message, Role, SendMessageConfiguration, Task, TaskState},
        },
        agent::model::Agent,
        session::session_manager::InMemorySessionManager,
        tool::ToolBox,
    };

    fn state() -> Arc<A2AServerState> {
        let agent = Arc::new(Agent::new(
            "test-model".to_owned(),
            vec!["test".to_owned()],
            Arc::new(ToolBox::new()),
        ));
        let card = AgentCard::from_agent(&agent, "http://127.0.0.1/rpc", "1.0");
        Arc::new(A2AServerState::new(
            agent,
            card,
            Arc::new(InMemoryTaskStore::new()),
            Arc::new(InMemorySessionManager::new()),
        ))
    }

    /// `returnImmediately` 不能只是"返回 working"——它必须真的在后台执行。
    ///
    /// 这里用**预先取消的任务**来验证后台路径：agent 在真正调用模型之前
    /// 就会看到取消信号，因此测试不需要网络，也能确认后台任务确实跑过
    /// 并把终态写回了任务存储。
    #[tokio::test]
    async fn return_immediately_executes_in_the_background() {
        let state = state();

        let mut task = Task::new_submitted(Some("ctx".to_owned()));
        task.status = TaskLifecycle::working();
        let task_id = task.id.clone();
        state.task_store.save(task).await.unwrap();

        // 先取消，再发消息：后台执行会立刻命中取消分支并 finalize。
        let cancellation = state.register_cancellation(&task_id);
        cancellation.cancel();

        let request = SendMessageRequest {
            message: Message::new_text(
                Role::User,
                "hello",
                Some("ctx".to_owned()),
                Some(task_id.clone()),
            ),
            configuration: Some(SendMessageConfiguration {
                return_immediately: Some(true),
                ..Default::default()
            }),
            metadata: None,
        };

        let response = handle_send_message(
            &state,
            Some(serde_json::json!("1")),
            serde_json::to_value(request).unwrap(),
        )
        .await;
        assert!(
            matches!(response, JsonRpcResponse::Success(_)),
            "immediate response must succeed"
        );

        let mut finalized = false;
        for _ in 0..100 {
            if let Some(task) = state.task_store.get(&task_id).await
                && task.status.state == TaskState::Canceled
            {
                finalized = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        assert!(
            finalized,
            "background execution must finalize the task (saw {:#?})",
            state.task_store.get(&task_id).await.map(|task| task.status)
        );
    }
}
