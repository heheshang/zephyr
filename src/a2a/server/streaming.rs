//! A2A 服务端的流式（SSE）响应。
//!
//! # 规范依据
//!
//! 规范 9.4.2 节：流式方法用 SSE 返回，`Content-Type: text/event-stream`，
//! 每个事件形如 `data: {jsonrpc envelope}`。
//!
//! # 两层信封
//!
//! ```text
//!   SSE 帧                JSON-RPC 信封            内层
//!   ──────                ─────────────            ────
//!   data: {"jsonrpc":     {"jsonrpc":"2.0",
//!         "2.0",   ──►    "id":"1",          ──►    "statusUpdate":{…}}
//!         "id":"1",
//!         "result":{…}}
//! ```
//!
//! 信封在发送端就已包好，客户端只需剥两层。
//!
//! # 与阻塞路径的一致性
//!
//! 请求校验、任务定位/合并/进入工作状态、失败回写都复用
//! [`task::prepare_task`] 与 [`validate_request`]，
//! 两条路径不会各写一套规则。

use std::sync::Arc;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use tokio::sync::mpsc;

use crate::a2a::{
    error::A2AError,
    jsonrpc::{JsonRpcRequest, JsonRpcResponse, ServiceParams, method, validate_request},
    server::{A2AServerState, dispatch, executor, task},
    task_store::{TaskLifecycle, truncate_history},
    types::{SendMessageRequest, StreamResponse, TaskArtifactUpdateEvent, TaskStatusUpdateEvent},
};

/// 判断一个方法是否走 SSE。
///
/// `SubscribeToTask` 暂未实现（没有任务事件总线），由 `dispatch` 返回
/// `UnsupportedOperation`，因此这里只认 `SendStreamingMessage`。
pub fn is_streaming_method(method_name: &str) -> bool {
    method_name == method::SEND_STREAMING_MESSAGE
}

/// 流式方法的响应：SSE。
pub fn streaming_response(
    state: Arc<A2AServerState>,
    request: JsonRpcRequest,
    service_params: ServiceParams,
) -> Response {
    let id = request.id.clone();

    // 与阻塞路径共用同一套前置校验，避免流式请求绕过版本协商。
    if let Err(error) = validate_request(&request, &service_params) {
        return dispatch::json_response(
            JsonRpcResponse::failure(id, error),
            StatusCode::BAD_REQUEST,
        );
    }

    // 能力校验：规范 3.3.4 节，未声明 streaming 就必须报错。
    if !state.card.capabilities.streaming.unwrap_or(false) {
        let failure =
            JsonRpcResponse::failure(id, A2AError::UnsupportedOperation("streaming".to_owned()));
        return dispatch::json_response(failure, StatusCode::BAD_REQUEST);
    }

    let (tx, mut rx) = mpsc::channel::<JsonRpcResponse>(16);

    tokio::spawn(async move {
        let params = request.params.clone().unwrap_or(serde_json::Value::Null);

        let send_request: SendMessageRequest = match serde_json::from_value(params) {
            Ok(request) => request,
            Err(error) => {
                let failure = JsonRpcResponse::failure(
                    id,
                    A2AError::InvalidParams(format!("invalid streaming params: {error}")),
                );
                let _ = tx.send(failure).await;
                return;
            }
        };

        let message = send_request.message;
        let history_length = send_request
            .configuration
            .as_ref()
            .and_then(|config| config.history_length);

        // 若客户端指定了已有任务，先发一个任务快照，让它立刻拿到当前状态。
        if let Some(task_id) = &message.task_id
            && let Some(task) = state.task_store.get(task_id).await
        {
            let _ = tx
                .send(JsonRpcResponse::success(
                    id.clone(),
                    serde_json::to_value(StreamResponse::Task { task }).unwrap_or_default(),
                ))
                .await;
        }

        let mut task = match task::prepare_task(&state, message.clone()).await {
            Ok(task) => task,
            Err(error) => {
                let _ = tx.send(JsonRpcResponse::failure(id.clone(), error)).await;
                return;
            }
        };

        // 与阻塞路径一致：先落盘工作状态，客户端可以随后轮询。
        let _ = state.task_store.save(task.clone()).await;

        let working = TaskStatusUpdateEvent {
            task_id: task.id.clone(),
            context_id: task.context_id.clone().unwrap_or_default(),
            status: TaskLifecycle::working(),
            metadata: None,
        };
        let _ = tx
            .send(JsonRpcResponse::success(
                id.clone(),
                serde_json::to_value(StreamResponse::StatusUpdate {
                    status_update: working,
                })
                .unwrap_or_default(),
            ))
            .await;

        match executor::run_agent(&state, &task, &message).await {
            Ok(outcome) => {
                task.artifacts = outcome.artifacts;
                task.status = outcome.status;
                if let Some(history_length) = history_length {
                    truncate_history(&mut task, Some(history_length));
                }

                for artifact in task.artifacts.clone() {
                    let event = StreamResponse::ArtifactUpdate {
                        artifact_update: TaskArtifactUpdateEvent {
                            task_id: task.id.clone(),
                            context_id: task.context_id.clone().unwrap_or_default(),
                            artifact,
                            metadata: None,
                        },
                    };
                    let _ = tx
                        .send(JsonRpcResponse::success(
                            id.clone(),
                            serde_json::to_value(&event).unwrap_or_default(),
                        ))
                        .await;
                }

                let final_event = StreamResponse::StatusUpdate {
                    status_update: TaskStatusUpdateEvent {
                        task_id: task.id.clone(),
                        context_id: task.context_id.clone().unwrap_or_default(),
                        status: task.status.clone(),
                        metadata: None,
                    },
                };
                let _ = tx
                    .send(JsonRpcResponse::success(
                        id.clone(),
                        serde_json::to_value(&final_event).unwrap_or_default(),
                    ))
                    .await;

                let _ = state.task_store.save(task).await;
            }
            Err(error) => {
                task.status = TaskLifecycle::failed(error.to_string());
                let event = StreamResponse::StatusUpdate {
                    status_update: TaskStatusUpdateEvent {
                        task_id: task.id.clone(),
                        context_id: task.context_id.clone().unwrap_or_default(),
                        status: task.status.clone(),
                        metadata: None,
                    },
                };
                let _ = tx
                    .send(JsonRpcResponse::success(
                        id.clone(),
                        serde_json::to_value(&event).unwrap_or_default(),
                    ))
                    .await;
                let _ = state.task_store.save(task).await;
            }
        }
    });

    let stream = async_stream::stream! {
        while let Some(event) = rx.recv().await {
            // 规范 9.4.2 节：SSE 的每个事件都是完整的 JSON-RPC 信封，
            // 内层的 result 才是 StreamResponse。信封在发送端就已包好。
            let text = serde_json::to_string(&event).unwrap_or_default();

            yield Ok::<_, std::convert::Infallible>(
                axum::body::Bytes::from(format!("data: {text}\n\n")),
            );
        }
    };

    Response::builder()
        .status(StatusCode::OK)
        .header(axum::http::header::CONTENT_TYPE, "text/event-stream")
        .header(axum::http::header::CACHE_CONTROL, "no-cache")
        .header(axum::http::header::CONNECTION, "keep-alive")
        .body(axum::body::Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}
