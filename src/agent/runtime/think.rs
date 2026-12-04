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
//! # 错误处理
//!
//! 请求失败时 span 会被标记为 `status = ERROR` 并带上 `error.type`，
//! 让外部框架能区分"正常完成"和"异常终止"。
//!
//! ```text
//!   think()
//!     │
//!     ├─▶ 建作用域（chat）
//!     │    ├─ input.messages  = 请求消息（JSON）
//!     │    └─ request.model   = qwen-plus
//!     │
//!     ├─▶ 发请求 ──── 失败 ──▶ status=ERROR + error.type，作用域结束
//!     │
//!     └─▶ 成功 ──▶ output.messages = 响应（JSON）
//!                  usage.*         = token 数
//! ```

use async_openai::{
    config::OpenAIConfig,
    types::chat::{
        ChatCompletionToolChoiceOption, CreateChatCompletionRequestArgs,
        CreateChatCompletionResponse, ToolChoiceOptions,
    },
};

use crate::{
    agent::{context::ExecutionContext, model::Agent},
    llm::llm_request::{LlmRequest, ToolChoice},
};

impl Agent {
    /// 与模型的一次往返。
    ///
    /// # 参数
    ///
    /// - `context`：执行上下文。**推理 span 的父节点从
    ///   `context.observer` 取**——不用线程局部的"当前 span"，
    ///   因为这里是 async 上下文，线程可能在 await 点被调度走。
    pub async fn think(
        &self,
        client: &async_openai::Client<OpenAIConfig>,
        llm_request: LlmRequest,
        context: &ExecutionContext,
    ) -> anyhow::Result<CreateChatCompletionResponse> {
        let messages = llm_request.build_message()?;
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
        let request = CreateChatCompletionRequestArgs::default()
            .model(self.model().to_owned())
            .max_tokens(2048u32)
            .tools(tools)
            .tool_choice(tool_choice)
            .messages(messages)
            .build()?;

        // 输入内容：发给模型的完整上下文。
        // 序列化成规范要求的 JSON 数组字符串。
        let input_json =
            serde_json::to_string(&request.messages).unwrap_or_else(|_| "[]".to_owned());

        // 没有配置遥测时，global tracer 是 no-op，开销可以忽略。
        //
        // 作用域对象在 Drop 时自动结束 span——失败路径不需要显式收尾。
        let mut scope = self
            .observer()
            .start_chat(&context.observer, self.model(), &input_json);

        // 取消信号只克隆句柄，避免在 `select!` 里同时借用 `context`。
        let cancellation = context.cancellation.clone();
        // `chat()` 返回的句柄是临时值；先绑定，`select!` 里的 future
        // 才能安全借用它到分支结束。
        let chat = client.chat();
        let response = match cancellation {
            Some(cancellation) => tokio::select! {
                biased;
                _ = cancellation.cancelled() => {
                    let error = anyhow::anyhow!(crate::execution::CANCELLED_MESSAGE);
                    scope.finish(None, None, Some(&error));
                    return Err(error);
                }
                response = chat.create(request) => match response {
                    Ok(response) => response,
                    Err(error) => {
                        let error: anyhow::Error = error.into();
                        scope.finish(None, None, Some(&error));
                        return Err(error);
                    }
                },
            },
            None => match chat.create(request).await {
                Ok(response) => response,
                Err(error) => {
                    let error: anyhow::Error = error.into();
                    scope.finish(None, None, Some(&error));
                    return Err(error);
                }
            },
        };

        // 输出内容：模型的完整响应。
        let output_json = serde_json::to_string(&response.choices).ok();
        let usage = response
            .usage
            .as_ref()
            .map(|usage| (usage.prompt_tokens, usage.completion_tokens));

        scope.finish(output_json.as_deref(), usage, None);

        Ok(response)
    }
}
