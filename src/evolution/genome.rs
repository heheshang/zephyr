//! 可进化基因组：一个 agent 树在六个维度上的完整状态。
//!
//! ```text
//!   Genome
//!   └── agents: BTreeMap<agent 名, AgentGenome>
//!         ├── instructions    提示词 / 回答准确率
//!         ├── model           模型替换
//!         ├── max_steps       响应时间 / 步数
//!         ├── max_tokens      token 使用量
//!         ├── temperature     行为稳定性
//!         ├── enabled_tools   工具调用准确率
//!         └── tool_chain      工具调用链路
//! ```
//!
//! Genome 是**纯数据**，不持有 `Agent`。应用时从基线树整树派生，
//! 保证除被替换的维度外，工具箱 / 观测器 / callback / 会话管理器完全一致。

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};

use serde::{Deserialize, Serialize};

use crate::constant::{FINAL_ANSWER_TOOL_NAME, TRANSFER_TOOL_NAME};
use crate::{
    agent::{
        model::Agent,
        tree::{AgentOverrides, derive_tree_with},
    },
    session::{cost::CostConfig, session_manager::SessionManager},
};

/// 控制流工具：不允许被工具策略禁用。
pub const PROTECTED_TOOLS: &[&str] = &[TRANSFER_TOOL_NAME, FINAL_ANSWER_TOOL_NAME];

/// 单个 agent 的进化基因。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AgentGenome {
    pub agent: String,
    pub instructions: Vec<String>,
    pub model: String,
    pub max_steps: usize,
    pub max_tokens: u64,
    #[serde(default)]
    pub temperature: Option<f32>,
    /// 该 agent 工具箱里**曾经可用**的全部工具。
    ///
    /// `enabled_tools` 可能因为策略被裁剪；这个字段保留完整集合，
    /// 让后续代可以把误删的工具加回来。
    #[serde(default)]
    pub available_tools: BTreeSet<String>,
    /// `None` 表示继承工具箱全部工具；`Some` 是显式白名单。
    #[serde(default)]
    pub enabled_tools: Option<BTreeSet<String>>,
    /// 首选工具链路（软约束）。
    #[serde(default)]
    pub tool_chain: Vec<String>,
    /// 进化**追加**的规则（原始提示词不在这里）。
    ///
    /// 显式记账是为了能**安全淘汰**——不能靠「跟基线逐字比对」来猜
    /// 哪些是进化加的：基线提示词被改过（比如用户手改了
    /// `src/app/prompts.rs`）时，比对会错位，
    /// 可能把原始提示词当成进化产物删掉——那等于删了 agent 的人格，
    /// 而门槛只看用例通过率，发现不了。
    ///
    /// 老数据没有这个字段（`serde(default)`），此时回退到基线比对。
    #[serde(default)]
    pub evolved_hints: Vec<String>,
}

impl AgentGenome {
    pub fn from_agent(agent: &Agent) -> Self {
        Self {
            agent: agent.name().to_owned(),
            instructions: agent.instructions().to_vec(),
            model: agent.model().to_owned(),
            max_steps: agent.max_steps(),
            max_tokens: agent
                .max_tokens()
                .unwrap_or_else(|| crate::env::env_u64(crate::constant::LLM_MAX_TOKENS_ENV, 2048)),
            temperature: agent.temperature(),
            available_tools: agent.toolbox().names().into_iter().collect(),
            enabled_tools: Some(agent.toolbox().names().into_iter().collect()),
            tool_chain: agent.tool_chain().to_vec(),
            // 基线基因组没有任何进化加的规则。
            evolved_hints: Vec::new(),
        }
    }
}

/// 一棵 agent 树的完整进化状态。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Genome {
    pub id: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    pub generation: u64,
    pub created_at: String,
    #[serde(default)]
    pub rationale: String,
    #[serde(default)]
    pub evidence: Vec<String>,
    /// 成本配置：上下文阈值 / 压缩 / 记忆 top_k / 工具结果压缩。
    #[serde(default)]
    pub cost: CostConfig,
    pub agents: BTreeMap<String, AgentGenome>,
}

