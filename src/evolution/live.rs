//! 热替换：在不重启进程的情况下，把生效基因组换成一棵新的 agent 树。
//!
//! ```text
//!   baseline（启动树，永不修改）
//!        │  apply(genome, session_manager)
//!        ▼
//!   LiveSnapshot { generation, root, agents }
//!        ▲
//!        │ RwLock 原子替换
//!   读路径：每个回合/任务开始时取一次
//! ```
//!
//! 回合内固定快照：已经开始的任务不会在中途换版本；新回合自动用新版本。

use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

use crate::{agent::model::Agent, session::session_manager::SessionManager};

use super::{genome::Genome, store::EvolutionStore};

#[derive(Clone)]
pub struct LiveSnapshot {
    pub generation: u64,
    pub genome_id: String,
    pub genome: Genome,
    pub root: Arc<Agent>,
    pub agents: HashMap<String, Arc<Agent>>,
}

pub struct LiveTree {
    baseline: Arc<Agent>,
    session_manager: Arc<dyn SessionManager>,
    store: Option<Arc<EvolutionStore>>,
    current: RwLock<Arc<LiveSnapshot>>,
}

impl LiveTree {
    pub fn new(
        baseline: Arc<Agent>,
        session_manager: Arc<dyn SessionManager>,
        store: Option<Arc<EvolutionStore>>,
    ) -> anyhow::Result<Self> {
        let mut genome = Genome::from_tree(&baseline);
        if let Some(store) = &store {
            store.save_genome(&genome)?;
            if let Some(active) = store.active_genome()? {
                // 工具箱 / agent 拓扑可能在两次启动之间变化；
                // 失效的历史基因组不能阻止应用启动。
                if let Err(error) = active.validate(&baseline) {
                    tracing::warn!(
                        "active genome '{}' is no longer valid: {error:#}; falling back to genesis",
                        active.id
                    );
                    store.activate(&genome)?;
                } else {
                    genome = active;
                }
            } else {
                store.activate(&genome)?;
            }
        }
        let snapshot = Self::build_snapshot(&baseline, &session_manager, genome)?;
        Ok(Self {
            baseline,
            session_manager,
            store,
            current: RwLock::new(Arc::new(snapshot)),
        })
    }

    /// 启动时的基线树。进化实验必须从它派生，保证变量隔离。
    pub fn baseline(&self) -> Arc<Agent> {
        self.baseline.clone()
    }

    pub fn current(&self) -> Arc<LiveSnapshot> {
        self.current
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// 从仓库加载生效版本；有更新才重建。
    pub fn refresh(&self) -> anyhow::Result<bool> {
        let Some(store) = &self.store else {
            return Ok(false);
        };
        let Some(genome) = store.active_genome()? else {
            return Ok(false);
        };
        if genome.generation <= self.current().generation {
            return Ok(false);
        }
        self.install(genome)?;
        Ok(true)
    }

    /// 把一个基因组提升为生效版本，并立即切换。
    pub fn activate(&self, genome: &Genome) -> anyhow::Result<u64> {
        genome.validate(&self.baseline)?;
        if let Some(store) = &self.store {
            store.save_genome(genome)?;
            store.activate(genome)?;
        }
        self.install(genome.clone())?;
        Ok(genome.generation)
    }

    /// 回滚到指定历史版本。
    ///
    /// 回滚本身也是一次新激活：代数继续递增，历史只增不减，
    /// 否则后续进化会与旧代数冲突。
    pub fn rollback(&self, genome: &Genome) -> anyhow::Result<u64> {
        let current = self.current();
        let mut restored = genome.clone();
        restored.generation = current.generation + 1;
        restored.parent_id = Some(current.genome_id.clone());
        restored.created_at = chrono::Utc::now().to_rfc3339();
        restored.rationale = format!(
            "rollback to generation {} ({})",
            genome.generation, genome.id
        );
        restored.id = format!(
            "g{}-rollback-{}",
            restored.generation,
            restored.fingerprint()
        );
        self.activate(&restored)?;
        Ok(restored.generation)
    }

    fn install(&self, genome: Genome) -> anyhow::Result<()> {
        let snapshot = Self::build_snapshot(&self.baseline, &self.session_manager, genome)?;
        *self
            .current
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Arc::new(snapshot);
        Ok(())
    }

    fn build_snapshot(
        baseline: &Arc<Agent>,
        session_manager: &Arc<dyn SessionManager>,
        genome: Genome,
    ) -> anyhow::Result<LiveSnapshot> {
        genome.validate(baseline)?;
        let root = genome.apply(baseline, Some(session_manager.clone()))?;
        let agents = Genome::index(&root);
        Ok(LiveSnapshot {
            generation: genome.generation,
            genome_id: genome.id.clone(),
            genome,
            root,
            agents,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{session::session_manager::InMemorySessionManager, tool::ToolBox};

    fn tree() -> Arc<Agent> {
        Arc::new(
            Agent::new(
                "m".to_owned(),
                vec!["root".to_owned()],
                Arc::new(ToolBox::new()),
            )
            .with_name("assistant".to_owned()),
        )
    }

    #[test]
    fn activation_swaps_the_tree_without_mutating_the_baseline() -> anyhow::Result<()> {
        let baseline = tree();
        let live = LiveTree::new(
            baseline.clone(),
            Arc::new(InMemorySessionManager::new()),
            None,
        )?;
        assert_eq!(live.current().root.instructions(), &["root".to_owned()]);

        let mut genome = live.current().genome.clone();
        genome.generation = 1;
        genome.id = "g1".to_owned();
        genome.agents.get_mut("assistant").unwrap().instructions = vec!["evolved".to_owned()];
        live.activate(&genome)?;

        assert_eq!(live.current().root.instructions(), &["evolved".to_owned()]);
        assert_eq!(baseline.instructions(), &["root".to_owned()]);
        Ok(())
    }

    #[test]
    fn live_tree_keeps_the_shared_session_manager() -> anyhow::Result<()> {
        let baseline = tree();
        let manager: Arc<dyn SessionManager> = Arc::new(InMemorySessionManager::new());
        let live = LiveTree::new(baseline, manager.clone(), None)?;
        assert!(Arc::ptr_eq(live.current().root.session_manager(), &manager));
        Ok(())
    }
}
