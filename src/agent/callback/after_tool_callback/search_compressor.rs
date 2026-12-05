use async_openai::types::chat::ChatCompletionMessageToolCall;

use crate::constant::WEB_SEARCH_TOOL_NAME;
use crate::{
    agent::{callback::after_tool_callback::AfterToolCallback, context::ExecutionContext},
    search::{chunking::fixed_length_chunking, vector_search::vector_search},
    tool::web_search::WebSearchArgs,
};

pub struct SearchCompressor;

#[async_trait::async_trait]
impl AfterToolCallback for SearchCompressor {
    async fn call(
        &self,
        context: &ExecutionContext,
        tool_call: &ChatCompletionMessageToolCall,
        tool_result: &str,
    ) -> Option<String> {
        if tool_call.function.name != WEB_SEARCH_TOOL_NAME {
            return None;
        }

        let cost = crate::session::cost::cost_config(&context.session);
        let threshold = cost
            .as_ref()
            .map(|cost| cost.tool_result_compress_threshold)
            .unwrap_or(2_000);
        if tool_result.len() < threshold {
            return None;
        }

        let args: WebSearchArgs = serde_json::from_str(&tool_call.function.arguments).ok()?;
        let top_k = cost
            .as_ref()
            .map(|cost| cost.tool_result_compress_top_k)
            .unwrap_or(3);

        let chunks = fixed_length_chunking(tool_result, 500, 50);
        let results = vector_search(&args.query, &chunks, top_k).await.ok()?;
        let compressed = results
            .iter()
            .map(|sh| sh.text.clone())
            .collect::<Vec<_>>()
            .join("\n\n");

        Some(compressed)
    }
}
