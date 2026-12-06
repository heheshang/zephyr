//! 向量检索（全表扫描降级路径）。

use rusqlite::Connection;

use crate::{knowledge::model::SearchHit, search::similarity::cosine_similarity};

use super::codec::bytes_to_f32;

/// 全表扫描算余弦相似度，返回相似度最高的 `top_k` 个切片。
///
/// **降级路径**：仅在向量索引不可用时使用。正常情况走
/// [`super::hybrid::hybrid_search`]，那才是带索引的混合检索。
pub fn query(
    conn: &Connection,
    query_embedding: &[f32],
    top_k: usize,
) -> anyhow::Result<Vec<SearchHit>> {
    if top_k == 0 {
        return Ok(Vec::new());
    }

    let mut stmt = conn.prepare(
        "SELECT c.id, c.document_id, c.start_offset, c.text, c.embedding,
                d.title, d.source
         FROM chunks c
         LEFT JOIN documents d ON d.id = c.document_id",
    )?;

    let mut hits: Vec<SearchHit> = Vec::new();
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, Vec<u8>>(4)?,
            row.get::<_, Option<String>>(5)?,
            row.get::<_, Option<String>>(6)?,
        ))
    })?;

    for row in rows {
        let (chunk_id, document_id, start_offset, text, embedding, title, source) = row?;

        let similarity = cosine_similarity(query_embedding, &bytes_to_f32(&embedding));
        hits.push(SearchHit {
            chunk_id,
            document_id,
            title: title.unwrap_or_default(),
            source: source.unwrap_or_default(),
            text,
            start_offset: start_offset.max(0) as usize,
            similarity,
        });
    }

    hits.sort_by(|a, b| b.similarity.total_cmp(&a.similarity));
    hits.truncate(top_k);
    Ok(hits)
}
