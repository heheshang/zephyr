use crate::{
    agent::callback::before_llm_callback::BeforeLlmCallback,
    conversation::{ContentItem, ToolCall},
    execution::TokenBreakdown,
    llm::llm_request::LlmRequest,
    session::model::Session,
};

pub mod compaction;
pub mod summarization;

/// 上下文优化器：token 超阈值时压缩或摘要历史上下文。
///
/// # 两种手段的取舍
///
/// - **压缩（compaction）**：把大块工具结果换成占位文本。纯本地操作，
///   不花 token，但丢失细节；
/// - **摘要（summarization）**：调模型把历史压成几句话。更省 token，
///   但要付一次模型调用的钱。
///
/// 默认只开摘要——压缩的规则表是按具体工具名硬编码的
/// （见 [`compaction`]），换一个工具集就得重写规则。
pub struct ContextOptimizer {
    /// 摘要时使用的模型名。
    pub model: String,
    /// 触发优化的 token 阈值。
    pub token_threshold: usize,
    /// 是否启用压缩。
    pub enable_compaction: bool,
    /// 是否启用摘要。
    pub enable_summarization: bool,
    /// 摘要时保留最近多少条内容不动。
    pub summarization_keep_recent: usize,
}

impl ContextOptimizer {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            token_threshold: 20_000,
            enable_compaction: false,
            enable_summarization: true,
            summarization_keep_recent: 5,
        }
    }

    pub fn with_token_threshold(mut self, token_threshold: usize) -> Self {
        self.token_threshold = token_threshold;
        self
    }
}

#[async_trait::async_trait]
impl BeforeLlmCallback for ContextOptimizer {
    async fn before_llm_call(&self, session: &mut Session, llm_request: &mut LlmRequest) {
        let cost = crate::session::cost::cost_config(session);
        let threshold = cost
            .as_ref()
            .map(|cost| cost.context_token_threshold)
            .unwrap_or(self.token_threshold);
        let enable_compaction = cost
            .as_ref()
            .map(|cost| cost.enable_compaction)
            .unwrap_or(self.enable_compaction);

        if count_token(llm_request) <= threshold {
            return;
        }

        // 压缩会改变内容长度，所以摘要前要重新统计一次。
        if enable_compaction {
            self.compact(session, llm_request);
        }

        if self.enable_summarization
            && count_token(llm_request) > threshold
            && let Err(err) = self.summarize(session, llm_request).await
        {
            tracing::warn!("Summarization skipped: {err}");
        }
    }
}

/// 估算一次 LLM 请求的 token 数。
///
/// # 为什么不用模型名
///
/// 目前统一用 `o200k_base` 分词器，它对中英文的估算都够用；
/// 不同模型的分词器差异在这个精度下可以忽略。
/// 真要按模型区分时，再把 `model` 参数加回来。
pub fn count_token(llm_request: &LlmRequest) -> usize {
    let bpe = match tiktoken_rs::o200k_base() {
        Ok(bpe) => bpe,
        Err(err) => {
            tracing::warn!("Failed to initialize tokenizer: {err}");
            return 0;
        }
    };

    let mut total = 0usize;

    for instruction in &llm_request.instructions {
        total += 4 + bpe.encode_ordinary(instruction).len();
    }

    for item in &llm_request.contents {
        total += 4;
        total += match item {
            ContentItem::Message(msg) => bpe.encode_ordinary(&msg.content).len(),
            ContentItem::ToolCall(ToolCall {
                name, arguments, ..
            }) => {
                bpe.encode_ordinary(name).len() + bpe.encode_ordinary(&arguments.to_string()).len()
            }
            ContentItem::ToolResult(tool_result) => bpe.encode_ordinary(&tool_result.content).len(),
        }
    }

    total
}

