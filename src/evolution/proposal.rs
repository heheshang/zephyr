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

use std::collections::{BTreeMap, BTreeSet, HashSet};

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
The "Team tools" list marks which agent owns each tool. If a tool belongs to another agent, the rule MUST say to transfer to that agent and let it call the tool, and MUST override any default "do not transfer tasks you can do yourself" policy.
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
The "Team tools" list marks which agent owns each tool. If a required tool is owned by another agent, the rule MUST say to transfer to that agent and MUST override any default "do not transfer tasks you can do yourself" policy.
Return JSON only."#;

/// 渲染「团队工具」段落，明确区分**自有工具**与**他人拥有的工具**。
///
/// 这段文本是给提案 LLM 看的，形状与确定性候选生成的提示同源：
/// 自有工具 → 直接调用；他人工具 → 先 transfer 给 owner 再由它调用。
///
/// 之所以要区分：第 8 轮真实进化里，提案告诉 assistant「调用 calculator」，
/// 而 calculator 属于 math——这条规则**无法执行**，于是提案被门槛拒绝。
/// 归属不是措辞细节，它决定了规则可不可执行。
pub fn render_team_tools(
    agent: &str,
    own_tools: &BTreeSet<String>,
    owners: &BTreeMap<String, String>,
) -> String {
    let mut lines = vec![format!("- {agent} (you): {}", join_tools(own_tools))];

    // 按 owner 分组，让 LLM 一次看到「哪些工具归谁」。
    let mut by_owner: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (tool, owner) in owners {
        by_owner
            .entry(owner.as_str())
            .or_default()
            .push(tool.as_str());
    }
    for (owner, tools) in by_owner {
        lines.push(format!("- {owner}: {}", tools.join(", ")));
    }
    lines.join("\n")
}

/// 工具清单的展示形式；空清单显式写明，避免 LLM 误以为「没有工具」。
fn join_tools(tools: &BTreeSet<String>) -> String {
    if tools.is_empty() {
        return "(none)".to_owned();
    }
    tools.iter().cloned().collect::<Vec<_>>().join(", ")
}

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

    // 工具归属感知：把「自有工具」与「他人工具」分开渲染。
    //
    // 只列一份扁平清单是不够的——LLM 看到「calculator」时无从判断
    // 该自己调用还是该转移给 math。归属信息让提案能写出可执行的规则。
    let own_tools = base.own_tools(agent);
    let owners = base.tool_owners(agent);
    let team_tools = render_team_tools(agent, &own_tools, &owners);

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
                // 记账：这条是**进化加的**，将来可以被淘汰。
                target.evolved_hints.push(rule.to_owned());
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

    #[test]
    fn the_team_tools_section_separates_own_tools_from_other_agents_tools() {
        let own = std::collections::BTreeSet::from([
            "reflection".to_owned(),
            "transfer_to_agent".to_owned(),
        ]);
        let owners = std::collections::BTreeMap::from([
            ("calculator".to_owned(), "math".to_owned()),
            ("web_search".to_owned(), "researcher".to_owned()),
        ]);

        let rendered = render_team_tools("assistant", &own, &owners);

        assert!(
            rendered.contains("assistant (you): reflection, transfer_to_agent"),
            "自有工具应标明属于当前 agent：{rendered}"
        );
        assert!(
            rendered.contains("math: calculator"),
            "他人工具应标明 owner：{rendered}"
        );
        assert!(
            rendered.contains("researcher: web_search"),
            "他人工具应标明 owner：{rendered}"
        );
    }

    #[test]
    fn an_agent_without_own_tools_says_so_explicitly() {
        let rendered = render_team_tools("assistant", &Default::default(), &Default::default());
        assert!(
            rendered.contains("(none)"),
            "空工具清单应显式写明，避免被读成「没有工具」：{rendered}"
        );
    }

    #[test]
    fn the_template_tells_the_llm_which_agent_owns_each_tool() {
        // 第 8 轮的真实教训：提案说「调用 calculator」，但 calculator 属于 math，
        // 规则无法执行 → 门槛拒绝。模板必须把归属这件事讲清楚。
        for template in [DEFAULT_PROPOSAL_TEMPLATE, STRICT_PROPOSAL_TEMPLATE] {
            assert!(
                template.contains("{tools}"),
                "模板必须包含团队工具占位符：{template}"
            );
            assert!(
                template.contains("Team tools"),
                "模板必须有一节说明团队工具归属：{template}"
            );
            assert!(
                template.contains("another agent"),
                "模板必须说明工具归属规则：{template}"
            );
            assert!(
                template.contains("transfer"),
                "模板必须提到转移：{template}"
            );
        }
    }

    #[test]
    fn the_tools_placeholder_is_replaced_in_the_rendered_prompt() {
        let prompt = render_proposal_prompt(
            DEFAULT_PROPOSAL_TEMPLATE,
            "assistant",
            &["rule one".to_owned()],
            "- assistant (you): reflection\n- math: calculator",
            "- case_id: cap-1",
        );
        assert!(prompt.contains("- assistant (you): reflection"));
        assert!(prompt.contains("- math: calculator"));
        assert!(!prompt.contains("{tools}"), "占位符应被替换：{prompt}");
        assert!(prompt.contains("cap-1"));
    }
}
