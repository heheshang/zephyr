use async_openai::{
    error::OpenAIError,
    types::chat::{
        ChatCompletionRequestSystemMessageArgs, ChatCompletionRequestUserMessageArgs,
        CreateChatCompletionRequestArgs, FinishReason, ResponseFormat, ResponseFormatJsonSchema,
    },
};
use std::sync::Arc;
use uuid::Uuid;

use crate::{
    agent::model::Agent,
    gaia::{
        dataset::get_cache_dir,
        model::{GaiaOutput, GaiaRow},
    },
    llm::retry,
    tool::ToolBox,
};

/// 这个错误是否值得重试。
///
/// 只有网络错误、429 与 5xx 值得重试——它们是**暂时性**故障，
/// 重发同一个请求可能成功。
///
/// 解析失败（模型返回的内容不是合法 JSON）**不重试**：
/// 重发同一个 prompt 大概率得到同一份不合法的内容，
/// 只会白白多花 token 与等待时间。早期实现对所有错误一律重试，
/// 一次格式错误因此变成 3 次请求 + 数秒退避延迟。
///
/// 判定规则与 LLM 网关共用 [`crate::llm::retry::is_retryable`]——
/// 同一个故障在不同路径上必须有相同表现。
fn is_retryable(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<OpenAIError>()
        .is_some_and(retry::is_retryable)
}

/// 按项目统一的策略重试一次 GAIA 求解。
///
/// 超时、尝试次数、退避节奏全部取自 [`crate::llm::retry`]，
/// 不在这里另写一份——否则「同一个网关故障在 agent 主循环里等 500ms、
/// 在 GAIA 里等 1s」这类不一致会持续存在。
async fn with_retry<T, F, Fut>(operation: F) -> anyhow::Result<T>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<T>>,
{
    let attempts = retry::max_attempts();
    let timeout = retry::request_timeout();
    let mut last_error: Option<anyhow::Error> = None;

    // `failures` = 已经失败了几次（0 基）。首次失败后等 `backoff(0)`。
    for failures in 0..attempts {
        let outcome = tokio::time::timeout(timeout, operation()).await;

        match outcome {
            Ok(Ok(value)) => return Ok(value),
            Ok(Err(error)) => {
                let retryable = is_retryable(&error);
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

        let backoff = retry::backoff_for_failure(failures);
        tracing::warn!(
            attempt = failures + 1,
            "retrying GAIA request after {backoff:?}: {}",
            last_error
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default()
        );
        tokio::time::sleep(backoff).await;
    }

    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("GAIA request failed")))
}

pub async fn solve_gaia_problem_with_retry(
    model: &str,
    system_instruction: &str,
    prompt: &str,
) -> anyhow::Result<GaiaOutput> {
    with_retry(|| async { solve_problem(model, system_instruction, prompt).await }).await
}

async fn solve_problem(
    model: &str,
    system_instruction: &str,
    user_prompt: &str,
) -> anyhow::Result<GaiaOutput> {
    let schema = schemars::schema_for!(GaiaOutput);
    let schema_json = serde_json::to_value(&schema)?;
    let response_format_setting = ResponseFormat::JsonSchema {
        json_schema: ResponseFormatJsonSchema {
            description: Some("GAIA problem solving output".into()),
            name: "gaia_output".into(),
            schema: schema_json,
            strict: Some(true),
        },
    };

    let client = crate::llm::client();
    let request = CreateChatCompletionRequestArgs::default()
        .model(model)
        .messages([
            ChatCompletionRequestSystemMessageArgs::default()
                .content(system_instruction)
                .build()?
                .into(),
            ChatCompletionRequestUserMessageArgs::default()
                .content(user_prompt)
                .build()?
                .into(),
        ])
        .response_format(response_format_setting)
        .build()?;

    let response = client.chat().create(request).await?;

    let choice = response
        .choices
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("No choices in response"))?;

    if choice.finish_reason == Some(FinishReason::ContentFilter) {
        return Ok(GaiaOutput {
            is_solvable: false,
            unsolvable_reason: "Model refuse to answer".to_owned(),
            final_answer: String::new(),
        });
    }

    let content = choice
        .message
        .content
        .ok_or_else(|| anyhow::anyhow!("No content in response"))?;
    let output: GaiaOutput = serde_json::from_str(&content)?;

    Ok(output)
}

pub async fn solve_gaia_problem_with_tools_with_retry(
    model: &str,
    system_instruction: &str,
    problem: &GaiaRow,
    toolbox: Arc<ToolBox>,
) -> anyhow::Result<GaiaOutput> {
    with_retry(|| async {
        solve_problem_with_tools(model, system_instruction, problem, toolbox.clone()).await
    })
    .await
}

pub async fn solve_problem_with_tools(
    model: &str,
    system_instruction: &str,
    problem: &GaiaRow,
    toolbox: Arc<ToolBox>,
) -> anyhow::Result<GaiaOutput> {
    let agent = Agent::new(
        model.to_owned(),
        vec![system_instruction.to_owned()],
        toolbox,
    );
    let user_prompt = match problem.file_name.as_deref() {
        Some(file_name) => {
            let cache_dir = get_cache_dir()?;
            format!(
                "{}\nThe attached file is located at: {}",
                problem.question,
                cache_dir.join(file_name).display()
            )
        }
        None => problem.question.clone(),
    };
    let session_id = Uuid::new_v4().to_string();
    let agent_result = agent
        .run::<GaiaOutput>(&user_prompt, &session_id, None)
        .await?;
    Ok(agent_result.output.unwrap_or(GaiaOutput {
        is_solvable: false,
        unsolvable_reason: String::from("Agent returns no answer"),
        final_answer: String::default(),
    }))
}