/// 估算一次请求的 token 结构，用于成本归因。
///
/// 这是**估算**：按指令前缀/标签区分记忆与策略；API 返回的 usage 仍是
/// 权威总量。分类规则只依赖注入文本的固定头部，所以回调顺序变化时仍能识别。
pub fn token_breakdown(llm_request: &LlmRequest) -> TokenBreakdown {
    let bpe = match tiktoken_rs::o200k_base() {
        Ok(bpe) => bpe,
        Err(err) => {
            tracing::warn!("Failed to initialize tokenizer: {err}");
            return TokenBreakdown::default();
        }
    };
    let mut breakdown = TokenBreakdown::default();

    for instruction in &llm_request.instructions {
        let tokens = 4 + bpe.encode_ordinary(instruction).len() as u64;
        if instruction.contains("<PAST_EXPERIENCES>")
            || instruction.starts_with("以下是过去解决类似问题的记录")
        {
            breakdown.memory += tokens;
        } else if instruction.contains("以下是从过往任务中总结的通用策略") {
            breakdown.strategy += tokens;
        } else {
            breakdown.instructions += tokens;
        }
    }

    for item in &llm_request.contents {
        let tokens = 4 + match item {
            ContentItem::Message(msg) => bpe.encode_ordinary(&msg.content).len() as u64,
            ContentItem::ToolCall(ToolCall {
                name, arguments, ..
            }) => {
                (bpe.encode_ordinary(name).len()
                    + bpe.encode_ordinary(&arguments.to_string()).len()) as u64
            }
            ContentItem::ToolResult(tool_result) => {
                bpe.encode_ordinary(&tool_result.content).len() as u64
            }
        };
        match item {
            ContentItem::Message(_) => breakdown.history += tokens,
            ContentItem::ToolCall(_) => breakdown.tool_calls += tokens,
            ContentItem::ToolResult(_) => breakdown.tool_results += tokens,
        }
    }

    let schema = serde_json::to_string(&llm_request.tools).unwrap_or_default();
    breakdown.tool_schema = bpe.encode_ordinary(&schema).len() as u64;
    breakdown.total = breakdown.instructions
        + breakdown.memory
        + breakdown.strategy
        + breakdown.history
        + breakdown.tool_calls
        + breakdown.tool_results
        + breakdown.tool_schema;
    breakdown
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{Message, ToolResult, ToolResultStatus};

    fn message(role: &str, content: &str) -> ContentItem {
        ContentItem::Message(Message::new(role.to_owned(), content.to_owned()))
    }

    #[test]
    fn injected_memory_and_rules_are_counted_in_their_own_buckets() {
        // 成本归因必须能区分"基础指令 / 记忆 / 策略"，
        // 否则无法回答"钱花在注入上还是花在历史上"。
        let request = LlmRequest::new(
            vec![
                "基础指令".to_owned(),
                "以下是过去解决类似问题的记录:\n\n<PAST_EXPERIENCES>\n旧经验\n</PAST_EXPERIENCES>"
                    .to_owned(),
                "以下是从过往任务中总结的通用策略，请遵守：\n- 先验算".to_owned(),
            ],
            vec![
                message("user", "问题"),
                ContentItem::ToolCall(ToolCall::new(
                    "call-1".to_owned(),
                    "calculator".to_owned(),
                    serde_json::json!({"expr": "1+1"}),
                )),
                ContentItem::ToolResult(ToolResult::new(
                    "call-1".to_owned(),
                    "calculator".to_owned(),
                    ToolResultStatus::Success,
                    "2".to_owned(),
                )),
            ],
        );

        let breakdown = token_breakdown(&request);

        assert!(breakdown.instructions > 0, "{breakdown:?}");
        assert!(breakdown.memory > 0, "{breakdown:?}");
        assert!(breakdown.strategy > 0, "{breakdown:?}");
        assert!(breakdown.history > 0, "{breakdown:?}");
        assert!(breakdown.tool_calls > 0, "{breakdown:?}");
        assert!(breakdown.tool_results > 0, "{breakdown:?}");
        assert_eq!(
            breakdown.total,
            breakdown.instructions
                + breakdown.memory
                + breakdown.strategy
                + breakdown.history
                + breakdown.tool_calls
                + breakdown.tool_results
                + breakdown.tool_schema,
            "total 必须等于各桶之和"
        );
    }

    #[test]
    fn tool_schemas_are_counted() {
        let mut toolbox = crate::tool::ToolBox::new();
        toolbox.insert(Box::new(crate::tool::calculator::CalculatorTool));
        let tools = toolbox
            .get("calculator")
            .expect("calculator")
            .definition()
            .map(|definition| vec![definition])
            .unwrap();

        let request = LlmRequest::new(Vec::new(), Vec::new()).with_tools(tools);
        let breakdown = token_breakdown(&request);

        assert!(
            breakdown.tool_schema > 0,
            "工具 schema 也占上下文：{breakdown:?}"
        );
    }

    #[test]
    fn count_token_grows_with_content() {
        let small = LlmRequest::new(vec!["短".to_owned()], vec![message("user", "hi")]);
        let large = LlmRequest::new(
            vec!["长".repeat(200)],
            vec![message("user", &"内容".repeat(200))],
        );

        let small_tokens = count_token(&small);
        let large_tokens = count_token(&large);

        assert!(small_tokens > 0);
        assert!(
            large_tokens > small_tokens,
            "{large_tokens} <= {small_tokens}"
        );
    }

    #[tokio::test]
    async fn a_request_below_the_threshold_is_left_untouched() {
        let optimizer = ContextOptimizer::new("test-model");
        let mut session = Session::new("s1".to_owned(), None);
        let mut request = LlmRequest::new(vec!["指令".to_owned()], vec![message("user", "短问题")]);
        let before = request.instructions.clone();

        optimizer.before_llm_call(&mut session, &mut request).await;

        assert_eq!(request.instructions, before);
    }

    #[tokio::test]
    async fn session_cost_config_can_turn_on_compaction() {
        // 进化引擎通过会话状态调阈值与开关；这里验证回调真的读了它，
        // 而不是只看构造时的默认值。
        let optimizer = ContextOptimizer {
            model: "test-model".to_owned(),
            token_threshold: 1,
            enable_compaction: false,
            enable_summarization: false,
            summarization_keep_recent: 5,
        };

        let mut session = Session::new("s1".to_owned(), None);
        let config = crate::session::cost::CostConfig {
            context_token_threshold: 1,
            enable_compaction: true,
            ..Default::default()
        };
        crate::session::cost::set_cost_config(&mut session, &config);

        let mut request = LlmRequest::new(
            vec![],
            vec![
                ContentItem::ToolCall(ToolCall::new(
                    "call-1".to_owned(),
                    crate::constant::WEB_SEARCH_TOOL_NAME.to_owned(),
                    serde_json::json!({"query": "rust async"}),
                )),
                ContentItem::ToolResult(ToolResult::new(
                    "call-1".to_owned(),
                    crate::constant::WEB_SEARCH_TOOL_NAME.to_owned(),
                    ToolResultStatus::Success,
                    "搜索结果".repeat(1_000),
                )),
            ],
        );

        optimizer.before_llm_call(&mut session, &mut request).await;

        let result = request
            .contents
            .iter()
            .find_map(|item| match item {
                ContentItem::ToolResult(result) => Some(result.content.clone()),
                _ => None,
            })
            .expect("tool result still present");
        assert!(
            result.contains("rust async"),
            "压缩后的占位文本应带着查询词：{result}"
        );
        assert!(
            result.len() < 1_000,
            "大块工具结果必须被替换成占位文本，实际 {} 字符",
            result.len()
        );
    }

    #[tokio::test]
    async fn a_high_session_threshold_prevents_compaction() {
        let optimizer = ContextOptimizer {
            model: "test-model".to_owned(),
            token_threshold: 1,
            enable_compaction: true,
            enable_summarization: false,
            summarization_keep_recent: 5,
        };

        let mut session = Session::new("s1".to_owned(), None);
        let config = crate::session::cost::CostConfig {
            context_token_threshold: 1_000_000,
            enable_compaction: true,
            ..Default::default()
        };
        crate::session::cost::set_cost_config(&mut session, &config);

        let long_result = "x".repeat(10_000);
        let mut request = LlmRequest::new(
            vec![],
            vec![
                ContentItem::ToolCall(ToolCall::new(
                    "call-1".to_owned(),
                    crate::constant::WEB_SEARCH_TOOL_NAME.to_owned(),
                    serde_json::json!({"query": "q"}),
                )),
                ContentItem::ToolResult(ToolResult::new(
                    "call-1".to_owned(),
                    crate::constant::WEB_SEARCH_TOOL_NAME.to_owned(),
                    ToolResultStatus::Success,
                    long_result.clone(),
                )),
            ],
        );

        optimizer.before_llm_call(&mut session, &mut request).await;

        let result = request.contents.iter().find_map(|item| match item {
            ContentItem::ToolResult(result) => Some(result.content.clone()),
            _ => None,
        });
        assert_eq!(result.as_deref(), Some(long_result.as_str()));
    }
}
