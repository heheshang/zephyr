use anyhow::Context;
use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};

use crate::constant::WEB_SEARCH_TOOL_NAME;
use crate::{agent::context::ExecutionContext, constant::TAVILY_API_KEY_NAME, tool::Tool};

pub struct WebSearchTool;

#[async_trait::async_trait]
impl Tool for WebSearchTool {
    fn name(&self) -> &str {
        WEB_SEARCH_TOOL_NAME
    }

    fn description(&self) -> &str {
        "Search the web for current information on a given query. Default max_results is 2 (range: 1-20). Only specify max_results if you need more results."
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::to_value(schema_for!(WebSearchArgs))
            .expect("Failed to serialize WebSearchArgs schema")
    }

    async fn execute(
        &self,
        args_json: &str,
        _context: &ExecutionContext,
    ) -> anyhow::Result<String> {
        let args: WebSearchArgs = serde_json::from_str(args_json)?;
        match search_web(args).await {
            Ok(output) => Ok(serde_json::to_string(&output)?),
            Err(err) => Ok(format!("Error: {err}")),
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WebSearchArgs {
    pub query: String,

    #[schemars(range(min = 1, max = 20))]
    #[serde(default = "default_max_results")]
    pub max_results: u8,

    #[serde(default = "default_topic")]
    pub topic: String,

    #[serde(default)]
    pub time_range: Option<String>,

    #[serde(default)]
    pub include_raw_content: bool,
}

fn default_max_results() -> u8 {
    2
}

fn default_topic() -> String {
    "general".to_string()
}

#[derive(Debug, Serialize)]
struct TavilyRequest<'a> {
    api_key: &'a str,
    query: &'a str,
    max_results: u8,
    topic: &'a str,

    #[serde(skip_serializing_if = "Option::is_none")]
    time_range: Option<&'a str>,

    search_depth: &'a str,
    include_answer: bool,
    include_raw_content: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub content: String,
    // pub score: Option<f64>
}

#[derive(Debug, Deserialize)]
struct TavilyResponse {
    results: Vec<SearchResult>,
    answer: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct WebSearchOutput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,

    pub results: Vec<SearchResult>,
}

/// 把模型给的参数归一成网关请求体。
///
/// 抽成纯函数：默认值、范围夹取与白名单都能离线断言，
/// 不必真的访问 Tavily（也不该把 key 或网络结果带进单测）。
fn build_tavily_request<'a>(args: &'a WebSearchArgs, api_key: &'a str) -> TavilyRequest<'a> {
    let normalized_range = args.time_range.as_deref().map(str::to_lowercase);
    let time_range = match normalized_range.as_deref() {
        Some("day") => Some("day"),
        Some("week") => Some("week"),
        Some("month") => Some("month"),
        Some("year") => Some("year"),
        _ => None,
    };

    TavilyRequest {
        api_key,
        query: &args.query,
        // schemars 的 range 只约束模型看到的 schema；模型仍可能越界，
        // 运行时必须自己夹一次，否则网关会直接 400。
        max_results: args.max_results.clamp(1, 20),
        topic: match args.topic.to_lowercase().as_str() {
            "news" => "news",
            _ => "general",
        },
        time_range,
        search_depth: "advanced",
        include_answer: true,
        include_raw_content: args.include_raw_content,
    }
}

pub async fn search_web(args: WebSearchArgs) -> anyhow::Result<WebSearchOutput> {
    if args.query.trim().is_empty() {
        anyhow::bail!("search query must not be empty");
    }
    let api_key =
        std::env::var(TAVILY_API_KEY_NAME).context(format!("{TAVILY_API_KEY_NAME} not found"))?;

    let body = build_tavily_request(&args, &api_key);

    let resp = reqwest::Client::new()
        .post("https://api.tavily.com/search")
        .json(&body)
        .send()
        .await
        .context("request to Tavily failed")?;

    if !resp.status().is_success() {
        anyhow::bail!("Tavily returned status {}", resp.status());
    }

    let parsed: TavilyResponse = resp
        .json()
        .await
        .context("Failed to parse Tavily response")?;

    Ok(WebSearchOutput {
        answer: parsed.answer,
        results: parsed.results,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(json: &str) -> WebSearchArgs {
        serde_json::from_str(json).expect("测试参数必须是合法 JSON")
    }

    #[test]
    fn a_bare_query_uses_the_documented_defaults() {
        let parsed = args(r#"{"query":"rust"}"#);
        let body = build_tavily_request(&parsed, "key");
        let value = serde_json::to_value(&body).expect("请求体可序列化");

        assert_eq!(value["max_results"], 2);
        assert_eq!(value["topic"], "general");
        assert_eq!(value["include_raw_content"], false);
        assert!(value.get("time_range").is_none());
    }

    #[test]
    fn max_results_is_clamped_at_runtime_not_only_in_the_schema() {
        for (raw, expected) in [("0", 1), ("99", 20), ("3", 3)] {
            let parsed = args(&format!(r#"{{"query":"x","max_results":{raw}}}"#));
            let body = build_tavily_request(&parsed, "key");
            assert_eq!(body.max_results, expected, "max_results={raw}");
        }
    }

    #[test]
    fn declared_options_reach_the_gateway() {
        // `include_raw_content` 曾被解析后丢弃；模型声明了也永远拿不到原文。
        let parsed =
            args(r#"{"query":"x","topic":"NEWS","time_range":"WEEK","include_raw_content":true}"#);
        let value =
            serde_json::to_value(build_tavily_request(&parsed, "key")).expect("请求体可序列化");

        assert_eq!(value["topic"], "news");
        assert_eq!(value["time_range"], "week");
        assert_eq!(value["include_raw_content"], true);
        assert_eq!(value["search_depth"], "advanced");
    }

    #[test]
    fn an_unknown_time_range_is_dropped() {
        let parsed = args(r#"{"query":"x","time_range":"hour"}"#);
        let body = build_tavily_request(&parsed, "key");

        assert_eq!(body.time_range, None);
    }

    #[tokio::test]
    async fn an_empty_query_fails_before_touching_the_network() {
        let error = search_web(args(r#"{"query":"   "}"#))
            .await
            .expect_err("空查询必须在发请求前被拒绝");

        assert!(
            error.to_string().contains("must not be empty"),
            "实际错误: {error:#}"
        );
    }
}
