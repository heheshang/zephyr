//! LLM 驱动的提示词提案。
//!
//! 确定性候选只会追加固定模板（工具/链路/答案），无法根据失败的具体内容
//! 提出新假设。本模块把**失败证据**（输入、实际工具、最终回答、Judge 理由）
//! 交给模型，要求它返回：
//!
//! ```json
//! {
//!   "rationale": "为什么这些规则能修复失败；必须提到引用的 case id",
//!   "evidence_refs": ["capability:xxx"],
//!   "rules": ["1-3 条短规则"]
//! }
//! ```
//!
//! Rust 侧做三道校验：引用必须是真实失败用例、理由必须提及引用、规则长度受限。
//! 提案最终仍要经过回放与多目标门槛，LLM 不能直接改变系统。

use std::collections::HashSet;

use schemars::JsonSchema;
use serde::Deserialize;

use super::{
    candidate::{Candidate, Dimension, finish},
    case::EvolutionCase,
    genome::Genome,
    metrics::{AggregateMetrics, RunMetrics},
};

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PromptProposal {
    /// 为什么这些规则能修复失败；必须提到至少一个 evidence_refs。
    pub rationale: String,
    /// 引用的失败用例 id。必须是输入里真实存在的 id。
    pub evidence_refs: Vec<String>,
    /// 追加到当前 instructions 的短规则。
    pub rules: Vec<String>,
}

/// 最多允许追加多少条规则。
pub const MAX_RULES: usize = 3;
/// 每条规则的最大字符数。
pub const MAX_RULE_CHARS: usize = 500;
/// 全部规则的总字符上限。
pub const MAX_TOTAL_RULE_CHARS: usize = 1_200;

/// 默认的提案模板。元改进只允许改这份文本。
pub const DEFAULT_PROPOSAL_TEMPLATE: &str = r#"You are improving the system instructions of one AI agent based on real failures.

## Agent
{agent}

## Current instructions
{instructions}

## Team tools
{tools}

## Failing cases
{evidence}

## Task
Propose at most {max_rules} short, general rules to append to the current instructions.
Rules must address the observed failure modes. Do not quote specific test inputs verbatim.
Cite the case ids you used in evidence_refs. The rationale MUST literally contain at least one of the cited case ids, for example: "capability:reflect-before-calc failed because...".
Do not propose rules that would break unrelated successful behavior.
Return JSON only."#;

/// 元改进的候选模板：更强调规则的形状、可测试性与去重。
pub const STRICT_PROPOSAL_TEMPLATE: &str = r#"You are improving the system instructions of one AI agent based on real failures.

## Agent
{agent}

## Current instructions
{instructions}

## Team tools
{tools}

## Failing cases
{evidence}

## Task
Propose at most {max_rules} rules. Each rule MUST use the shape "When <condition>, do <action>."
Rules must be general and testable; do not copy numbers, inputs, or outputs from the failing cases.
Do not duplicate any existing instruction.
Cite the case ids you used in evidence_refs. The rationale MUST literally contain at least one cited case id.
Prefer a minimal set of rules; fewer, sharper rules beat many vague ones.
If a required tool is owned by another agent, the rule MUST say to transfer to that agent and MUST override any default "do not transfer tasks you can do yourself" policy.
Return JSON only."#;

/// 渲染提案模板。
pub fn render_proposal_prompt(
    template: &str,
    agent: &str,
    instructions: &[String],
    tools: &str,
    evidence: &str,
) -> String {
    template
        .replace("{agent}", agent)
        .replace("{instructions}", &instructions.join("\n\n"))
        .replace("{tools}", tools)
        .replace("{evidence}", evidence)
        .replace("{max_rules}", &MAX_RULES.to_string())
}

/// 校验提案；失败时返回原因。
pub fn validate(proposal: &PromptProposal, allowed_refs: &HashSet<String>) -> Result<(), String> {
    if proposal.evidence_refs.is_empty() {
        return Err("proposal carries no evidence reference".to_owned());
    }
    for reference in &proposal.evidence_refs {
        if !allowed_refs.contains(reference) {
            return Err(format!("proposal cites unknown evidence '{reference}'"));
        }
    }
    if !proposal
        .evidence_refs
        .iter()
        .any(|reference| proposal.rationale.contains(reference))
    {
        return Err("rationale does not mention any cited evidence".to_owned());
    }

    let rules: Vec<&str> = proposal
        .rules
        .iter()
        .map(|rule| rule.trim())
        .filter(|rule| !rule.is_empty())
        .collect();
    if rules.is_empty() {
        return Err("proposal contains no rules".to_owned());
    }
    if rules.len() > MAX_RULES {
        return Err(format!("proposal contains more than {MAX_RULES} rules"));
    }
    let total: usize = rules.iter().map(|rule| rule.chars().count()).sum();
    if total > MAX_TOTAL_RULE_CHARS {
        return Err(format!(
            "proposal rules exceed {MAX_TOTAL_RULE_CHARS} chars"
        ));
    }
    if rules
        .iter()
        .any(|rule| rule.chars().count() > MAX_RULE_CHARS)
    {
        return Err(format!("a rule exceeds {MAX_RULE_CHARS} chars"));
    }
    Ok(())
}

