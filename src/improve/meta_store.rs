//! 元改进的状态仓库。
//!
//! # 为什么单独一个仓库
//!
//! 元改进（改"改进机制自己"）与普通改进（改"被改进的对象"）的
//! **安全等级不同**，所以状态必须分开存：
//!
//! - 普通改进：通过了门槛就能提升（`auto_promote` 可开）；
//! - 元改进：**一律走人工确认**。
//!
//! 如果混在一张表里，"这个改动能不能自动生效"就变成了一个容易
//! 被漏掉的运行时判断。分开存则由**表本身**承担这个区分。
//!
//! # 表结构
//!
//! ```text
//!   meta_proposals ──┐
//!                    ├── meta_active_versions（生效版本）
//!   meta_evaluations┘
//! ```
//!
//! 与普通仓库的 `proposals` / `evaluations` / `active_versions` 同构，
//! 但表名带 `meta_` 前缀——同一个数据库文件里并存，互不干扰。
//!
//! # 关键约束：`promote` 要求人工确认
//!
//! [`MetaStore::promote`] 需要显式传入 `confirmed: true`。
//! 这不是形式——它让"谁批准了这个改动"变成**调用点必须回答的问题**。

use std::sync::Mutex;

use rusqlite::Connection;

use crate::improve::meta::{MetaTarget, MetaTargetKind};

/// 元改进的候选记录。
#[derive(Debug, Clone, PartialEq)]
pub struct MetaProposalRecord {
    pub id: String,
    pub target_kind: String,
    pub target_key: String,
    pub content: String,
    pub rationale: String,
    pub evidence_refs: Vec<String>,
    pub parent_version: Option<i64>,
    pub created_at: String,
}

/// 元改进的生效版本。
#[derive(Debug, Clone, PartialEq)]
pub struct MetaActiveVersion {
    pub target_kind: String,
    pub target_key: String,
    pub version: i64,
    pub proposal_id: String,
    pub activated_at: String,
}

/// 元改进状态仓库。
pub struct MetaStore {
    conn: Mutex<Connection>,
}

impl MetaStore {
    /// 打开（并在必要时创建）仓库。
    pub fn open(path: &str) -> anyhow::Result<Self> {
        let conn = Connection::open(path)?;
        Self::init_schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// 建表。
    ///
    /// 与普通仓库用同一个数据库文件，但表名带 `meta_` 前缀。
    pub fn init_schema(conn: &Connection) -> anyhow::Result<()> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta_proposals (
                id              TEXT PRIMARY KEY,
                target_kind     TEXT NOT NULL,
                target_key      TEXT NOT NULL,
                content         TEXT NOT NULL,
                rationale       TEXT NOT NULL,
                evidence_refs   TEXT NOT NULL,
                parent_version  INTEGER,
                created_at      TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS meta_evaluations (
                id              INTEGER PRIMARY KEY AUTOINCREMENT,
                proposal_id     TEXT NOT NULL,
                run_id          TEXT NOT NULL,
                metric_name     TEXT NOT NULL,
                metric_value    REAL NOT NULL,
                baseline_value  REAL,
                verdict         TEXT NOT NULL,
                evidence_ref    TEXT,
                evaluated_at    TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS meta_active_versions (
                target_kind     TEXT NOT NULL,
                target_key      TEXT NOT NULL,
                version         INTEGER NOT NULL,
                proposal_id     TEXT NOT NULL,
                activated_at    TEXT NOT NULL,
                PRIMARY KEY (target_kind, target_key)
            );",
        )?;
        Ok(())
    }

    /// 登记一个元改进候选。
    pub fn add_proposal(
        &self,
        id: &str,
        target: &MetaTarget,
        content: &str,
        rationale: &str,
        evidence_refs: &[String],
        parent_version: Option<i64>,
    ) -> anyhow::Result<()> {
        let evidence_refs = serde_json::to_string(evidence_refs)?;
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("meta store mutex poisoned"))?;
        conn.execute(
            "INSERT INTO meta_proposals
             (id, target_kind, target_key, content, rationale, evidence_refs, parent_version, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                id,
                target.kind.as_str(),
                target.key,
                content,
                rationale,
                evidence_refs,
                parent_version,
                crate::improve::store::now_iso8601(),
            ],
        )?;
        Ok(())
    }

