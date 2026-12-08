use std::sync::Arc;

use tokio::task::JoinSet;
use zephyr::{
    constant::{self},
    gaia::{
        dataset::{download_gaia_dataset_attachments, load_gaia_dataset},
        evaluator::{evaluate_gaia_single, evaluate_gaia_single_with_tools},
        model::{GaiaOutput, GaiaRow},
        report::{GaiaOutcome, GaiaSummary, summarize},
    },
    llm::semaphore::get_semaphore,
    tool::{ToolBox, build_toolbox, final_answer::FinalAnswerTool},
};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenv::dotenv().ok();

    tracing_subscriber::fmt()
        .with_target(true)
        .with_max_level(tracing::Level::INFO)
        .init();

    gaia_experiment().await
}

pub async fn gaia_experiment() -> anyhow::Result<()> {
    let model = constant::GPT_6_LUNA_PRO_MODEL;
    let problems = load_gaia_dataset().await?;
    download_gaia_dataset_attachments().await?;

    let problems_with_files: Vec<&GaiaRow> =
        problems.iter().filter(|r| r.file_name.is_some()).collect();
    let problems_with_zips: Vec<&GaiaRow> = problems
        .iter()
        .filter(|r| r.file_name.clone().is_some_and(|r| r.ends_with(".zip")))
        .collect();

    println!("Total problems: {}", problems.len());
    println!("Problem with attachments: {}", problems_with_files.len());
    println!("Problem with zips: {}", problems_with_zips.len());

    let without_tools = run_without_tools(&problems, model).await;

    // With Tools

    let mut toolbox = build_toolbox().await?;
    zephyr::tool::code::register_code_tools(&mut toolbox).await?;
    toolbox.insert(Box::new(FinalAnswerTool::<GaiaOutput>::new()));
    let toolbox = Arc::new(toolbox);

    let with_tools = run_with_tools(&problems, model, toolbox).await;

    print_summary("Without tools", &without_tools);
    print_summary("With tools", &with_tools);

    Ok(())
}

/// 不带工具跑完整批题目。
///
/// 汇总口径由 [`summarize`] 统一给出：执行失败的题目**留在分母里**。
async fn run_without_tools(problems: &[GaiaRow], model: &str) -> GaiaSummary {
    let mut set = JoinSet::new();

    for problem in problems.iter() {
        let problem = problem.clone();
        let model = model.to_owned();
        set.spawn(async move {
            let _permit = get_semaphore().acquire().await?;
            let eval = evaluate_gaia_single(problem, &model).await;
            Ok::<_, anyhow::Error>(eval)
        });
    }

    let mut outcomes = Vec::with_capacity(problems.len());
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(Ok(eval)) => {
                tracing::info!("{eval:#?}");
                outcomes.push(GaiaOutcome::Evaluated(eval));
            }
            Ok(Err(e)) => {
                tracing::error!("Task error: {e:#}");
                outcomes.push(GaiaOutcome::Failed);
            }
            Err(join_err) => {
                tracing::error!("Task panicked/cancelled: {join_err}");
                outcomes.push(GaiaOutcome::Failed);
            }
        }
    }

    summarize(&outcomes)
}

/// 带工具跑完整批题目。
async fn run_with_tools(problems: &[GaiaRow], model: &str, toolbox: Arc<ToolBox>) -> GaiaSummary {
    let mut set = JoinSet::new();

    for problem in problems.iter() {
        let problem = problem.clone();
        let model = model.to_owned();
        let toolbox = toolbox.clone();
        set.spawn(async move {
            let _permit = get_semaphore().acquire().await?;
            let eval = evaluate_gaia_single_with_tools(problem, &model, toolbox).await;
            Ok::<_, anyhow::Error>(eval)
        });
    }

    let mut outcomes = Vec::with_capacity(problems.len());
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(Ok(eval)) => {
                tracing::info!("{eval:#?}");
                outcomes.push(GaiaOutcome::Evaluated(eval));
            }
            Ok(Err(e)) => {
                tracing::error!("Task error: {e:#}");
                outcomes.push(GaiaOutcome::Failed);
            }
            Err(join_err) => {
                tracing::error!("Task panicked/cancelled: {join_err}");
                outcomes.push(GaiaOutcome::Failed);
            }
        }
    }

    summarize(&outcomes)
}

/// 打印一批题目的评测结果。
fn print_summary(label: &str, summary: &GaiaSummary) {
    println!(
        "{label} done: {} evaluated, {} failed, accuracy = {:.2}%",
        summary.total,
        summary.failed(),
        summary.accuracy() * 100.0
    );
}
