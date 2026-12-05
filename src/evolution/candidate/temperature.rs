//! 温度候选：优先降低采样随机性。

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
    // 7. 温度：稳定优先。
    if gene.temperature != Some(0.0) {
        let mut genome = base.clone();
        if let Some(target) = genome.agents.get_mut(agent) {
            target.temperature = Some(0.0);
        }
        candidates.push(finish(
            genome,
            base,
            Dimension::Temperature,
            "把采样温度降为 0，减少随机波动".to_owned(),
            evidence.to_vec(),
            generation,
        ));
    }
    candidates
}
