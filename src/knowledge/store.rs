//! 文档知识库的 SQLite 存储。
//!
//! # 为什么用 `Mutex<Connection>`
//!
//! `rusqlite::Connection` 内部用 `RefCell` 做单线程内部可变性，天生不满足
//! `Sync`；而本项目的类型通常要装进 `Box<dyn Tool>` 放进多线程 runtime。
//! `Mutex<T>` 只要 `T: Send` 就自动是 `Sync`，包一层即可满足约束。
//! 这与 `src/memory/store.rs` 的处理方式一致。
//!
//! # 表结构
//!
//! | 表                | 作用                                             |
//! | ----------------- | ------------------------------------------------ |
//! | `documents`       | 原始文档（id / title / source / content / created_at） |
//! | `chunks`          | 切片（id / document_id / start_offset / text / embedding） |
//! | `chunk_embeddings` | vec0 虚表，向量索引（chunk_id / embedding）        |
//! | `chunk_fts`       | FTS5 虚表，关键词索引（chunk_id / tokens）         |
//!
//! # 检索为什么不用全表扫描
//!
//! 早期实现把向量以 JSON 存进 `chunks.embedding`，检索时把整表读出来在
//! Rust 侧算余弦相似度——复杂度 O(N) 且每次都要反序列化 N 个数组。
//!
//! 现在向量交给 **sqlite-vec** 的 `vec0` 虚表：它自己维护索引，
//! 查询是 O(log N) 的近似最近邻，并且距离由 C 扩展算，省掉反序列化。
//!
//! 关键词召回交给 **FTS5**：SQLite 内置的倒排索引 + BM25 排序。
//!
//! 两者结果用 **RRF（Reciprocal Rank Fusion）** 融合，理由见
//! [`crate::knowledge::hybrid`]。
//!
//! # 子模块
//!
//! ```text
//!   knowledge/store.rs      ── 模块门面：文档 + re-export
//!   knowledge/store/
//!   ├── schema.rs       ── 建表与连接打开
//!   ├── documents.rs    ── 文档 CRUD
//!   ├── chunks.rs       ── 切片写入与计数
//!   ├── vector.rs       ── 向量检索（全表扫描降级路径）
//!   ├── hybrid.rs       ── 混合检索：向量 + 关键词 RRF 融合
//!   ├── keyword.rs      ── 纯关键词检索（BM25）
//!   ├── codec.rs        ── f32 ↔ 小端 blob 编解码
//!   └── tests.rs        ── 存储层集成测试
//! ```

pub mod chunks;
pub mod codec;
pub mod documents;
pub mod hybrid;
pub mod keyword;
pub mod schema;
pub mod vector;

#[cfg(test)]
mod tests;

use std::sync::{Mutex, MutexGuard};

use rusqlite::Connection;

pub use chunks::{add_chunks, chunk_count, replace_chunks, total_chunks};
pub use codec::{bytes_to_f32, f32_to_bytes, fts_tokens};
pub use documents::{add_document, delete_document, get_document, list_documents};
pub use hybrid::hybrid_search;
pub use keyword::keyword_search;
pub use schema::init_schema;
pub use vector::query;

/// 文档知识库的 SQLite 存储。
pub struct KnowledgeStore {
    conn: Mutex<Connection>,
}

