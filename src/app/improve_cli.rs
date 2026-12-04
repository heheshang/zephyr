//! 改进循环的命令行入口。
//!
//! # 为什么是独立的 CLI 而不是斜杠命令
//!
//! 斜杠命令在**交互式 REPL** 里跑。改进循环要：
//!
//! - 调 LLM 生成候选（慢）；
//! - 多轮回放基线与候选（更慢）；
//! - 跑判定脚本（启动 Python 进程）；
//! - 可能**提升**——改掉正在生效的提示词。
//!
//! 最后一条是关键：提升会影响**当前进程**的 agent 树，
//! 但已经构造好的 agent 不会变——必须重启才生效。
//! 把这类动作塞进 REPL 会造成"我执行了提升但看起来没变化"的困惑。
//!
//! 所以：REPL 里的 `/improve` **只读**；要真跑改进，用 CLI。
//!
//! # 命令
//!
//! ```text
//!   cargo run --bin zephyr-improve -- propose   <agent>   生成候选提案
//!   cargo run --bin zephyr-improve -- list     <agent>   列出该目标的提案
//!   cargo run --bin zephyr-improve -- show    <proposal> 查看提案详情
//!   cargo run --bin zephyr-improve -- promote <proposal> 提升为生效版本
//!   cargo run --bin zephyr-improve -- rollback <agent>   回滚到上一版
//!   cargo run --bin zephyr-improve -- run     <agent>   跑完整改进循环（含门槛）
//! ```
//!
//! # 安全性
//!
//! - `promote` 与 `rollback` 是**显式的人工动作**——
//!   没有"自动提升"的开关，不像普通 `cargo run` 那样一行就改全局状态；
//! - `run` 跑完只**记录**判定结果，**不自动提升**——
//!   要提升必须再单独执行 `promote`。这与 RSI 综述的
//!   *"favorable evidence does not by itself authorize a persistent change"* 一致。

use std::sync::Arc;

use anyhow::Context;

use crate::{
    agent::model::Agent,
    constant::ZEPHYR_DIR,
    improve::{
        ActiveVersion, EditableTarget, Evidence, ImprovementStore, MetaStore, ProposalGenerator,
        TargetContents, feedback::FeedbackRunner, replay::ReplayRunner, store::Verdict,
    },
};

/// 命令行参数。
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// 生成一个候选提案。
    Propose { agent: String },
    /// 列出某个目标的提案。
    List { agent: String },
    /// 查看提案详情。
    Show { proposal: String },
    /// 提升提案为生效版本。
    Promote { proposal: String },
    /// 回滚到上一版。
    Rollback { agent: String },
    /// 跑完整改进循环（含回放与 promotion 门槛）。
    Run {
        agent: String,
        /// 每条用例跑几轮。
        rounds: usize,
    },
    /// 把 CI 门禁的 JSON 结果回写进评估记录。
    WriteBack {
        /// 门禁 JSON 的路径。
        report: String,
        /// 关联的提案 id。
        proposal: String,
        /// 本次运行 id。
        run_id: String,
    },
    /// 打印帮助。
    Help,
}

