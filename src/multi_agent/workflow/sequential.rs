use std::sync::Arc;

use crate::{
    agent::{
        context::ExecutionContext,
        model::AgentResult,
    },
    multi_agent::{
        node::AgentNode,
        workflow::run_chain,
    },
};

/// 顺序工作流：把一串 agent 依次跑一遍，前一个的输出接给后一个。
///
/// # 语义
///
/// ```text
///   user_input ──▶ agent[0] ──▶ agent[1] ──▶ ... ──▶ agent[n]
///                     │            │
///
///                     └── 用户输入只给 agent[0]，其余节点"继续"
/// ```
///
/// 链式执行的细节见 [`run_chain`]。
pub struct SequentialWorkflow {
    name: String,
    agents: Vec<Arc<dyn AgentNode>>,
}

impl SequentialWorkflow {
    pub fn new(agents: Vec<Arc<dyn AgentNode>>) -> Self {
        Self {
            name: "sequential_workflow".to_owned(),
            agents,
        }
    }

    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

#[async_trait::async_trait]
impl AgentNode for SequentialWorkflow {
    fn name(&self) -> &str {
        &self.name
    }

    async fn execute(
        &self,
        user_input: Option<String>,
        context: ExecutionContext,
    ) -> anyhow::Result<AgentResult<serde_json::Value>> {
        if self.agents.is_empty() {
            anyhow::bail!("SequentialWorkflow '{}' has no agents", self.name);
        }

        run_chain(&self.agents, user_input, context).await
    }
}
