//! 进化状态仓库：基因组、逐次运行指标、生效版本。
//!
//! SQLite 单文件，和主程序的其他状态同在 `.zephyr/`。所有内容都以
//! JSON 落库，模式演进时用 `serde(default)` 保持向后兼容。

use std::sync::Mutex;

use rusqlite::{Connection, params};

use super::{
    forgetting::RejectedHint,
    genome::Genome,
    metrics::{CaseAggregate, RunMetrics},
};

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
        Self::init_schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn init_schema(conn: &Connection) -> anyhow::Result<()> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS genomes (
                id              TEXT PRIMARY KEY,
                parent_id       TEXT,
                generation      INTEGER NOT NULL,
                created_at      TEXT NOT NULL,
                rationale       TEXT NOT NULL,
                evidence        TEXT NOT NULL,
                content         TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_genomes_generation
                ON genomes(generation);
            CREATE TABLE IF NOT EXISTS evaluations (
                genome_id       TEXT NOT NULL,
                case_id         TEXT NOT NULL,
                trial           INTEGER NOT NULL,
                tier            TEXT NOT NULL,
                pass            INTEGER NOT NULL,
                success         INTEGER NOT NULL,
                answer_accuracy REAL NOT NULL,
                tool_accuracy   REAL NOT NULL,
                chain_score     REAL NOT NULL,
                latency_ms      INTEGER NOT NULL,
                input_tokens    INTEGER NOT NULL,
                output_tokens   INTEGER NOT NULL,
                total_tokens    INTEGER NOT NULL,
                cost_usd        REAL,
                steps           INTEGER NOT NULL,
                tools_called    TEXT NOT NULL,
                error           TEXT,
                actual_output   TEXT,
                judge_reason    TEXT,
                token_breakdown TEXT,
                created_at      TEXT NOT NULL,
                PRIMARY KEY (genome_id, case_id, trial)
            );
            CREATE INDEX IF NOT EXISTS idx_evaluations_genome
                ON evaluations(genome_id);
            CREATE TABLE IF NOT EXISTS activations (
                generation      INTEGER PRIMARY KEY,
                genome_id       TEXT NOT NULL,
                activated_at    TEXT NOT NULL
            );
            -- 自动提升的**审计账**。
            --
            -- 为什么需要这张表：自动进化通过门槛后会**直接热替换**生效版本，
            -- 用户在 REPL 里看不见（后台路径只往 stderr 打一行）。
            -- 这与「主厨品味仍是人类瓶颈」的要求冲突——
            -- 不是「不许自动改」，而是「自动改了必须**可查、可否决**」。
            --
            -- 没有这张表，自动提升就是**不可见的状态变更**：
            -- 出问题时无法回答「是哪一轮、因为什么证据改的」，
            -- 也没法在发现变差后**精确回滚**到出问题的那一次。
            CREATE TABLE IF NOT EXISTS activation_audit (
                id              INTEGER PRIMARY KEY AUTOINCREMENT,
                generation      INTEGER NOT NULL,
                genome_id       TEXT NOT NULL,
                dimension       TEXT NOT NULL,
                rationale       TEXT NOT NULL,
                decision        TEXT NOT NULL,   -- accept | reject | needs_more_evidence
                decision_reason TEXT NOT NULL,
                quality_before  REAL NOT NULL,
                quality_after   REAL NOT NULL,
                auto            INTEGER NOT NULL, -- 1 = 自动提升，0 = 人工触发
                activated_at    TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_activation_audit_genome
                ON activation_audit(genome_id);
            CREATE TABLE IF NOT EXISTS state (
                key             TEXT PRIMARY KEY,
                value           TEXT NOT NULL
            );
            -- 被**明确拒绝**的进化规则（待淘汰清单）。
            --
            -- 必须**跨轮持久**：淘汰的证据来自上一轮的门槛判定，
            -- 如果只放在内存里，下一轮开始时清单是空的——
            -- 遗忘机制就永远只在「同一轮内」起作用，
            -- 而实际上被证伪的规则恰恰是上一轮产生的。
            CREATE TABLE IF NOT EXISTS rejected_hints (
                id              INTEGER PRIMARY KEY AUTOINCREMENT,
                agent           TEXT NOT NULL,
                hint            TEXT NOT NULL,
                rejected_at     TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_rejected_hints_agent
                ON rejected_hints(agent);
            CREATE TABLE IF NOT EXISTS meta_state (
                key             TEXT PRIMARY KEY,
                content         TEXT NOT NULL,
                activated_at    TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS meta_activations (
                id              INTEGER PRIMARY KEY AUTOINCREMENT,
                target          TEXT NOT NULL,
                content         TEXT NOT NULL,
                rationale       TEXT NOT NULL,
                activated_at    TEXT NOT NULL
            );",
        )?;

        // 旧库迁移：诊断字段是后加的。
        for column in ["actual_output", "judge_reason", "token_breakdown"] {
            let mut stmt = conn.prepare("PRAGMA table_info(evaluations)")?;
            let existing: Vec<String> = stmt
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<Result<Vec<_>, _>>()?;
            if !existing.iter().any(|name| name == column) {
                conn.execute(
                    &format!("ALTER TABLE evaluations ADD COLUMN {column} TEXT"),
                    [],
                )?;
            }
        }
        Ok(())
    }

    pub fn save_genome(&self, genome: &Genome) -> anyhow::Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("evolution store mutex poisoned"))?;
        conn.execute(
            "INSERT OR REPLACE INTO genomes
                (id, parent_id, generation, created_at, rationale, evidence, content)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                genome.id,
                genome.parent_id,
                genome.generation as i64,
                genome.created_at,
                genome.rationale,
                serde_json::to_string(&genome.evidence)?,
                serde_json::to_string(genome)?,
            ],
        )?;
        Ok(())
    }

    pub fn get_genome(&self, id: &str) -> anyhow::Result<Option<Genome>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("evolution store mutex poisoned"))?;
        let mut stmt = conn.prepare("SELECT content FROM genomes WHERE id = ?1")?;
        let mut rows = stmt.query(params![id])?;
        match rows.next()? {
            Some(row) => {
                let content: String = row.get(0)?;
                Ok(Some(serde_json::from_str(&content)?))
            }
            None => Ok(None),
        }
    }

    pub fn latest_genome(&self) -> anyhow::Result<Option<Genome>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("evolution store mutex poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT content FROM genomes
             ORDER BY generation DESC, created_at DESC LIMIT 1",
        )?;
        let mut rows = stmt.query([])?;
        match rows.next()? {
            Some(row) => {
                let content: String = row.get(0)?;
                Ok(Some(serde_json::from_str(&content)?))
            }
            None => Ok(None),
        }
    }

    pub fn active_genome(&self) -> anyhow::Result<Option<Genome>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("evolution store mutex poisoned"))?;
        let mut stmt = conn.prepare("SELECT value FROM state WHERE key = 'active_genome_id'")?;
        let mut rows = stmt.query([])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let id: String = row.get(0)?;
        drop(rows);
        drop(stmt);
        drop(conn);
        self.get_genome(&id)
    }

    pub fn activate(&self, genome: &Genome) -> anyhow::Result<()> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("evolution store mutex poisoned"))?;
        let now = now_iso8601();
        // 两处写入必须原子：否则可能只更新 activations 而 state 仍指向旧版本。
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO activations (generation, genome_id, activated_at)
             VALUES (?1, ?2, ?3)",
            params![genome.generation as i64, genome.id, now],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO state (key, value) VALUES ('active_genome_id', ?1)",
            params![genome.id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// 记一笔提升审计。
    ///
    /// 自动提升会**直接改变生效版本**，用户通常看不见。
    /// 这张账让「变了什么、为什么变、依据是什么」事后可查，
    /// 也让「变差了要退回哪一次」有明确答案。
    pub fn record_activation(&self, audit: &ActivationAudit) -> anyhow::Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("evolution store mutex poisoned"))?;
        conn.execute(
            "INSERT INTO activation_audit
                (generation, genome_id, dimension, rationale, decision,
                 decision_reason, quality_before, quality_after, auto, activated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                audit.generation as i64,
                audit.genome_id,
                audit.dimension,
                audit.rationale,
                audit.decision,
                audit.decision_reason,
                audit.quality_before,
                audit.quality_after,
                i64::from(audit.auto),
                audit.activated_at,
            ],
        )?;
        Ok(())
    }

    /// 列出提升审计记录，最新的在前。
    pub fn list_activation_audit(&self, limit: usize) -> anyhow::Result<Vec<ActivationAudit>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("evolution store mutex poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT generation, genome_id, dimension, rationale, decision,
                    decision_reason, quality_before, quality_after, auto, activated_at
             FROM activation_audit
             ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            Ok(ActivationAudit {
                generation: row.get::<_, i64>(0)? as u64,
                genome_id: row.get(1)?,
                dimension: row.get(2)?,
                rationale: row.get(3)?,
                decision: row.get(4)?,
                decision_reason: row.get(5)?,
                quality_before: row.get(6)?,
                quality_after: row.get(7)?,
                auto: row.get::<_, i64>(8)? != 0,
                activated_at: row.get(9)?,
            })
        })?;
        Ok(rows.flatten().collect())
    }

    /// 最近一次提升审计记录。
    pub fn last_activation_audit(&self) -> anyhow::Result<Option<ActivationAudit>> {
        Ok(self.list_activation_audit(1)?.into_iter().next())
    }

    /// 记下一条被**明确拒绝**的进化规则（进入待淘汰清单）。
    ///
    /// 只记明确拒绝（持平 / 退化）——`needs_more_evidence` 是「还不知道」，
    /// 不是「已知有害」。
    pub fn record_rejected_hint(&self, agent: &str, hint: &str) -> anyhow::Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("evolution store mutex poisoned"))?;
        conn.execute(
            "INSERT INTO rejected_hints (agent, hint, rejected_at) VALUES (?1, ?2, ?3)",
            params![agent, hint, now_iso8601()],
        )?;
        Ok(())
    }

    /// 读出待淘汰的进化规则清单。
    pub fn load_rejected_hints(&self) -> anyhow::Result<Vec<RejectedHint>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("evolution store mutex poisoned"))?;
        let mut stmt = conn.prepare("SELECT agent, hint FROM rejected_hints ORDER BY id ASC")?;
        let rows = stmt.query_map([], |row| {
            Ok(RejectedHint {
                agent: row.get(0)?,
                hint: row.get(1)?,
            })
        })?;
        Ok(rows.flatten().collect())
    }

    /// 把已淘汰的规则从清单里移除。
    ///
    /// 淘汰后要清账：不清理的话，同一条规则会被反复尝试淘汰，
    /// 而它已经不在 `instructions` 里了——每次都是「删不掉」的空转。
    pub fn clear_rejected_hint(&self, agent: &str, hint: &str) -> anyhow::Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("evolution store mutex poisoned"))?;
        conn.execute(
            "DELETE FROM rejected_hints WHERE agent = ?1 AND hint = ?2",
            params![agent, hint],
        )?;
        Ok(())
    }

    pub fn current_generation(&self) -> anyhow::Result<u64> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("evolution store mutex poisoned"))?;
        let max: Option<i64> =
            conn.query_row("SELECT MAX(generation) FROM genomes", [], |row| row.get(0))?;
        Ok(max.unwrap_or(0).max(0) as u64)
    }

    pub fn save_run(&self, run: &RunMetrics) -> anyhow::Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("evolution store mutex poisoned"))?;
        conn.execute(
            "INSERT OR REPLACE INTO evaluations
                (genome_id, case_id, trial, tier, pass, success,
                 answer_accuracy, tool_accuracy, chain_score, latency_ms,
                 input_tokens, output_tokens, total_tokens, cost_usd, steps,
                 tools_called, error, actual_output, judge_reason, token_breakdown, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10,
                     ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
            params![
                run.genome_id,
                run.case_id,
                run.trial as i64,
                run.tier,
                run.pass as i64,
                run.success as i64,
                run.answer_accuracy,
                run.tool_accuracy,
                run.chain_score,
                run.latency_ms as i64,
                run.input_tokens as i64,
                run.output_tokens as i64,
                run.total_tokens as i64,
                run.cost_usd,
                run.steps as i64,
                serde_json::to_string(&run.tools_called)?,
                run.error,
                run.actual_output,
                run.judge_reason,
                serde_json::to_string(&run.token_breakdown)?,
                now_iso8601(),
            ],
        )?;
        Ok(())
    }

    pub fn load_runs(&self, genome_id: &str) -> anyhow::Result<Vec<RunMetrics>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("evolution store mutex poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT case_id, trial, tier, pass, success, answer_accuracy,
                    tool_accuracy, chain_score, latency_ms, input_tokens,
                    output_tokens, total_tokens, cost_usd, steps,
                    tools_called, error, actual_output, judge_reason, token_breakdown
             FROM evaluations WHERE genome_id = ?1
             ORDER BY case_id, trial",
        )?;
        let rows = stmt.query_map(params![genome_id], |row| {
            let tools_called: String = row.get(14)?;
            Ok(RunMetrics {
                genome_id: genome_id.to_owned(),
                case_id: row.get(0)?,
                tier: row.get(2)?,
                trial: row.get::<_, i64>(1)? as usize,
                pass: row.get::<_, i64>(3)? != 0,
                success: row.get::<_, i64>(4)? != 0,
                answer_accuracy: row.get(5)?,
                tool_accuracy: row.get(6)?,
                chain_score: row.get(7)?,
                latency_ms: row.get::<_, i64>(8)? as u64,
                input_tokens: row.get::<_, i64>(9)? as u64,
                output_tokens: row.get::<_, i64>(10)? as u64,
                total_tokens: row.get::<_, i64>(11)? as u64,
                cost_usd: row.get(12)?,
                steps: row.get::<_, i64>(13)? as usize,
                tools_called: serde_json::from_str(&tools_called).unwrap_or_default(),
                error: row.get(15)?,
                actual_output: row.get::<_, Option<String>>(16)?.unwrap_or_default(),
                judge_reason: row.get(17)?,
                token_breakdown: row
                    .get::<_, Option<String>>(18)?
                    .and_then(|value| serde_json::from_str(&value).ok())
                    .unwrap_or_default(),
            })
        })?;
        let mut runs = Vec::new();
        for row in rows {
            runs.push(row?);
        }
        Ok(runs)
    }

    /// 读取某个元目标的生效内容。
    pub fn meta_active(&self, key: &str) -> anyhow::Result<Option<String>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("evolution store mutex poisoned"))?;
        let mut stmt = conn.prepare("SELECT content FROM meta_state WHERE key = ?1")?;
        let mut rows = stmt.query(params![key])?;
        match rows.next()? {
            Some(row) => Ok(Some(row.get(0)?)),
            None => Ok(None),
        }
    }

    /// 激活一个元目标内容，并保留历史。
    pub fn set_meta_active(&self, key: &str, content: &str, rationale: &str) -> anyhow::Result<()> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("evolution store mutex poisoned"))?;
        let now = now_iso8601();
        // 当前值 + 历史记录必须一起成功，否则审计链会缺一条。
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO meta_state (key, content, activated_at)
             VALUES (?1, ?2, ?3)",
            params![key, content, now],
        )?;
        tx.execute(
            "INSERT INTO meta_activations (target, content, rationale, activated_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![key, content, rationale, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn list_genomes(&self) -> anyhow::Result<Vec<Genome>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("evolution store mutex poisoned"))?;
        let mut stmt =
            conn.prepare("SELECT content FROM genomes ORDER BY generation DESC, created_at DESC")?;
        let rows = stmt.query_map([], |row| {
            let content: String = row.get(0)?;
            Ok(content)
        })?;
        let mut genomes = Vec::new();
        for content in rows {
            genomes.push(serde_json::from_str(&content?)?);
        }
        Ok(genomes)
    }

    /// 从逐次运行指标里恢复聚合（用于展示历史版本）。
    pub fn aggregate(
        &self,
        genome_id: &str,
    ) -> anyhow::Result<Option<super::metrics::AggregateMetrics>> {
        let runs = self.load_runs(genome_id)?;
        if runs.is_empty() {
            return Ok(None);
        }
        Ok(Some(super::metrics::aggregate(genome_id, &runs)))
    }

    /// 最近一次某个用例的失败，供证据层使用。
    pub fn failed_cases(&self, genome_id: &str) -> anyhow::Result<Vec<CaseAggregate>> {
        let runs = self.load_runs(genome_id)?;
        let aggregate = super::metrics::aggregate(genome_id, &runs);
        Ok(aggregate
            .per_case
            .into_iter()
            .filter(|case| case.pass_k < 1.0)
            .collect())
    }
}

