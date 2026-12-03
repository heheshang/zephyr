//! RSI 改进循环的命令行入口。
//!
//! # 与主程序的关系
//!
//! 这个二进制**不启动 REPL**。它做改进循环相关的事：
//! 生成提案、查看提案、提升/回滚、跑完整循环。
//!
//! 为什么不塞进主程序的斜杠命令，理由见
//! [`zephyr::app::improve_cli`] 的模块文档——核心是
//! **提升会影响运行中的 agent 树，但已构造的 agent 不会变**，
//! 这在 REPL 里会造成"执行了却看不到变化"的困惑。

use zephyr::app::{
    improve_cli::{Command, ImproveCli},
    prompts::defaults,
};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenv::dotenv().ok();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = zephyr::app::improve_cli::parse(&args, &defaults())?;

    if command == Command::Help {
        print_help();
        return Ok(());
    }

    let cli = ImproveCli::new()?;

    match command {
        Command::Help => print_help(),

        Command::Propose { agent } => {
            let proposal_id = cli.propose(&agent).await?;
            println!("已生成提案：{proposal_id}");
            println!("查看：zephyr-improve show {proposal_id}");
            println!("提升：zephyr-improve promote {proposal_id}");
        }

        Command::List { agent } => {
            let target = zephyr::improve::EditableTarget::prompt(&agent);
            let proposals = cli.store.list_proposals(&target)?;

            println!("== {agent} 的提案（{} 条）==", proposals.len());
            if proposals.is_empty() {
                println!("（还没有提案——用 'zephyr-improve propose {agent}' 生成一个）");
                return Ok(());
            }

            // 生效版本只查一次——它不随提案变化。
            let active_id = cli
                .store
                .active_version(&target)?
                .map(|active| active.proposal_id);
            for proposal in proposals {
                let marker = if active_id.as_deref() == Some(proposal.id.as_str()) {
                    " *"
                } else {
                    "  "
                };
                println!("{marker} {}  {}", proposal.id, proposal.created_at);
                println!("      理由: {}", proposal.rationale);
            }
        }

        Command::Show { proposal } => {
            let Some(record) = cli.store.get_proposal(&proposal)? else {
                anyhow::bail!("proposal '{proposal}' does not exist");
            };
            let evaluations = cli.store.list_evaluations(&proposal)?;

            println!("== 提案 {proposal} ==");
            println!(
                "目标: {} / {}",
                record.target.kind.as_str(),
                record.target.key
            );
            println!("父版本: {:?}", record.parent_version);
            println!("证据引用: {}", record.evidence_refs.join(", "));
            println!("创建于: {}", record.created_at);
            println!("\n-- 理由 --\n{}", record.rationale);
            println!("\n-- 候选内容 --\n{}", record.content);

            println!("\n-- 评估记录（{} 条）--", evaluations.len());
            for evaluation in evaluations {
                println!(
                    "  metric={} value={:.2} verdict={:?} at={}",
                    evaluation.metric_name,
                    evaluation.metric_value,
                    evaluation.verdict,
                    evaluation.evaluated_at
                );
            }
        }

        Command::Promote { proposal } => cli.promote(&proposal)?,

        Command::Rollback { agent } => cli.rollback(&agent)?,

        Command::Run { agent, rounds } => cli.run(&agent, rounds).await?,

        Command::WriteBack {
            report,
            proposal,
            run_id,
        } => {
            println!("== 门禁结果回写 ==");
            let count = cli.write_back(&report, &proposal, &run_id)?;
            println!("共回写 {count} 条评估记录（提案 {proposal}，运行 {run_id}）。");
        }
    }

    Ok(())
}

/// 打印帮助。
fn print_help() {
    println!(
        r#"zephyr-improve —— RSI 改进循环命令行

用法：
  zephyr-improve propose  <agent>          生成候选提案
  zephyr-improve list     <agent>          列出该目标的提案
  zephyr-improve show    <proposal-id>    查看提案详情与评估记录
  zephyr-improve promote <proposal-id>    提升为生效版本
  zephyr-improve rollback <agent>          回滚到上一版
  zephyr-improve run     <agent> [rounds] 跑完整改进循环（含回放与门槛）
  zephyr-improve write-back <report.json> <proposal-id> [run-id]
                                         把 CI 门禁结果回写进评估记录

可用的 agent：
  {}

提示：
  · 'run' 跑完只记录判定结果，**不会自动提升**——提升是独立的、人工的动作。
  · 提升/回滚在**重启 zephyr 后**才生效（已构造的 agent 不会自动更新）。
  · 判定脚本缺失或不可用时，评估会明确失败而不是静默放行。"#,
        defaults().keys().cloned().collect::<Vec<_>>().join(", ")
    );
}
