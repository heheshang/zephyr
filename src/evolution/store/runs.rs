//! 逐次运行指标与聚合恢复。

use rusqlite::params;

use super::{EvolutionStore, now_iso8601};
use crate::evolution::metrics::{CaseAggregate, RunMetrics};

impl EvolutionStore {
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

    /// 从逐次运行指标里恢复聚合（用于展示历史版本）。
    pub fn aggregate(
        &self,
        genome_id: &str,
    ) -> anyhow::Result<Option<crate::evolution::metrics::AggregateMetrics>> {
        let runs = self.load_runs(genome_id)?;
        if runs.is_empty() {
            return Ok(None);
        }
        Ok(Some(crate::evolution::metrics::aggregate(genome_id, &runs)))
    }

    /// 最近一次某个用例的失败，供证据层使用。
    pub fn failed_cases(&self, genome_id: &str) -> anyhow::Result<Vec<CaseAggregate>> {
        let runs = self.load_runs(genome_id)?;
        let aggregate = crate::evolution::metrics::aggregate(genome_id, &runs);
        Ok(aggregate
            .per_case
            .into_iter()
            .filter(|case| case.pass_k < 1.0)
            .collect())
    }
}
