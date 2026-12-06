//! 文档 CRUD。

use rusqlite::{Connection, OptionalExtension, params};

use crate::knowledge::model::Document;

/// 写入一篇文档。
pub fn add_document(conn: &Connection, document: &Document) -> anyhow::Result<()> {
    conn.execute(
        "INSERT INTO documents (id, title, source, content, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(id) DO UPDATE SET
            title = excluded.title,
            source = excluded.source,
            content = excluded.content,
            created_at = excluded.created_at",
        params![
            document.id,
            document.title,
            document.source,
            document.content,
            document.created_at,
        ],
    )?;
    Ok(())
}

/// 按 id 取文档。
pub fn get_document(conn: &Connection, id: &str) -> anyhow::Result<Option<Document>> {
    let doc = conn
        .query_row(
            "SELECT id, title, source, content, created_at FROM documents WHERE id = ?1",
            [id],
            |row| {
                Ok(Document {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    source: row.get(2)?,
                    content: row.get(3)?,
                    created_at: row.get(4)?,
                })
            },
        )
        .optional()?;
    Ok(doc)
}

/// 列出全部文档（按创建时间倒序）。
pub fn list_documents(conn: &Connection) -> anyhow::Result<Vec<Document>> {
    let mut stmt = conn.prepare(
        "SELECT id, title, source, content, created_at
         FROM documents ORDER BY created_at DESC",
    )?;

    let docs = stmt
        .query_map([], |row| {
            Ok(Document {
                id: row.get(0)?,
                title: row.get(1)?,
                source: row.get(2)?,
                content: row.get(3)?,
                created_at: row.get(4)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(docs)
}

/// 删除文档及其全部切片，返回被删除的切片数。
///
/// 向量索引与 FTS 索引由触发器自动同步清理。
pub fn delete_document(conn: &mut Connection, id: &str) -> anyhow::Result<usize> {
    let tx = conn.transaction()?;

    let removed_chunks = tx.execute("DELETE FROM chunks WHERE document_id = ?1", [id])?;
    tx.execute("DELETE FROM documents WHERE id = ?1", [id])?;

    tx.commit()?;
    Ok(removed_chunks)
}