/// 解析命令行参数。
///
/// # 参数
///
/// - `args`：不含程序名的参数列表。
/// - `defaults`：内置默认提示词——用于知道有哪些 agent 可选。
///
/// # 为什么需要 `defaults`
///
/// 目标名是 agent 名。这个命令要能在用户敲错名字时**列出可选项**，
/// 而不是报一句"找不到"。
pub fn parse(args: &[String], defaults: &TargetContents) -> anyhow::Result<Command> {
    let Some(first) = args.first().map(String::as_str) else {
        return Ok(Command::Help);
    };

    match first {
        "-h" | "--help" | "help" => Ok(Command::Help),
        "propose" => {
            let agent = require_agent(args, 1, defaults, "propose")?;
            Ok(Command::Propose { agent })
        }
        "list" => {
            let agent = require_agent(args, 1, defaults, "list")?;
            Ok(Command::List { agent })
        }
        "show" => Ok(Command::Show {
            proposal: required_arg(args, 1, "zephyr-improve show <proposal-id>")?,
        }),
        "promote" => Ok(Command::Promote {
            proposal: required_arg(args, 1, "zephyr-improve promote <proposal-id>")?,
        }),
        "rollback" => {
            let agent = require_agent(args, 1, defaults, "rollback")?;
            Ok(Command::Rollback { agent })
        }
        "write-back" => {
            let usage = "zephyr-improve write-back <report.json> <proposal-id> [run-id]";
            let report = required_arg(args, 1, usage)?;
            let proposal = required_arg(args, 2, usage)?;
            let run_id = args
                .get(3)
                .cloned()
                .unwrap_or_else(|| format!("ci-{}", chrono::Utc::now().timestamp()));
            Ok(Command::WriteBack {
                report,
                proposal,
                run_id,
            })
        }
        "run" => {
            let agent = require_agent(args, 1, defaults, "run")?;
            // 非法轮数必须报错，不能静默回退默认值——否则用户以为
            // "跑 7 轮"，实际跑的是默认预算，评估结论对不上。
            let rounds = match args.get(2).filter(|value| !value.is_empty()) {
                Some(value) => value.parse::<usize>().with_context(|| {
                    format!("invalid rounds '{value}': expected a positive integer")
                })?,
                None => crate::improve::DEFAULT_BUDGET_ROUNDS,
            };
            if rounds == 0 {
                anyhow::bail!("rounds must be at least 1");
            }
            Ok(Command::Run { agent, rounds })
        }
        other => anyhow::bail!("unknown command '{other}'. Run 'zephyr-improve help' for usage."),
    }
}

/// 取第 `index` 个必填参数。
///
/// 缺失与"给了空字符串"是同一种错误：用户都少给了这个参数。
/// 用法提示只写一份，避免几个子命令各自维护一段迟早会漂移的说明。
fn required_arg(args: &[String], index: usize, usage: &str) -> anyhow::Result<String> {
    args.get(index)
        .filter(|value| !value.is_empty())
        .cloned()
        .with_context(|| format!("usage: {usage}"))
}

/// 取第 `index` 个参数作为 agent 名，并校验它存在。
fn require_agent(
    args: &[String],
    index: usize,
    defaults: &TargetContents,
    command: &str,
) -> anyhow::Result<String> {
    let agent = args
        .get(index)
        .filter(|value| !value.is_empty())
        .cloned()
        .with_context(|| format!("usage: zephyr-improve {command} <agent>"))?;

    if !defaults.contains_key(&agent) {
        anyhow::bail!(
            "unknown agent '{agent}'. Available agents: {}",
            defaults.keys().cloned().collect::<Vec<_>>().join(", ")
        );
    }
    Ok(agent)
}

/// 运行环境。
///
/// # 为什么要一个结构
///
/// CLI 需要**真实的 agent 树**（回放要用它）与**状态仓库**（提案要落库）。
/// 这些东西组装一次要跑不少代码，参数列表会太长。
pub struct ImproveCli {
    /// 状态仓库。
    pub store: Arc<ImprovementStore>,
    /// 元状态仓库。
    pub meta_store: Arc<MetaStore>,
    /// 内置默认提示词。
    pub defaults: TargetContents,
}

impl ImproveCli {
    /// 组装运行环境。
    pub fn new() -> anyhow::Result<Self> {
        let db_path = crate::constant::IMPROVE_DB;
        if let Some(parent) = std::path::Path::new(db_path).parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create directory for '{db_path}'"))?;
        }

        let store = Arc::new(ImprovementStore::open(db_path)?);
        let meta_store = Arc::new(MetaStore::open(db_path)?);
        let defaults = crate::app::prompts::defaults();

