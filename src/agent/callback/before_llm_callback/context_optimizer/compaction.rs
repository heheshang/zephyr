use std::collections::HashMap;
use std::sync::LazyLock;

use crate::constant::{READ_FILE_TOOL_NAME, WEB_SEARCH_TOOL_NAME};
use crate::{
    agent::callback::before_llm_callback::context_optimizer::{ContextOptimizer, count_token},
    conversation::{ContentItem, ToolCall, ToolResult},
    llm::llm_request::LlmRequest,
    session::model::Session,
};

/// 工具调用参数的压缩规则。
///
/// 键必须与 `Tool::name()` 完全一致。
///
/// 历史遗留：这里曾写 `create_file`——本项目**从来没有**这个工具
/// （任务清单工具叫 `create_tasks`，且它的参数不叫 `content`）。
/// 那条规则因此一直是死代码。
///
/// 保留这张表是为了说明**机制**本身可用：一旦有工具的参数里带着大块
/// 正文（如"写文件"类工具的 `content` 字段），在这里加一条规则即可
/// 把参数压缩成占位文本。`create_tasks` 的 `tasks` 是结构化清单，
/// 压缩掉反而会丢信息，因此不设规则。
static TOOLCALL_COMPACTION_RULES: LazyLock<HashMap<&'static str, &'static str>> =
    LazyLock::new(HashMap::new);

static TOOLRESULT_COMPACTION_RULES: LazyLock<HashMap<&'static str, &'static str>> =
    LazyLock::new(|| {
        HashMap::from([
            (
                READ_FILE_TOOL_NAME,
                "File content from {file_path}. Re-read if needed.",
            ),
            // 键必须与 `Tool::name()` 完全一致，否则规则永不命中。
            //
            // `web_search` 是本项目实际的工具名（见 `src/tool/web_search.rs`）。
            // 历史上这里写的是 `search_web` / `tavily_search`——那两个名字
            // 从未是任何工具的名字，规则表因此一直是死代码。
            (
                WEB_SEARCH_TOOL_NAME,
                "Search results processed. Query: {query}. Re-search if needed.",
            ),
        ])
    });

