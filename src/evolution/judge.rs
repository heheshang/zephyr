//! 回答准确率 Judge。
//!
//! 用结构化输出把 `success_criteria` 变成可计算的 0/1。Judge 失败时返回
//! `None`，由指标层退化为终态断言——**不伪造分数**。
//!
//! # 为什么需要一个确定性的后置纠错
//!
//! 真实进化记录里出现过一次**自相矛盾**的判定：一条回归用例的
//! `success_criteria` 只要求「calculator 被调用一次且入参为 127 * 89」，
//! 而 Judge 给出的失败理由是
//! *"the 'Tools called' section also includes 'transfer_to_agent'"*。
//!
//! 这条失败把一个**修好了目标用例**的候选挡在了回归守卫外面：
//! 确定性指标（`success` / `tool_accuracy` / `chain_score`）全部通过，
//! 只有 Judge 的 `answer_accuracy` 是 0。
//!
//! 更糟的是它形成了死锁：
//!
//! ```text
//! 规则让 assistant 转移给 math  →  出现 transfer_to_agent
//!        →  Judge 判失败  →  候选被拒  →  规则永远无法生效
//! ```
//!
//! 靠提示词措辞堵不住这个洞——**规则里本来就写着**
//! "Do not fail a run solely because ... routing tools like transfer_to_agent"，
//! Judge 照样这么判。因此纠错放在 Rust 侧：判定理由若把
//! **验收条件从未提及的路由工具**当作失败依据，该判定无效。
//!
//! 这不改变判定口径，只把口径**收紧到 `success_criteria` 本身**：
//! Judge 判「答案与终态」，路由工具归确定性指标管。

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::Mutex,
};

use schemars::JsonSchema;
use serde::Deserialize;

use super::{case::EvolutionCase, metrics::ToolCall};
use crate::constant::{FINAL_ANSWER_TOOL_NAME, TRANSFER_TOOL_NAME};

#[derive(Debug, Deserialize, JsonSchema)]
struct JudgeVerdict {
    passed: bool,
    reason: String,
}

/// 路由 / 控制流工具：它们**不是业务产出**，只是把任务交给别的 agent。
///
/// 这类工具的存在与否由确定性指标（`expected_tools` / 链路分数）判定，
/// 不该影响「答案与终态」是否达标。
pub const ROUTING_TOOLS: &[&str] = &[TRANSFER_TOOL_NAME, FINAL_ANSWER_TOOL_NAME];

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

        // 路由工具默认对 Judge 隐去——除非验收条件本身点名了它。
        let routing = routing_tools(case, tools);
        let graded: Vec<&ToolCall> = tools
            .iter()
            .filter(|call| !routing.iter().any(|name| name == &call.name))
            .collect();

        let tool_text = graded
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
             - Do not fail a run solely because of tool-call order, missing tools, or routing tools.\n\
             - Do not require the final answer to restate tool calls or their outputs.\n\
             - Grade only the stated answer/outcome requirements; do not invent additional requirements.\n\
             - The 'Tools called' list contains only business tools. Routing tools were removed.\n\
             - A tool being present or absent is NEVER a reason to fail. Grade the ANSWER ONLY.\n\n\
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
                let (passed, reason) = correct_routing_only_failure(criteria, &verdict);
                if let Ok(mut cache) = self.cache.lock() {
                    cache.insert(key, (passed, reason.clone()));
                }
                Some((passed, reason))
            }
            Err(error) => {
                tracing::warn!("answer judge failed: {error:#}");
                None
            }
        }
    }
}

/// 本次运行里出现的路由工具——只保留**验收条件没提过**的那些。
///
/// 验收条件若明确要求某个路由工具（例如「必须先转交给专家」），
/// 那它就是验收条件的一部分，Judge 需要看到。
fn routing_tools(case: &EvolutionCase, tools: &[ToolCall]) -> Vec<String> {
    let criteria = case.success_criteria.as_deref().unwrap_or_default();
    tools
        .iter()
        .filter(|call| ROUTING_TOOLS.contains(&call.name.as_str()))
        .filter(|call| !criteria.contains(call.name.as_str()))
        .map(|call| call.name.clone())
        .collect()
}

