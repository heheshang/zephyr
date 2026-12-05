//! 进程内任务存储。
//!
//! 用 `HashMap` + `Mutex` 实现 [`TaskStore`](super::TaskStore)，适合开发、
//! 演示与单元测试。进程退出即丢数据，生产环境应换成持久化实现。

use std::{collections::HashMap, sync::Mutex};

use super::TaskStore;
use crate::a2a::types::Task;

/// 进程内任务存储。
#[derive(Debug, Default)]
pub struct InMemoryTaskStore {
    tasks: Mutex<HashMap<String, Task>>,
}

impl InMemoryTaskStore {
    /// 创建一个空的存储。
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait::async_trait]
impl TaskStore for InMemoryTaskStore {
    async fn get(&self, task_id: &str) -> Option<Task> {
        self.tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(task_id)
            .cloned()
    }

    async fn list_by_context(&self, context_id: &str) -> Vec<Task> {
        self.tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .filter(|task| task.context_id.as_deref() == Some(context_id))
            .cloned()
            .collect()
    }

    async fn save(&self, task: Task) -> anyhow::Result<()> {
        self.tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(task.id.clone(), task);
        Ok(())
    }

    async fn list_all(&self) -> Vec<Task> {
        self.tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .cloned()
            .collect()
    }

    async fn remove(&self, task_id: &str) -> anyhow::Result<()> {
        self.tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(task_id);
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
    async fn in_memory_store_roundtrips_tasks() {
        let store = InMemoryTaskStore::new();
        let mut task = Task::new_submitted(Some("ctx".into()));
        task.history.push(message("hello"));

        store.save(task.clone()).await.unwrap();

        let fetched = store.get(&task.id).await.unwrap();
        assert_eq!(fetched.id, task.id);
        assert_eq!(fetched.history.len(), 1);

        let by_context = store.list_by_context("ctx").await;
        assert_eq!(by_context.len(), 1);

        store.remove(&task.id).await.unwrap();
        assert!(store.get(&task.id).await.is_none());
    }
}
