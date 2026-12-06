//! 混合检索：向量召回 + 关键词召回，RRF 融合。

use std::collections::HashMap;

use rusqlite::Connection;

use crate::{knowledge::model::SearchHit, search::similarity::cosine_similarity};

use super::codec::bytes_to_f32;

/// 命中切片的完整元数据（来自 chunks + documents 的 JOIN）。
///
/// 单独成一个具名结构而不是元组——元组里六七个 `String`/`usize` 混在一起，
/// 读代码时分不清哪个是哪个。
struct ChunkDetail {
    document_id: String,
    text: String,
    start_offset: usize,
    title: String,
    source: String,
    embedding: Vec<f32>,
}

/// 混合检索：向量召回 + 关键词召回，RRF 融合。
///
/// - 向量路：`vec0` 虚表的近似最近邻，O(log N)
/// - 关键词路：FTS5 的 BM25 排序，倒排索引
///
/// 两路各自取 `top_k * 2` 个候选（多取一些给融合留出空间），
/// 融合后取前 `top_k`。
pub fn hybrid_search(
    conn: &Connection,
    query_embedding: &[f32],
    query_text: &str,
    top_k: usize,
) -> anyhow::Result<Vec<SearchHit>> {
    if top_k == 0 {
        return Ok(Vec::new());
    }

    // 多取一些候选，让融合有足够空间
    let candidate_k = top_k * 2;

    let vector_results =
        crate::knowledge::index::KnowledgeIndex::vector_search(conn, query_embedding, candidate_k)?;

    let keyword_results =
        crate::knowledge::index::KnowledgeIndex::keyword_search(conn, query_text, candidate_k)?;

    // 向量路：距离越小越相似 → 升序排名
    let vector_ranked = crate::knowledge::hybrid::to_ranked_list(&vector_results, true);
    // 关键词路：bm25 越小越相关 → 升序排名
    let keyword_ranked = crate::knowledge::hybrid::to_ranked_list(&keyword_results, true);

    let fused = crate::knowledge::hybrid::fuse(&[vector_ranked, keyword_ranked]);
    if fused.is_empty() {
        return Ok(Vec::new());
    }

    // 收集需要加载的 chunk id
    let ids: Vec<&str> = fused
        .iter()
        .take(top_k)
        .map(|(id, _)| id.as_str())
        .collect();

    // 一次性把元数据与向量取出来，避免 N 次查询。
    //
    // `source` 也在这一次查询里取——之前为了补来源又发了一条 SQL，
    // 而它就在同一张 JOIN 上，完全没必要多跑一趟。
    let sql = format!(
        "SELECT c.id, c.document_id, c.text, c.start_offset, d.title, d.source, c.embedding
         FROM chunks c LEFT JOIN documents d ON d.id = c.document_id
         WHERE c.id IN ({})",
        ids.iter().map(|_| "?").collect::<Vec<_>>().join(",")
    );

    let mut stmt = conn.prepare(&sql)?;
    let params: Vec<&dyn rusqlite::ToSql> =
        ids.iter().map(|id| id as &dyn rusqlite::ToSql).collect();

    let mut details: HashMap<String, ChunkDetail> = HashMap::new();
    let rows = stmt.query_map(params.as_slice(), |row| {
        Ok((
            row.get::<_, String>(0)?,
            ChunkDetail {
                document_id: row.get::<_, String>(1)?,
                text: row.get::<_, String>(2)?,
                start_offset: row.get::<_, i64>(3)?.max(0) as usize,
                title: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                source: row.get::<_, Option<String>>(5)?.unwrap_or_default(),
                embedding: bytes_to_f32(&row.get::<_, Vec<u8>>(6)?),
            },
        ))
    })?;

    for row in rows {
        let (id, detail) = row?;
        details.insert(id, detail);
    }

    // 填充每个命中的余弦相似度。
    //
    // 直接用查出来的向量算，而不是只用向量路的结果——
    // 因为**关键词路独有的命中**（字面精确匹配但语义不近）
    // 也需要一个合理的 similarity 值，否则会被
    // `min_similarity` 阈值过滤掉，等于关键词路白做。
    let mut hits = Vec::with_capacity(ids.len());
    for (id, _) in fused.iter().take(top_k) {
        let Some(detail) = details.get(id) else {
            continue;
        };

        hits.push(SearchHit {
            chunk_id: id.clone(),
            document_id: detail.document_id.clone(),
            title: detail.title.clone(),
            source: detail.source.clone(),
            text: detail.text.clone(),
            start_offset: detail.start_offset,
            similarity: cosine_similarity(query_embedding, &detail.embedding),
        });
    }

    Ok(hits)
}