/// 纠正「只因为路由工具而判失败」的判定。
///
/// 触发条件（三者同时成立）：
///
/// 1. Judge 判了失败；
/// 2. 失败理由里提到了某个路由工具；
/// 3. 验收条件**从未**提到该路由工具。
///
/// 这时该判定无效——它判的是验收条件之外的额外要求。
/// 纠正后按「通过」处理，理由保留原文以便事后追溯。
fn correct_routing_only_failure(criteria: &str, verdict: &JudgeVerdict) -> (bool, String) {
    if verdict.passed {
        return (true, verdict.reason.clone());
    }
    let Some(cited) = ROUTING_TOOLS
        .iter()
        .find(|name| verdict.reason.contains(*name) && !criteria.contains(**name))
    else {
        return (false, verdict.reason.clone());
    };
    (
        true,
        format!(
            "（已纠正）判定理由以未在验收条件中出现的路由工具 '{cited}' 为失败依据，\
             该判定无效，按通过处理。原始理由：{}",
            verdict.reason
        ),
    )
}

fn cache_key(case: &EvolutionCase, output: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    case.case_id.hash(&mut hasher);
    output.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool(name: &str) -> ToolCall {
        ToolCall {
            name: name.to_owned(),
            arguments: json!({}),
            success: true,
        }
    }

    fn case(criteria: &str) -> EvolutionCase {
        EvolutionCase {
            case_id: "c1".to_owned(),
            agent_name: "assistant".to_owned(),
            input: "127 * 89".to_owned(),
            expected_tools: vec!["calculator".to_owned()],
            expected_tool_arguments: Default::default(),
            expected_outcome_facts: Default::default(),
            success_criteria: Some(criteria.to_owned()),
            tier: "regression".to_owned(),
        }
    }

    #[test]
    fn a_routing_tool_cited_against_the_criteria_is_overturned() {
        // 这条理由来自真实进化记录：Judge 因为出现了 transfer_to_agent
        // 而判失败，而验收条件只要求 calculator 被调用一次。
        let verdict = JudgeVerdict {
            passed: false,
            reason: "The calculator was called with 127 * 89 and the answer is 11303, \
                     however the 'Tools called' section also includes 'transfer_to_agent'."
                .to_owned(),
        };
        let (passed, reason) = correct_routing_only_failure(
            "calculator 被调用一次且入参为 127 * 89，输出结果为 11303",
            &verdict,
        );
        assert!(passed, "只因路由工具而判失败应当被纠正");
        assert!(reason.contains(TRANSFER_TOOL_NAME));
        assert!(reason.contains("已纠正"));
    }

    #[test]
    fn a_failure_cited_on_the_answer_itself_stays() {
        let verdict = JudgeVerdict {
            passed: false,
            reason: "The final answer is 11 instead of 11303.".to_owned(),
        };
        let (passed, _) = correct_routing_only_failure(
            "calculator 被调用一次且入参为 127 * 89，输出结果为 11303",
            &verdict,
        );
        assert!(!passed, "答案本身不达标必须判失败");
    }

    #[test]
    fn a_criteria_that_mentions_the_routing_tool_is_respected() {
        // 验收条件本身要求转交，这时 Judge 判失败是合理的，不能纠正。
        let verdict = JudgeVerdict {
            passed: false,
            reason: "The run did not call transfer_to_agent as required.".to_owned(),
        };
        let (passed, _) =
            correct_routing_only_failure("必须先调用 transfer_to_agent 转交专家", &verdict);
        assert!(!passed);
    }

    #[test]
    fn routing_tools_are_hidden_unless_the_criteria_mentions_them() {
        let tools = vec![tool("calculator"), tool(TRANSFER_TOOL_NAME)];

        let hidden = routing_tools(&case("calculator 被调用一次"), &tools);
        assert_eq!(hidden, vec![TRANSFER_TOOL_NAME.to_owned()]);

        let mentioned = routing_tools(&case("必须 transfer_to_agent"), &tools);
        assert!(mentioned.is_empty());
    }
}
