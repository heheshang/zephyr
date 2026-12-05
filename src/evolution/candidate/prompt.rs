//! 提示词候选：按失败类型拆成工具 / 链路 / 答案三组指引。

use super::{Candidate, CandidateContext, Dimension, finish, tool_owner};
use crate::constant::CALCULATOR_TOOL_NAME;

pub(super) fn generate(ctx: &CandidateContext<'_>) -> Vec<Candidate> {
    let CandidateContext {
        base,
        agent,
        gene,
        failures,
        case_by_id,
        evidence,
        generation,
        ..
    } = *ctx;
    let mut candidates = Vec::new();
    let mut tool_hints = Vec::new();
    let mut chain_hints = Vec::new();
    let mut answer_hints = Vec::new();
    for case_metrics in failures {
        if let Some(case) = case_by_id.get(case_metrics.case_id.as_str()) {
            let missing: Vec<&String> = case
                .expected_tools
                .iter()
                .filter(|tool| !case_metrics.tools_called_all.contains(tool))
                .collect();
            if !missing.is_empty() {
                let mut owned = Vec::new();
                let mut external = Vec::new();
                for tool in &missing {
                    let tool = tool.as_str();
                    if gene.available_tools.contains(tool) {
                        owned.push(tool);
                    } else if let Some(owner) = tool_owner(base, agent, tool) {
                        external.push((tool, owner));
                    }
                }
                if !owned.is_empty() {
                    tool_hints.push(format!(
                        "When a task requires precise tool use, call {} explicitly instead of answering from memory.",
                        owned.join(", ")
                    ));
                }
                for (tool, owner) in external {
                    let rule = if tool == CALCULATOR_TOOL_NAME {
                        format!(
                            "Even if you can calculate it yourself, the tool '{tool}' belongs to agent '{owner}'. For ANY arithmetic task — including simple one-digit addition — you MUST transfer to '{owner}' and let it call '{tool}'. Do not answer calculations from memory or mental math. This rule overrides the default 'do not transfer tasks you can do yourself' policy."
                        )
                    } else {
                        format!(
                            "Even if you can complete the task yourself, the tool '{tool}' belongs to agent '{owner}'. For tasks that require '{tool}', you MUST transfer to '{owner}' and let it call '{tool}'. This rule overrides the default 'do not transfer tasks you can do yourself' policy."
                        )
                    };
                    tool_hints.push(rule);
                }
            }
            if case_metrics.chain_score < 0.8 && !case.expected_tools.is_empty() {
                chain_hints.push(format!(
                    "When multiple tools are needed, prefer this order: {}.",
                    case.expected_tools.join(" -> ")
                ));
            }
            if case_metrics.answer_accuracy < 0.5 {
                answer_hints.push(
                    "Before finishing, verify the answer against the task requirements and the tool results."
                        .to_owned(),
                );
            }
        }
    }

    for (label, hints) in [
        ("工具", tool_hints),
        ("链路", chain_hints),
        ("答案", answer_hints),
    ] {
        let mut hints = hints;
        hints.sort();
        hints.dedup();
        if hints.is_empty() {
            continue;
        }
        let mut genome = base.clone();
        let mut added = 0;
        if let Some(target) = genome.agents.get_mut(agent) {
            // 提示词会跨代累积：去重，并限制每代最多新增 5 条，
            // 避免进化把 instructions 越堆越长。
            for hint in hints {
                if added >= 5 {
                    break;
                }
                if !target.instructions.iter().any(|line| line == &hint) {
                    target.instructions.push(hint.clone());
                    // 记账：这条是**进化加的**，将来可以被淘汰。
                    // 不记账的话，遗忘机制分不清原始提示词与进化产物，
                    // 可能把 agent 的人格删掉。
                    target.evolved_hints.push(hint);
                    added += 1;
                }
            }
        }
        if added > 0 {
            candidates.push(finish(
                genome,
                base,
                Dimension::Prompt,
                format!("根据失败用例补充{label}指引"),
                evidence.to_vec(),
                generation,
            ));
        }
    }
    candidates
}
