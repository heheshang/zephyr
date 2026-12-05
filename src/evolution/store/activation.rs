//! 生效版本与提升审计。

use rusqlite::params;

use super::{ActivationAudit, EvolutionStore, now_iso8601};
use crate::evolution::genome::Genome;

impl EvolutionStore {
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
}
