//! 工具策略与工具链路候选。

use std::collections::{BTreeMap, BTreeSet};

use super::{Candidate, CandidateContext, Dimension, finish};
use crate::evolution::genome::PROTECTED_TOOLS;

pub(super) fn policy(ctx: &CandidateContext<'_>) -> Vec<Candidate> {
    let CandidateContext {
        base,
        agent,
        gene,
        failures,
        cases,
        baseline,
        evidence,
        generation,
        ..
    } = *ctx;
    let mut candidates = Vec::new();
    // 2. 工具策略：禁用"反复出现在失败用例、但从未被期望/从未在通过用例中
    //    证明有用"的工具。
    //
    // 三条保护规则（缺一条都会误删兜底工具）：
    // 1. 任一通过用例实际用过的工具不得禁用；
    // 2. 至少 2 条失败用例把它作为多余调用，才构成禁用证据；
    // 3. 控制流工具永远不可禁用。
    let expected: BTreeSet<&str> = cases
        .iter()
        .filter(|case| case.agent_name == *agent)
        .flat_map(|case| case.expected_tools.iter().map(String::as_str))
        .collect();
    let proven: BTreeSet<&str> = baseline
        .per_case
        .iter()
        .filter(|case| case.pass_k >= 1.0)
        .flat_map(|case| case.tools_called.iter().map(String::as_str))
        .collect();
    let mut actual_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for case_metrics in failures {
        for tool in &case_metrics.tools_called {
            *actual_counts.entry(tool.as_str()).or_default() += 1;
        }
    }
    let removable: Vec<&str> = actual_counts
        .into_iter()
        .filter(|(tool, count)| {
            *count >= 2
                && !expected.contains(tool)
                && !proven.contains(tool)
                && !PROTECTED_TOOLS.contains(tool)
        })
        .map(|(tool, _)| tool)
        .collect();
    if !removable.is_empty()
        && let Some(enabled) = gene.enabled_tools.clone()
    {
        let mut genome = base.clone();
        if let Some(target) = genome.agents.get_mut(agent) {
            let mut next = enabled;
            for tool in &removable {
                next.remove(*tool);
            }
            target.enabled_tools = Some(next);
        }
        let rationale = format!("禁用失败用例中多余的工具：{}", removable.join(", "));
        candidates.push(finish(
            genome,
            base,
            Dimension::ToolPolicy,
            rationale,
            evidence.to_vec(),
            generation,
        ));
    }

    // 2b. 工具策略：把被上一代禁用、但失败用例期望的工具重新启用。
    if let Some(enabled) = gene.enabled_tools.clone() {
        let missing: Vec<String> = expected
            .iter()
            .filter(|tool| !enabled.contains(**tool) && gene.available_tools.contains(**tool))
            .map(|tool| (*tool).to_owned())
            .collect();
        if !missing.is_empty() {
            let mut genome = base.clone();
            if let Some(target) = genome.agents.get_mut(agent) {
                let mut next = enabled;
                for tool in &missing {
                    next.insert(tool.clone());
                }
                target.enabled_tools = Some(next);
            }
            let rationale = format!("重新启用期望工具：{}", missing.join(", "));
            candidates.push(finish(
                genome,
                base,
                Dimension::ToolPolicy,
                rationale,
                evidence.to_vec(),
                generation,
            ));
        }
    }
    candidates
}

pub(super) fn chain(ctx: &CandidateContext<'_>) -> Vec<Candidate> {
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
    // 4. 工具链路：用期望链路作为首选顺序。
    let chain: Vec<String> = failures
        .iter()
        .filter_map(|case| case_by_id.get(case.case_id.as_str()))
        .flat_map(|case| case.expected_tools.iter().cloned())
        .collect::<Vec<_>>();
    let mut chain = chain;
    chain.dedup();
    if !chain.is_empty() && gene.tool_chain != chain {
        let mut genome = base.clone();
        if let Some(target) = genome.agents.get_mut(agent) {
            target.tool_chain = chain.clone();
        }
        candidates.push(finish(
            genome,
            base,
            Dimension::ToolChain,
            format!("把首选工具链路设为 {}", chain.join(" -> ")),
            evidence.to_vec(),
            generation,
        ));
    }
    candidates
}
