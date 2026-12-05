//! 进化层的遗忘机制：淘汰已被证伪的进化规则。
//!
//! # 为什么需要
//!
//! 进化循环每往提示词里加一条规则，提示词就**永久**变长一点。
//! 候选生成时只有去重与「每代最多 5 条」的**增速**限制，没有**淘汰**：
//!
//! ```text
//! instructions = 原始提示词 + 第1轮规则 + 第2轮规则 + ...
//! ```
//!
//! 这是 Contextual Drag：上下文里堆积的历史错误和冗余补丁，
//! 会明显拖慢并拉低后续推理。后果在仓库里是真实的：
//!
//! - **token 涨**——每条规则都进 instructions，每一轮输入 token 都多；
//! - **规则互相稀释**——第 20 条与第 1 条在模型眼里权重相当，
//!   哪怕第 1 条早被更好的规则覆盖了；
//! - **边际收益静默递减**——用户看到「每轮质量涨一点」，
//!   看不到提示词在膨胀。
//!
//! 仓库的**记忆层**做对了这件事（`src/memory/strategy_store.rs`：
//! TTL + 条数上限 + 先删过期再删最旧），但**进化层完全没有**。
//!
//! # 核心约束：只能删「进化加的」
//!
//! `instructions` 里混着两类内容：
//!
//! | 来源                            | 能不能删 |
//! | ------------------------------- | -------- |
//! | 原始提示词（`src/app/prompts.rs`） | ❌ 绝对不能 |
//! | 进化加的规则（历次候选追加）      | ✅ 可以，而且应该 |
//!
//! 分不清这两者，淘汰逻辑就会**随机删掉原始提示词**——
//! 进化循环把 agent 的基础人格删了，而门槛只看「用例通过率」，发现不了。
//!
//! 判定用两个来源，**显式记账优先**：
//!
//! 1. `AgentGenome::evolved_hints` —— 权威来源；
//! 2. 基线逐字比对 —— 老数据（`evolved_hints` 为空）时的兜底。

use std::collections::HashSet;

use super::genome::Genome;

/// 一条「被证伪的进化规则」。
///
/// 只记录**明确拒绝**（持平 / 退化）的规则。
/// `needs_more_evidence` **不进来**——那只是「还不知道」，
/// 不是「已知有害」。LLM 有采样随机性，
/// 同一条规则可能这次没生效、下次生效。
#[derive(Clone, Debug)]
pub struct RejectedHint {
    /// 被证伪的规则原文（与 `instructions` 里逐字一致）。
    pub hint: String,
    /// 引入它的 agent。
    pub agent: String,
}

/// 遗忘策略。
#[derive(Clone, Debug)]
pub struct ForgettingPolicy {
    /// 一次最多淘汰几条。
    ///
    /// 默认 1：一次全清会让提示词**剧烈抖动**——
    /// 下一代在「什么都没学到」的基础上重来，且每次变化无法归因。
    pub max_removals: usize,
}

impl Default for ForgettingPolicy {
    fn default() -> Self {
        Self { max_removals: 1 }
    }
}

impl ForgettingPolicy {
    /// 淘汰已被证伪的进化规则。
    ///
    /// 返回被删掉的规则原文（按删除顺序）。
    ///
    /// **只删最老的**：最早引入且已被证伪的那条。
    /// 逐条淘汰让每次变化都可归因（「这一轮删掉了哪条」），
    /// 且与记忆层的策略一致（淘汰最旧的，不做「最不常用」——
    /// 那需要额外维护访问计数，而访问计数本身又是一个要维护的状态）。
    pub fn prune(
        &self,
        genome: &mut Genome,
        baseline: &Genome,
        rejected: &[RejectedHint],
    ) -> Vec<String> {
        if self.max_removals == 0 || rejected.is_empty() {
            return Vec::new();
        }

        let mut removed = Vec::new();
        for (agent_name, agent) in genome.agents.iter_mut() {
            if removed.len() >= self.max_removals {
                break;
            }
            let Some(baseline_agent) = baseline.agents.get(agent_name) else {
                continue;
            };
            // 该 agent 被证伪的规则集合。
            let rejected_for_agent: HashSet<&str> = rejected
                .iter()
                .filter(|entry| entry.agent == *agent_name)
                .map(|entry| entry.hint.as_str())
                .collect();
            if rejected_for_agent.is_empty() {
                continue;
            }

            // 「可删集合」= 被证伪的 ∩ 进化加的。
            //
            // 交集这一步是关键：被证伪但**不是**进化加的（不可能发生，
            // 但防御性编程）不删；进化加的但没被证伪的也不删。
            let removable = removable_hints(agent, baseline_agent, &rejected_for_agent);
            if removable.is_empty() {
                continue;
            }

            // 按添加顺序删（最老的先删），最多删到本次上限。
            //
            // 上限是**全局**的（跨 agent 累计），
            // 不是每个 agent 各删 N 条。
            for victim in removable {
                if removed.len() >= self.max_removals {
                    return removed;
                }
                agent.instructions.retain(|line| line != &victim);
                agent.evolved_hints.retain(|line| line != &victim);
                removed.push(victim);
            }
        }
        removed
    }
}

