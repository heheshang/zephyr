//! 把项目自身的检索文档灌入 `.zephyr/knowledge.db`。
//!
//! 用途：让 `regression:knowledge-search` 这类用例有可检索的语料，
//! 否则 `search_knowledge` 永远返回“没有找到相关内容”，进化循环只能看到
//! 环境失败，学不到任何东西。
//!
//! 运行：`cargo run --example seed_knowledge`

use zephyr::{
    constant::{KNOWLEDGE_DB, TEXT_EMBEDDING_3_SMALL_MODEL},
    knowledge::{KnowledgeBaseManager, model::Document},
};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenv::dotenv().ok();

    let content = std::fs::read_to_string("docs/knowledge/zephyr-retrieval.md")?;
    let manager = KnowledgeBaseManager::new(KNOWLEDGE_DB, TEXT_EMBEDDING_3_SMALL_MODEL)?;

    // 固定 id：重复运行是幂等的（先删旧切片再写新切片）。
    let document = Document {
        id: "zephyr-retrieval".to_owned(),
        title: "Zephyr 的检索方案".to_owned(),
        source: "docs/knowledge/zephyr-retrieval.md".to_owned(),
        content,
        created_at: chrono::Utc::now().timestamp(),
    };

    let chunks = manager.add_document_with_id(document).await?;
    println!(
        "已写入 {KNOWLEDGE_DB}：{chunks} 个切片，共 {} 个切片",
        manager.total_chunks()?
    );
    Ok(())
}