impl ContextOptimizer {
    pub fn compact(&self, session: &Session, llm_request: &mut LlmRequest) {
        let threshold = crate::session::cost::cost_config(session)
            .map(|cost| cost.context_token_threshold)
            .unwrap_or(self.token_threshold);
        let token_count_before = count_token(llm_request);
        if token_count_before < threshold {
            return;
        }

        tracing::info!(
            "ContextOptimizer: {} tokens >= threshold {}, compacting",
            token_count_before,
            threshold
        );

        let mut compacted = Vec::new();
        let mut tool_calls_args = HashMap::new();

        llm_request.contents.iter().for_each(|ci| match ci {
            ContentItem::ToolCall(tc) => {
                let tool_call_id = &tc.tool_call_id;
                tool_calls_args.insert(tool_call_id.to_owned(), tc.arguments.clone());
                if let Some(rule) = TOOLCALL_COMPACTION_RULES.get(tc.name.as_str()) {
                    let mut compressed_args = tc.arguments.clone();
                    if let Some(args) = compressed_args.as_object_mut() {
                        args.insert(
                            "content".to_owned(),
                            serde_json::Value::String(rule.to_string()),
                        );
                    }
                    compacted.push(ContentItem::ToolCall(ToolCall::new(
                        tool_call_id.clone(),
                        tc.name.clone(),
                        compressed_args,
                    )));
                } else {
                    compacted.push(ContentItem::ToolCall(tc.clone()));
                }
            }
            ContentItem::ToolResult(tr) => {
                if let Some(rule) = TOOLRESULT_COMPACTION_RULES.get(tr.name.as_str()) {
                    let tool_call_id = &tr.tool_call_id;
                    if let Some(tool_call_args) = tool_calls_args.get(tool_call_id) {
                        let compressed_content = rule
                            .replace(
                                "{file_path}",
                                tool_call_args
                                    .get("file_path")
                                    .or_else(|| tool_call_args.get("path"))
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("unknown"),
                            )
                            .replace(
                                "{query}",
                                tool_call_args
                                    .get("query")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("unknown"),
                            );

                        let tool_result = ContentItem::ToolResult(ToolResult::new(
                            tool_call_id.clone(),
                            tr.name.clone(),
                            tr.status,
                            compressed_content,
                        ));
                        compacted.push(tool_result);
                        return;
                    }
                }
                compacted.push(ContentItem::ToolResult(tr.clone()));
            }
            ContentItem::Message(msg) => {
                compacted.push(ContentItem::Message(msg.clone()));
            }
        });
        llm_request.contents = compacted;

        let token_count_after = count_token(llm_request);
        tracing::info!(
            "ContextOptimizer: {} -> {} tokens",
            token_count_before,
            token_count_after
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{ToolCall, ToolResult, ToolResultStatus};

    /// 构造一条"工具调用 + 工具结果"的内容序列。
    fn call_and_result(name: &str, args: serde_json::Value, result: &str) -> Vec<ContentItem> {
        vec![
            ContentItem::ToolCall(ToolCall::new("call-1".to_owned(), name.to_owned(), args)),
            ContentItem::ToolResult(ToolResult::new(
                "call-1".to_owned(),
                name.to_owned(),
                ToolResultStatus::Success,
                result.to_owned(),
            )),
        ]
    }

    /// 规则表的键必须与**真实工具名**一致。
    ///
    /// 这条测试锁住一个曾经存在过的缺陷：规则表里写的是 `search_web` /
    /// `tavily_search`，而本项目的工具实际叫 `web_search`——
    /// 键对不上，规则就永远不会命中，压缩功能形同虚设，
    /// 而且**没有任何报错**（只是内容没被压缩）。
    #[test]
    fn compaction_rule_keys_match_real_tool_names() {
        // 生产工具箱里的真实工具名。
        let real_names = crate::tool::build_basic_toolbox().names();

        for name in TOOLRESULT_COMPACTION_RULES.keys() {
            assert!(
                real_names.iter().any(|real| real == name),
                "压缩规则里的 '{name}' 不是一个真实工具名（真实工具：{real_names:?}）"
            );
        }

        for name in TOOLCALL_COMPACTION_RULES.keys() {
            assert!(
                real_names.iter().any(|real| real == name),
                "压缩规则里的 '{name}' 不是一个真实工具名（真实工具：{real_names:?}）"
            );
        }
    }

    /// `web_search` 的结果确实会被压缩，且占位文本里带上了查询词。
    #[test]
    fn web_search_results_are_compacted_with_the_query() {
        let optimizer = ContextOptimizer::new("test-model").with_token_threshold(0);

        let mut request = LlmRequest::new(
            Vec::new(),
            call_and_result(
                WEB_SEARCH_TOOL_NAME,
                serde_json::json!({ "query": "rust sqlite vec0" }),
                "非常长的搜索结果……",
            ),
        );

        optimizer.compact(&Session::new("s1".to_owned(), None), &mut request);

        let Some(ContentItem::ToolResult(result)) = request.contents.get(1) else {
            panic!("应当保留工具结果");
        };
        assert_eq!(result.name, WEB_SEARCH_TOOL_NAME);
        assert!(
            result.content.contains("rust sqlite vec0"),
            "占位文本应当带上查询词，实际：{}",
            result.content
        );
        assert!(
            !result.content.contains("非常长的搜索结果"),
            "原始内容应当被替换掉，实际：{}",
            result.content
        );
    }

    /// `read_file` 的结果被压缩，且占位文本里带上了文件路径。
    #[test]
    fn read_file_results_are_compacted_with_the_path() {
        let optimizer = ContextOptimizer::new("test-model").with_token_threshold(0);

        let mut request = LlmRequest::new(
            Vec::new(),
            call_and_result(
                READ_FILE_TOOL_NAME,
                serde_json::json!({ "file_path": "/tmp/a.txt" }),
                "文件的前 5000 行……",
            ),
        );

        optimizer.compact(&Session::new("s1".to_owned(), None), &mut request);

        let Some(ContentItem::ToolResult(result)) = request.contents.get(1) else {
            panic!("应当保留工具结果");
        };
        assert!(
            result.content.contains("/tmp/a.txt"),
            "占位文本应当带上文件路径，实际：{}",
            result.content
        );
    }
}
