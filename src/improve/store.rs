//! 改进状态仓库 —— RSI「状态继承」的载体。
//!
//! # 为什么这是整个方案的地基
//!
//! RSI 综述明确要求，被接受的改进必须是 *"explicit, reloadable,
//! versioned, and traceable"* 的：
//!
//! - **explicit（显式）**：改了什么、为什么改，写在表里，不靠"文件被改过了"推断；
//! - **reloadable（可重载）**：进程重启后仍能取回上一轮的继承状态；
//! - **versioned（有版本）**：能说清"当前生效的是第几版"；
//! - **traceable（可追溯）**：能回答"这版是基于哪一版、靠哪份证据改出来的"。
//!
//! 没有这张表，所谓"自我改进"就只是"改了提示词文件"——
//! 既无法对照基线，也无法回滚。
//!
//! # 三张表对应 RSI 的三个阶段
//!
//! ```text
//!   Proposal 阶段        Feedback 阶段          Optimization 阶段
//!   ┌──────────┐        ┌────────────┐         ┌──────────────────┐
//!   │ proposals│───────▶│ evaluations│────────▶│ active_versions  │
//!   └──────────┘ 证据   └────────────┘  结论   └──────────────────┘
//!        候选改动            观测 + 判定           当前生效的继承状态
//! ```
//!
//! # 依赖方向
//!
//! 本模块**不依赖** `opentelemetry`，也不自己往 span 里塞东西——
//! 它只落 SQLite。观测证据由 [`crate::eval`] 采集层产出，
//! 这里只负责记录「哪次评估针对哪个候选」。

use std::sync::Mutex;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::improve::target::{Candidate, EditableTarget, TargetKind};

/// 一次候选改动在库里的记录。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProposalRecord {
    pub id: String,
    pub target: EditableTarget,
    pub content: String,
    pub rationale: String,
    pub evidence_refs: Vec<String>,
    pub parent_version: Option<i64>,
    pub created_at: String,
}

/// 评估结论。
///
/// 对应 RSI 综述里 Update Policy 的五种动作：
/// retain / revise / reject / promote / rollback。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    /// 接受并提升为生效版本。
    Accept,
    /// 拒绝——证据表明改动让情况变差。
    Reject,
    /// 证据不足（例如 pass^k 样本量不够），需要再评估。
    NeedsMoreEvidence,
    /// 回滚到某个旧版本。
    Rollback,
}

impl Verdict {
    /// 稳定的字符串标识（落库用）。
    pub fn as_str(&self) -> &'static str {
        match self {
            Verdict::Accept => "accept",
            Verdict::Reject => "reject",
            Verdict::NeedsMoreEvidence => "needs_more_evidence",
            Verdict::Rollback => "rollback",
        }
    }

    /// 从字符串还原。
    ///
    /// # 为什么不实现 `std::str::FromStr`
    ///
    /// 标准 trait 的 `Err` 类型是 `Self::Err`。这里只需要
    /// "认得出 / 认不出"两种结果，`Option` 够用，
    /// 比引入一个 `ParseError` 类型更轻。
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "accept" => Some(Verdict::Accept),
            "reject" => Some(Verdict::Reject),
            "needs_more_evidence" => Some(Verdict::NeedsMoreEvidence),
            "rollback" => Some(Verdict::Rollback),
            _ => None,
        }
    }
}

/// 一次评估（Feedback 阶段的证据）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvaluationRecord {
    /// 对应的候选改动 id。
    pub proposal_id: String,
    /// 评估时的运行 id（对应 `eval/cases/regression.jsonl` 的一次运行或
    /// `.zephyr/traces/*.jsonl` 里的一条轨迹）。
    pub run_id: String,
    /// 指标名（如 `tool_correctness` / `outcome_match` / `pass_k_lower_bound`）。
    pub metric_name: String,
    /// 候选版本的指标值。
    pub metric_value: f64,
    /// 基线版本的同一指标值。`None` 表示没有基线（例如首次评估）。
    pub baseline_value: Option<f64>,
    /// 结论。
    pub verdict: Verdict,
    /// 证据引用（trace id / trace 文件路径 / Langfuse run id）。
    pub evidence_ref: Option<String>,
    pub evaluated_at: String,
}

