//! 预算候选：步数与 max_tokens。

use super::{Candidate, CandidateContext, Dimension, finish};

pub(super) fn generate(ctx: &CandidateContext<'_>) -> Vec<Candidate> {
    let CandidateContext {
        base,
        agent,
        gene,
        evidence,
        generation,
        ..
    } = *ctx;
    let mut candidates = Vec::new();
    // 5. 步数预算。
    let mut genome = base.clone();
    if let Some(target) = genome.agents.get_mut(agent) {
        target.max_steps = (gene.max_steps + 4).min(32);
    }
    candidates.push(finish(
        genome,
        base,
        Dimension::Budget,
        format!(
            "提高 max_steps：{} -> {}",
            gene.max_steps,
            (gene.max_steps + 4).min(32)
        ),
        evidence.to_vec(),
        generation,
    ));

    // 6. token 预算：放大与缩小各一个。
    for (label, value) in [
        ("扩大", (gene.max_tokens.saturating_mul(2)).min(32_768)),
        ("缩小", (gene.max_tokens / 2).max(256)),
    ] {
        if value == gene.max_tokens {
            continue;
        }
        let mut genome = base.clone();
        if let Some(target) = genome.agents.get_mut(agent) {
            target.max_tokens = value;
        }
        candidates.push(finish(
            genome,
            base,
            Dimension::Budget,
            format!("{label} max_tokens：{} -> {value}", gene.max_tokens),
            evidence.to_vec(),
            generation,
        ));
    }
    candidates
}