impl KnowledgeStore {
    /// 打开（或创建）指定路径的知识库。
    ///
    /// `embedding_dim` 是向量维度，必须与 embedding 模型输出一致
    ///（`text-embedding-v3` 是 1024 维）。维度写进 vec0 虚表的建表语句，
    /// 所以**不同维度的库不能混用**。
    pub fn open(path: &str, embedding_dim: usize) -> anyhow::Result<Self> {
        // **必须先注册扩展再建连接**：
        // `sqlite3_auto_extension` 是进程级钩子，只对**之后新建**的连接生效。
        // 顺序反了的话，这个连接就看不到 vec0 虚表，建表会报
        // "no such module: vec0"。
        crate::knowledge::index::register_extension();

        let conn = Connection::open(path)?;
        Self::init_schema(&conn)?;
        crate::knowledge::index::KnowledgeIndex::register_fts_tokenizer(&conn)?;
        crate::knowledge::index::KnowledgeIndex::init_schema(&conn, embedding_dim)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// 建表。
    ///
    /// `documents` 与 `chunks` 之间是外键关系，删文档会级联删切片。
    ///
    /// 向量表和 FTS 表都由 [`crate::knowledge::index::KnowledgeIndex`]
    /// 用触发器与 `chunks` 保持同步，这样删除文档时索引会自动清理，
    /// 不会留下孤儿数据。
    pub fn init_schema(conn: &Connection) -> anyhow::Result<()> {
        schema::init_schema(conn)
    }

    /// 写入一篇文档。返回文档 id。
    pub fn add_document(&self, document: &crate::knowledge::model::Document) -> anyhow::Result<()> {
        documents::add_document(&*self.lock()?, document)
    }

    /// 写入一批切片（通常由切分器产生）。
    pub fn add_chunks(&self, chunks: &[crate::knowledge::model::Chunk]) -> anyhow::Result<()> {
        chunks::add_chunks(&mut *self.lock()?, chunks)
    }

    /// 用新切片替换某文档的全部旧切片。
    ///
    /// 返回 `(删除的旧切片数, 写入的新切片数)`。
    pub fn replace_chunks(
        &self,
        document_id: &str,
        chunks: &[crate::knowledge::model::Chunk],
    ) -> anyhow::Result<(usize, usize)> {
        chunks::replace_chunks(&mut *self.lock()?, document_id, chunks)
    }

    /// 取一篇文档。
    pub fn get_document(
        &self,
        id: &str,
    ) -> anyhow::Result<Option<crate::knowledge::model::Document>> {
        documents::get_document(&*self.lock()?, id)
    }

    /// 列出全部文档。
    pub fn list_documents(&self) -> anyhow::Result<Vec<crate::knowledge::model::Document>> {
        documents::list_documents(&*self.lock()?)
    }

    /// 删除一篇文档（级联删切片与索引）。
    pub fn delete_document(&self, id: &str) -> anyhow::Result<usize> {
        documents::delete_document(&mut *self.lock()?, id)
    }

    /// 文档的切片数量。
    pub fn chunk_count(&self, document_id: &str) -> anyhow::Result<usize> {
        chunks::chunk_count(&*self.lock()?, document_id)
    }

    /// 知识库里的切片总数。
    pub fn total_chunks(&self) -> anyhow::Result<usize> {
        chunks::total_chunks(&*self.lock()?)
    }

    /// 全表扫描算余弦相似度，返回相似度最高的 `top_k` 个切片。
    ///
    /// **降级路径**：仅在向量索引不可用时使用。正常情况走
    /// [`Self::hybrid_search`]，那才是带索引的混合检索。
    pub fn query(
        &self,
        query_embedding: &[f32],
        top_k: usize,
    ) -> anyhow::Result<Vec<crate::knowledge::model::SearchHit>> {
        vector::query(&*self.lock()?, query_embedding, top_k)
    }

    /// 混合检索：向量召回 + 关键词召回，RRF 融合。
    ///
    /// - 向量路：`vec0` 虚表的近似最近邻，O(log N)
    /// - 关键词路：FTS5 的 BM25 排序，倒排索引
    ///
    /// 两路各自取 `top_k * 2` 个候选（多取一些给融合留出空间），
    /// 融合后取前 `top_k`。
    pub fn hybrid_search(
        &self,
        query_embedding: &[f32],
        query_text: &str,
        top_k: usize,
    ) -> anyhow::Result<Vec<crate::knowledge::model::SearchHit>> {
        hybrid::hybrid_search(&*self.lock()?, query_embedding, query_text, top_k)
    }

    /// 只走关键词检索（BM25）。
    pub fn keyword_search(
        &self,
        query: &str,
        top_k: usize,
    ) -> anyhow::Result<Vec<crate::knowledge::model::SearchHit>> {
        keyword::keyword_search(&*self.lock()?, query, top_k)
    }

    /// 取连接锁。
    ///
    /// 锁中毒（某个线程在持锁时 panic）会被转成错误而不是静默继续——
    /// 继续下去会读到不确定的数据。
    ///
    /// 返回的是 `MutexGuard`，调用点用 `&*guard` / `&mut *guard` 把它
    /// 解引用成 `&Connection` / `&mut Connection` 再传给子模块——
    /// 子模块只认连接，不认锁，这样锁的粒度始终是「一次调用」。
    ///
    /// `pub(crate)`：存储层的测试要直接查索引表验证同步。
    pub(crate) fn lock(&self) -> anyhow::Result<MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| anyhow::anyhow!("knowledge store mutex poisoned"))
    }
}
