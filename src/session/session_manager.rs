use std::{collections::HashMap, sync::Mutex};

use crate::session::model::Session;

/// 会话存储：agent 的对话历史按 `session_id` 存取。
///
/// # 为什么是 trait
///
/// agent 只依赖这个契约，不关心会话存在内存里、SQLite 里还是 Redis 里。
/// A2A 服务端复用根助手的 `session_manager`，因此外部系统的对话与
/// 终端里的对话能共享上下文。
#[async_trait::async_trait]
pub trait SessionManager: Send + Sync {
    /// 新建会话。会话已存在时报错。
    async fn create(&self, session_id: &str, user_id: Option<&str>) -> anyhow::Result<Session>;

    /// 读会话。不存在返回 `Ok(None)`。
    async fn get(&self, session_id: &str) -> anyhow::Result<Option<Session>>;

    /// 保存会话（覆盖同 id 的旧版本）。
    async fn save(&self, session: Session) -> anyhow::Result<()>;

    /// 读会话，不存在就新建。
    async fn get_or_create(
        &self,
        session_id: &str,
        user_id: Option<&str>,
    ) -> anyhow::Result<Session>;
}

/// 内存会话存储：进程重启即丢失，适合单进程运行与测试。
pub struct InMemorySessionManager {
    sessions: Mutex<HashMap<String, Session>>,
}

impl InMemorySessionManager {
    pub fn new() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
        }
    }

    /// 加锁。
    ///
    /// # 为什么不 `unwrap`
    ///
    /// 锁中毒（poisoned）意味着某个持有者 panic 了。此时直接 panic 会把
    /// 一次偶发故障放大成整个进程崩溃，而且栈信息指向的是这里，
    /// 真正的肇因反而被淹没。返回错误让调用方决定怎么办——
    /// 内存存储是可选能力，失败时降级比崩溃好。
    fn lock(&self) -> anyhow::Result<std::sync::MutexGuard<'_, HashMap<String, Session>>> {
        self.sessions
            .lock()
            .map_err(|_| anyhow::anyhow!("session manager mutex poisoned"))
    }
}

impl Default for InMemorySessionManager {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl SessionManager for InMemorySessionManager {
    async fn create(&self, session_id: &str, user_id: Option<&str>) -> anyhow::Result<Session> {
        let mut guard = self.lock()?;
        match guard.entry(session_id.to_owned()) {
            std::collections::hash_map::Entry::Occupied(_) => {
                anyhow::bail!("session already exists: {session_id}")
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                let session = Session::new(session_id.to_owned(), user_id.map(str::to_owned));
                entry.insert(session.clone());
                Ok(session)
            }
        }
    }

    async fn get(&self, session_id: &str) -> anyhow::Result<Option<Session>> {
        Ok(self.lock()?.get(session_id).cloned())
    }

    async fn save(&self, session: Session) -> anyhow::Result<()> {
        let mut guard = self.lock()?;
        guard.insert(session.session_id.clone(), session);
        Ok(())
    }

    async fn get_or_create(
        &self,
        session_id: &str,
        user_id: Option<&str>,
    ) -> anyhow::Result<Session> {
        let mut guard = self.lock()?;
        let session = guard
            .entry(session_id.to_owned())
            .or_insert_with(|| Session::new(session_id.to_owned(), user_id.map(str::to_owned)))
            .clone();
        Ok(session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn get_or_create_creates_then_reuses() -> anyhow::Result<()> {
        let manager = InMemorySessionManager::new();

        let first = manager.get_or_create("s1", None).await?;
        assert_eq!(first.session_id, "s1");

        // 再取一次应当拿到同一份会话（事件被保留）。
        let mut second = manager.get_or_create("s1", None).await?;
        second.add_event(crate::conversation::AgentEvent::new(
            "e1".to_owned(),
            "assistant".to_owned(),
            vec![],
        ));
        manager.save(second.clone()).await?;

        let third = manager.get_or_create("s1", None).await?;
        assert_eq!(third.events.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn create_rejects_a_duplicate_id() {
        let manager = InMemorySessionManager::new();
        manager.create("s1", None).await.unwrap();

        let err = manager.create("s1", None).await.unwrap_err();
        assert!(err.to_string().contains("already exists"));
    }
}