pub fn now_iso8601() -> String {
    chrono::Utc::now().to_rfc3339()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evolution::{genome::Genome, metrics::RunMetrics};

    fn genome() -> Genome {
        Genome {
            id: "g1".to_owned(),
            parent_id: None,
            generation: 1,
            created_at: now_iso8601(),
            rationale: "test".to_owned(),
            evidence: vec!["c1".to_owned()],
            cost: Default::default(),
            agents: Default::default(),
        }
    }

    fn run() -> RunMetrics {
        RunMetrics {
            genome_id: "g1".to_owned(),
            case_id: "c1".to_owned(),
            tier: "regression".to_owned(),
            trial: 0,
            pass: true,
            success: true,
            answer_accuracy: 1.0,
            tool_accuracy: 1.0,
            chain_score: 1.0,
            latency_ms: 42,
            input_tokens: 10,
            output_tokens: 5,
            total_tokens: 15,
            cost_usd: None,
            steps: 1,
            tools_called: vec!["calculator".to_owned()],
            error: None,
            actual_output: "4".to_owned(),
            judge_reason: Some("answer contains 4".to_owned()),
            token_breakdown: Default::default(),
        }
    }

    #[test]
    fn genomes_and_runs_round_trip() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = EvolutionStore::open(dir.path().join("evolve.db").to_str().unwrap())?;
        let genome = genome();
        store.save_genome(&genome)?;
        store.save_run(&run())?;
        store.activate(&genome)?;

        assert_eq!(store.latest_genome()?.unwrap().id, "g1");
        assert_eq!(store.active_genome()?.unwrap().generation, 1);
        let runs = store.load_runs("g1")?;
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].actual_output, "4");
        assert_eq!(runs[0].judge_reason.as_deref(), Some("answer contains 4"));
        assert_eq!(store.current_generation()?, 1);

        store.set_meta_active("proposal_template", "template-v1", "because")?;
        assert_eq!(
            store.meta_active("proposal_template")?.as_deref(),
            Some("template-v1")
        );
        Ok(())
    }

    fn audit(generation: u64, auto: bool) -> ActivationAudit {
        ActivationAudit {
            generation,
            genome_id: format!("g{generation}"),
            dimension: "prompt".to_owned(),
            rationale: "把工具结果先总结再回答".to_owned(),
            decision: "accept".to_owned(),
            decision_reason: "质量 0.825 -> 0.925".to_owned(),
            quality_before: 0.825,
            quality_after: 0.925,
            auto,
            activated_at: now_iso8601(),
        }
    }

    #[test]
    fn an_activation_is_audited_with_its_evidence() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = EvolutionStore::open(dir.path().join("evolve.db").to_str().unwrap())?;
        store.record_activation(&audit(1, true))?;

        let audits = store.list_activation_audit(10)?;
        assert_eq!(audits.len(), 1);
        assert_eq!(audits[0].generation, 1);
        assert_eq!(audits[0].dimension, "prompt");
        assert_eq!(audits[0].rationale, "把工具结果先总结再回答");
        assert_eq!(audits[0].decision_reason, "质量 0.825 -> 0.925");
        assert!((audits[0].quality_before - 0.825).abs() < 1e-9);
        assert!((audits[0].quality_after - 0.925).abs() < 1e-9);
        assert!(audits[0].auto, "后台自动提升必须标记为自动");
        Ok(())
    }

    #[test]
    fn automatic_and_manual_promotions_are_distinguishable() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = EvolutionStore::open(dir.path().join("evolve.db").to_str().unwrap())?;
        store.record_activation(&audit(1, true))?;
        store.record_activation(&audit(2, false))?;

        let audits = store.list_activation_audit(10)?;
        assert_eq!(audits.len(), 2);
        // 最新的在前。
        assert_eq!(audits[0].generation, 2);
        assert!(!audits[0].auto, "/evolve 是人工触发");
        assert!(audits[1].auto, "后台进化是自动触发");
        Ok(())
    }

    #[test]
    fn the_audit_survives_reopening_the_store() -> anyhow::Result<()> {
        // 审计账的意义在于「事后可查」——
        // 进程重启后必须还在，否则查不到上一轮到底改了什么。
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("evolve.db");
        {
            let store = EvolutionStore::open(path.to_str().unwrap())?;
            store.record_activation(&audit(7, true))?;
        }
        let store = EvolutionStore::open(path.to_str().unwrap())?;
        let audits = store.list_activation_audit(10)?;
        assert_eq!(audits.len(), 1);
        assert_eq!(audits[0].generation, 7);
        assert!(audits[0].auto);
        Ok(())
    }

    #[test]
    fn the_last_activation_audit_is_the_most_recent_one() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = EvolutionStore::open(dir.path().join("evolve.db").to_str().unwrap())?;
        assert!(store.last_activation_audit()?.is_none());
        store.record_activation(&audit(1, true))?;
        store.record_activation(&audit(5, true))?;
        assert_eq!(store.last_activation_audit()?.unwrap().generation, 5);
        Ok(())
    }

    #[test]
    fn the_rejected_hint_list_survives_a_restart() -> anyhow::Result<()> {
        // 淘汰清单必须**跨轮**存活：
        // 被证伪的规则恰恰是上一轮产生的，
        // 清单只在内存里的话，下一轮开始时就是空的。
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("evolve.db");
        {
            let store = EvolutionStore::open(path.to_str().unwrap())?;
            store.record_rejected_hint("math", "规则A")?;
        }
        let store = EvolutionStore::open(path.to_str().unwrap())?;
        let hints = store.load_rejected_hints()?;
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].agent, "math");
        assert_eq!(hints[0].hint, "规则A");
        Ok(())
    }

    #[test]
    fn a_pruned_hint_is_cleared_from_the_list() -> anyhow::Result<()> {
        // 淘汰后必须清账：不清理的话，下一轮又会把同一条
        // 当待淘汰项反复尝试删除——它已经不在 instructions 里了，
        // 每次都是「删不掉」的空转。
        let dir = tempfile::tempdir()?;
        let store = EvolutionStore::open(dir.path().join("evolve.db").to_str().unwrap())?;
        store.record_rejected_hint("math", "规则A")?;
        store.record_rejected_hint("math", "规则B")?;
        assert_eq!(store.load_rejected_hints()?.len(), 2);

        store.clear_rejected_hint("math", "规则A")?;
        let hints = store.load_rejected_hints()?;
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].hint, "规则B");
        Ok(())
    }
}
