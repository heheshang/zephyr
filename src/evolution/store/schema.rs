//! 建表、迁移与索引。

use rusqlite::Connection;

pub(super) fn init_schema(conn: &Connection) -> anyhow::Result<()> {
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
