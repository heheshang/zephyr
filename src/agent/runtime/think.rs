//! 推理阶段（think）：与模型的一次往返。
//!
//! # 这里埋什么 span
//!
//! 规范要求推理 span 必须包含 `gen_ai.input.messages`（发给模型的完整上下文）
//! 和 `gen_ai.output.messages`（模型的完整响应）。
//!
//! **这是 Judge 能够评分的前提**：默认的"元数据-only" span
//! （只有 token 数和延迟）无法支撑 LLM-as-Judge，在线评估环节会直接失效。
//!
//! # 流式与非流式
//!
//! 设置了 [`crate::execution::TokenSink`] 时走 SSE 流：文本增量实时交给
//! 应用层；工具调用参数在内部聚合，不直接展示。未设置时走一次性请求。
//!
//! 两条路径最终都产出同一个 `CreateChatCompletionResponse`，因此
//! `step()` 不需要关心"这次是不是流式"。
//!
//! # 错误处理
//!
//! 请求失败时 span 会被标记为 `status = ERROR` 并带上 `error.type`，
//! 让外部框架能区分"正常完成"和"异常终止"。超时与可重试错误由
//! [`crate::llm::retry`] 统一处理。

use std::collections::BTreeMap;

use async_openai::{
    Chat,
    config::OpenAIConfig,
    types::chat::{
        ChatChoice, ChatCompletionMessageToolCall, ChatCompletionMessageToolCalls,
        ChatCompletionResponseMessage, ChatCompletionStreamOptions, ChatCompletionToolChoiceOption,
        CompletionUsage, CreateChatCompletionRequest, CreateChatCompletionRequestArgs,
        CreateChatCompletionResponse, CreateChatCompletionStreamResponse, FinishReason,
        FunctionCall, Role, ToolChoiceOptions,
    },
};
use futures::StreamExt;

use crate::{
    agent::{context::ExecutionContext, model::Agent},
    execution::SharedTokenSink,
    llm::{
        llm_request::{LlmRequest, ToolChoice},
        retry,
    },
};

impl Agent {
    /// 与模型的一次往返。
    pub async fn think(
        &self,
        client: &async_openai::Client<OpenAIConfig>,
        llm_request: LlmRequest,
        context: &mut ExecutionContext,
    ) -> anyhow::Result<CreateChatCompletionResponse> {
        let messages = llm_request.build_message()?;

        // 成本归因：记录这次请求的 token 结构（估算）。
        let breakdown =
            crate::agent::callback::before_llm_callback::context_optimizer::token_breakdown(
                &llm_request,
            );
        context.record_token_breakdown(&breakdown);
        // 用请求里的工具列表，而不是 self.tool_definitions()：
        // prepare_llm_request 里会额外把 transfer_to_agent 追加进
        // llm_request.tools，直接用 tool_definitions() 会丢掉转移工具。
        let tools = llm_request.tools.clone();
        let tool_choice = match llm_request.tool_choice {
            ToolChoice::Auto => ChatCompletionToolChoiceOption::Mode(ToolChoiceOptions::Auto),
            ToolChoice::Required => {
                ChatCompletionToolChoiceOption::Mode(ToolChoiceOptions::Required)
            }
        };
        // 每个 agent 可以有自己的 token 预算；没有覆盖时走全局默认。
        let max_tokens = self
            .max_tokens()
            .unwrap_or_else(|| crate::env::env_u64(crate::constant::LLM_MAX_TOKENS_ENV, 2048))
            .clamp(1, 32_768) as u32;
        let mut request_builder = CreateChatCompletionRequestArgs::default();
        request_builder
            .model(self.model().to_owned())
            .max_tokens(max_tokens)
            .tools(tools)
            .tool_choice(tool_choice)
            .messages(messages);
        if let Some(temperature) = self.temperature() {
            request_builder.temperature(temperature);
        }
        let request = request_builder.build()?;

        // 输入内容：发给模型的完整上下文。
        let input_json =
            serde_json::to_string(&request.messages).unwrap_or_else(|_| "[]".to_owned());

        let mut scope = self
            .observer()
            .start_chat(&context.observer, self.model(), &input_json);

        // 取消信号只克隆句柄，避免在 `select!` 里同时借用 `context`。
        let cancellation = context.cancellation.clone();
        let sink = context.token_sink.clone();
        let chat = client.chat();

        let response = match cancellation {
            Some(cancellation) => tokio::select! {
                biased;
                _ = cancellation.cancelled() => {
                    let error = anyhow::anyhow!(crate::execution::CANCELLED_MESSAGE);
                    scope.finish(None, None, Some(&error));
                    return Err(error);
                }
                result = request_response(&chat, &request, sink.as_ref()) => result,
            },
            None => request_response(&chat, &request, sink.as_ref()).await,
        };

        let response = match response {
            Ok(response) => response,
            Err(error) => {
                scope.finish(None, None, Some(&error));
                return Err(error);
            }
        };

        let output_json = serde_json::to_string(&response.choices).ok();
        let usage = response
            .usage
            .as_ref()
            .map(|usage| (usage.prompt_tokens, usage.completion_tokens));

        // 把用量累加到执行上下文：JSONL 轨迹与成本观测都从这里取。
        if let Some((input_tokens, output_tokens)) = usage {
            context.record_usage(input_tokens, output_tokens);
        }

        scope.finish(output_json.as_deref(), usage, None);

        Ok(response)
    }
}

