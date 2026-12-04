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
