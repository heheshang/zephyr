//! 文档知识库的端到端测试。
//!
//! # 为什么需要这个文件
//!
//! 知识库有两条真正会伤到用户的链路，单元测试没有完整覆盖：
//!
//! ```text
//!   入库：切片 → 向量化 → 写 documents/chunks + FTS/vec 索引（幂等替换）
//!   检索：混合检索（向量 + 关键词 RRF）→ 重排 → 格式化
//! ```
//!
//! 尤其是「同 id 重复入库」：旧切片如果没被清掉，检索会同时返回新旧
//! 两份内容——文档看起来"更新了"，实际旧答案还在。这里用确定性
//! `FakeEmbedder`（不联网）真实跑一遍。

use zephyr::{
    agent::context::ExecutionContext,
    knowledge::{embedder::FakeEmbedder, knowledge_base::KnowledgeBaseManager, model::Document},
    tool::Tool,
    tool::knowledge_tool::{AddKnowledgeTool, SearchKnowledgeTool},
};

fn manager(min_similarity: f32) -> KnowledgeBaseManager {
    KnowledgeBaseManager::with_embedder(":memory:", Box::new(FakeEmbedder::new(32)))
        .expect("open in-memory knowledge base")
        .with_chunking(60, 10)
        .with_min_similarity(min_similarity)
}

// ---------------------------------------------------------------------------
// 入库 → 检索
// ---------------------------------------------------------------------------

#[tokio::test]
async fn documents_round_trip_through_ingest_and_search() -> anyhow::Result<()> {
    let manager = manager(0.0);

    let added = manager
        .add_document(
            "圆的面积",
            "test://math",
            "圆的面积等于 π 乘以半径的平方。半径是 3 时面积约为 28.27。",
        )
        .await?;
    assert!(added >= 1, "非空文档至少产生一个切片");

    let documents = manager.list_documents()?;
    assert_eq!(documents.len(), 1);
    assert_eq!(documents[0].title, "圆的面积");
    assert_eq!(documents[0].source, "test://math");

    let result = manager.search("圆的面积", 5).await?;
    assert!(!result.hits.is_empty(), "语义/关键词至少一路应命中");
    let hit = &result.hits[0];
    assert_eq!(hit.title, "圆的面积");
    assert_eq!(hit.source, "test://math");
    assert!(
        hit.text.contains("半径"),
        "返回的应是原文切片，而不是摘要：{}",
        hit.text
    );

    // start_offset 必须真的指向原文里的同一段文字。
    let document = &documents[0];
    let recovered: String = document
        .content
        .chars()
        .skip(hit.start_offset)
        .take(hit.text.chars().count())
        .collect();
    assert_eq!(recovered, hit.text, "start_offset 与切片文本必须一致");
    Ok(())
}

#[tokio::test]
async fn empty_documents_are_recorded_without_chunks() -> anyhow::Result<()> {
    let manager = manager(0.0);
    let chunks = manager.add_document("空文档", "test://empty", "").await?;

    assert_eq!(chunks, 0);
    assert_eq!(manager.list_documents()?.len(), 1, "元信息仍应保留");
    assert_eq!(manager.total_chunks()?, 0);
    Ok(())
}

#[tokio::test]
async fn reingesting_the_same_id_replaces_the_old_chunks() -> anyhow::Result<()> {
    let manager = manager(0.0);
    let document_id = "doc-fixed";

    let first = Document {
        id: document_id.to_owned(),
        title: "部署手册".to_owned(),
        source: "test://deploy".to_owned(),
        content: "旧版本使用 zzuniqueoldtoken 启动服务。".to_owned(),
        created_at: 1,
    };
    let first_chunks = manager.add_document_with_id(first).await?;
    assert!(first_chunks >= 1);
    assert!(
        !manager
            .search_keyword_only("zzuniqueoldtoken", 5)
            .await?
            .hits
            .is_empty()
    );

    let updated = Document {
        id: document_id.to_owned(),
        title: "部署手册".to_owned(),
        source: "test://deploy".to_owned(),
        content: "新版本使用 zzuniquenewtoken 启动服务。".to_owned(),
        created_at: 2,
    };
    let second_chunks = manager.add_document_with_id(updated).await?;

    assert_eq!(manager.list_documents()?.len(), 1, "同 id 是更新而不是新增");
    assert_eq!(
        manager.total_chunks()?,
        second_chunks,
        "旧切片必须被清掉，不能残留"
    );

    let old = manager.search_keyword_only("zzuniqueoldtoken", 5).await?;
    assert!(old.hits.is_empty(), "旧内容不该再被检索到：{:?}", old.hits);
    let new = manager.search_keyword_only("zzuniquenewtoken", 5).await?;
    assert!(!new.hits.is_empty(), "新内容必须可检索");
    Ok(())
}