/// 按是否配置了 token sink 选择流式/一次性请求。
async fn request_response(
    chat: &Chat<'_, OpenAIConfig>,
    request: &CreateChatCompletionRequest,
    sink: Option<&SharedTokenSink>,
) -> anyhow::Result<CreateChatCompletionResponse> {
    match sink {
        Some(sink) => match stream_response(chat, request, sink).await {
            Ok(response) => Ok(response),
            // 还没吐字就失败：网关可能不支持流式，安全回退到一次性请求。
            Err(error) if !sink.has_emitted() => {
                tracing::warn!("LLM streaming failed, falling back to non-streaming: {error}");
                request_with_retry(chat, request).await
            }
            Err(error) => Err(error),
        },
        None => request_with_retry(chat, request).await,
    }
}

/// 一次性请求：超时 + 可重试错误的指数退避。
async fn request_with_retry(
    chat: &Chat<'_, OpenAIConfig>,
    request: &CreateChatCompletionRequest,
) -> anyhow::Result<CreateChatCompletionResponse> {
    let attempts = retry::max_attempts();
    let timeout = retry::request_timeout();
    let mut last_error: Option<anyhow::Error> = None;

    // `failures` = 已经失败了几次（0 基）。首次失败后等 `backoff(0)`。
    for failures in 0..attempts {
        let outcome = tokio::time::timeout(timeout, chat.create(request.clone())).await;

        match outcome {
            Ok(Ok(response)) => return Ok(response),
            Ok(Err(error)) => {
                let retryable = retry::is_retryable(&error);
                let error: anyhow::Error = error.into();
                if !retryable || failures + 1 == attempts {
                    return Err(error);
                }
                last_error = Some(error);
            }
            Err(_) => {
                let error = anyhow::anyhow!("LLM request timed out after {timeout:?}");
                if failures + 1 == attempts {
                    return Err(error);
                }
                last_error = Some(error);
            }
        }

        tracing::warn!(
            attempt = failures + 1,
            "retrying LLM request: {}",
            last_error
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default()
        );
        tokio::time::sleep(retry::backoff_for_failure(failures)).await;
    }

    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("LLM request failed")))
}

/// 聚合中的一次工具调用。
#[derive(Default)]
struct ToolCallAccumulator {
    id: String,
    name: String,
    arguments: String,
}

