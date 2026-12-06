//! 切片写入与计数。

use rusqlite::{Connection, params};

use crate::knowledge::model::Chunk;

use super::codec::f32_to_bytes;

/// 批量写入切片。切片应已带向量。
///
/// 向量以小端 f32 blob 存进 `chunks.embedding`，
/// 由触发器同步到 vec0 虚表。
pub fn add_chunks(conn: &mut Connection, chunks: &[Chunk]) -> anyhow::Result<()> {
    if chunks.is_empty() {
        return Ok(());
    }

    let tx = conn.transaction()?;

    {
        let mut stmt = tx.prepare(
            "INSERT INTO chunks (id, document_id, start_offset, text, embedding)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
                document_id = excluded.document_id,
                start_offset = excluded.start_offset,
                text = excluded.text,
                embedding = excluded.embedding",
        )?;

        for chunk in chunks {
            stmt.execute(params![
                chunk.id,
                chunk.document_id,
                chunk.start_offset as i64,
                chunk.text,
                f32_to_bytes(&chunk.embedding),
            ])?;
        }
    }

    tx.commit()?;
    Ok(())
}

/// 替换文档的全部切片：先删旧切片，再写新切片。
///
/// 这是**幂等入库**的关键——同 id 重复入库时如果不先删旧切片，
/// 旧切片会残留下来，检索时会召回已经不属于该文档的过期内容。
///
/// 返回 `(删除的旧切片数, 写入的新切片数)`。
pub fn replace_chunks(
    conn: &mut Connection,
    document_id: &str,
    chunks: &[Chunk],
) -> anyhow::Result<(usize, usize)> {
    let tx = conn.transaction()?;

    let removed = tx.execute("DELETE FROM chunks WHERE document_id = ?1", [document_id])?;

    {
        let mut stmt = tx.prepare(
            "INSERT INTO chunks (id, document_id, start_offset, text, embedding)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;

        for chunk in chunks {
            stmt.execute(params![
                chunk.id,
                chunk.document_id,
                chunk.start_offset as i64,
                chunk.text,
                f32_to_bytes(&chunk.embedding),
            ])?;
        }
    }

    tx.commit()?;
    Ok((removed, chunks.len()))
}

/// 文档的切片数量。
pub fn chunk_count(conn: &Connection, document_id: &str) -> anyhow::Result<usize> {
    let count = conn.query_row(
        "SELECT COUNT(*) FROM chunks WHERE document_id = ?1",
        [document_id],
        |row| row.get::<_, i64>(0),
    )?;
    Ok(count as usize)
}

/// 知识库里的切片总数。
pub fn total_chunks(conn: &Connection) -> anyhow::Result<usize> {
    let count = conn.query_row("SELECT COUNT(*) FROM chunks", [], |row| {
        row.get::<_, i64>(0)
    })?;
    Ok(count as usize)
}
