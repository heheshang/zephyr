//! 元目标（提案模板 / 预算）的生效内容与历史。

use rusqlite::params;

use super::{EvolutionStore, now_iso8601};

impl EvolutionStore {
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
}