/// 流式请求：边收边把文本增量交给 sink，最后拼回完整响应。
///
/// # 重试边界
///
/// 只在**建立流**之前重试。一旦已经吐出过 token，重试会导致终端出现
/// 重复文本，因此中途失败直接返回错误。
async fn stream_response(
    chat: &Chat<'_, OpenAIConfig>,
    request: &CreateChatCompletionRequest,
    sink: &SharedTokenSink,
) -> anyhow::Result<CreateChatCompletionResponse> {
    let attempts = retry::max_attempts();
    let timeout = retry::request_timeout();

    // 让服务端在最后一个 chunk 带上 usage；否则流式路径的 token 统计
    // 会比一次性请求少一块，成本观测会对不上账。
    let mut stream_request = request.clone();
    stream_request.stream_options = Some(ChatCompletionStreamOptions {
        include_usage: Some(true),
        include_obfuscation: None,
    });

    // `failures` = 已经失败了几次（0 基）。与一次性路径用同一个语义：
    // 首次失败后等 `backoff(0)` = 500ms。
    //
    // ⚠️ 计数必须与退避**同时**推进，不能一个在退避前自增、另一个在退避后。
    // 两条路径若各自维护计数器，同一故障在流式下会等 1000ms、
    // 在一次性下等 500ms——排查时会被误判成"流式更慢"。
    let mut failures = 0;
    let mut stream = loop {
        match tokio::time::timeout(timeout, chat.create_stream(stream_request.clone())).await {
            Ok(Ok(stream)) => break stream,
            Ok(Err(error)) => {
                let retryable = retry::is_retryable(&error);
                let error: anyhow::Error = error.into();
                if !retryable || failures + 1 == attempts {
                    return Err(error);
                }
                tracing::warn!(attempt = failures + 1, "retrying LLM stream: {error}");
            }
            Err(_) => {
                if failures + 1 == attempts {
                    return Err(anyhow::anyhow!(
                        "LLM streaming request timed out after {timeout:?}"
                    ));
                }
                tracing::warn!(attempt = failures + 1, "retrying timed-out LLM stream");
            }
        }

        tokio::time::sleep(retry::backoff_for_failure(failures)).await;
        failures += 1;
    };

    let mut accumulator = StreamAccumulator::default();

    loop {
        let chunk = match tokio::time::timeout(timeout, stream.next()).await {
            Ok(Some(Ok(chunk))) => chunk,
            Ok(Some(Err(error))) => return Err(error.into()),
            Ok(None) => break,
            Err(_) => {
                return Err(anyhow::anyhow!(
                    "LLM stream stalled for more than {timeout:?}"
                ));
            }
        };

        accumulator.push(chunk, Some(sink));
    }

    Ok(accumulator.finish())
}

/// 把流式 chunk 拼回一次性响应。
///
/// 单独成结构是为了让聚合逻辑可以脱离网络做单元测试——流式的
/// tool_call 分片最容易出现"参数拼错/顺序错"的静默 bug。
#[derive(Default)]
struct StreamAccumulator {
    id: String,
    created: u32,
    model: String,
    content: String,
    refusal: Option<String>,
    finish_reason: Option<FinishReason>,
    usage: Option<CompletionUsage>,
    tool_calls: BTreeMap<u32, ToolCallAccumulator>,
}

impl StreamAccumulator {
    fn push(&mut self, chunk: CreateChatCompletionStreamResponse, sink: Option<&SharedTokenSink>) {
        self.id = chunk.id;
        self.created = chunk.created;
        self.model = chunk.model;
        if let Some(usage) = chunk.usage {
            self.usage = Some(usage);
        }

        for choice in chunk.choices {
            // 本项目的请求不设置 `n`，只消费第一个 choice。
            if choice.index != 0 {
                continue;
            }
            if let Some(reason) = choice.finish_reason {
                self.finish_reason = Some(reason);
            }

            let delta = choice.delta;
            if let Some(text) = delta.content
                && !text.is_empty()
            {
                if let Some(sink) = sink {
                    sink.on_token(&text);
                }
                self.content.push_str(&text);
            }
            if let Some(value) = delta.refusal {
                self.refusal = Some(value);
            }
            if let Some(chunks) = delta.tool_calls {
                for chunk in chunks {
                    let call = self.tool_calls.entry(chunk.index).or_default();
                    if let Some(id) = chunk.id {
                        call.id.push_str(&id);
                    }
                    if let Some(function) = chunk.function {
                        if let Some(name) = function.name {
                            call.name.push_str(&name);
                        }
                        if let Some(arguments) = function.arguments {
                            call.arguments.push_str(&arguments);
                        }
                    }
                }
            }
        }
    }

