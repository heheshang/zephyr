//! SQLite 任务存储。
//!
//! A2A 的 `contextId` 要跨进程、跨重启保持一致：客户端在第二天用同一个
//! `contextId` 续接任务时，服务端必须还能查到它。`InMemoryTaskStore`
//! 满足不了这一点，所以这里把 `Task` 序列化成 JSON 落 SQLite。
//!
//! 表结构只保留查询需要的列：
//!
//! - `id`：主键；
//! - `context_id`：按上下文列表查询；
//! - `data`：完整 JSON；
//! - `updated_at`：排障用。

use std::sync::{Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension, params};

use super::TaskStore;
use crate::a2a::types::Task;

/// SQLite 任务存储。
pub struct SqliteTaskStore {
    conn: Mutex<Connection>,
}

impl SqliteTaskStore {
    /// 打开（并在必要时创建）任务库。
    pub fn open(path: &str) -> anyhow::Result<Self> {
        let conn = Connection::open(path)?;
        Self::init_schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn init_schema(conn: &Connection) -> anyhow::Result<()> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS a2a_tasks (
                id TEXT PRIMARY KEY,
                context_id TEXT,
                data TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_a2a_tasks_context
                ON a2a_tasks(context_id);",
        )?;
        Ok(())
    }

    fn lock(&self) -> anyhow::Result<MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| anyhow::anyhow!("A2A task store mutex poisoned"))
    }

    fn load(conn: &Connection, task_id: &str) -> anyhow::Result<Option<Task>> {
        let data: Option<String> = conn
            .query_row(
                "SELECT data FROM a2a_tasks WHERE id = ?1",
                params![task_id],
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
impl TaskStore for SqliteTaskStore {
    async fn get(&self, task_id: &str) -> Option<Task> {
        let conn = self.lock().ok()?;
        match Self::load(&conn, task_id) {
            Ok(task) => task,
            Err(error) => {
                tracing::warn!("failed to load A2A task {task_id}: {error}");
                None
            }
        }
    }

    async fn list_by_context(&self, context_id: &str) -> Vec<Task> {
        let Ok(conn) = self.lock() else {
            return Vec::new();
        };
        let result = (|| -> anyhow::Result<Vec<Task>> {
            let mut statement = conn.prepare("SELECT data FROM a2a_tasks WHERE context_id = ?1")?;
            let rows = statement.query_map(params![context_id], |row| row.get::<_, String>(0))?;

            let mut tasks = Vec::new();
            for row in rows {
                tasks.push(serde_json::from_str(&row?)?);
            }
            Ok(tasks)
        })();

        match result {
            Ok(tasks) => tasks,
            Err(error) => {
                tracing::warn!("failed to list A2A tasks for context {context_id}: {error}");
                Vec::new()
            }
        }
    }

    async fn save(&self, task: Task) -> anyhow::Result<()> {
        let data = serde_json::to_string(&task)?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO a2a_tasks (id, context_id, data, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET
                 context_id = excluded.context_id,
                 data = excluded.data,
                 updated_at = excluded.updated_at",
            params![
                task.id,
                task.context_id,
                data,
                chrono::Utc::now().to_rfc3339()
            ],
        )?;
        Ok(())
    }

    async fn list_all(&self) -> Vec<Task> {
        let Ok(conn) = self.lock() else {
            return Vec::new();
        };
        let result = (|| -> anyhow::Result<Vec<Task>> {
            let mut statement = conn.prepare("SELECT data FROM a2a_tasks")?;
            let rows = statement.query_map([], |row| row.get::<_, String>(0))?;

            let mut tasks = Vec::new();
            for row in rows {
                tasks.push(serde_json::from_str(&row?)?);
            }
            Ok(tasks)
        })();

        match result {
            Ok(tasks) => tasks,
            Err(error) => {
                tracing::warn!("failed to list all A2A tasks: {error}");
                Vec::new()
            }
        }
    }

    async fn remove(&self, task_id: &str) -> anyhow::Result<()> {
        let conn = self.lock()?;
        conn.execute("DELETE FROM a2a_tasks WHERE id = ?1", params![task_id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::a2a::types::{Message, Role};

    fn message(text: &str) -> Message {
        Message::new_text(Role::User, text, None, None)
    }

    #[tokio::test]
    async fn tasks_round_trip_through_sqlite() -> anyhow::Result<()> {
        let store = SqliteTaskStore::open(":memory:")?;
        let mut task = Task::new_submitted(Some("ctx".to_owned()));
        task.history.push(message("hello"));

        store.save(task.clone()).await?;

        let loaded = store.get(&task.id).await.expect("task must exist");
        assert_eq!(loaded.id, task.id);
        assert_eq!(loaded.history.len(), 1);
        assert_eq!(store.list_by_context("ctx").await.len(), 1);
        assert_eq!(store.list_all().await.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn tasks_survive_reopening_the_database() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("tasks.db");
        let path = path.to_str().expect("utf-8 path");

        let task_id = {
            let store = SqliteTaskStore::open(path)?;
            let mut task = Task::new_submitted(Some("ctx".to_owned()));
            task.history.push(message("persist me"));
            let id = task.id.clone();
            store.save(task).await?;
            id
        };

        let reopened = SqliteTaskStore::open(path)?;
        let task = reopened.get(&task_id).await.expect("task must survive");
        assert_eq!(task.history.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn remove_deletes_the_task() -> anyhow::Result<()> {
        let store = SqliteTaskStore::open(":memory:")?;
        let task = Task::new_submitted(Some("ctx".to_owned()));
        store.save(task.clone()).await?;

        store.remove(&task.id).await?;
        assert!(store.get(&task.id).await.is_none());
        Ok(())
    }
}