/// 当前生效的版本。
///
/// 这张表就是 RSI 意义上的**继承状态**：下一轮改进循环从这里读取起点。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveVersion {
    pub target: EditableTarget,
    /// 版本号，从 1 开始递增。
    pub version: i64,
    /// 该版本对应的候选改动 id。
    pub proposal_id: String,
    pub activated_at: String,
}

/// 改进状态仓库。
pub struct ImprovementStore {
    conn: Mutex<Connection>,
}

impl ImprovementStore {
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
    /// 用 `IF NOT EXISTS`——仓库可能被反复打开，
    /// 已有数据必须保留（数据跨会话保留是本项目的既定行为）。
    pub fn init_schema(conn: &Connection) -> anyhow::Result<()> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS proposals (
                id              TEXT PRIMARY KEY,
                target_kind     TEXT NOT NULL,
                target_key      TEXT NOT NULL,
                content         TEXT NOT NULL,
                rationale       TEXT NOT NULL,
                evidence_refs   TEXT NOT NULL,
                parent_version  INTEGER,
                created_at      TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS evaluations (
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

            CREATE TABLE IF NOT EXISTS active_versions (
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

    /// 登记一个候选改动（Proposal 阶段）。
    ///
    /// **不做校验**——校验是调用方的责任（[`crate::improve::target::validate`]），
    /// 这样"校验规则"与"持久化"两件事互不干扰。
    pub fn add_proposal(
        &self,
        id: &str,
        target: &EditableTarget,
        candidate: &Candidate,
    ) -> anyhow::Result<()> {
        let evidence_refs = serde_json::to_string(&candidate.evidence_refs)?;
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("improvement store mutex poisoned"))?;
        conn.execute(
            "INSERT INTO proposals
             (id, target_kind, target_key, content, rationale, evidence_refs, parent_version, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                id,
                target.kind.as_str(),
                target.key,
                candidate.content,
                candidate.rationale,
                evidence_refs,
                candidate.parent_version,
                now_iso8601(),
            ],
        )?;
        Ok(())
    }

    /// 取一个候选改动。
    pub fn get_proposal(&self, id: &str) -> anyhow::Result<Option<ProposalRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("improvement store mutex poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT id, target_kind, target_key, content, rationale, evidence_refs, parent_version, created_at
             FROM proposals WHERE id = ?1",
        )?;
        let mut rows = stmt.query_map([id], |row| {
            let kind: String = row.get(1)?;
            let evidence_refs: String = row.get(5)?;
            Ok((
                row.get::<_, String>(0)?,
                kind,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                evidence_refs,
                row.get::<_, Option<i64>>(6)?,
                row.get::<_, String>(7)?,
            ))
        })?;

        let Some(row) = rows.next() else {
            return Ok(None);
        };
        let (id, kind, key, content, rationale, evidence_refs, parent_version, created_at) = row?;
        let kind = TargetKind::from_str(&kind)
            .ok_or_else(|| anyhow::anyhow!("unknown target kind '{kind}'"))?;

        Ok(Some(ProposalRecord {
            id,
            target: EditableTarget::new(kind, key),
            content,
            rationale,
            evidence_refs: serde_json::from_str(&evidence_refs)?,
            parent_version,
            created_at,
        }))
    }

    /// 列出某个目标的所有候选改动（按创建顺序）。
    pub fn list_proposals(&self, target: &EditableTarget) -> anyhow::Result<Vec<ProposalRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("improvement store mutex poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT id, target_kind, target_key, content, rationale, evidence_refs, parent_version, created_at
             FROM proposals WHERE target_kind = ?1 AND target_key = ?2 ORDER BY created_at, id",
        )?;
        let rows = stmt.query_map(rusqlite::params![target.kind.as_str(), target.key], |row| {
            let kind: String = row.get(1)?;
            let evidence_refs: String = row.get(5)?;
            Ok((
                row.get::<_, String>(0)?,
                kind,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                evidence_refs,
                row.get::<_, Option<i64>>(6)?,
                row.get::<_, String>(7)?,
            ))
        })?;

        let mut records = Vec::new();
        for row in rows {
            let (id, kind, key, content, rationale, evidence_refs, parent_version, created_at) =
                row?;
            let kind = TargetKind::from_str(&kind)
                .ok_or_else(|| anyhow::anyhow!("unknown target kind '{kind}'"))?;
            records.push(ProposalRecord {
                id,
                target: EditableTarget::new(kind, key),
                content,
                rationale,
                evidence_refs: serde_json::from_str(&evidence_refs)?,
                parent_version,
                created_at,
            });
        }
        Ok(records)
    }