impl Genome {
    /// 从启动时的基线树生成第 0 代基因组。
    pub fn from_tree(root: &Arc<Agent>) -> Self {
        let mut agents = BTreeMap::new();
        collect_agents(root, &mut agents);
        Self {
            id: "genesis".to_owned(),
            parent_id: None,
            generation: 0,
            created_at: chrono::Utc::now().to_rfc3339(),
            rationale: "initial genome captured from the assembled agent tree".to_owned(),
            evidence: Vec::new(),
            cost: CostConfig::default(),
            agents,
        }
    }

    /// 由当前基因组派生一个候选。调用方负责填写 id / rationale / evidence。
    pub fn fork(&self, generation: u64) -> Self {
        let mut genome = self.clone();
        genome.parent_id = Some(self.id.clone());
        genome.generation = generation;
        genome.created_at = chrono::Utc::now().to_rfc3339();
        genome.id = format!("g{generation}-{}", genome.fingerprint());
        genome
    }

    /// 内容指纹：用于候选去重与版本 id。
    pub fn fingerprint(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        serde_json::to_string(self)
            .unwrap_or_default()
            .hash(&mut hasher);
        hasher.finish()
    }

    /// 转成 `derive_tree_with` 需要的逐 agent 覆盖。
    pub fn overrides(&self) -> HashMap<String, AgentOverrides> {
        self.agents
            .iter()
            .map(|(name, gene)| {
                (
                    name.clone(),
                    AgentOverrides {
                        instructions: Some(gene.instructions.clone()),
                        model: Some(gene.model.clone()),
                        max_steps: Some(gene.max_steps),
                        max_tokens: Some(gene.max_tokens),
                        temperature: gene.temperature,
                        enabled_tools: gene.enabled_tools.clone(),
                        tool_chain: Some(gene.tool_chain.clone()),
                    },
                )
            })
            .collect()
    }

    /// 从基线树派生并应用本基因组。
    ///
    /// `session_manager = Some(...)` 用于热替换；实验/回放传 `None`，
    /// 让每个候选使用独立的会话，避免污染线上会话。
    pub fn apply(
        &self,
        baseline: &Arc<Agent>,
        session_manager: Option<Arc<dyn SessionManager>>,
    ) -> anyhow::Result<Arc<Agent>> {
        derive_tree_with(baseline, &self.overrides(), session_manager)
    }

    /// 把**评估隔离**规则应用到本基因组的每个 agent。
    ///
    /// 只改基因数据，不派生树——`apply_isolation` 在此之上做校验与派生。
    ///
    /// `enabled_tools` 是 `Option<BTreeSet>`：
    /// - `None` = 未限制（工具箱里的全部工具）
    /// - `Some(集)` = 白名单
    ///
    /// 两种情况语义不同，都要处理：
    /// - 基因组已有限制：取交集（既保留进化策略的禁用，也加上隔离）
    /// - 基因组没有限制：直接用隔离白名单——
    ///   这里若写成「None → 空集」，agent 一个工具都没有，评估直接失能。
    ///
    /// # 三条硬约束
    ///
    /// 1. **只留工具箱里真有的工具**——白名单里的 `reflection` 如果这个
    ///    agent 的工具箱里没有，留着会让 `validate` 报
    ///    "enables unknown tool"。
    /// 2. **受保护工具必须留下**（`PROTECTED_TOOLS`）——
    ///    `transfer_to_agent` / `final_answer` 不允许被禁用，
    ///    隔离也不能禁（否则 `validate` 报 "cannot disable protected tool"）。
    /// 3. **工具箱里一个工具都没有时不做限制**——保留 `None`
    ///    （= 未限制），否则 agent 连工具都没有，评估直接失能。
    pub fn apply_isolation_to_genes(
        &mut self,
        baseline: &Arc<Agent>,
        allowlist: &BTreeSet<String>,
    ) {
        let mut toolboxes: HashMap<String, BTreeSet<String>> = HashMap::new();
        collect_toolboxes(baseline, &mut toolboxes);

        for (name, gene) in self.agents.iter_mut() {
            let available = toolboxes.get(name).cloned().unwrap_or_default();

            // 工具箱里没有工具 → 保持「未限制」。
            // 这通常是子 agent 的工具箱本来就空（工具都在根节点上）。
            if available.is_empty() {
                continue;
            }

            // 白名单 ∩ 工具箱实际内容 ∪ 受保护工具。
            let mut allowed: BTreeSet<String> = available
                .iter()
                .filter(|tool| allowlist.contains(*tool))
                .cloned()
                .collect();
            for tool in PROTECTED_TOOLS {
                if available.contains(*tool) {
                    allowed.insert((*tool).to_owned());
                }
            }

            // 基因组已有的限制与隔离求交集——进化策略的禁用要保留。
            if let Some(existing) = &gene.enabled_tools {
                allowed.retain(|tool| existing.contains(tool));
                // 受保护工具不受进化策略影响，隔离也不能删。
                for tool in PROTECTED_TOOLS {
                    if available.contains(*tool) {
                        allowed.insert((*tool).to_owned());
                    }
                }
            }

            gene.enabled_tools = Some(allowed);

            // 工具链同理：链上出现白名单外的工具，
            // 意味着「模型被要求调用一个它没有的工具」。
            gene.tool_chain.retain(|tool| allowlist.contains(tool));
        }
    }