        Ok(Self {
            store,
            meta_store,
            defaults,
        })
    }

    /// 某个 agent 当前生效的提示词。
    ///
    /// 优先级与运行时一致：内置默认 < 磁盘 < 被接受的改进版本。
    pub fn current_instructions(&self, agent: &str) -> anyhow::Result<String> {
        let target = EditableTarget::prompt(agent);
        if let Some(content) = self.store.active_content(&target)? {
            return Ok(content);
        }

        let prompt_store = crate::improve::PromptStore::new(ZEPHYR_DIR);
        if let Some(content) = prompt_store.load(agent)? {
            return Ok(content);
        }

        self.defaults
            .get(agent)
            .cloned()
            .with_context(|| format!("no instructions found for agent '{agent}'"))
    }

    /// 只取属于该 agent、且能驱动改进的证据。
    ///
    /// 两层筛选：
    ///
    /// - **agent 归因**：别的 agent 的失败与它无关；
    /// - **tier**：`exploratory` 的失败是噪音，不该驱动提示词改动。
    ///
    /// `propose` 与 `run` 都必须走同一套筛选；各写一份迟早会出现
    /// "提案用了 A 集合、回放用了 B 集合"的隐性不一致。
    fn relevant_evidence(&self, agent: &str) -> anyhow::Result<Vec<Evidence>> {
        let evidences = crate::improve::zephyr_evidence_source().load_all()?;
        let relevant = crate::improve::filter_by_tier(
            evidences
                .into_iter()
                .filter(|evidence| evidence.agent_name == agent)
                .collect(),
            crate::improve::DEFAULT_IMPROVEMENT_TIERS,
        );

        if relevant.is_empty() {
            anyhow::bail!(
                "no evidence for agent '{agent}'. \
                 The evidence files carry no failure of this agent yet."
            );
        }

        Ok(relevant)
    }

    /// 生成一个候选提案。
    pub async fn propose(&self, agent: &str) -> anyhow::Result<String> {
        let relevant = self.relevant_evidence(agent)?;
        let current = self.current_instructions(agent)?;

        // 提案模板优先用**生效的元改进**——这就是 $P_k$ 可编辑的实际效果。
        let template = self
            .meta_store
            .active_content(&crate::improve::MetaTarget::proposal_prompt("default"))?
            .filter(|content| !content.trim().is_empty())
            .unwrap_or_else(|| crate::improve::DEFAULT_PROPOSAL_PROMPT.to_owned());

        let generator =
            ProposalGenerator::new(crate::constant::GPT_6_LUNA_PRO_MODEL).with_template(template);

        let (target, candidate) = generator.propose(&relevant, &current).await?;

        let proposal_id = format!("proposal-{agent}-{}", chrono::Utc::now().timestamp());
        self.store.add_proposal(&proposal_id, &target, &candidate)?;

        Ok(proposal_id)
    }

    /// 提升提案为生效版本。
    pub fn promote(&self, proposal_id: &str) -> anyhow::Result<()> {
        let active = self.store.promote(proposal_id)?;
        self.announce_activation("提升", proposal_id, &active);
        Ok(())
    }

    /// 打印一次版本切换的结果。
    ///
    /// `promote` 与 `rollback` 的输出格式完全一致——差异只有动词。
    /// 收在一处，避免两个命令的提示语各写一遍后悄悄不一致。
    fn announce_activation(&self, action: &str, proposal_id: &str, active: &ActiveVersion) {
        println!(
            "已{action} '{proposal_id}'：{} / {} → 第 {} 版",
            active.target.kind.as_str(),
            active.target.key,
            active.version
        );
        println!("重启 zephyr 后生效（已构造的 agent 不会自动更新）。");
    }

    /// 回滚到上一版。
    pub fn rollback(&self, agent: &str) -> anyhow::Result<()> {
        let target = EditableTarget::prompt(agent);
        let Some(current) = self.store.active_version(&target)? else {
            anyhow::bail!("agent '{agent}' has no active version to roll back from");
        };

        // 上一版 = 该目标的历史提案里，排在当前版本之前的那一个。
        let proposals = self.store.list_proposals(&target)?;
        let previous = proposals
            .iter()
            .find(|proposal| proposal.id != current.proposal_id);

        let Some(previous) = previous else {
            anyhow::bail!(
                "no earlier proposal for agent '{agent}'; \
                 the active version is the first one"
            );
        };

        let active = self.store.rollback_to(&previous.id)?;
        self.announce_activation("回滚", &previous.id, &active);
        Ok(())
    }

    /// 把 CI 门禁的结果回写进评估记录。
    ///
    /// # 返回
    ///
    /// 回写的记录条数。报告文件不存在时返回 0。
    pub fn write_back(&self, report: &str, proposal: &str, run_id: &str) -> anyhow::Result<usize> {
        let path = std::path::Path::new(report);
        let records = crate::app::gate_writeback::write_back(&self.store, path, proposal, run_id)?;

        match records {
            Some(records) => {
                for record in &records {
                    println!(
                        "  已回写 {}：value={:.2} verdict={:?}",
                        record.metric_name, record.metric_value, record.verdict
                    );
                }
                Ok(records.len())
            }
            None => {
                println!("报告文件不存在：{report}（跳过回写）");
                Ok(0)
            }
        }
    }

    /// 跑完整改进循环。
    ///
    /// # 参数
    ///
    /// - `agent`：被改进的 agent 名。
    /// - `rounds`：每条用例跑几轮。
    ///
    /// # 为什么不自动提升
    ///
    /// 门槛判定为 `accept` 也**只记录**，不提升。
    /// 提升是**独立的、人工的**动作——见模块文档。
    pub async fn run(&self, agent: &str, rounds: usize) -> anyhow::Result<()> {
        let relevant = self.relevant_evidence(agent)?;
        let current = self.current_instructions(agent)?;
        let root = build_replay_tree(agent, &current).await?;

        let replay = ReplayRunner::new(root, agent);
        let store = self.store.clone();
        let generator = ProposalGenerator::new(crate::constant::GPT_6_LUNA_PRO_MODEL);
        let feedback = FeedbackRunner::new().with_gate_script(crate::constant::IMPROVE_GATE_SCRIPT);

        let cycle =
            crate::improve::ImprovementCycle::with_replay(store, generator, feedback, replay);
        let outcome = cycle.run_gated(&relevant, &current, rounds, false).await?;

        println!("== 改进循环结果 ==");
        println!("  提案: {}", outcome.proposal_id.as_deref().unwrap_or("-"));
        if let Some(decision) = &outcome.decision {
            println!("  结论: {:?}", decision.verdict);
            println!("  理由: {}", decision.reason);
            println!(
                "  基线可靠率 {:.2} / 候选可靠率 {:.2}",
                decision.baseline_score, decision.candidate_score
            );
            if decision.verdict == Verdict::Accept {
                println!(
                    "\n门槛通过。用 'zephyr-improve promote {}' 提升为生效版本。",
                    outcome.proposal_id.as_deref().unwrap_or("<proposal>")
                );
            }
        }
        println!("\n{}", outcome.reason);
        Ok(())
    }
}