#[tokio::test]
async fn deleting_a_document_removes_its_chunks() -> anyhow::Result<()> {
    let manager = manager(0.0);
    manager
        .add_document("临时文档", "test://tmp", "这段内容稍后会被删除。")
        .await?;
    let document = manager.list_documents()?.remove(0);

    let removed = manager.delete_document(&document.id)?;

    assert!(removed >= 1, "删除应返回被删掉的切片数");
    assert!(manager.list_documents()?.is_empty());
    assert_eq!(manager.total_chunks()?, 0);

    let result = manager.search_keyword_only("删除", 5).await?;
    assert!(result.hits.is_empty());
    Ok(())
}

// ---------------------------------------------------------------------------
// 两路检索的阈值语义
// ---------------------------------------------------------------------------

#[tokio::test]
async fn hybrid_search_keeps_keyword_hits_even_with_a_high_similarity_floor() -> anyhow::Result<()>
{
    // 这是设计约束：混合检索**不套用** min_similarity。
    // 字面命中的片段余弦相似度可能很低（专有名词、错误码），
    // 套阈值会把最精准的命中过滤掉。
    let manager = manager(0.99);
    manager
        .add_document(
            "错误码",
            "test://errors",
            "遇到 zzuniquecode 时检查网关配置。",
        )
        .await?;

    let vector_only = manager.search_vector_only("zzuniquecode", 5).await?;
    assert!(
        vector_only.hits.is_empty(),
        "纯向量路应该被 0.99 阈值全部过滤掉"
    );

    let hybrid = manager.search("zzuniquecode", 5).await?;
    assert!(
        !hybrid.hits.is_empty(),
        "混合检索的关键词路必须保留字面命中"
    );
    assert!(hybrid.hits[0].text.contains("zzuniquecode"));
    Ok(())
}

#[tokio::test]
async fn an_empty_query_returns_no_hits() -> anyhow::Result<()> {
    let manager = manager(0.0);
    manager.add_document("标题", "test://x", "内容").await?;

    assert!(manager.search("   ", 5).await?.hits.is_empty());
    assert!(manager.search_keyword_only("", 5).await?.hits.is_empty());
    assert!(manager.search_vector_only("", 5).await?.hits.is_empty());
    Ok(())
}

#[tokio::test]
async fn top_k_truncates_after_ranking() -> anyhow::Result<()> {
    let manager = manager(0.0);
    let content = "alpha beta gamma delta epsilon zeta eta theta \
                   iota kappa lambda mu nu xi omicron pi rho sigma tau \
                   upsilon phi chi psi omega";
    manager
        .add_document("多切片", "test://chunks", content)
        .await?;

    let all = manager.search("alpha", 20).await?;
    let limited = manager.search("alpha", 1).await?;

    assert!(all.hits.len() > 1, "文档应被切成多个切片");
    assert_eq!(limited.hits.len(), 1, "top_k 截断必须生效");
    assert_eq!(limited.hits[0], all.hits[0], "截断保留排名第一的命中");
    Ok(())
}

// ---------------------------------------------------------------------------
// 工具层：Agent 视角的入库 / 检索
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_knowledge_tools_are_the_agent_facing_entry_points() -> anyhow::Result<()> {
    let manager = std::sync::Arc::new(manager(0.0));
    let add = AddKnowledgeTool::new(manager.clone());
    let search = SearchKnowledgeTool::new(manager.clone());
    let context = ExecutionContext::default();

    let added = add
        .execute(
            r#"{"title":"Rust 所有权","source":"test://rust","content":"每个值都有一个所有者，值离开作用域时会被释放。"}"#,
            &context,
        )
        .await?;
    assert!(added.contains("已把《Rust 所有权》写入知识库"), "{added}");
    assert!(added.contains("片段"), "{added}");

    let found = search
        .execute(r#"{"query":"所有权","top_k":3}"#, &context)
        .await?;
    assert!(found.contains("每个值都有一个所有者"), "{found}");
    assert!(found.contains("test://rust"), "{found}");
    assert!(found.contains("片段"), "{found}");

    // 空库里的任何查询都该明确说"没找到"。
    // （有文档时混合检索的向量路总会返回最近邻，即使语义不相关——
    //   相关性由阈值/排序表达，而不是"查不到"。）
    let empty = std::sync::Arc::new(self::manager(0.0));
    let empty_search = SearchKnowledgeTool::new(empty);
    let missing = empty_search
        .execute(r#"{"query":"完全不存在的主题"}"#, &context)
        .await?;
    assert!(missing.contains("没有找到"), "{missing}");
    Ok(())
}

#[tokio::test]
async fn the_tools_validate_their_arguments() {
    let manager = std::sync::Arc::new(manager(0.0));
    let add = AddKnowledgeTool::new(manager.clone());
    let search = SearchKnowledgeTool::new(manager);
    let context = ExecutionContext::default();

    // 空标题 / 空正文 / 空查询都必须报错，而不是写进一条空文档。
    assert!(
        add.execute(r#"{"title":"  ","content":"正文"}"#, &context)
            .await
            .is_err()
    );
    assert!(
        add.execute(r#"{"title":"标题","content":"   "}"#, &context)
            .await
            .is_err()
    );
    assert!(
        search
            .execute(r#"{"query":"   "}"#, &context)
            .await
            .is_err()
    );
    assert!(add.execute("{}", &context).await.is_err());
    assert!(search.execute("{}", &context).await.is_err());
}