    /// 取一个元改进候选。
    pub fn get_proposal(&self, id: &str) -> anyhow::Result<Option<MetaProposalRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("meta store mutex poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT id, target_kind, target_key, content, rationale, evidence_refs, parent_version, created_at
             FROM meta_proposals WHERE id = ?1",
        )?;
        let mut rows = stmt.query_map([id], |row| {
            let kind: String = row.get(1)?;
            let evidence_refs: String = row.get(5)?;
            let parent_version: Option<i64> = row.get(6)?;
            Ok(MetaProposalRecord {
                id: row.get::<_, String>(0)?,
                target_kind: kind,
                target_key: row.get::<_, String>(2)?,
                content: row.get::<_, String>(3)?,
                rationale: row.get::<_, String>(4)?,
                evidence_refs: serde_json::from_str(&evidence_refs).unwrap_or_default(),
                parent_version,
                created_at: row.get::<_, String>(7)?,
            })
        })?;

        Ok(rows.next().transpose()?)
    }

    /// 列出某个元目标的所有候选。
    pub fn list_proposals(&self, target: &MetaTarget) -> anyhow::Result<Vec<MetaProposalRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("meta store mutex poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT id, target_kind, target_key, content, rationale, evidence_refs, parent_version, created_at
             FROM meta_proposals
             WHERE target_kind = ?1 AND target_key = ?2
             ORDER BY created_at DESC, id DESC",
        )?;
        let rows = stmt.query_map(rusqlite::params![target.kind.as_str(), target.key], |row| {
            let evidence_refs: String = row.get(5)?;
            let parent_version: Option<i64> = row.get(6)?;
            Ok(MetaProposalRecord {
                id: row.get::<_, String>(0)?,
                target_kind: row.get::<_, String>(1)?,
                target_key: row.get::<_, String>(2)?,
                content: row.get::<_, String>(3)?,
                rationale: row.get::<_, String>(4)?,
                evidence_refs: serde_json::from_str(&evidence_refs).unwrap_or_default(),
                parent_version,
                created_at: row.get::<_, String>(7)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// 某元目标的生效版本。
    pub fn active_version(&self, target: &MetaTarget) -> anyhow::Result<Option<MetaActiveVersion>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("meta store mutex poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT target_kind, target_key, version, proposal_id, activated_at
             FROM meta_active_versions
             WHERE target_kind = ?1 AND target_key = ?2",
        )?;
        let mut rows =
            stmt.query_map(rusqlite::params![target.kind.as_str(), target.key], |row| {
                Ok(MetaActiveVersion {
                    target_kind: row.get::<_, String>(0)?,
                    target_key: row.get::<_, String>(1)?,
                    version: row.get::<_, i64>(2)?,
                    proposal_id: row.get::<_, String>(3)?,
                    activated_at: row.get::<_, String>(4)?,
                })
            })?;
        Ok(rows.next().transpose()?)
    }

    /// 某元目标当前生效的内容。
    pub fn active_content(&self, target: &MetaTarget) -> anyhow::Result<Option<String>> {
        let Some(active) = self.active_version(target)? else {
            return Ok(None);
        };
        Ok(self
            .get_proposal(&active.proposal_id)?
            .map(|proposal| proposal.content))
    }

    /// 提升一个元改进候选为生效版本。
    ///
    /// # `confirmed` 参数
    ///
    /// **必须显式传 `true`**。这让"谁批准了这个改动"变成调用点
    /// 必须回答的问题——而不是一个可以默认滑过去的细节。
    ///
    /// 对照 [`crate::improve::store::ImprovementStore::promote`]：
    /// 普通改进可以在 `auto_promote` 打开时自动提升；
    /// 元改进**永远**走人工确认。理由见
    /// [`crate::improve::meta::MetaTargetKind::allows_auto_promote`]。
    pub fn promote(&self, id: &str, confirmed: bool) -> anyhow::Result<()> {
        if !confirmed {
            anyhow::bail!(
                "meta-improvements require explicit human confirmation; \
                 pass confirmed=true once a human has approved the change"
            );
        }

        let Some(proposal) = self.get_proposal(id)? else {
            anyhow::bail!("meta proposal '{id}' does not exist");
        };

        let target = MetaTarget::new(
            MetaTargetKind::from_str(&proposal.target_kind)
                .ok_or_else(|| anyhow::anyhow!("unknown meta target kind"))?,
            proposal.target_key,
        );

        // 版本号递增——即使内容与上一版相同，历史里也能看出发生过提升。
        let next_version = match self.active_version(&target)? {
            Some(active) => active.version + 1,
            None => 1,
        };

        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("meta store mutex poisoned"))?;
        conn.execute(
            "INSERT INTO meta_active_versions
             (target_kind, target_key, version, proposal_id, activated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(target_kind, target_key)
             DO UPDATE SET version = ?3, proposal_id = ?4, activated_at = ?5",
            rusqlite::params![
                target.kind.as_str(),
                target.key,
                next_version,
                id,
                crate::improve::store::now_iso8601(),
            ],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> MetaTarget {
        MetaTarget::proposal_prompt("default")
    }

    #[test]
    fn a_meta_proposal_round_trips() -> anyhow::Result<()> {
        let store = MetaStore::open(":memory:")?;
        store.add_proposal(
            "meta-p1",
            &target(),
            "新的提案模板",
            "因为提案质量不够高",
            &["case-1".to_owned()],
            None,
        )?;

        let proposal = store.get_proposal("meta-p1")?.expect("proposal exists");
        assert_eq!(proposal.content, "新的提案模板");
        assert_eq!(proposal.evidence_refs, vec!["case-1".to_owned()]);
        Ok(())
    }

    #[test]
    fn promoting_without_confirmation_is_refused() -> anyhow::Result<()> {
        // 元改进永远走人工确认——这是调用点必须回答的问题。
        let store = MetaStore::open(":memory:")?;
        store.add_proposal(
            "meta-p1",
            &target(),
            "新的提案模板",
            "因为提案质量不够高",
            &["case-1".to_owned()],
            None,
        )?;

        let result = store.promote("meta-p1", false);
        assert!(result.is_err(), "未确认的提升必须被拒绝");
        assert!(store.active_version(&target())?.is_none());
        Ok(())
    }

    #[test]
    fn promoting_with_confirmation_activates_the_version() -> anyhow::Result<()> {
        let store = MetaStore::open(":memory:")?;
        store.add_proposal(
            "meta-p1",
            &target(),
            "新的提案模板",
            "因为提案质量不够高",
            &["case-1".to_owned()],
            None,
        )?;

        store.promote("meta-p1", true)?;

        let active = store.active_version(&target())?.expect("active version");
        assert_eq!(active.version, 1);
        assert_eq!(active.proposal_id, "meta-p1");
        assert_eq!(
            store.active_content(&target())?.as_deref(),
            Some("新的提案模板")
        );
        Ok(())
    }

    #[test]
    fn the_version_increments_on_each_promotion() -> anyhow::Result<()> {
        // 即使内容相同，历史里也要能看出发生过提升。
        let store = MetaStore::open(":memory:")?;
        for (index, id) in ["meta-p1", "meta-p2"].iter().enumerate() {
            store.add_proposal(
                id,
                &target(),
                &format!("模板 {index}"),
                "因为提案质量不够高",
                &["case-1".to_owned()],
                None,
            )?;
            store.promote(id, true)?;
        }

        assert_eq!(store.active_version(&target())?.unwrap().version, 2);
        Ok(())
    }

    #[test]
    fn promoting_an_unknown_proposal_fails() -> anyhow::Result<()> {
        let store = MetaStore::open(":memory:")?;
        assert!(store.promote("nonexistent", true).is_err());
        Ok(())
    }

    #[test]
    fn meta_state_lives_alongside_the_regular_state() -> anyhow::Result<()> {
        // 同一个数据库文件里，普通表与元表并存互不干扰。
        //
        // 这里用**文件**而不是 `:memory:`——`:memory:` 每个连接
        // 是独立的库，两个连接看不到彼此的表。
        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join("improve.db");

        // 先开普通仓库建表，再开元仓库建表——同一个文件。
        {
            let _regular =
                crate::improve::store::ImprovementStore::open(db_path.to_str().unwrap())?;
        }
        let meta = MetaStore::open(db_path.to_str().unwrap())?;
        meta.add_proposal(
            "meta-p1",
            &target(),
            "模板",
            "理由",
            &["case-1".to_owned()],
            None,
        )?;
        meta.promote("meta-p1", true)?;

        // 两个表都在，且各自独立。
        let conn = Connection::open(db_path.to_str().unwrap())?;
        let meta_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM meta_active_versions", [], |row| {
                row.get(0)
            })?;
        assert_eq!(meta_count, 1);

        let regular_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM active_versions", [], |row| row.get(0))?;
        assert_eq!(regular_count, 0, "元改进不应影响普通状态");

        Ok(())
    }
}
