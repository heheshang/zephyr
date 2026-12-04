use std::path::Path;

use rusqlite::{Connection, OptionalExtension};

use crate::memory::strategy::StrategyRule;

/// 策略规则的最大条数。
///
/// # 为什么必须有上限
///
/// 记忆库跨会话累积且**不清空**。若规则只增不减，
/// 几年后 prompt 里会塞进几千条规则——那既超出上下文预算，
/// 又会让规则之间互相矛盾、彼此稀释。
///
/// 超出上限时按 `created_at` 从旧到新淘汰。
/// 淘汰**最旧**的而不是"最不常用"的——后者需要额外的访问计数，
/// 而访问计数本身又是一个要维护的状态。
pub const MAX_STRATEGY_RULES: usize = 50;

/// 策略规则的存活天数（TTL）。
///
/// # 为什么需要 TTL
///
/// 规则会**过时**。三个月前"这个 API 用 `v1` 路径"是对的，
/// 现在不是了。没有 TTL，旧规则会永远留在库里——
/// 而且因为它们**注入 instructions**（不是作为参考片段），
/// 它们会**直接改变 agent 的行为**，而不只是提供背景。
///
/// 这一点很重要：事实过时只是"参考错了"，
/// 规则过时是"**行为错了**"。
pub const STRATEGY_RULE_TTL_DAYS: i64 = 90;

/// 策略规则的存储。
///
/// # 与 `TaskMemoryStore` 的关系
///
/// 两张表、两种语义：
///
/// - `task_memories`——事实。向量检索，取回作为**参考**注入；
/// - `strategy_rules`——规则。向量检索，取回作为**指令**注入。
///
/// 分表而不是加字段：两者的生命周期、淘汰策略、冲突处理都不同。
/// 混在一张表里，最后会变成一堆 `kind = ?` 的条件分支。
pub struct StrategyRuleStore {
    conn: std::sync::Mutex<Connection>,
}

/// 当前时间（epoch 毫秒）。
///
/// # 为什么用毫秒而不是秒
///
/// 淘汰顺序按 `created_at` 排。秒级精度下，
/// 同一个会话里写的一批规则时间戳**完全相同**，
/// 淘汰顺序就变成不确定的——测试里表现为"最旧的没被淘汰"。
///
/// 毫秒精度让顺序稳定，且对 SQLite 的 INTEGER 毫无压力。
fn now_millis() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// 余弦相似度。
///
/// 向量长度不一致时按较短的那个算——
/// 维度不匹配说明存的是旧 embedding，那种情况下返回 0
/// （"不相似"）比返回垃圾数字安全。
fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.is_empty() || b.is_empty() || a.len() != b.len() {
        return 0.0;
    }

    let mut dot = 0.0f32;
    let mut norm_a = 0.0f32;
    let mut norm_b = 0.0f32;
    for (x, y) in a.iter().zip(b.iter()) {
        dot += x * y;
        norm_a += x * x;
        norm_b += y * y;
    }

    if norm_a == 0.0 || norm_b == 0.0 {
        return 0.0;
    }

    dot / (norm_a.sqrt() * norm_b.sqrt())
}

impl StrategyRuleStore {
    /// 打开（或创建）策略规则库。
    pub fn open(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let conn = Connection::open(path)?;
        Self::init_schema(&conn)?;
        Ok(Self {
            conn: std::sync::Mutex::new(conn),
        })
    }

