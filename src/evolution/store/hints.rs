//! 待淘汰规则清单（被明确拒绝的进化规则）。

use rusqlite::params;

use super::{EvolutionStore, now_iso8601};
use crate::evolution::forgetting::RejectedHint;

impl EvolutionStore {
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
}