    /// 应用**评估隔离**：工具箱只剩白名单里的工具。
    ///
    /// 危险工具（删文件 / 跑代码 / 传文件）根本不在工具箱里——
    /// 模型看不到也就不会调，副作用物理上不可能发生。
    ///
    /// 与 [`crate::evolution::isolation`] 的白名单配合使用，
    /// 见 `docs/design/evolution-isolation.md`。
    pub fn apply_isolation(
        &self,
        baseline: &Arc<Agent>,
        allowlist: &BTreeSet<String>,
        session_manager: Option<Arc<dyn SessionManager>>,
    ) -> anyhow::Result<Arc<Agent>> {
        let mut isolated = self.clone();
        isolated.apply_isolation_to_genes(baseline, allowlist);
        isolated.validate(baseline)?;
        isolated.apply(baseline, session_manager)
    }

    /// 校验基因组是否可安全应用。
    pub fn validate(&self, baseline: &Arc<Agent>) -> anyhow::Result<()> {
        let mut baseline_agents = BTreeMap::new();
        collect_agents(baseline, &mut baseline_agents);
        let mut toolboxes: HashMap<String, BTreeSet<String>> = HashMap::new();
        collect_toolboxes(baseline, &mut toolboxes);

        for name in baseline_agents.keys() {
            if !self.agents.contains_key(name) {
                anyhow::bail!("genome is missing agent '{name}'");
            }
        }
        for name in self.agents.keys() {
            if !baseline_agents.contains_key(name) {
                anyhow::bail!("genome contains unknown agent '{name}'");
            }
        }

        for (name, gene) in &self.agents {
            if gene.model.trim().is_empty() {
                anyhow::bail!("agent '{name}' has an empty model");
            }
            if gene.max_steps == 0 || gene.max_steps > 64 {
                anyhow::bail!("agent '{name}' has invalid max_steps {}", gene.max_steps);
            }
            if gene.max_tokens == 0 || gene.max_tokens > 32_768 {
                anyhow::bail!("agent '{name}' has invalid max_tokens {}", gene.max_tokens);
            }
            if let Some(temperature) = gene.temperature
                && !(0.0..=2.0).contains(&temperature)
            {
                anyhow::bail!("agent '{name}' has invalid temperature {temperature}");
            }

            let available: BTreeSet<String> = toolboxes.get(name).cloned().unwrap_or_default();
            if let Some(enabled) = &gene.enabled_tools {
                for tool in enabled {
                    if !available.contains(tool) {
                        anyhow::bail!("agent '{name}' enables unknown tool '{tool}'");
                    }
                }
                for tool in PROTECTED_TOOLS {
                    if available.contains(*tool) && !enabled.contains(*tool) {
                        anyhow::bail!("agent '{name}' cannot disable protected tool '{tool}'");
                    }
                }
            }
            for tool in &gene.tool_chain {
                if !available.contains(tool) {
                    anyhow::bail!("agent '{name}' chain references unknown tool '{tool}'");
                }
                if let Some(enabled) = &gene.enabled_tools
                    && !enabled.contains(tool)
                {
                    anyhow::bail!("agent '{name}' chain references disabled tool '{tool}'");
                }
            }
        }
        Ok(())
    }

