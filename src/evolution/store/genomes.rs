//! 基因组读写：保存、查询、生效版本与代数。

use rusqlite::params;

use super::EvolutionStore;
use crate::evolution::genome::Genome;

impl EvolutionStore {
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

    pub fn current_generation(&self) -> anyhow::Result<u64> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("evolution store mutex poisoned"))?;
        let max: Option<i64> =
            conn.query_row("SELECT MAX(generation) FROM genomes", [], |row| row.get(0))?;
        Ok(max.unwrap_or(0).max(0) as u64)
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
}