/// 构造一个用于回放的 agent。
///
/// # 为什么不用完整的 `build_app`
///
/// 回放不需要记忆、知识库、MCP、观测器——那些只会让回放变慢变贵，
/// 且不影响判定结果。但**工具箱必须是真的**：回放要看 agent 到底调了
/// 什么工具，用空工具箱回放等于在评估"没有工具的 agent"。
///
/// # 当前边界
///
/// 这里只构造**目标 agent 本身**，不构造它的子 agent。目标是叶子专家
/// （`math` / `researcher` / `coder`）时与生产结构一致；若目标是编排型
/// agent（`assistant`），转移能力在回放中不可用。扩成整树需要把
/// `builder.rs` 里的工具分配与 agent 装配抽成可复用的树构建器——
/// 那是一次独立的重构，不在本函数里偷偷复制一份。
async fn build_replay_tree(agent: &str, instructions: &str) -> anyhow::Result<Arc<Agent>> {
    use crate::tool::{ToolBox, build_basic_toolbox};

    let toolbox: ToolBox = build_basic_toolbox();

    // 目标 agent 拿到全部基础工具——回放要看到真实的工具选择。
    // 模型沿用该 agent 的 profile，保证回放与线上路由一致。
    let model = crate::app::profiles::profile(agent)
        .map(|profile| profile.model())
        .unwrap_or_else(|| crate::constant::GPT_6_LUNA_PRO_MODEL.to_owned());
    let target = Arc::new(
        Agent::new(model, vec![instructions.to_owned()], Arc::new(toolbox))
            .with_name(agent.to_owned()),
    );

    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> TargetContents {
        TargetContents::from([
            ("assistant".to_owned(), "a".to_owned()),
            ("math".to_owned(), "m".to_owned()),
        ])
    }

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn no_arguments_shows_help() -> anyhow::Result<()> {
        assert_eq!(parse(&[], &defaults())?, Command::Help);
        Ok(())
    }

    #[test]
    fn help_is_parsed() -> anyhow::Result<()> {
        assert_eq!(parse(&args(&["--help"]), &defaults())?, Command::Help);
        assert_eq!(parse(&args(&["help"]), &defaults())?, Command::Help);
        Ok(())
    }

    #[test]
    fn propose_and_list_take_an_agent_name() -> anyhow::Result<()> {
        assert_eq!(
            parse(&args(&["propose", "math"]), &defaults())?,
            Command::Propose {
                agent: "math".to_owned()
            }
        );
        assert_eq!(
            parse(&args(&["list", "assistant"]), &defaults())?,
            Command::List {
                agent: "assistant".to_owned()
            }
        );
        Ok(())
    }

    #[test]
    fn an_unknown_agent_is_rejected_with_the_available_ones() {
        let error = parse(&args(&["propose", "nonexistent"]), &defaults())
            .expect_err("unknown agent must be rejected");
        let message = format!("{error:#}");
        assert!(message.contains("unknown agent 'nonexistent'"));
        // 错误信息要告诉用户有哪些可选项。
        assert!(message.contains("assistant"));
        assert!(message.contains("math"));
    }

    #[test]
    fn a_missing_agent_name_is_an_error() {
        assert!(parse(&args(&["propose"]), &defaults()).is_err());
    }

    #[test]
    fn promote_and_show_take_a_proposal_id() -> anyhow::Result<()> {
        assert_eq!(
            parse(&args(&["promote", "proposal-math-1"]), &defaults())?,
            Command::Promote {
                proposal: "proposal-math-1".to_owned()
            }
        );
        assert_eq!(
            parse(&args(&["show", "proposal-math-1"]), &defaults())?,
            Command::Show {
                proposal: "proposal-math-1".to_owned()
            }
        );
        Ok(())
    }

    #[test]
    fn run_takes_an_optional_round_count() -> anyhow::Result<()> {
        // 不给轮数 → 用默认预算。
        assert_eq!(
            parse(&args(&["run", "math"]), &defaults())?,
            Command::Run {
                agent: "math".to_owned(),
                rounds: crate::improve::DEFAULT_BUDGET_ROUNDS,
            }
        );
        // 给了轮数 → 用给的值。
        assert_eq!(
            parse(&args(&["run", "math", "7"]), &defaults())?,
            Command::Run {
                agent: "math".to_owned(),
                rounds: 7,
            }
        );
        Ok(())
    }

    #[test]
    fn an_invalid_round_count_is_rejected() {
        // 静默回退默认值会让用户误以为"跑了我要求的轮数"——
        // 评估结论因此不可复现。非法输入必须显式失败。
        let error = parse(&args(&["run", "math", "abc"]), &defaults())
            .expect_err("non-numeric rounds must be rejected");
        assert!(format!("{error:#}").contains("invalid rounds 'abc'"));

        let error = parse(&args(&["run", "math", "0"]), &defaults())
            .expect_err("zero rounds must be rejected");
        assert!(format!("{error:#}").contains("at least 1"));
    }

    #[test]
    fn an_unknown_command_is_rejected() {
        let error = parse(&args(&["frobnicate"]), &defaults()).expect_err("must be rejected");
        assert!(format!("{error:#}").contains("unknown command 'frobnicate'"));
    }

    #[test]
    fn rollback_takes_an_agent_name() -> anyhow::Result<()> {
        assert_eq!(
            parse(&args(&["rollback", "math"]), &defaults())?,
            Command::Rollback {
                agent: "math".to_owned()
            }
        );
        Ok(())
    }
}
