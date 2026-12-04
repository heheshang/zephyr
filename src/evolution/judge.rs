//! 回答准确率 Judge。
//!
//! 用结构化输出把 `success_criteria` 变成可计算的 0/1。Judge 失败时返回
//! `None`，由指标层退化为终态断言——**不伪造分数**。

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::Mutex,
};

use schemars::JsonSchema;
use serde::Deserialize;

use super::{case::EvolutionCase, metrics::ToolCall};

#[derive(Debug, Deserialize, JsonSchema)]
struct JudgeVerdict {
    passed: bool,
    reason: String,
}

pub struct AnswerJudge {
    model: String,
    cache: Mutex<HashMap<u64, (bool, String)>>,
}

impl AnswerJudge {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// 判定一次回答是否满足验收条件。
    pub async fn judge(
        &self,
        case: &EvolutionCase,
        output: &str,
        tools: &[ToolCall],
    ) -> Option<(bool, String)> {
        let criteria = case.success_criteria.as_ref()?;
        let key = cache_key(case, output);
        if let Ok(cache) = self.cache.lock()
            && let Some(hit) = cache.get(&key)
        {
            return Some(hit.clone());
        }

        let tool_text = tools
            .iter()
            .map(|call| {
                format!(
                    "{}({}) success={}",
                    call.name,
                    serde_json::to_string(&call.arguments).unwrap_or_default(),
                    call.success
                )
            })
            .collect::<Vec<_>>()
            .join("\n");

        let prompt = format!(
            "You are grading an AI agent run.\n\n\
             ## Task input\n{input}\n\n\
             ## Acceptance criteria\n{criteria}\n\n\
             ## Agent output\n{output}\n\n\
             ## Tools called\n{tools}\n\n\
             ## Grading rules\n\
             - Tool-call requirements are verified separately by deterministic metrics.\n\
             - Grade only the final answer content and terminal outcome.\n\
             - Do not infer a tool call from the answer text; only the 'Tools called' section counts.\n\
             - Do not fail a run solely because of tool-call order, missing tools, or routing tools like transfer_to_agent.\n\
             - Do not require the final answer to restate tool calls or their outputs.\n\
             - Grade only the stated answer/outcome requirements; do not invent additional requirements.\n\n\
             Decide whether the run satisfies the acceptance criteria. \
             Return JSON only.",
            input = case.input,
            criteria = criteria,
            output = output,
            tools = if tool_text.is_empty() {
                "(none)".to_owned()
            } else {
                tool_text
            },
        );

        match crate::llm::ask::ask::<JudgeVerdict>(&self.model, &prompt).await {
            Ok(verdict) => {
                if let Ok(mut cache) = self.cache.lock() {
                    cache.insert(key, (verdict.passed, verdict.reason.clone()));
                }
                Some((verdict.passed, verdict.reason))
            }
            Err(error) => {
                tracing::warn!("answer judge failed: {error:#}");
                None
            }
        }
    }
}

fn cache_key(case: &EvolutionCase, output: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    case.case_id.hash(&mut hasher);
    output.hash(&mut hasher);
    hasher.finish()
}
