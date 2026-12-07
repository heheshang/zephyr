use crate::{
    constant::TEXT_EMBEDDING_3_SMALL_MODEL,
    search::{
        embedding::{embed_text, embed_texts},
        similarity::cosine_similarity,
    },
};

/// 一条检索结果：命中的文本 + 与查询的余弦相似度。
#[derive(Debug)]
pub struct SearchHit {
    pub text: String,
    pub similarity: f32,
}

/// 向量检索：对候选文本按与查询的余弦相似度排序，取前 `top_k` 条。
///
/// # 用途
///
/// 这是"无索引"的暴力检索——把候选集全量算一遍相似度。
/// 知识库里用的是 [`crate::knowledge::knowledge_base::KnowledgeBaseManager`]，
/// 它有 sqlite-vec 的近似最近邻索引，不需要全量扫描。
///
/// # 模型
///
/// 固定用 [`TEXT_EMBEDDING_3_SMALL_MODEL`]：候选集与查询必须用**同一个**
/// embedding 模型，否则向量空间不同，相似度没有意义。
pub async fn vector_search(
    query: &str,
    chunks: &[String],
    top_k: usize,
) -> anyhow::Result<Vec<SearchHit>> {
    dotenv::dotenv().ok();
    let query_embedding = embed_text(query, TEXT_EMBEDDING_3_SMALL_MODEL).await?;
    let chunks_embedding = embed_texts(chunks, TEXT_EMBEDDING_3_SMALL_MODEL).await?;

    let mut ranks: Vec<(usize, f32)> = chunks_embedding
        .iter()
        .enumerate()
        .map(|(i, ce)| (i, cosine_similarity(&query_embedding, ce)))
        .collect();
    ranks.sort_by(|a, b| b.1.total_cmp(&a.1));

    Ok(ranks
        .into_iter()
        .map(|(i, similarity)| SearchHit {
            text: chunks[i].clone(),
            similarity,
        })
        .take(top_k)
        .collect())
}

#[cfg(test)]
mod vector_search_tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires a real embedding API; offline coverage lives in tests/embedding_pipeline_e2e.rs"]
    async fn test_vector_search() -> anyhow::Result<()> {
        let documents: Vec<String> = [
            "Python is a programming language",
            "Machine learning uses Python extensively",
            "Cats are popular pets",
            "Deep learning is a subset of machine learning",
        ]
        .into_iter()
        .map(|s| s.to_owned())
        .collect();

        let results = vector_search("Artificial Intelligence", &documents, 4).await?;
        assert!(results[0].text == documents[3]);
        assert!(results[1].text == documents[1]);
        assert!(results[2].text == documents[0]);
        assert!(results[3].text == documents[2]);

        Ok(())
    }
}
