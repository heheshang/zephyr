//! 进化状态仓库：基因组、逐次运行指标、生效版本。
//!
//! SQLite 单文件，和主程序的其他状态同在 `.zephyr/`。所有内容都以
//! JSON 落库，模式演进时用 `serde(default)` 保持向后兼容。

use std::sync::Mutex;

use rusqlite::Connection;

mod activation;
mod genomes;
mod hints;
mod meta;
mod runs;
mod schema;

#[cfg(test)]
mod tests;

/// 一次提升的审计记录。
///
/// 记录「谁、为什么、依据是什么」——让自动提升**可查**。
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ActivationAudit {
    pub generation: u64,
    pub genome_id: String,
    /// 触发提升的维度（prompt / model / tool-policy …）。
    pub dimension: String,
    /// 提案给出的理由。
    pub rationale: String,
    /// 门槛结论：accept / reject / needs_more_evidence。
    pub decision: String,
    /// 门槛给出的判定理由原文。
    pub decision_reason: String,
    pub quality_before: f64,
    pub quality_after: f64,
    /// `true` = 自动进化触发；`false` = 人工触发。
    pub auto: bool,
    pub activated_at: String,
}

pub struct EvolutionStore {
    conn: Mutex<Connection>,
}

impl EvolutionStore {
    pub fn open(path: &str) -> anyhow::Result<Self> {
        if let Some(parent) = std::path::Path::new(path).parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        schema::init_schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }
}

pub fn now_iso8601() -> String {
    chrono::Utc::now().to_rfc3339()
}
