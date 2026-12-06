//! 存储层集成测试。
//!
//! 单个纯函数的测试放在各自模块内（`codec.rs`）；这里放需要
//! **真库 + 索引同步**才能验证的测试。

use crate::knowledge::{
    model::{Chunk, Document},
    store::KnowledgeStore,
};

fn document(id: &str, title: &str) -> Document {
    Document {
        id: id.to_string(),
        title: title.to_string(),
        source: "test://".to_string(),
        content: "内容".to_string(),
        created_at: 1,
    }
}

fn chunk(id: &str, document_id: &str) -> Chunk {
    Chunk {
        id: id.to_string(),
        document_id: document_id.to_string(),
        start_offset: 0,
        text: "切片内容".to_string(),
        // 维度必须与 test_store() 建的 vec0 虚表一致（4 维）
        embedding: vec![1.0, 0.0, 0.0, 0.0],
    }
}

/// 建一个测试用存储（4 维向量，与测试里的 embedding 对应）。
fn test_store() -> anyhow::Result<KnowledgeStore> {
    KnowledgeStore::open(":memory:", 4)
}

#[test]
fn document_and_chunks_roundtrip() -> anyhow::Result<()> {
    let store = test_store()?;

    store.add_document(&document("doc-1", "Rust 入门"))?;
    store.add_chunks(&[chunk("c-1", "doc-1")])?;

    let doc = store.get_document("doc-1")?.expect("document should exist");
    assert_eq!(doc.title, "Rust 入门");
    assert_eq!(store.chunk_count("doc-1")?, 1);
    assert_eq!(store.total_chunks()?, 1);

    Ok(())
}

#[test]
fn deleting_a_document_removes_its_chunks() -> anyhow::Result<()> {
    let store = test_store()?;

    store.add_document(&document("doc-1", "A"))?;
    store.add_document(&document("doc-2", "B"))?;
    store.add_chunks(&[chunk("c-1", "doc-1"), chunk("c-2", "doc-2")])?;

    let removed = store.delete_document("doc-1")?;
    assert_eq!(removed, 1);
    assert_eq!(store.total_chunks()?, 1);
    assert!(store.get_document("doc-1")?.is_none());

    Ok(())
}

#[test]
fn query_with_zero_top_k_returns_nothing() -> anyhow::Result<()> {
    let store = test_store()?;
    store.add_document(&document("doc-1", "A"))?;
    store.add_chunks(&[chunk("c-1", "doc-1")])?;

    assert!(store.query(&[1.0, 0.0, 0.0, 0.0], 0)?.is_empty());
    Ok(())
}

#[test]
fn vector_index_is_populated_on_insert() -> anyhow::Result<()> {
    let store = test_store()?;
    store.add_document(&document("doc-1", "A"))?;
    store.add_chunks(&[chunk("c-1", "doc-1")])?;

    let conn = store.lock()?;
    assert_eq!(
        crate::knowledge::index::KnowledgeIndex::vector_count(&conn)?,
        1
    );
    assert_eq!(
        crate::knowledge::index::KnowledgeIndex::fts_count(&conn)?,
        1
    );
    Ok(())
}

#[test]
fn deleting_a_document_cleans_the_indexes() -> anyhow::Result<()> {
    let store = test_store()?;
    store.add_document(&document("doc-1", "A"))?;
    store.add_chunks(&[chunk("c-1", "doc-1")])?;

    store.delete_document("doc-1")?;

    let conn = store.lock()?;
    assert_eq!(
        crate::knowledge::index::KnowledgeIndex::vector_count(&conn)?,
        0
    );
    assert_eq!(
        crate::knowledge::index::KnowledgeIndex::fts_count(&conn)?,
        0
    );
    Ok(())
}

#[test]
fn replace_chunks_removes_old_ones() -> anyhow::Result<()> {
    let store = test_store()?;
    store.add_document(&document("doc-1", "A"))?;
    store.add_chunks(&[chunk("c-1", "doc-1"), chunk("c-2", "doc-1")])?;
    assert_eq!(store.chunk_count("doc-1")?, 2);

    let (removed, added) = store.replace_chunks("doc-1", &[chunk("c-3", "doc-1")])?;

    assert_eq!(removed, 2);
    assert_eq!(added, 1);
    assert_eq!(store.chunk_count("doc-1")?, 1);
    Ok(())
}

#[test]
fn hybrid_search_finds_by_vector_and_keyword() -> anyhow::Result<()> {
    let store = test_store()?;
    store.add_document(&document("doc-1", "面积公式"))?;
    store.add_document(&document("doc-2", "网络协议"))?;

    let mut area_chunk = chunk("c-area", "doc-1");
    area_chunk.text = "圆的面积公式是什么".to_string();
    area_chunk.embedding = vec![1.0, 0.0, 0.0, 0.0];

    let mut net_chunk = chunk("c-net", "doc-2");
    net_chunk.text = "TCP 协议与 UDP 的区别".to_string();
    net_chunk.embedding = vec![0.0, 1.0, 0.0, 0.0];

    store.add_chunks(&[area_chunk, net_chunk])?;

    // 向量路命中
    let hits = store.hybrid_search(&[1.0, 0.0, 0.0, 0.0], "面积", 5)?;
    assert!(hits.iter().any(|hit| hit.chunk_id == "c-area"));

    // 关键词路命中（"TCP" 与向量完全不相关）
    let hits = store.hybrid_search(&[1.0, 0.0, 0.0, 0.0], "TCP", 5)?;
    assert!(hits.iter().any(|hit| hit.chunk_id == "c-net"));

    Ok(())
}

#[test]
fn keyword_search_matches_two_character_chinese() -> anyhow::Result<()> {
    let store = test_store()?;
    store.add_document(&document("doc-1", "面积"))?;

    let mut c = chunk("c-1", "doc-1");
    c.text = "圆的面积公式是什么".to_string();
    store.add_chunks(&[c])?;

    let hits = store.keyword_search("面积", 5)?;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].chunk_id, "c-1");

    Ok(())
}
