//! Outcome（环境终态）快照采集。
//!
//! # Outcome 是什么
//!
//! Anthropic 框架里 Outcome 是"环境终态"——例如数据库里是否真的多了一条
//! 记录。它和 Transcript 是**一对互补的证据**：
//!
//! ```text
//!   Transcript ──▶ 定位失败发生在哪一步（模型理解错？工具选错？参数错？）
//!   Outcome   ──▶ 判断任务到底成没成
//! ```
//!
//! # 为什么 Outcome 比轨迹顺序更可靠
//!
//! 规范建议"评产出多于死板工具顺序"：同一个任务可以有多种正确轨迹，
//! 但终态只有一个。因此 CI 的第一道门禁应该断言 Outcome，
//! 而不是断言"必须先调 A 再调 B"。
//!
//! # 采集方式
//!
//! 这里采用**声明式快照**：调用方（agent 或工具）说明"环境里有哪些
//! 可观测的东西"，采集层在任务结束时读取它们并冻结成快照。
//! 采集层不解释这些值的含义——那是 grader 的事。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// 环境终态快照。
///
/// 字段用 `BTreeMap` 而不是 `HashMap`：序列化后的 JSON key 顺序稳定，
/// 同一份快照多次落盘产生同样的字节，便于 diff 与回归比对。
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct OutcomeSnapshot {
    /// 快照里的各个可观测项。
    pub facts: BTreeMap<String, serde_json::Value>,
    /// 快照是否采集成功。
    ///
    /// 采集失败时 `facts` 为空，但这个标志让外部 grader 能区分
    /// "环境里确实什么都没有"和"我们没采到"。
    #[serde(default)]
    pub captured: bool,
}

impl OutcomeSnapshot {
    /// 新建一个空快照。
    pub fn empty() -> Self {
        Self {
            facts: BTreeMap::new(),
            captured: true,
        }
    }

    /// 记录一个可观测项。
    pub fn put(&mut self, key: impl Into<String>, value: serde_json::Value) {
        self.facts.insert(key.into(), value);
    }

    /// 读取一个可观测项。
    pub fn get(&self, key: &str) -> Option<&serde_json::Value> {
        self.facts.get(key)
    }

    /// 标记采集失败。
    pub fn mark_failed(&mut self) {
        self.captured = false;
    }

    /// 序列化成 JSON 字符串。
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_owned())
    }
}

/// 环境终态的采集源。
///
/// # 设计取舍
///
/// 这是个**函数指针**而不是 trait：采集源只在进程内短期使用，
/// 引入 trait 会让调用方的类型标注变长，却换不来可替换性。
pub struct OutcomeSource {
    /// 采集函数。返回 `Err` 表示采集失败（环境不可达等）。
    collector: Box<dyn Fn() -> anyhow::Result<BTreeMap<String, serde_json::Value>> + Send + Sync>,
}

impl OutcomeSource {
    /// 用一个采集函数构造。
    pub fn new(
        collector: impl Fn() -> anyhow::Result<BTreeMap<String, serde_json::Value>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            collector: Box::new(collector),
        }
    }

    /// 采集一次快照。
    ///
    /// 采集失败不抛错——采集层不该因为环境探测失败而让 agent 运行失败。
    /// 失败时返回一个 `captured = false` 的快照，让外部 grader 自己决定
    /// 如何对待"证据缺失"。
    pub fn capture(&self) -> OutcomeSnapshot {
        match (self.collector)() {
            Ok(facts) => OutcomeSnapshot {
                facts,
                captured: true,
            },
            Err(error) => {
                tracing::warn!("outcome capture failed: {error:#}");
                let mut snapshot = OutcomeSnapshot::empty();
                snapshot.mark_failed();
                snapshot
            }
        }
    }
}

/// 采集本项目的标准环境终态。
///
/// # 采集哪些东西
///
/// - **记忆库**：长期记忆条数。衡量"agent 是否真的把经验沉淀下来了"。
/// - **知识库**：文档数与切片数。衡量"资料是否进了库"。
///
/// # 为什么不读内容只读计数
///
/// 计数是**稳定**的：内容会变，但"库里多了 3 篇文档"这个事实
/// 是可直接断言的终态。内容比对留给外部 grader 按需处理——
/// 采集层不做判断。
pub fn default_outcome_source(
    memory_db: Option<&str>,
    knowledge_db: Option<&str>,
) -> OutcomeSource {
    let memory_db = memory_db.map(str::to_owned);
    let knowledge_db = knowledge_db.map(str::to_owned);

    OutcomeSource::new(move || {
        let mut facts = BTreeMap::new();

        if let Some(path) = &memory_db
            && let Ok(count) = count_rows(path, "task_memories")
        {
            facts.insert("memory_count".to_owned(), serde_json::json!(count));
        }

        if let Some(path) = &knowledge_db {
            if let Ok(count) = count_rows(path, "documents") {
                facts.insert(
                    "knowledge_document_count".to_owned(),
                    serde_json::json!(count),
                );
            }
            if let Ok(count) = count_rows(path, "chunks") {
                facts.insert("knowledge_chunk_count".to_owned(), serde_json::json!(count));
            }
        }

        Ok(facts)
    })
}

/// 统计一张表里的行数。
///
/// 数据库文件不存在时返回 0——环境还没建起来也是一种"终态"，
/// 不应该让整个快照采集失败。
fn count_rows(path: &str, table: &str) -> anyhow::Result<i64> {
    if !std::path::Path::new(path).exists() {
        return Ok(0);
    }

    let connection = rusqlite::Connection::open(path)?;
    let count: i64 = connection.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
        row.get(0)
    })?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_keeps_insertion_order_stable() {
        let mut snapshot = OutcomeSnapshot::empty();
        snapshot.put("zebra", serde_json::json!(1));
        snapshot.put("alpha", serde_json::json!(2));

        let keys: Vec<&str> = snapshot.facts.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["alpha", "zebra"]);
    }

    #[test]
    fn failed_capture_is_marked_not_raised() {
        let source = OutcomeSource::new(|| Err(anyhow::anyhow!("database unreachable")));
        let snapshot = source.capture();

        assert!(!snapshot.captured);
        assert!(snapshot.facts.is_empty());
    }

    #[test]
    fn successful_capture_records_facts() {
        let source = OutcomeSource::new(|| {
            let mut facts = BTreeMap::new();
            facts.insert("memory_count".to_owned(), serde_json::json!(3));
            Ok(facts)
        });
        let snapshot = source.capture();

        assert!(snapshot.captured);
        assert_eq!(snapshot.get("memory_count"), Some(&serde_json::json!(3)));
    }

    #[test]
    fn missing_database_counts_as_zero() {
        let count = count_rows("/nonexistent/path/to.db", "task_memories").unwrap();
        assert_eq!(count, 0);
    }
}
