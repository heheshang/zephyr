//! 建表与连接打开。

use rusqlite::Connection;

/// 建表。
///
/// `documents` 与 `chunks` 之间是外键关系，删文档会级联删切片。
///
/// 向量表和 FTS 表都由 [`crate::knowledge::index::KnowledgeIndex`]
/// 用触发器与 `chunks` 保持同步，这样删除文档时索引会自动清理，
/// 不会留下孤儿数据。
pub fn init_schema(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;

         CREATE TABLE IF NOT EXISTS documents (
             id TEXT PRIMARY KEY,
             title TEXT NOT NULL,
             source TEXT NOT NULL DEFAULT '',
             content TEXT NOT NULL,
             created_at INTEGER NOT NULL
         );

         CREATE TABLE IF NOT EXISTS chunks (
             id TEXT PRIMARY KEY,
             document_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
             start_offset INTEGER NOT NULL DEFAULT 0,
             text TEXT NOT NULL,
             embedding BLOB NOT NULL
         );

         CREATE INDEX IF NOT EXISTS idx_chunks_document_id ON chunks(document_id);",
    )?;
    Ok(())
}