    /// 记录一次评估（Feedback 阶段）。
    pub fn add_evaluation(&self, evaluation: &EvaluationRecord) -> anyhow::Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("improvement store mutex poisoned"))?;
        conn.execute(
            "INSERT INTO evaluations
             (proposal_id, run_id, metric_name, metric_value, baseline_value, verdict, evidence_ref, evaluated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                evaluation.proposal_id,
                evaluation.run_id,
                evaluation.metric_name,
                evaluation.metric_value,
                evaluation.baseline_value,
                evaluation.verdict.as_str(),
                evaluation.evidence_ref,
                evaluation.evaluated_at,
            ],
        )?;
        Ok(())
    }

    /// 取某个候选改动的所有评估。
    pub fn list_evaluations(&self, proposal_id: &str) -> anyhow::Result<Vec<EvaluationRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("improvement store mutex poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT proposal_id, run_id, metric_name, metric_value, baseline_value, verdict, evidence_ref, evaluated_at
             FROM evaluations WHERE proposal_id = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map([proposal_id], |row| {
            let verdict: String = row.get(5)?;
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, f64>(3)?,
                row.get::<_, Option<f64>>(4)?,
                verdict,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, String>(7)?,
            ))
        })?;

        let mut records = Vec::new();
        for row in rows {
            let (
                proposal_id,
                run_id,
                metric_name,
                metric_value,
                baseline_value,
                verdict,
                evidence_ref,
                evaluated_at,
            ) = row?;
            let verdict = Verdict::from_str(&verdict)
                .ok_or_else(|| anyhow::anyhow!("unknown verdict '{verdict}'"))?;
            records.push(EvaluationRecord {
                proposal_id,
                run_id,
                metric_name,
                metric_value,
                baseline_value,
                verdict,
                evidence_ref,
                evaluated_at,
            });
        }
        Ok(records)
    }

    /// 读取某个目标当前生效的版本。
    pub fn active_version(&self, target: &EditableTarget) -> anyhow::Result<Option<ActiveVersion>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("improvement store mutex poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT target_kind, target_key, version, proposal_id, activated_at
             FROM active_versions WHERE target_kind = ?1 AND target_key = ?2",
        )?;
        let mut rows =
            stmt.query_map(rusqlite::params![target.kind.as_str(), target.key], |row| {
                let kind: String = row.get(0)?;
                Ok((
                    kind,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })?;

        let Some(row) = rows.next() else {
            return Ok(None);
        };
        let (kind, key, version, proposal_id, activated_at) = row?;
        let kind = TargetKind::from_str(&kind)
            .ok_or_else(|| anyhow::anyhow!("unknown target kind '{kind}'"))?;

        Ok(Some(ActiveVersion {
            target: EditableTarget::new(kind, key),
            version,
            proposal_id,
            activated_at,
        }))
    }

    /// 提升某个候选改动为生效版本（Optimization 阶段的 promote）。
    ///
    /// 版本号 = 当前版本 + 1。没有生效版本时从 1 开始。
    ///
    /// # 幂等性
    ///
    /// 重复提升同一个候选会得到新的版本号而不是报错——
    /// 调用方应该自己判断是否需要重复提升（例如回滚后再提升）。
    pub fn promote(&self, proposal_id: &str) -> anyhow::Result<ActiveVersion> {
        let proposal = self
            .get_proposal(proposal_id)?
            .ok_or_else(|| anyhow::anyhow!("proposal '{proposal_id}' not found"))?;

        let current = self.active_version(&proposal.target)?;
        let version = current.map(|active| active.version + 1).unwrap_or(1);

        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("improvement store mutex poisoned"))?;
        conn.execute(
            "INSERT INTO active_versions (target_kind, target_key, version, proposal_id, activated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(target_kind, target_key)
             DO UPDATE SET version = ?3, proposal_id = ?4, activated_at = ?5",
            rusqlite::params![
                proposal.target.kind.as_str(),
                proposal.target.key,
                version,
                proposal_id,
                now_iso8601(),
            ],
        )?;
        drop(conn);

        Ok(ActiveVersion {
            target: proposal.target,
            version,
            proposal_id: proposal_id.to_owned(),
            activated_at: now_iso8601(),
        })
    }

    /// 回滚到某个候选改动（Optimization 阶段的 rollback）。
    ///
    /// 回滚的实现是「把生效版本指回旧的候选」——
    /// 版本号继续递增，这样历史记录里能看出"曾经回滚过"。
    pub fn rollback_to(&self, proposal_id: &str) -> anyhow::Result<ActiveVersion> {
        let proposal = self
            .get_proposal(proposal_id)?
            .ok_or_else(|| anyhow::anyhow!("proposal '{proposal_id}' not found"))?;

        let current = self.active_version(&proposal.target)?;
        let version = current.map(|active| active.version + 1).unwrap_or(1);

        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("improvement store mutex poisoned"))?;
        conn.execute(
            "INSERT INTO active_versions (target_kind, target_key, version, proposal_id, activated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(target_kind, target_key)
             DO UPDATE SET version = ?3, proposal_id = ?4, activated_at = ?5",
            rusqlite::params![
                proposal.target.kind.as_str(),
                proposal.target.key,
                version,
                proposal_id,
                now_iso8601(),
            ],
        )?;
        drop(conn);

        Ok(ActiveVersion {
            target: proposal.target,
            version,
            proposal_id: proposal_id.to_owned(),
            activated_at: now_iso8601(),
        })
    }

    /// 读取某个目标当前生效的内容。
    ///
    /// 返回 `None` 表示"没有生效的改进版本"——此时应当用内置默认值。
    pub fn active_content(&self, target: &EditableTarget) -> anyhow::Result<Option<String>> {
        let Some(active) = self.active_version(target)? else {
            return Ok(None);
        };
        let Some(proposal) = self.get_proposal(&active.proposal_id)? else {
            // 生效版本指向的候选不见了——数据不一致。
            // 这种情况应当被看见，而不是静默当作"没有改进"。
            tracing::warn!(
                "active version {} of {} points to a missing proposal '{}'",
                active.version,
                target.key,
                active.proposal_id
            );
            return Ok(None);
        };
        Ok(Some(proposal.content))
    }
}

