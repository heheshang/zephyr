//! 纯关键词检索（BM25）。

use std::collections::HashMap;

use rusqlite::Connection;

use crate::knowledge::model::SearchHit;

/// 只走关键词检索（BM25）。
pub fn keyword_search(
    conn: &Connection,
    query: &str,
    top_k: usize,
) -> anyhow::Result<Vec<SearchHit>> {
    if top_k == 0 {
        return Ok(Vec::new());
    }

    let results = crate::knowledge::index::KnowledgeIndex::keyword_search(conn, query, top_k)?;

    if results.is_empty() {
        return Ok(Vec::new());
    }

    let ids: Vec<&str> = results.iter().map(|(id, _)| id.as_str()).collect();
    let sql = format!(
        "SELECT c.id, c.document_id, c.text, c.start_offset, d.title, d.source
         FROM chunks c LEFT JOIN documents d ON d.id = c.document_id
         WHERE c.id IN ({})",
        ids.iter().map(|_| "?").collect::<Vec<_>>().join(",")
    );

    let mut stmt = conn.prepare(&sql)?;
    let params: Vec<&dyn rusqlite::ToSql> =
        ids.iter().map(|id| id as &dyn rusqlite::ToSql).collect();

    let mut details: HashMap<String, SearchHit> = HashMap::new();
    let rows = stmt.query_map(params.as_slice(), |row| {
        Ok(SearchHit {
            chunk_id: row.get::<_, String>(0)?,
            document_id: row.get::<_, String>(1)?,
            text: row.get::<_, String>(2)?,
            start_offset: row.get::<_, i64>(3)?.max(0) as usize,
            title: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
            source: row.get::<_, Option<String>>(5)?.unwrap_or_default(),
            // 关键词路没有向量相似度，用 bm25 排名折算成中性分值
            similarity: 0.0,
        })
    })?;

    for row in rows {
        let hit = row?;
        details.insert(hit.chunk_id.clone(), hit);
    }

    // 按 BM25 的相关顺序输出
    //
    // similarity 用**排名归一化**而不是直接取 bm25 分数的相反数：
    // bm25 的绝对值没有统一量纲（常见词的分数可能接近 0，
    // 罕见词可能是 -8），直接当相似度没有意义。
    // 排名归一化后：第一名是 1.0，最后一名趋近 0，含义明确。
    let total = results.len();
    let mut hits = Vec::with_capacity(results.len());
    for (rank, (id, _)) in results.iter().enumerate() {
        if let Some(mut hit) = details.remove(id) {
            hit.similarity = (1.0 - (rank as f64 / total as f64)) as f32;
            hits.push(hit);
        }
    }

    Ok(hits)
}