    /// 按名字索引派生树。
    pub fn index(root: &Arc<Agent>) -> HashMap<String, Arc<Agent>> {
        let mut agents = HashMap::new();
        collect_index(root, &mut agents);
        agents
    }

    /// 某个工具属于哪个 agent（**排除** `current` 自身）。
    ///
    /// 「工具归属」是跨 agent 提示词的关键事实：告诉 assistant「调用 calculator」
    /// 没用——calculator 在 math 的工具箱里。归属信息让提示能写成
    /// 「先 transfer 给 owner，再由它调用」这种**可执行**的规则。
    ///
    /// 语义与 `candidate.rs` 的确定性提示生成保持同源，避免两条路径
    /// 对同一事实给出不同说法。
    pub fn tool_owner(&self, current: &str, tool: &str) -> Option<&str> {
        self.agents
            .iter()
            .filter(|(name, gene)| name.as_str() != current && gene.available_tools.contains(tool))
            .map(|(name, _)| name.as_str())
            .next()
    }

    /// 工具归属表：工具名 → owner agent 名（**排除** `current` 自身）。
    ///
    /// 一个工具可能被多个 agent 共享；这里取基因组里**排序后的第一个**
    /// 作为 owner，与 `tool_owner` 一致——同一个工具不该在两处得到不同的归属。
    ///
    /// `current` 不在基因组里时返回空表：「相对谁的归属」这个问题本身
    /// 没有答案，返回整张团队表会误导调用方。
    pub fn tool_owners(&self, current: &str) -> BTreeMap<String, String> {
        if !self.agents.contains_key(current) {
            return BTreeMap::new();
        }
        let mut owners = BTreeMap::new();
        for tool in self.all_tools(current) {
            if let Some(owner) = self.tool_owner(current, &tool) {
                owners.insert(tool, owner.to_owned());
            }
        }
        owners
    }

    /// 当前 agent 工具箱里的全部工具（不含他人拥有的）。
    pub fn own_tools(&self, current: &str) -> BTreeSet<String> {
        self.agents
            .get(current)
            .map(|gene| gene.available_tools.clone())
            .unwrap_or_default()
    }

    /// 团队里出现过的全部工具名（去重，排序；不含当前 agent 自己的）。
    ///
    /// `current` 必须是基因组里真实存在的 agent——否则「他人工具」无从定义，
    /// 归属表会退化成整张团队表，对不存在的 agent 毫无意义。
    fn all_tools(&self, current: &str) -> BTreeSet<String> {
        let mut tools = BTreeSet::new();
        for (name, gene) in &self.agents {
            if name.as_str() != current {
                tools.extend(gene.available_tools.iter().cloned());
            }
        }
        tools
    }
}

fn collect_agents(agent: &Arc<Agent>, out: &mut BTreeMap<String, AgentGenome>) {
    out.insert(agent.name().to_owned(), AgentGenome::from_agent(agent));
    for sub in agent.sub_agents() {
        collect_agents(sub, out);
    }
}

fn collect_toolboxes(agent: &Arc<Agent>, out: &mut HashMap<String, BTreeSet<String>>) {
    out.insert(
        agent.name().to_owned(),
        agent.toolbox().names().into_iter().collect(),
    );
    for sub in agent.sub_agents() {
        collect_toolboxes(sub, out);
    }
}

