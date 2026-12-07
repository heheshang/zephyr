//! SQLite 会话存储。
//!
//! # 为什么需要它
//!
//! `InMemorySessionManager` 在进程退出时丢掉全部对话历史。对终端 REPL
//! 来说，这意味着每次重启都从零开始；对 A2A 服务端来说，客户端按
//! `contextId` 续接任务时会发现上下文凭空消失。
//!
//! 这里把整个 `Session` 序列化成 JSON 落 SQLite：
//!
//! - 表结构极简，只有 `session_id` / `data` / `updated_at`；
//! - 读写路径与内存实现完全一致（同一个 `SessionManager` trait）；
//! - 损坏的 JSON 会返回错误，而不是静默当成空会话——静默丢历史比报错更糟。
//!
//! # 并发
//!
//! 与项目里其它 SQLite 存储一致，用 `Mutex<Connection>` 串行化访问。
//! 会话写入是短事务，本地 SQLite 的开销可以接受。

use std::sync::{Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension, params};

use crate::session::{model::Session, session_manager::SessionManager};

/// SQLite 会话存储。
pub struct SqliteSessionManager {
    conn: Mutex<Connection>,
}

impl SqliteSessionManager {
    /// 打开（并在必要时创建）会话库。
    pub fn open(path: &str) -> anyhow::Result<Self> {
        let conn = Connection::open(path)?;
        Self::init_schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn init_schema(conn: &Connection) -> anyhow::Result<()> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS sessions (
                session_id TEXT PRIMARY KEY,
                data TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );",
        )?;
        Ok(())
    }

    fn lock(&self) -> anyhow::Result<MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| anyhow::anyhow!("session store mutex poisoned"))
    }

    fn load(conn: &Connection, session_id: &str) -> anyhow::Result<Option<Session>> {
        let data: Option<String> = conn
            .query_row(
                "SELECT data FROM sessions WHERE session_id = ?1",
                params![session_id],
                |row| row.get(0),
            )
            .optional()?;

        match data {
            Some(data) => Ok(Some(serde_json::from_str(&data)?)),
            None => Ok(None),
        }
    }
}

#[async_trait::async_trait]
impl SessionManager for SqliteSessionManager {
    async fn create(&self, session_id: &str, user_id: Option<&str>) -> anyhow::Result<Session> {
        let session = Session::new(session_id.to_owned(), user_id.map(str::to_owned));
        let data = serde_json::to_string(&session)?;
        let conn = self.lock()?;

        let inserted = conn.execute(
            "INSERT OR IGNORE INTO sessions (session_id, data, updated_at)
             VALUES (?1, ?2, ?3)",
            params![session_id, data, session.updated_at.to_rfc3339()],
        )?;

        if inserted == 0 {
            anyhow::bail!("session already exists: {session_id}");
        }
        Ok(session)
    }

    async fn get(&self, session_id: &str) -> anyhow::Result<Option<Session>> {
        let conn = self.lock()?;
        Self::load(&conn, session_id)
    }

    async fn save(&self, session: Session) -> anyhow::Result<()> {
        let data = serde_json::to_string(&session)?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO sessions (session_id, data, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(session_id) DO UPDATE SET
                 data = excluded.data,
                 updated_at = excluded.updated_at",
            params![session.session_id, data, session.updated_at.to_rfc3339()],
        )?;
        Ok(())
    }