    /// 建表。
    pub fn init_schema(conn: &Connection) -> anyhow::Result<()> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS strategy_rules (
                id TEXT PRIMARY KEY,
                agent_name TEXT NOT NULL,
                rule TEXT NOT NULL,
                scope TEXT NOT NULL,
                -- 被本条取代的旧规则 id。
                --
                -- 旧规则**不删除**，只是标记——保留历史才能回答
                -- 「这条规则是怎么演化的」。
                supersedes TEXT,
                -- 本条取代了谁（由 add/update 时回填）。
                superseded_by TEXT,
                embedding_text TEXT NOT NULL,
                embedding TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_strategy_rules_agent
                ON strategy_rules(agent_name);
            CREATE INDEX IF NOT EXISTS idx_strategy_rules_superseded
                ON strategy_rules(superseded_by);",
        )?;
        Ok(())
    }

    /// 加一条规则。
    ///
    /// 超过上限时淘汰最旧的。
    pub fn add(&self, id: &str, rule: &StrategyRule, embedding: &[f32]) -> anyhow::Result<()> {
        let embedding_json = serde_json::to_string(embedding)?;
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("strategy rule store mutex poisoned"))?;

        conn.execute(
            "INSERT INTO strategy_rules
                (id, agent_name, rule, scope, supersedes, superseded_by,
                 embedding_text, embedding, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7, ?8)",
            rusqlite::params![
                id,
                rule.agent_name,
                rule.rule,
                rule.scope,
                rule.supersedes,
                rule.to_embedding_text(),
                embedding_json,
                now_millis(),
            ],
        )?;

        // 淘汰过期的与超量的。
        Self::prune(&conn)?;

        Ok(())
    }

    /// 标记一条规则被取代。
    pub fn mark_superseded(&self, old_id: &str, new_id: &str) -> anyhow::Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("strategy rule store mutex poisoned"))?;

        conn.execute(
            "UPDATE strategy_rules SET superseded_by = ?2 WHERE id = ?1",
            rusqlite::params![old_id, new_id],
        )?;

        Ok(())
    }

    /// 删除一条规则。
    ///
    /// 用于 `Delete` 决策——那条规则**已过时**，留着只会污染 prompt。
    pub fn remove(&self, id: &str) -> anyhow::Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("strategy rule store mutex poisoned"))?;

        conn.execute(
            "DELETE FROM strategy_rules WHERE id = ?1",
            rusqlite::params![id],
        )?;

        Ok(())
    }

    /// 按向量相似度找同 agent 的近邻规则。
    ///
    /// 返回 `(相似度, 规则)`，按相似度降序。
    ///
    /// # 为什么自己算余弦相似度
    ///
    /// `task_memories` 用的是 sqlite-vec，但这里**故意不用**：
    /// sqlite-vec 的向量索引是**近似**最近邻（ANN），排序不保证精确；
    /// 而冲突判定要求"够相似的才给 LLM 看"——用近似结果会漏掉
    /// 恰好卡在阈值边界上的那条规则。
    ///
    /// 规则数量有上限（`MAX_STRATEGY_RULES = 50`），
    /// 全量算余弦的成本可以忽略。
    pub fn similar_rules(
        &self,
        agent_name: &str,
        query_embedding: &[f32],
        top_k: usize,
    ) -> anyhow::Result<Vec<(f32, StrategyRule)>> {
        if top_k == 0 {
            return Ok(Vec::new());
        }

        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("strategy rule store mutex poisoned"))?;

        let mut stmt = conn.prepare(
            "SELECT id, agent_name, rule, scope, supersedes, embedding
             FROM strategy_rules
             WHERE agent_name = ?1 AND superseded_by IS NULL",
        )?;

        let mut scored: Vec<(f32, StrategyRule)> = Vec::new();
        let rows = stmt.query_map(rusqlite::params![agent_name], |row| {
            let embedding_json: String = row.get(5)?;
            Ok((
                row.get::<_, String>(0)?,
                StrategyRule {
                    id: None,
                    agent_name: row.get(1)?,
                    rule: row.get(2)?,
                    scope: row.get(3)?,
                    supersedes: row.get::<_, Option<String>>(4)?,
                },
                embedding_json,
            ))
        })?;

        for row in rows {
            let (id, rule, embedding_json) = row?;
            let stored: Vec<f32> = serde_json::from_str(&embedding_json)?;
            let score = cosine_similarity(query_embedding, &stored);
            scored.push((
                score,
                StrategyRule {
                    id: Some(id),
                    ..rule
                },
            ));
        }

        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(top_k);

        Ok(scored)
    }

    /// 按 agent 取**生效**的规则。
    ///
    /// "生效"= 没被取代（`superseded_by IS NULL`）且没过期。
    ///
    /// # 为什么不返回全部
    ///
    /// 被取代的规则不该再注入——它已经被更准确的版本替代了。
    /// 注入两条矛盾版本的规则，比只注入旧的更糟。
    pub fn active_rules(&self, agent_name: &str) -> anyhow::Result<Vec<StrategyRule>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("strategy rule store mutex poisoned"))?;

        let cutoff = now_millis() - STRATEGY_RULE_TTL_DAYS * 24 * 3600 * 1000;

        let mut stmt = conn.prepare(
            "SELECT id, agent_name, rule, scope, supersedes
             FROM strategy_rules
             WHERE agent_name = ?1
               AND superseded_by IS NULL
               AND created_at >= ?2
             ORDER BY created_at DESC, id",
        )?;

        let rows = stmt
            .query_map(rusqlite::params![agent_name, cutoff], |row| {
                Ok(StrategyRule {
                    id: Some(row.get::<_, String>(0)?),
                    agent_name: row.get(1)?,
                    rule: row.get(2)?,
                    scope: row.get(3)?,
                    supersedes: row.get::<_, Option<String>>(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(rows)
    }

    /// 按 id 取一条规则。
    pub fn get(&self, id: &str) -> anyhow::Result<Option<StrategyRule>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("strategy rule store mutex poisoned"))?;

        let rule = conn
            .query_row(
                "SELECT id, agent_name, rule, scope, supersedes FROM strategy_rules WHERE id = ?1",
                rusqlite::params![id],
                |row| {
                    Ok(StrategyRule {
                        id: Some(row.get::<_, String>(0)?),
                        agent_name: row.get(1)?,
                        rule: row.get(2)?,
                        scope: row.get(3)?,
                        // `supersedes` 可为 NULL——`row.get::<_, Option<String>>`
                        // 才能读出来。直接 `row.get::<_, String>` 会在
                        // NULL 上报 "Invalid column type Null"。
                        supersedes: row.get::<_, Option<String>>(4)?,
                    })
                },
            )
            .optional()?;

        Ok(rule)
    }

    /// 规则总数（含被取代的）。
    pub fn count(&self) -> anyhow::Result<usize> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("strategy rule store mutex poisoned"))?;

        let count: i64 =
            conn.query_row("SELECT COUNT(*) FROM strategy_rules", [], |row| row.get(0))?;

        Ok(count as usize)
    }

    /// 淘汰：先删过期的，再按上限删最旧的。
    fn prune(conn: &Connection) -> anyhow::Result<()> {
        let cutoff = now_millis() - STRATEGY_RULE_TTL_DAYS * 24 * 3600 * 1000;

        // 过期的一律删——过期的规则会**改变行为**，不能只是"排在后面"。
        conn.execute(
            "DELETE FROM strategy_rules WHERE created_at < ?1",
            rusqlite::params![cutoff],
        )?;

        // 超量的按创建时间从旧到新删。
        conn.execute(
            "DELETE FROM strategy_rules
             WHERE id IN (
                 SELECT id FROM strategy_rules
                 ORDER BY created_at DESC, id
                 LIMIT -1 OFFSET ?1
             )",
            rusqlite::params![MAX_STRATEGY_RULES as i64],
        )?;

        Ok(())
    }
}
