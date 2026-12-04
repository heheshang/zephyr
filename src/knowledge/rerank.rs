//! 检索结果重排与检索质量指标。
//!
//! # 为什么在 RRF 之后还要重排
//!
//! 向量路与关键词路的融合解决的是"两路都命中的片段优先"，
//! 但它并不看**查询词在片段里的覆盖度**。一个片段可能语义相近，
//! 却只覆盖了查询里的一个词；另一个片段字面覆盖了全部关键词，
//! RRF 却未必把它排在前面。
//!
//! 这里用一个**确定性、零额外调用**的重排器：
//!
//! - 查询与片段都用项目自己的 bigram / ASCII 分词器切词；
//! - 覆盖率（查询词有多少出现在片段里）占主导；
//! - 原始相似度只作为同覆盖率下的次序。
//!
//! 不调用 LLM 是刻意的：重排在每次检索都会跑，成本必须可控，
//! 且结果要可复现。需要语义级重排时，应把它做成可插拔实现。
//!
//! # 检索评估
//!
//! [`evaluate_ranking`] 提供 recall@k 与 MRR 两个基础指标，
//! 让"重排到底有没有用"可以用一小份带标注的语料回答，
//! 而不是凭感觉。

use std::collections::HashSet;

use crate::knowledge::{model::SearchHit, tokenizer::tokenize_raw};

/// 检索结果重排器。
///
/// `Send + Sync` 是必须的：知识库管理器会被多个 agent 共享。
pub trait Reranker: Send + Sync {
    fn rerank(&self, query: &str, hits: Vec<SearchHit>) -> Vec<SearchHit>;
}

/// 基于查询词覆盖率的确定性重排器。
#[derive(Debug, Default, Clone, Copy)]
pub struct TermOverlapReranker;

impl Reranker for TermOverlapReranker {
    fn rerank(&self, query: &str, hits: Vec<SearchHit>) -> Vec<SearchHit> {
        let query_terms: HashSet<String> = tokenize_raw(query).into_iter().collect();
        if query_terms.is_empty() || hits.len() < 2 {
            return hits;
        }

        let mut scored: Vec<(f32, SearchHit)> = hits
            .into_iter()
            .map(|hit| {
                let searchable = format!("{} {}", hit.title, hit.text);
                let text_terms: HashSet<String> = tokenize_raw(&searchable).into_iter().collect();
                let covered = query_terms.intersection(&text_terms).count() as f32;
                let coverage = covered / query_terms.len() as f32;
                let score = coverage * 0.7 + hit.similarity.max(0.0) * 0.3;
                (score, hit)
            })
            .collect();

        // 稳定排序：同分时保持上游（RRF）的顺序。
        scored.sort_by(|left, right| right.0.total_cmp(&left.0));
        scored.into_iter().map(|(_, hit)| hit).collect()
    }
}

/// 一次检索评估的结果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RetrievalMetrics {
    /// 前 k 条里是否至少命中一条相关文档（1.0 / 0.0）。
    pub recall_at_k: f32,
    /// 第一条相关结果排名的倒数；没有命中时为 0。
    pub mrr: f32,
}

/// 按文档 id 评估一组检索结果。
///
/// `expected_document_ids` 是人工标注的相关文档集合；命中同一个文档的
/// 多个 chunk 只算一次相关。
pub fn evaluate_ranking(
    expected_document_ids: &HashSet<String>,
    hits: &[SearchHit],
    k: usize,
) -> RetrievalMetrics {
    if expected_document_ids.is_empty() || k == 0 {
        return RetrievalMetrics {
            recall_at_k: 0.0,
            mrr: 0.0,
        };
    }

    let top: Vec<&SearchHit> = hits.iter().take(k).collect();
    let first_relevant = top
        .iter()
        .position(|hit| expected_document_ids.contains(&hit.document_id));

    let recall_at_k = if first_relevant.is_some() { 1.0 } else { 0.0 };
    let mrr = first_relevant.map_or(0.0, |index| 1.0 / (index as f32 + 1.0));

    RetrievalMetrics { recall_at_k, mrr }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(document_id: &str, text: &str, similarity: f32) -> SearchHit {
        SearchHit {
            chunk_id: format!("chunk-{document_id}"),
            document_id: document_id.to_owned(),
            title: String::new(),
            source: String::new(),
            text: text.to_owned(),
            start_offset: 0,
            similarity,
        }
    }

    #[test]
    fn term_coverage_ranks_the_more_relevant_chunk_first() {
        let hits = vec![
            hit("semantic", "这是一个语义相近但只提到面积的概念", 0.9),
            hit("exact", "圆的面积等于半径平方乘以圆周率", 0.4),
        ];

        let reranked = TermOverlapReranker.rerank("圆的面积怎么算", hits);
        assert_eq!(reranked[0].document_id, "exact");
    }

    #[test]
    fn a_single_hit_is_left_untouched() {
        let hits = vec![hit("only", "任意内容", 0.1)];
        let reranked = TermOverlapReranker.rerank("查询", hits);
        assert_eq!(reranked.len(), 1);
        assert_eq!(reranked[0].document_id, "only");
    }

    #[test]
    fn metrics_find_recall_and_reciprocal_rank() {
        let expected: HashSet<String> = ["relevant".to_owned()].into_iter().collect();
        let hits = vec![
            hit("other", "x", 0.9),
            hit("relevant", "y", 0.8),
            hit("another", "z", 0.7),
        ];

        let metrics = evaluate_ranking(&expected, &hits, 3);
        assert_eq!(metrics.recall_at_k, 1.0);
        assert!((metrics.mrr - 0.5).abs() < f32::EPSILON);

        let metrics = evaluate_ranking(&expected, &hits, 1);
        assert_eq!(metrics.recall_at_k, 0.0);
        assert_eq!(metrics.mrr, 0.0);
    }
}
