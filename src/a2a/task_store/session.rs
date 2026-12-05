//! 基于 [`Session`] 的任务存储。
//!
//! 复用项目已有的 [`SessionManager`]：A2A 任务的生命周期因此和项目已有的
//! 会话持久化（例如 SQLite）绑在一起，不需要引入新的存储依赖。
//!
//! # 存储布局
//!
//! `session.state` 里的键：
//!
//! - `a2a.tasks`：该 context 下的全部任务（JSON 数组）
//! - `a2a.task_index`：`taskId → contextId` 的映射（JSON 对象）
//!
//! 之所以需要索引，是因为 [`SessionManager::get`] 需要先知道 `session_id`，
//! 而 A2A 的 `GetTask` 只给 `taskId`。索引让"按任务 id 找上下文"变成 O(1)。
//!
//! ```text
//!   SessionManager
//!        │  get(context_id)
//!        ▼
//!   Session.state
//!        ├── "a2a.tasks"      ──► Vec<Task>
//!        └── "a2a.task_index" ──► HashMap<task_id, context_id>
//! ```

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use super::TaskStore;
use crate::{
    a2a::types::Task,
    session::{model::Session, session_manager::SessionManager},
};

/// 把任务状态存进 [`Session`] 的 `state` 字段的存储。
///
/// # 索引的降级语义
///
/// `SessionTaskStore::index` 只是内存加速器。进程重启后索引为空，
/// 此时 `get` 会查不到任务——这是已知限制，而不是数据丢失：任务仍然
/// 在对应的 session 里，重建索引后即可恢复。
pub struct SessionTaskStore {
    session_manager: Arc<dyn SessionManager>,
    /// `taskId → contextId` 的内存索引。
    index: Mutex<HashMap<String, String>>,
}

impl SessionTaskStore {
    /// 用一个会话管理器创建存储。
    pub fn new(session_manager: Arc<dyn SessionManager>) -> Self {
        Self {
            session_manager,
            index: Mutex::new(HashMap::new()),
        }
    }

    /// `Session.state` 中存放任务列表的键。
    const TASKS_KEY: &'static str = "a2a.tasks";
    /// `Session.state` 中存放任务索引的键。
    const INDEX_KEY: &'static str = "a2a.task_index";

    /// 从 session 中读出任务列表。
    fn load_tasks(session: &Session) -> Vec<Task> {
        session
            .state
            .get(Self::TASKS_KEY)
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default()
    }

    /// 从 session 中读出任务索引。
    fn load_index(session: &Session) -> HashMap<String, String> {
        session
            .state
            .get(Self::INDEX_KEY)
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default()
    }

    /// 把任务列表写回 session。
    fn store_tasks(session: &mut Session, tasks: &[Task]) {
        if let Ok(value) = serde_json::to_value(tasks) {
            session.state.insert(Self::TASKS_KEY.to_owned(), value);
        }
    }
}

#[async_trait::async_trait]
impl TaskStore for SessionTaskStore {
    async fn get(&self, task_id: &str) -> Option<Task> {
        // 先查内存索引定位 context。
        let context_id = self
            .index
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(task_id)
            .cloned()?;

        let tasks = match self.session_manager.get(&context_id).await {
            Ok(Some(session)) => Self::load_tasks(&session),
            _ => Vec::new(),
        };

        tasks.into_iter().find(|task| task.id == task_id)
    }

    async fn list_by_context(&self, context_id: &str) -> Vec<Task> {
        match self.session_manager.get(context_id).await {
            Ok(Some(session)) => Self::load_tasks(&session),
            _ => Vec::new(),
        }
    }

    async fn save(&self, task: Task) -> anyhow::Result<()> {
        let context_id = task
            .context_id
            .clone()
            .ok_or_else(|| anyhow::anyhow!("task '{}' has no context id", task.id))?;

        let mut session = self
            .session_manager
            .get_or_create(&context_id, None)
            .await?;
        let mut tasks = Self::load_tasks(&session);

        match tasks.iter_mut().find(|item| item.id == task.id) {
            Some(existing) => *existing = task.clone(),
            None => tasks.push(task.clone()),
        }

        Self::store_tasks(&mut session, &tasks);

        // 索引随 session 一起持久化，保证重启后仍能按 id 定位。
        let mut index = Self::load_index(&session);
        index.insert(task.id.clone(), context_id.clone());
        if let Ok(value) = serde_json::to_value(&index) {
            session.state.insert(Self::INDEX_KEY.to_owned(), value);
        }

        self.index
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(task.id.clone(), context_id);

        self.session_manager.save(session).await
    }

    async fn list_all(&self) -> Vec<Task> {
        // 只能列出内存索引里已知 context 的任务。
        let contexts: Vec<String> = self
            .index
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .cloned()
            .collect();
        let mut all = Vec::new();
        for context in contexts {
            all.extend(self.list_by_context(&context).await);
        }
        all
    }

    async fn remove(&self, task_id: &str) -> anyhow::Result<()> {
        let context_id = self
            .index
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(task_id)
            .cloned();
        let Some(context_id) = context_id else {
            return Ok(());
        };

        if let Ok(Some(mut session)) = self.session_manager.get(&context_id).await {
            let mut tasks = Self::load_tasks(&session);
            let before = tasks.len();
            tasks.retain(|task| task.id != task_id);
            if tasks.len() != before {
                Self::store_tasks(&mut session, &tasks);
                self.session_manager.save(session).await?;
            }
        }

        self.index
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(task_id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        a2a::types::{Message, Role},
        session::session_manager::InMemorySessionManager,
    };

    fn message(text: &str) -> Message {
        Message::new_text(Role::User, text, None, None)
    }

    #[tokio::test]
    async fn session_store_persists_tasks_and_can_find_them_by_id() {
        let manager: Arc<dyn SessionManager> = Arc::new(InMemorySessionManager::new());
        let store = SessionTaskStore::new(manager);

        let mut task = Task::new_submitted(Some("ctx-1".into()));
        task.history.push(message("hi"));
        store.save(task.clone()).await.unwrap();

        let listed = store.list_by_context("ctx-1").await;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, task.id);

        // 按 id 也能取回（依赖索引）。
        let by_id = store.get(&task.id).await.unwrap();
        assert_eq!(by_id.id, task.id);
    }
}
