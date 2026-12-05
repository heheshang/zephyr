//! 模型替换候选：从注册表里选更便宜 / 更强的备选。

use super::{Candidate, CandidateContext, Dimension, finish};

pub(super) fn generate(ctx: &CandidateContext<'_>) -> Vec<Candidate> {
    let CandidateContext {
        base,
        agent,
        gene,
        registry,
        evidence,
        generation,
        ..
    } = *ctx;
    let mut candidates = Vec::new();
    // 3. 模型替换：注册表里除当前模型外的前两个。
    let mut alternatives = registry
        .iter()
        .filter(|spec| spec.id != gene.model)
        .map(|spec| spec.id.clone())
        .take(2);
    for model in alternatives.by_ref() {
        let mut genome = base.clone();
        if let Some(target) = genome.agents.get_mut(agent) {
            target.model = model.clone();
        }
        candidates.push(finish(
            genome,
            base,
            Dimension::Model,
            format!("把 agent '{agent}' 的模型换成 '{model}'"),
            evidence.to_vec(),
            generation,
        ));
    }
    candidates
}
