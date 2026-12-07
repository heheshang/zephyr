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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{
        cost::{CostConfig, set_cost_config},
        model::Session,
    };

    fn context_with(cost: Option<CostConfig>) -> ExecutionContext {
        let mut context = ExecutionContext::new(Session::new("s1".to_owned(), None));
        if let Some(cost) = cost {
            set_cost_config(&mut context.session, &cost);
        }
        context
    }

    fn call(name: &str, arguments: &str) -> ChatCompletionMessageToolCall {
        ChatCompletionMessageToolCall {
            id: "call-1".to_owned(),
            function: async_openai::types::chat::FunctionCall {
                name: name.to_owned(),
                arguments: arguments.to_owned(),
            },
        }
    }

    #[tokio::test]
    async fn non_search_tools_are_ignored() {
        let compressed = SearchCompressor
            .call(
                &context_with(None),
                &call("calculator", r#"{"expr":"1+1"}"#),
                &"结果".repeat(10_000),
            )
            .await;
        assert!(compressed.is_none());
    }

    #[tokio::test]
    async fn small_search_results_are_not_compressed() {
        // 压缩本身有价值只在结果足够大时；小结果压了反而丢信息。
        let compressed = SearchCompressor
            .call(
                &context_with(None),
                &call(WEB_SEARCH_TOOL_NAME, r#"{"query":"rust"}"#),
                "短短的结果",
            )
            .await;
        assert!(compressed.is_none());
    }

    #[tokio::test]
    async fn a_cost_config_can_raise_the_threshold() {
        let cost = CostConfig {
            tool_result_compress_threshold: 100_000,
            ..Default::default()
        };
        let compressed = SearchCompressor
            .call(
                &context_with(Some(cost)),
                &call(WEB_SEARCH_TOOL_NAME, r#"{"query":"rust"}"#),
                &"结果".repeat(10_000),
            )
            .await;
        assert!(compressed.is_none(), "阈值被会话配置调高后不该压缩");
    }

    #[tokio::test]
    async fn malformed_search_arguments_are_ignored_without_a_network_call() {
        // 参数解析失败时直接放弃压缩——不能拿一个空查询去调 embedding。
        let compressed = SearchCompressor
            .call(
                &context_with(None),
                &call(WEB_SEARCH_TOOL_NAME, "not-json"),
                &"结果".repeat(10_000),
            )
            .await;
        assert!(compressed.is_none());
    }
}