    async fn get_or_create(
        &self,
        session_id: &str,
        user_id: Option<&str>,
    ) -> anyhow::Result<Session> {
        let conn = self.lock()?;
        if let Some(session) = Self::load(&conn, session_id)? {
            return Ok(session);
        }

        let session = Session::new(session_id.to_owned(), user_id.map(str::to_owned));
        let data = serde_json::to_string(&session)?;
        conn.execute(
            "INSERT OR IGNORE INTO sessions (session_id, data, updated_at)
             VALUES (?1, ?2, ?3)",
            params![session_id, data, session.updated_at.to_rfc3339()],
        )?;

        // 理论上同一把锁内不会竞态；这里重新读一次，保证返回的是
        // 真正落库的内容（而不是内存中的临时对象）。
        Self::load(&conn, session_id)?
            .ok_or_else(|| anyhow::anyhow!("session vanished after insert: {session_id}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::AgentEvent;

    #[tokio::test]
    async fn sessions_round_trip_through_sqlite() -> anyhow::Result<()> {
        let manager = SqliteSessionManager::open(":memory:")?;

        let mut session = manager.create("s1", Some("u1")).await?;
        session.add_event(AgentEvent::new("e1", "assistant", vec![]));
        manager.save(session).await?;

        let loaded = manager.get("s1").await?.expect("session must exist");
        assert_eq!(loaded.session_id, "s1");
        assert_eq!(loaded.user_id.as_deref(), Some("u1"));
        assert_eq!(loaded.events.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn create_rejects_a_duplicate_id() -> anyhow::Result<()> {
        let manager = SqliteSessionManager::open(":memory:")?;
        manager.create("s1", None).await?;

        let error = manager.create("s1", None).await.unwrap_err();
        assert!(error.to_string().contains("already exists"));
        Ok(())
    }

    #[tokio::test]
    async fn sessions_survive_reopening_the_database() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("sessions.db");
        let path = path.to_str().expect("utf-8 path");

        {
            let manager = SqliteSessionManager::open(path)?;
            let mut session = manager.create("persisted", None).await?;
            session.add_event(AgentEvent::new("e1", "user", vec![]));
            manager.save(session).await?;
        }

        let reopened = SqliteSessionManager::open(path)?;
        let session = reopened
            .get("persisted")
            .await?
            .expect("session must survive reopen");
        assert_eq!(session.events.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn all_session_fields_round_trip() -> anyhow::Result<()> {
        let manager = SqliteSessionManager::open(":memory:")?;
        let mut session = manager.create("s1", Some("u1")).await?;
        session.add_event(AgentEvent::new("e1", "user", vec![]));
        session.add_pending_tool_call(crate::session::model::PendingToolCall {
            tool_call_id: "call-1".to_owned(),
            name: "delete_file".to_owned(),
            arguments: "{}".to_owned(),
            confirmation_message: "confirm?".to_owned(),
        });
        session
            .state
            .insert("flag".to_owned(), serde_json::json!(true));
        let expected_updated_at = session.updated_at.to_rfc3339();
        manager.save(session).await?;

        let loaded = manager.get("s1").await?.expect("session must exist");
        assert_eq!(loaded.events.len(), 1);
        assert_eq!(loaded.pending_tool_calls.len(), 1);
        assert_eq!(loaded.state.get("flag"), Some(&serde_json::json!(true)));
        assert_eq!(loaded.updated_at.to_rfc3339(), expected_updated_at);

        // DB 里的排序列与序列化后的会话必须说同一时间，
        // 否则「按更新时间淘汰」会与 API 返回的值分叉。
        let stored: String = {
            let conn = manager.lock()?;
            conn.query_row(
                "SELECT updated_at FROM sessions WHERE session_id = ?1",
                params!["s1"],
                |row| row.get(0),
            )?
        };
        assert_eq!(stored, expected_updated_at);
        Ok(())
    }

    #[tokio::test]
    async fn corrupted_session_json_is_an_error() -> anyhow::Result<()> {
        let manager = SqliteSessionManager::open(":memory:")?;
        {
            let conn = manager.lock()?;
            conn.execute(
                "INSERT INTO sessions (session_id, data, updated_at) VALUES (?1, ?2, ?3)",
                params!["broken", "{not json", "2026-01-01T00:00:00Z"],
            )?;
        }

        assert!(
            manager.get("broken").await.is_err(),
            "损坏数据必须报错，不能静默当成空会话"
        );
        Ok(())
    }
}