/// 从失败运行里构造一次 LLM 提案。
///
/// 返回 `None` 表示：没有失败证据、LLM 调用失败、或提案未通过校验。
/// **失败不阻塞进化循环**——确定性候选仍然会继续。
pub async fn propose_prompt_candidate(
    model: &str,
    base: &Genome,
    _baseline: &AggregateMetrics,
    cases: &[EvolutionCase],
    runs: &[RunMetrics],
    generation: u64,
    template: Option<&str>,
) -> Option<Candidate> {
    let case_by_id: std::collections::HashMap<&str, &EvolutionCase> = cases
        .iter()
        .map(|case| (case.case_id.as_str(), case))
        .collect();

    // 按 agent 聚合失败证据；选失败最多、且 genome 里存在的 agent。
    let mut by_agent: std::collections::BTreeMap<&str, Vec<&RunMetrics>> =
        std::collections::BTreeMap::new();
    for run in runs.iter().filter(|run| !run.pass) {
        let agent = case_by_id
            .get(run.case_id.as_str())
            .map(|case| case.agent_name.as_str())
            .filter(|name| !name.is_empty());
        if let Some(agent) = agent {
            by_agent.entry(agent).or_default().push(run);
        }
    }
    let (agent, failures) = by_agent
        .into_iter()
        .filter(|(agent, _)| base.agents.contains_key(*agent))
        .max_by_key(|(_, failures)| failures.len())?;

    let gene = base.agents.get(agent)?;
    let allowed_refs: HashSet<String> = failures.iter().map(|run| run.case_id.clone()).collect();

    let team_tools = base
        .agents
        .iter()
        .map(|(name, gene)| {
            format!(
                "- {name}: {}",
                gene.available_tools
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let mut evidence = String::new();
    for run in failures.iter().take(6) {
        let case = case_by_id.get(run.case_id.as_str());
        evidence.push_str(&format!(
            "- case_id: {}\n  input: {}\n  expected_tools: {:?}\n  actual_tools: {:?}\n  answer_accuracy: {:.2}\n  tool_accuracy: {:.2}\n  chain_score: {:.2}\n  actual_output: {}\n  judge_reason: {}\n",
            run.case_id,
            case.map(|case| case.input.as_str()).unwrap_or("(unknown)"),
            case.map(|case| case.expected_tools.clone()).unwrap_or_default(),
            run.tools_called,
            run.answer_accuracy,
            run.tool_accuracy,
            run.chain_score,
            truncate(&run.actual_output, 400),
            truncate(run.judge_reason.as_deref().unwrap_or("(none)"), 400),
        ));
    }

    let prompt = render_proposal_prompt(
        template.unwrap_or(DEFAULT_PROPOSAL_TEMPLATE),
        agent,
        &gene.instructions,
        &team_tools,
        &evidence,
    );

    let proposal = crate::llm::ask::ask::<PromptProposal>(model, &prompt)
        .await
        .map_err(|error| {
            tracing::warn!("LLM prompt proposal failed: {error:#}");
            error
        })
        .ok()?;

    if let Err(reason) = validate(&proposal, &allowed_refs) {
        tracing::warn!("rejected LLM prompt proposal: {reason}; proposal={proposal:?}");
        return None;
    }

    let mut genome = base.clone();
    if let Some(target) = genome.agents.get_mut(agent) {
        for rule in proposal.rules.iter().map(|rule| rule.trim()) {
            if !rule.is_empty() && !target.instructions.iter().any(|line| line == rule) {
                target.instructions.push(rule.to_owned());
            }
        }
    }

    // 拒绝没有实际变化的提案。
    if genome.agents.get(agent)?.instructions == gene.instructions {
        return None;
    }

    Some(finish(
        genome,
        base,
        Dimension::Prompt,
        proposal.rationale,
        proposal.evidence_refs,
        generation,
    ))
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let truncated: String = text.chars().take(max).collect();
    format!("{truncated}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proposal() -> PromptProposal {
        PromptProposal {
            rationale: "case-1 失败是因为没有调用工具".to_owned(),
            evidence_refs: vec!["case-1".to_owned()],
            rules: vec!["需要精确计算时调用工具，不要心算。".to_owned()],
        }
    }

    #[test]
    fn a_valid_proposal_passes() {
        let allowed = HashSet::from(["case-1".to_owned()]);
        assert!(validate(&proposal(), &allowed).is_ok());
    }

    #[test]
    fn hallucinated_evidence_is_rejected() {
        let allowed = HashSet::from(["case-1".to_owned()]);
        let mut proposal = proposal();
        proposal.evidence_refs = vec!["case-999".to_owned()];
        proposal.rationale = "case-999 失败".to_owned();
        assert!(validate(&proposal, &allowed).is_err());
    }

    #[test]
    fn a_rationale_must_mention_the_evidence() {
        let allowed = HashSet::from(["case-1".to_owned()]);
        let mut proposal = proposal();
        proposal.rationale = "模型表现不好".to_owned();
        assert!(validate(&proposal, &allowed).is_err());
    }

    #[test]
    fn overly_long_rules_are_rejected() {
        let allowed = HashSet::from(["case-1".to_owned()]);
        let mut proposal = proposal();
        proposal.rules = vec!["x".repeat(MAX_RULE_CHARS + 1)];
        assert!(validate(&proposal, &allowed).is_err());
    }
}