    fn finish(self) -> CreateChatCompletionResponse {
        let tool_calls = if self.tool_calls.is_empty() {
            None
        } else {
            Some(
                self.tool_calls
                    .into_values()
                    .map(|call| {
                        ChatCompletionMessageToolCalls::Function(ChatCompletionMessageToolCall {
                            id: call.id,
                            function: FunctionCall {
                                name: call.name,
                                arguments: call.arguments,
                            },
                        })
                    })
                    .collect(),
            )
        };

        #[allow(deprecated)]
        let message = ChatCompletionResponseMessage {
            content: (!self.content.is_empty()).then_some(self.content),
            refusal: self.refusal,
            tool_calls,
            annotations: None,
            role: Role::Assistant,
            function_call: None,
            audio: None,
        };

        #[allow(deprecated)]
        CreateChatCompletionResponse {
            id: self.id,
            choices: vec![ChatChoice {
                index: 0,
                message,
                finish_reason: self.finish_reason,
                logprobs: None,
            }],
            created: self.created,
            model: self.model,
            service_tier: None,
            system_fingerprint: None,
            object: "chat.completion".to_owned(),
            usage: self.usage,
            metadata: None,
            moderation: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use async_openai::types::chat::{
        ChatChoiceStream, ChatCompletionMessageToolCallChunk, ChatCompletionStreamResponseDelta,
        FunctionCallStream,
    };

    use super::*;
    use crate::execution::TokenSink;

    #[allow(deprecated)]
    fn chunk(
        content: Option<&str>,
        tool_calls: Option<Vec<ChatCompletionMessageToolCallChunk>>,
    ) -> CreateChatCompletionStreamResponse {
        CreateChatCompletionStreamResponse {
            id: "chunk-id".to_owned(),
            choices: vec![ChatChoiceStream {
                index: 0,
                delta: ChatCompletionStreamResponseDelta {
                    content: content.map(str::to_owned),
                    function_call: None,
                    tool_calls,
                    role: None,
                    refusal: None,
                },
                finish_reason: None,
                logprobs: None,
            }],
            created: 1,
            model: "test-model".to_owned(),
            service_tier: None,
            system_fingerprint: None,
            object: "chat.completion.chunk".to_owned(),
            usage: None,
            obfuscation: None,
            moderation: None,
        }
    }

    fn tool_chunk(
        index: u32,
        id: Option<&str>,
        name: Option<&str>,
        arguments: Option<&str>,
    ) -> ChatCompletionMessageToolCallChunk {
        ChatCompletionMessageToolCallChunk {
            index,
            id: id.map(str::to_owned),
            r#type: None,
            function: Some(FunctionCallStream {
                name: name.map(str::to_owned),
                arguments: arguments.map(str::to_owned),
            }),
        }
    }

    #[derive(Default)]
    struct RecordingSink(Mutex<Vec<String>>);

    impl TokenSink for RecordingSink {
        fn on_token(&self, delta: &str) {
            self.0.lock().unwrap().push(delta.to_owned());
        }
    }

    #[test]
    fn content_chunks_are_concatenated_and_streamed() {
        let sink = Arc::new(RecordingSink::default());
        let shared = SharedTokenSink::new(sink.clone());

        let mut accumulator = StreamAccumulator::default();
        accumulator.push(chunk(Some("hel"), None), Some(&shared));
        accumulator.push(chunk(Some("lo"), None), Some(&shared));

        let response = accumulator.finish();
        assert_eq!(
            response.choices[0].message.content.as_deref(),
            Some("hello")
        );
        assert_eq!(
            *sink.0.lock().unwrap(),
            vec!["hel".to_owned(), "lo".to_owned()]
        );
    }

    #[test]
    fn tool_call_fragments_are_merged_by_index() {
        let mut accumulator = StreamAccumulator::default();

        accumulator.push(
            chunk(
                None,
                Some(vec![tool_chunk(
                    0,
                    Some("call-1"),
                    Some("calculator"),
                    Some("{\"expr\":\""),
                )]),
            ),
            None,
        );
        accumulator.push(
            chunk(
                None,
                Some(vec![tool_chunk(0, None, None, Some("1 + 1\"}"))]),
            ),
            None,
        );

        let response = accumulator.finish();
        let calls = response.choices[0]
            .message
            .tool_calls
            .as_ref()
            .expect("tool calls must be present");

        assert_eq!(calls.len(), 1);
        match &calls[0] {
            ChatCompletionMessageToolCalls::Function(call) => {
                assert_eq!(call.id, "call-1");
                assert_eq!(call.function.name, "calculator");
                assert_eq!(call.function.arguments, "{\"expr\":\"1 + 1\"}");
            }
            _ => panic!("expected a function tool call"),
        }
    }
}