/// 当前时间的 ISO-8601 字符串。
///
/// 与 [`crate::eval::jsonl`] 用同一套格式，两边的时间戳才能直接排序比较。
pub fn now_iso8601() -> String {
    chrono::Utc::now().to_rfc3339()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> ImprovementStore {
        ImprovementStore::open(":memory:").expect("open in-memory store")
    }

    fn candidate(content: &str) -> Candidate {
        Candidate {
            content: content.to_owned(),
            rationale: "because case-1 failed".to_owned(),
            evidence_refs: vec!["case-1".to_owned()],
            parent_version: None,
        }
    }

    #[test]
    fn proposal_round_trips_through_the_store() -> anyhow::Result<()> {
        let store = store();
        let target = EditableTarget::prompt("assistant");
        store.add_proposal("p1", &target, &candidate("hello"))?;

        let loaded = store.get_proposal("p1")?.expect("proposal exists");
        assert_eq!(loaded.target, target);
        assert_eq!(loaded.content, "hello");
        assert_eq!(loaded.evidence_refs, vec!["case-1".to_owned()]);
        Ok(())
    }

    #[test]
    fn missing_proposal_is_none() -> anyhow::Result<()> {
        let store = store();
        assert!(store.get_proposal("nope")?.is_none());
        Ok(())
    }

    #[test]
    fn proposals_are_listed_per_target() -> anyhow::Result<()> {
        let store = store();
        store.add_proposal("p1", &EditableTarget::prompt("assistant"), &candidate("a"))?;
        store.add_proposal("p2", &EditableTarget::prompt("assistant"), &candidate("b"))?;
        store.add_proposal("p3", &EditableTarget::prompt("math"), &candidate("c"))?;

        let assistant = store.list_proposals(&EditableTarget::prompt("assistant"))?;
        assert_eq!(assistant.len(), 2);
        let math = store.list_proposals(&EditableTarget::prompt("math"))?;
        assert_eq!(math.len(), 1);
        Ok(())
    }

    #[test]
    fn evaluation_is_recorded_and_read_back() -> anyhow::Result<()> {
        let store = store();
        let target = EditableTarget::prompt("assistant");
        store.add_proposal("p1", &target, &candidate("hello"))?;

        store.add_evaluation(&EvaluationRecord {
            proposal_id: "p1".to_owned(),
            run_id: "run-1".to_owned(),
            metric_name: "tool_correctness".to_owned(),
            metric_value: 0.9,
            baseline_value: Some(0.5),
            verdict: Verdict::Accept,
            evidence_ref: Some("trace-1".to_owned()),
            evaluated_at: "2026-01-01T00:00:00Z".to_owned(),
        })?;

        let evaluations = store.list_evaluations("p1")?;
        assert_eq!(evaluations.len(), 1);
        assert_eq!(evaluations[0].verdict, Verdict::Accept);
        assert_eq!(evaluations[0].baseline_value, Some(0.5));
        Ok(())
    }

    #[test]
    fn promote_sets_the_active_version_and_increments_it() -> anyhow::Result<()> {
        let store = store();
        let target = EditableTarget::prompt("assistant");
        store.add_proposal("p1", &target, &candidate("v1"))?;
        store.add_proposal("p2", &target, &candidate("v2"))?;

        assert!(store.active_version(&target)?.is_none());

        let first = store.promote("p1")?;
        assert_eq!(first.version, 1);
        assert_eq!(store.active_content(&target)?, Some("v1".to_owned()));

        let second = store.promote("p2")?;
        assert_eq!(second.version, 2);
        assert_eq!(store.active_content(&target)?, Some("v2".to_owned()));
        Ok(())
    }

    #[test]
    fn rollback_points_the_active_version_back_to_the_old_candidate() -> anyhow::Result<()> {
        let store = store();
        let target = EditableTarget::prompt("assistant");
        store.add_proposal("p1", &target, &candidate("good"))?;
        store.add_proposal("p2", &target, &candidate("bad"))?;

        store.promote("p1")?;
        store.promote("p2")?;
        assert_eq!(store.active_content(&target)?, Some("bad".to_owned()));

        // 回滚：内容回到 p1，但版本号继续递增——历史里能看出发生过回滚。
        let rolled = store.rollback_to("p1")?;
        assert_eq!(rolled.version, 3);
        assert_eq!(store.active_content(&target)?, Some("good".to_owned()));
        Ok(())
    }

    #[test]
    fn promoting_an_unknown_proposal_fails() {
        let store = store();
        assert!(store.promote("nope").is_err());
    }

    #[test]
    fn state_survives_reopening_the_store() -> anyhow::Result<()> {
        // "可重载"是 RSI 对继承状态的硬要求：进程重启后仍能取回。
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("improve.db");
        let path_str = path.to_string_lossy().to_string();

        {
            let store = ImprovementStore::open(&path_str)?;
            let target = EditableTarget::prompt("assistant");
            store.add_proposal("p1", &target, &candidate("persisted"))?;
            store.promote("p1")?;
        }

        let reopened = ImprovementStore::open(&path_str)?;
        assert_eq!(
            reopened.active_content(&EditableTarget::prompt("assistant"))?,
            Some("persisted".to_owned())
        );
        Ok(())
    }
}