/// 该 agent 的 `instructions` 里，哪些行**可以安全删除**。
///
/// 返回值按**添加顺序**排列（`evolved_hints` 的顺序即添加顺序）。
fn removable_hints(
    agent: &super::genome::AgentGenome,
    baseline: &super::genome::AgentGenome,
    rejected: &HashSet<&str>,
) -> Vec<String> {
    // 显式记账优先：老数据 `evolved_hints` 为空时回退基线比对。
    let evolved: Vec<String> = if agent.evolved_hints.is_empty() {
        // 兜底：基线里没有的，就是进化加的。
        //
        // 注意方向——是「**当前**的 instructions 里没有出现在**基线**的」，
        // 不是反过来。反过来会得到空集（每行都在自己的列表里）。
        agent
            .instructions
            .iter()
            .filter(|line| !baseline.instructions.contains(line))
            .cloned()
            .collect()
    } else {
        agent.evolved_hints.clone()
    };

    // 必须**确实在** instructions 里——`evolved_hints` 可能与实际不同步
    // （比如手工改过数据库）。删一条不存在的行没有意义。
    evolved
        .into_iter()
        .filter(|hint| rejected.contains(hint.as_str()))
        .filter(|hint| agent.instructions.contains(hint))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evolution::genome::AgentGenome;

    fn gene(instructions: Vec<String>, evolved: Vec<String>) -> AgentGenome {
        AgentGenome {
            agent: "math".to_owned(),
            instructions,
            model: "qwen-plus".to_owned(),
            max_steps: 5,
            max_tokens: 2048,
            temperature: None,
            available_tools: Default::default(),
            enabled_tools: None,
            tool_chain: Vec::new(),
            evolved_hints: evolved,
        }
    }

    fn genome_with(instructions: Vec<String>, evolved: Vec<String>) -> Genome {
        Genome {
            id: "g1".to_owned(),
            parent_id: None,
            generation: 1,
            created_at: "now".to_owned(),
            rationale: String::new(),
            evidence: Vec::new(),
            cost: Default::default(),
            agents: [("math".to_owned(), gene(instructions, evolved))]
                .into_iter()
                .collect(),
        }
    }

    #[test]
    fn the_original_instructions_are_never_removed() {
        // 这是整个机制最不能错的一条：
        // 淘汰逻辑必须只删「进化加的」，绝不能删 agent 的人格。
        let baseline = genome_with(vec!["你是一个严谨的助手。".to_owned()], Vec::new());
        let mut genome = genome_with(
            vec![
                "你是一个严谨的助手。".to_owned(),
                "回答前先总结工具结果。".to_owned(),
            ],
            vec!["回答前先总结工具结果。".to_owned()],
        );
        let rejected = vec![RejectedHint {
            hint: "回答前先总结工具结果。".to_owned(),
            agent: "math".to_owned(),
        }];

        let policy = ForgettingPolicy::default();
        let removed = policy.prune(&mut genome, &baseline, &rejected);

        assert_eq!(removed, vec!["回答前先总结工具结果。".to_owned()]);
        assert_eq!(
            genome.agents["math"].instructions,
            vec!["你是一个严谨的助手。".to_owned()],
            "原始提示词必须一条不少"
        );
    }

    #[test]
    fn only_explicitly_rejected_hints_are_removed() {
        // needs_more_evidence 的候选**不触发**淘汰——
        // 那只是「还不知道」，不是「已知有害」。
        let baseline = genome_with(vec!["基础。".to_owned()], Vec::new());
        let mut genome = genome_with(
            vec!["基础。".to_owned(), "规则A".to_owned(), "规则B".to_owned()],
            vec!["规则A".to_owned(), "规则B".to_owned()],
        );
        let rejected = vec![RejectedHint {
            hint: "规则A".to_owned(),
            agent: "math".to_owned(),
        }];

        let policy = ForgettingPolicy::default();
        let removed = policy.prune(&mut genome, &baseline, &rejected);

        assert_eq!(removed, vec!["规则A".to_owned()]);
        assert!(
            genome.agents["math"]
                .instructions
                .contains(&"规则B".to_owned()),
            "没被证伪的规则必须留着"
        );
    }

    #[test]
    fn only_the_oldest_rejected_hint_is_removed_per_round() {
        // 一次最多删一条：一次全清会让提示词剧烈抖动，
        // 且每次变化无法归因。
        let baseline = genome_with(vec!["基础。".to_owned()], Vec::new());
        let mut genome = genome_with(
            vec!["基础。".to_owned(), "规则A".to_owned(), "规则B".to_owned()],
            vec!["规则A".to_owned(), "规则B".to_owned()],
        );
        let rejected = vec![
            RejectedHint {
                hint: "规则A".to_owned(),
                agent: "math".to_owned(),
            },
            RejectedHint {
                hint: "规则B".to_owned(),
                agent: "math".to_owned(),
            },
        ];

        let policy = ForgettingPolicy::default();
        let removed = policy.prune(&mut genome, &baseline, &rejected);

        assert_eq!(removed, vec!["规则A".to_owned()], "只删最老的那条");
        assert!(
            genome.agents["math"]
                .instructions
                .contains(&"规则B".to_owned())
        );
    }

    #[test]
    fn the_removal_limit_is_configurable() {
        let baseline = genome_with(vec!["基础。".to_owned()], Vec::new());
        let mut genome = genome_with(
            vec!["基础。".to_owned(), "规则A".to_owned(), "规则B".to_owned()],
            vec!["规则A".to_owned(), "规则B".to_owned()],
        );
        let rejected = vec![
            RejectedHint {
                hint: "规则A".to_owned(),
                agent: "math".to_owned(),
            },
            RejectedHint {
                hint: "规则B".to_owned(),
                agent: "math".to_owned(),
            },
        ];

        let policy = ForgettingPolicy { max_removals: 2 };
        let removed = policy.prune(&mut genome, &baseline, &rejected);

        assert_eq!(removed.len(), 2);
        assert_eq!(
            genome.agents["math"].instructions,
            vec!["基础。".to_owned()]
        );
    }

    #[test]
    fn old_data_falls_back_to_the_baseline_comparison() {
        // 老数据没有 `evolved_hints`（`serde(default)`），
        // 此时回退到「基线里有吗」的逐字比对。
        let baseline = genome_with(vec!["基础。".to_owned()], Vec::new());
        let mut genome = genome_with(
            vec!["基础。".to_owned(), "规则A".to_owned()],
            // evolved_hints 为空 = 老数据
            Vec::new(),
        );
        let rejected = vec![RejectedHint {
            hint: "规则A".to_owned(),
            agent: "math".to_owned(),
        }];

        let policy = ForgettingPolicy::default();
        let removed = policy.prune(&mut genome, &baseline, &rejected);

        assert_eq!(removed, vec!["规则A".to_owned()]);
        assert_eq!(
            genome.agents["math"].instructions,
            vec!["基础。".to_owned()]
        );
    }

    #[test]
    fn nothing_happens_without_rejected_hints() {
        let baseline = genome_with(vec!["基础。".to_owned()], Vec::new());
        let mut genome = genome_with(
            vec!["基础。".to_owned(), "规则A".to_owned()],
            vec!["规则A".to_owned()],
        );

        let policy = ForgettingPolicy::default();
        let removed = policy.prune(&mut genome, &baseline, &[]);

        assert!(removed.is_empty());
        assert_eq!(genome.agents["math"].instructions.len(), 2);
    }

    #[test]
    fn a_hint_of_another_agent_is_not_removed() {
        // 归因错了就删错东西——「math 的规则被证伪」
        // 不等于「assistant 的同名规则也被证伪」。
        let baseline = genome_with(vec!["基础。".to_owned()], Vec::new());
        let mut genome = genome_with(
            vec!["基础。".to_owned(), "共享规则".to_owned()],
            vec!["共享规则".to_owned()],
        );
        let rejected = vec![RejectedHint {
            hint: "共享规则".to_owned(),
            agent: "researcher".to_owned(),
        }];

        let policy = ForgettingPolicy::default();
        let removed = policy.prune(&mut genome, &baseline, &rejected);

        assert!(removed.is_empty(), "别的 agent 的证伪不归这里管");
        assert_eq!(genome.agents["math"].instructions.len(), 2);
    }

    #[test]
    fn the_evolved_hints_bookkeeping_is_updated() {
        // 记账不同步的话，下一轮又会把这条当成「进化加的」，
        // 反复尝试删除——虽然删不掉（不在 instructions 里），
        // 但状态会越来越脏。
        let baseline = genome_with(vec!["基础。".to_owned()], Vec::new());
        let mut genome = genome_with(
            vec!["基础。".to_owned(), "规则A".to_owned()],
            vec!["规则A".to_owned()],
        );
        let rejected = vec![RejectedHint {
            hint: "规则A".to_owned(),
            agent: "math".to_owned(),
        }];

        let policy = ForgettingPolicy::default();
        policy.prune(&mut genome, &baseline, &rejected);

        assert!(genome.agents["math"].evolved_hints.is_empty());
    }
}