fn collect_index(agent: &Arc<Agent>, out: &mut HashMap<String, Arc<Agent>>) {
    out.insert(agent.name().to_owned(), agent.clone());
    for sub in agent.sub_agents() {
        collect_index(sub, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::ToolBox;

    fn tree() -> Arc<Agent> {
        let math = Arc::new(
            Agent::new(
                "m".to_owned(),
                vec!["math".to_owned()],
                Arc::new(ToolBox::new()),
            )
            .with_name("math".to_owned())
            .with_max_steps(3),
        );
        let root = Arc::new(
            Agent::new(
                "m".to_owned(),
                vec!["root".to_owned()],
                Arc::new(ToolBox::new()),
            )
            .with_name("assistant".to_owned()),
        );
        root.set_sub_agents(vec![math]).unwrap();
        root
    }

    #[test]
    fn a_genome_round_trips_through_tree_derivation() {
        let baseline = tree();
        let genome = Genome::from_tree(&baseline);
        let derived = genome.apply(&baseline, None).unwrap();
        assert_eq!(derived.instructions(), &["root".to_owned()]);
        assert_eq!(derived.sub_agents()[0].instructions(), &["math".to_owned()]);
    }

    #[test]
    fn overrides_are_applied_per_agent() {
        let baseline = tree();
        let mut genome = Genome::from_tree(&baseline);
        genome.agents.get_mut("math").unwrap().max_steps = 17;
        genome.agents.get_mut("math").unwrap().model = "cheap".to_owned();
        genome.agents.get_mut("assistant").unwrap().instructions = vec!["new root".to_owned()];

        let derived = genome.apply(&baseline, None).unwrap();
        assert_eq!(derived.instructions(), &["new root".to_owned()]);
        assert_eq!(derived.sub_agents()[0].max_steps(), 17);
        assert_eq!(derived.sub_agents()[0].model(), "cheap");
    }

    #[test]
    fn validation_rejects_missing_agents_and_bad_budgets() {
        let baseline = tree();
        let mut genome = Genome::from_tree(&baseline);
        assert!(genome.validate(&baseline).is_ok());

        genome.agents.get_mut("math").unwrap().max_steps = 0;
        assert!(genome.validate(&baseline).is_err());

        let mut genome = Genome::from_tree(&baseline);
        genome.agents.remove("math");
        assert!(genome.validate(&baseline).is_err());
    }

    /// 构造一棵带工具归属的基因组：assistant 持有 reflection，
    /// math 持有 calculator，researcher 持有 web_search。
    fn owned_genome() -> Genome {
        let mut genome = Genome {
            id: "g".to_owned(),
            parent_id: None,
            generation: 0,
            created_at: "now".to_owned(),
            rationale: String::new(),
            evidence: Vec::new(),
            cost: Default::default(),
            agents: BTreeMap::new(),
        };
        for (name, tools) in [
            ("assistant", vec!["reflection", TRANSFER_TOOL_NAME]),
            ("math", vec!["calculator"]),
            ("researcher", vec!["web_search"]),
        ] {
            genome.agents.insert(
                name.to_owned(),
                AgentGenome {
                    agent: name.to_owned(),
                    instructions: vec![format!("{name} rules")],
                    model: "qwen-plus".to_owned(),
                    max_steps: 5,
                    max_tokens: 2048,
                    temperature: None,
                    available_tools: tools.into_iter().map(String::from).collect(),
                    enabled_tools: None,
                    tool_chain: Vec::new(),
                    evolved_hints: Vec::new(),
                },
            );
        }
        genome
    }

    #[test]
    fn a_tool_owned_by_another_agent_is_identified() {
        let genome = owned_genome();
        assert_eq!(genome.tool_owner("assistant", "calculator"), Some("math"));
        assert_eq!(genome.tool_owner("assistant", "reflection"), None);
        assert_eq!(genome.tool_owner("math", "calculator"), None);
    }

    #[test]
    fn the_owner_table_excludes_the_current_agents_own_tools() {
        let genome = owned_genome();
        let owners = genome.tool_owners("assistant");
        assert_eq!(owners.get("calculator").map(String::as_str), Some("math"));
        assert_eq!(
            owners.get("web_search").map(String::as_str),
            Some("researcher")
        );
        assert!(
            !owners.contains_key("reflection"),
            "自有工具不应出现在归属表里：{owners:?}"
        );
    }

    #[test]
    fn own_tools_only_lists_the_current_agents_tools() {
        let genome = owned_genome();
        let own = genome.own_tools("assistant");
        assert!(own.contains("reflection"));
        assert!(!own.contains("calculator"));
    }

    #[test]
    fn an_unknown_agent_has_no_own_tools() {
        let genome = owned_genome();
        assert!(genome.own_tools("nobody").is_empty());
        assert!(genome.tool_owners("nobody").is_empty());
    }
}
