//! 发送消息：`SendMessage` 与 `SendStreamingMessage`。
//!
//! # 两条路径
//!
//! ```text
//!   send_text / send_text_with ──► POST SendMessage
//!                                   └─► Task（或 Message 包装成 Task）
//!
//!   send_streaming            ──► POST SendStreamingMessage
//!                                   └─► SSE：Task / StatusUpdate / ArtifactUpdate
//! ```
//!
//! # 多轮对话
//!
//! 客户端会自动记住服务端在任务里返回的 `contextId`。后续调用
//! [`A2AClient::send_text`] / [`A2AClient::send_streaming`] 时不显式指定
//! 上下文，就会自动续用同一段对话（规范 3.4.1 节）。

use futures::StreamExt;

use super::A2AClient;
use crate::a2a::{
    jsonrpc::{JsonRpcRequest, method},
    sse::parse_sse_stream,
    types::{
        Artifact, Message, Role, SendMessageConfiguration, SendMessageRequest, SendMessageResponse,
        StreamResponse, Task, TaskState,
    },
};

impl A2AClient {
    /// 发送一条文本消息给远端 agent。
    ///
    /// 返回远端的任务对象。远端如果直接回消息（不建任务），则构造一个
    /// 已完成任务返回，方便调用方统一处理。
    ///
    /// **多轮对话**：客户端会记住服务端返回的 `contextId`，后续的
    /// [`A2AClient::send_text`] 会自动带上它，因此连续调用就构成一段
    /// 连续对话（规范 3.4.1 节的 context 语义）。
    pub async fn send_text(&self, text: impl Into<String>) -> anyhow::Result<Task> {
        let context_id = self.current_context_id();
        self.send_text_with(text, context_id.as_deref()).await
    }

    /// 发送一条文本消息，并显式指定上下文标识。
    ///
    /// - `context_id`：对应规范的 `contextId`，用于把多轮消息归到一组；
    ///   传 `None` 表示开启一段新对话。
    ///
    /// 返回的任务里会带服务端分配的 `contextId`，客户端会自动记住它。
    pub async fn send_text_with(
        &self,
        text: impl Into<String>,
        context_id: Option<&str>,
    ) -> anyhow::Result<Task> {
        let message = Message::new_text(Role::User, text, context_id.map(str::to_owned), None);

        let request = SendMessageRequest {
            message,
            configuration: Some(SendMessageConfiguration::default()),
            metadata: None,
        };

        let response: SendMessageResponse = self
            .call_parsed(method::SEND_MESSAGE, serde_json::to_value(request)?)
            .await?;

        if let Some(task) = response.task {
            // 记住服务端分配的 contextId，后续消息自动续用同一上下文。
            self.remember_context_id(task.context_id.as_deref());
            return Ok(task);
        }

        // 远端直接回了消息：包装成一个已完成的任务。
        if let Some(message) = response.message {
            let mut task = Task::new_submitted(context_id.map(str::to_owned));
            task.status.state = TaskState::Completed;
            task.artifacts = vec![Artifact::new_text("result", message.text())];
            task.history.push(message);
            return Ok(task);
        }

        Err(anyhow::anyhow!(
            "A2A response contained neither task nor message"
        ))
    }

    /// 以流式方式发送消息，边收边处理。
    ///
    /// 规范 9.4.2 节的 `SendStreamingMessage`。返回的流会依次产出
    /// 任务快照、状态更新与产物更新事件。
    pub fn send_streaming(
        &self,
        text: impl Into<String>,
    ) -> anyhow::Result<futures::stream::BoxStream<'static, anyhow::Result<StreamResponse>>> {
        let context_id = self.current_context_id();
        let message = Message::new_text(Role::User, text, context_id, None);
        let request = SendMessageRequest {
            message,
            configuration: Some(SendMessageConfiguration::default()),
            metadata: None,
        };

        let request = JsonRpcRequest::new(
            self.next_request_id(),
            method::SEND_STREAMING_MESSAGE,
            serde_json::to_value(request)?,
        );

        let builder = self.post_builder();

        Ok(Box::pin(async_stream::stream! {
            let response = match builder.json(&request).send().await {
                Ok(response) => response,
                Err(error) => {
                    yield Err(anyhow::anyhow!("A2A streaming failed: {error}"));
                    return;
                }
            };

            if !response.status().is_success() {
                yield Err(anyhow::anyhow!(
                    "A2A streaming returned HTTP {}",
                    response.status()
                ));
                return;
            }

            let mut stream = Box::pin(parse_sse_stream(response));

            while let Some(item) = stream.next().await {
                yield item;
            }
        }))
    }
}
