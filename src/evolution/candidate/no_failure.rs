//! 全绿时的探索候选：成本、预算与模型替换。
//!
//! 没有失败证据时，进化不应该停下——继续尝试更便宜的上下文与模型。

use super::{Candidate, Dimension, finish};
use crate::evolution::{genome::Genome, registry::ModelSpec};

pub(super) fn generate(base: &Genome, registry: &[ModelSpec], generation: u64) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    // 成本大头是上下文，不是单次回复上限：优先尝试压缩与记忆裁剪。
    if !base.cost.enable_compaction {
        let mut genome = base.clone();
        genome.cost.enable_compaction = true;
        candidates.push(finish(
            genome,
            base,
            Dimension::Cost,
            "启用工具结果压缩，减少大块工具输出占用的上下文".to_owned(),
            Vec::new(),
            generation,
        ));
    }
    if base.cost.memory_top_k > 1 {
        let mut genome = base.clone();
        genome.cost.memory_top_k = 1;
        candidates.push(finish(
            genome,
            base,
            Dimension::Cost,
            format!("降低记忆注入条数：{} -> 1", base.cost.memory_top_k),
            Vec::new(),
            generation,
        ));
    }
    if base.cost.tool_result_compress_threshold > 800 {
        let mut genome = base.clone();
        genome.cost.tool_result_compress_threshold = 800;
        genome.cost.tool_result_compress_top_k = 2;
        candidates.push(finish(
            genome,
            base,
            Dimension::Cost,
            "更早压缩工具结果并减少保留片段：阈值 800 / top_k 2".to_owned(),
            Vec::new(),
            generation,
        ));
    }
    if base.cost.context_token_threshold > 8_000 {
        let mut genome = base.clone();
        genome.cost.context_token_threshold = 8_000;
        candidates.push(finish(
            genome,
            base,
            Dimension::Cost,
            format!(
                "降低上下文优化阈值：{} -> 8000",
                base.cost.context_token_threshold
            ),
            Vec::new(),
            generation,
        ));
    }
    if base.cost.tool_result_max_chars == 0 || base.cost.tool_result_max_chars > 1_000 {
        let mut genome = base.clone();
        genome.cost.tool_result_max_chars = 1_000;
        candidates.push(finish(
            genome,
            base,
            Dimension::Cost,
            "工具结果进入上下文前截断到 1000 字符".to_owned(),
            Vec::new(),
            generation,
        ));
    }

    for (agent, gene) in &base.agents {
        let halved = (gene.max_tokens / 2).max(256);
        if halved != gene.max_tokens {
            let mut genome = base.clone();
            if let Some(target) = genome.agents.get_mut(agent) {
                target.max_tokens = halved;
            }
            candidates.push(finish(
                genome,
                base,
                Dimension::Budget,
                format!(
                    "无失败用例，尝试降低 token 预算：{} -> {halved}",
                    gene.max_tokens
                ),
                Vec::new(),
                generation,
            ));
        }

        if gene.max_steps > 1 {
            let reduced = gene.max_steps.saturating_sub(4).max(1);
            if reduced != gene.max_steps {
                let mut genome = base.clone();
                if let Some(target) = genome.agents.get_mut(agent) {
                    target.max_steps = reduced;
                }
                candidates.push(finish(
                    genome,
                    base,
                    Dimension::Budget,
                    format!(
                        "无失败用例，尝试降低步数预算：{} -> {reduced}",
                        gene.max_steps
                    ),
                    Vec::new(),
                    generation,
                ));
            }
        }

        if let Some(spec) = registry.iter().find(|spec| spec.id != gene.model) {
            let mut genome = base.clone();
            if let Some(target) = genome.agents.get_mut(agent) {
                target.model = spec.id.clone();
            }
            candidates.push(finish(
                genome,
                base,
                Dimension::Model,
                format!("无失败用例，尝试更便宜的模型 '{}'", spec.id),
                Vec::new(),
                generation,
            ));
        }
    }
    candidates
}
