//! 进化类命令：`/evolve` `/evolve-log`。
//!
//! # 命令语义
//!
//! - `/evolve` —— 查看当前基因组、能力/成本指标、隔离白名单、课程顺序；
//! - `/evolve run` —— 跑一轮进化（证据 → 候选 → 回放 → 门槛 → 生效）；
//! - `/evolve rollback` —— 回到上一代内容，生成新代数；
//! - `/evolve meta` —— 元改进（换提案模板）；
//! - `/evolve-log [n]` —— 提升审计账。
//!
//! ⚠️ `/evolve` 与 `/evolve run` 是**不同的东西**：前者只读，
//! 后者会真的跑一轮评估（要调 LLM、要花 token）。

use crate::app::App;

/// `/evolve`：查看当前基因组；`/evolve run` 跑一轮自动进化。
///
/// 全自动模式下，跑完即把通过的候选热替换为生效版本；下一次
/// `run_turn` 会取到新的快照。
pub async fn evolve(app: &mut App, subcommand: Option<&str>) -> anyhow::Result<()> {
    if subcommand == Some("rollback") {
        return rollback_evolution(app);
    }
    if subcommand == Some("meta") {
        return run_meta_evolution(app).await;
    }
    if subcommand != Some("run") {
        return print_evolution_status(app);
    }

    if app
        .evolution_running
        .swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        println!("已有进化循环在运行。");
        return Ok(());
    }

    let cases = crate::evolution::load_default_cases()?;
    if cases.is_empty() {
        println!(
            "没有可用的进化用例：{}",
            crate::constant::EVAL_REGRESSION_CASES
        );
        return Ok(());
    }

    let registry = crate::evolution::load_registry(&app.model);
    let cycle = crate::evolution::EvolutionCycle {
        baseline: app.live.baseline(),
        live: app.live.clone(),
        store: app.evolution_store.clone(),
        cases,
        registry,
        config: crate::app::evolution_experiment_config(&app.model),
        max_candidates: crate::app::evolution_max_candidates(),
        max_generations: crate::app::evolution_max_generations(),
        auto_rollback: crate::app::evolution_auto_rollback(),
        llm_proposals: crate::app::evolution_llm_proposals(),
        proposal_template: None,
        activate: true,
        // `/evolve` 是**人工**触发的提升。
        auto_promote: false,
        max_tokens: crate::app::evolution_max_tokens(),
        holdout_ratio: crate::app::evolution_holdout_ratio(),
    };

    println!("== 进化循环开始 ==");
    let outcome = match cycle.run().await {
        Ok(outcome) => outcome,
        Err(error) => {
            app.evolution_running
                .store(false, std::sync::atomic::Ordering::SeqCst);
            return Err(error);
        }
    };
    app.evolution_running
        .store(false, std::sync::atomic::Ordering::SeqCst);

    if let Some(rolled_back) = &outcome.rolled_back {
        println!("检测到退化，已自动回滚到父版本：{rolled_back}");
    }
    println!(
        "基线：质量 {:.3}，回答 {:.3}，工具 {:.3}，链路 {:.3}，p95 {}ms，tokens {}",
        outcome.baseline.quality_score(),
        outcome.baseline.answer_accuracy,
        outcome.baseline.tool_accuracy,
        outcome.baseline.chain_score,
        outcome.baseline.latency_p95_ms,
        outcome.baseline.mean_total_tokens,
    );
    println!(
        "token 明细：{}",
        breakdown_text(&outcome.baseline.token_breakdown)
    );
    // 本轮花费与预算。
    //
    // **必须可见**：用户要能区分「没有更好的候选」（已收敛）
    // 与「候选还没评估就被预算掐断了」（该给更多预算）。
    // 预算超限若静默，就成了「进化莫名其妙不动了」。
    match outcome.token_budget {
        Some(limit) => println!(
            "本轮 token 用量：{} / 预算 {}（跳过 {} 个候选）",
            outcome.tokens_spent, limit, outcome.candidates_skipped
        ),
        None => println!("本轮 token 用量：{}（未设预算）", outcome.tokens_spent),
    }
    // 判分集构成。
    //
    // **必须可见**：用户要能区分「进化整体表现好」与
    // 「进化在 80% 的用例上表现好」——这是两个不同的结论。
    println!(
        "判分集：可见 {} 条 / 隐藏 {} 条（提案者看不到隐藏集）",
        outcome.visible_cases, outcome.holdout_cases
    );
    // 被淘汰的进化规则（遗忘机制）。
    //
    // **必须可见**：用户要看到进化在**清理**，
    // 而不是只看到「提示词越来越长」。
    // 遗忘是静默的话，就没人知道进化在删东西——
    // 而「进化会删东西」本身就是需要被信任的事。
    if !outcome.hints_forgotten.is_empty() {
        println!(
            "本轮淘汰了 {} 条已被证伪的进化规则：",
            outcome.hints_forgotten.len()
        );
        for hint in &outcome.hints_forgotten {
            println!("  - {hint}");
        }
    }
    for candidate in &outcome.candidates {
        println!(
            "  [{}] g{} {} -> 质量 {:.3} / 回答 {:.3} / 工具 {:.3} / 链路 {:.3} / p95 {}ms / tokens {}: {} {}",
            candidate.dimension.as_str(),
            candidate.generation,
            candidate.genome_id,
            candidate.metrics.quality_score(),
            candidate.metrics.answer_accuracy,
            candidate.metrics.tool_accuracy,
            candidate.metrics.chain_score,
            candidate.metrics.latency_p95_ms,
            candidate.metrics.mean_total_tokens,
            candidate.decision.verdict_label(),
            candidate.decision.reason(),
        );
    }

    match &outcome.promoted {
        Some(genome) => {
            println!(
                "已生效：generation {}（genome {}）",
                genome.generation, genome.id
            );
            let snapshot = app.live.current();
            app.root = snapshot.root.clone();
            app.agents = snapshot.agents.clone();
        }
        None => println!("本轮没有候选通过门槛，保持当前版本。"),
    }
    Ok(())
}

/// 打印提升审计账。
///
/// # 为什么需要这个命令
///
/// 自动进化通过门槛后会**直接热替换**生效版本，后台路径只往 stderr
/// 打一行——用户在 REPL 里看不见自己跑的是哪个版本、为什么换的。
///
/// 这不是「不许自动改」，而是「自动改了必须**可查、可否决**」。
/// 这张账让「变了什么、依据是什么」随时可查，
/// 且发现变差时能精确退回出问题的那一次（而不是靠记忆猜）。
pub fn print_evolution_log(app: &App, limit_arg: Option<&str>) {
    let Some(store) = &app.evolution_store else {
        println!("进化仓库不可用，没有审计记录。");
        return;
    };
    let limit = limit_arg
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(10)
        .clamp(1, 100);
    let audits = match store.list_activation_audit(limit) {
        Ok(audits) => audits,
        Err(error) => {
            println!("读取审计记录失败：{error:#}");
            return;
        }
    };
    if audits.is_empty() {
        println!("还没有提升记录。");
        return;
    }
    println!("== 提升审计（最新的在前）==");
    for audit in audits {
        println!(
            "g{} [{}] {} -> 质量 {:.3} -> {:.3}：{}",
            audit.generation,
            if audit.auto { "自动" } else { "人工" },
            audit.dimension,
            audit.quality_before,
            audit.quality_after,
            audit.decision_reason
        );
        println!("    理由：{}", audit.rationale);
        println!("    genome：{} @ {}", audit.genome_id, audit.activated_at);
    }
}

/// 跑一轮元改进（换提案模板）。
pub async fn run_meta_evolution(app: &mut App) -> anyhow::Result<()> {
    let Some(store) = &app.evolution_store else {
        println!("进化仓库不可用，无法做元改进。");
        return Ok(());
    };
    let cases = crate::evolution::load_default_cases()?;
    if cases.is_empty() {
        println!("没有可用的进化用例。");
        return Ok(());
    }

    println!("== 元改进开始 ==");
    println!("每个模板会跑一轮普通进化探针（不激活线上版本）。");
    let meta = crate::evolution::MetaCycle {
        baseline: app.live.baseline(),
        live: app.live.clone(),
        store: store.clone(),
        cases,
        registry: crate::evolution::load_registry(&app.model),
        config: crate::app::evolution_experiment_config(&app.model),
    };
    let outcome = meta.run().await?;

    println!(
        "基线模板：最佳被接受质量 {:?}",
        outcome.baseline.best_accepted_quality
    );
    println!(
        "候选模板：最佳被接受质量 {:?}",
        outcome.candidate.best_accepted_quality
    );
    if outcome.activated {
        println!("已激活候选提案模板；下一轮 /evolve run 使用新模板。");
    } else {
        println!("候选模板没有显著更好，保持当前模板。");
    }
    Ok(())
}

/// 回滚到上一代基因组的内容（生成新代数，不删除历史）。
pub fn rollback_evolution(app: &mut App) -> anyhow::Result<()> {
    let Some(store) = &app.evolution_store else {
        println!("进化仓库不可用，无法回滚。");
        return Ok(());
    };
    let current = app.live.current();
    let previous = store
        .list_genomes()?
        .into_iter()
        .filter(|genome| genome.generation < current.generation)
        .max_by_key(|genome| genome.generation);
    let Some(previous) = previous else {
        println!("没有可回滚的历史版本。");
        return Ok(());
    };
    let generation = app.live.rollback(&previous)?;
    let snapshot = app.live.current();
    app.root = snapshot.root.clone();
    app.agents = snapshot.agents.clone();
    println!(
        "已回滚到 genome {} 的内容，生成新代数 {generation}。",
        previous.id
    );
    Ok(())
}

/// token 明细的可读文本。
pub fn breakdown_text(breakdown: &crate::execution::TokenBreakdown) -> String {
    format!(
        "instructions {} / memory {} / strategy {} / history {} / tool_calls {} / tool_results {} / tool_schema {} (total {})",
        breakdown.instructions,
        breakdown.memory,
        breakdown.strategy,
        breakdown.history,
        breakdown.tool_calls,
        breakdown.tool_results,
        breakdown.tool_schema,
        breakdown.total,
    )
}

/// 打印进化引擎状态（只读）。
pub fn print_evolution_status(app: &App) -> anyhow::Result<()> {
    let snapshot = app.live.current();
    println!("== 进化引擎 ==");
    println!(
        "  generation: {}  genome: {}",
        snapshot.generation, snapshot.genome_id
    );
    println!("  agents:");
    for (name, gene) in &snapshot.genome.agents {
        let tools = gene
            .enabled_tools
            .as_ref()
            .map(|tools| tools.len().to_string())
            .unwrap_or_else(|| "all".to_owned());
        println!(
            "    {name}: model={} steps={} max_tokens={} temperature={:?} tools={} chain={:?}",
            gene.model, gene.max_steps, gene.max_tokens, gene.temperature, tools, gene.tool_chain,
        );
    }

    if let Some(store) = &app.evolution_store
        && let Some(metrics) = store.aggregate(&snapshot.genome_id)?
    {
        // 能力与成本**并列**——两个量纲不能混在一起求平均。
        //
        // 文章第 6 条：不能只看能力涨了多少（分子），
        // 必须看烧了多少算力和钱（分母）。
        println!(
            "  能力  质量 {:.3}  回答 {:.3}  工具 {:.3}  链路 {:.3}",
            metrics.quality_score(),
            metrics.answer_accuracy,
            metrics.tool_accuracy,
            metrics.chain_score,
        );
        print_evolution_cost(&metrics);
        println!(
            "  时延  p95 {}ms   token 单次均值 {}",
            metrics.latency_p95_ms, metrics.mean_total_tokens,
        );
        println!("  token 明细：{}", breakdown_text(&metrics.token_breakdown));
    }

    print_evolution_isolation();
    print_evolution_curriculum(app, &snapshot.genome_id);

    println!("  用 `/evolve run` 跑一轮：证据 → 候选 → 回放 → 门槛 → 自动生效。");
    Ok(())
}

/// 打印成本（与能力**并列**，不混进能力指标）。
///
/// 成本**不是**能力——它不能进门槛指标（只能做硬约束）。
/// 但必须能被看到，否则「这点提升值不值这个钱」没法判断。
fn print_evolution_cost(metrics: &crate::evolution::AggregateMetrics) {
    match metrics.mean_cost_usd {
        Some(cost) => {
            println!("  成本  ${cost:.6}/次   （分母：文章第 6 条说的「烧了多少」）");
            // 价格来源必须可见——数字有多新，用户要能判断。
            if let Some(label) = current_price_source() {
                println!("        价格来源：{label}");
            }
        }
        None => {
            // 如实说明为什么没有——不编数字。
            println!(
                "  成本  未定价（内置价表未命中该模型；可用 ZEPHYR_PRICE_INPUT_PER_MTOK 配置）"
            );
        }
    }
}

/// 当前模型的单价来源说明。
fn current_price_source() -> Option<String> {
    let model = crate::constant::GPT_6_LUNA_PRO_MODEL;
    let book = crate::evolution::resolve_prices(model, &[]);
    book.source_label(model)
}

/// 打印课程顺序（先修哪条）。
///
/// **必须可见**——文章第 2 条的 L3 是「自己规划学习数据、任务课程」，
/// 用户要能看到「这轮先修哪条、为什么是它」。
fn print_evolution_curriculum(app: &App, genome_id: &str) {
    let cases = match crate::evolution::load_default_cases() {
        Ok(cases) => cases,
        Err(_) => return,
    };
    let rates = match &app.evolution_store {
        Some(store) => match store.failed_cases(genome_id) {
            Ok(failed) => crate::evolution::failure_rates(&failed),
            Err(_) => crate::evolution::FailureRates::new(),
        },
        None => crate::evolution::FailureRates::new(),
    };

    let ordered = crate::evolution::order_curriculum(&cases, &rates);
    let failing = crate::evolution::curriculum::failing_cases(&cases, &rates);

    if failing.is_empty() {
        println!("  课程顺序：全部用例通过，本轮无优先修复目标。");
        return;
    }

    println!(
        "  课程顺序：先修 {} 条失败用例（{} 条用例按课程排序评估）",
        failing.len(),
        ordered.len()
    );
    for case in failing.iter().take(5) {
        let rate = rates.get(&case.case_id).copied().unwrap_or(0.0);
        println!(
            "    {} [{}] 失败率 {:.0}%",
            case.case_id,
            case.tier,
            rate * 100.0
        );
    }
    if failing.len() > 5 {
        println!("    …… 其余 {} 条", failing.len() - 5);
    }
}

/// 打印评估隔离状态。
///
/// **必须可见**——用户要能确认「这次进化没有在我的机器上乱跑东西」。
/// 静悄悄的隔离一旦失效，没人知道。
fn print_evolution_isolation() {
    let cases = match crate::evolution::load_default_cases() {
        Ok(cases) => cases,
        Err(error) => {
            println!("  评估隔离：用例加载失败（{error}），本轮退回「非危险工具」兜底。");
            return;
        }
    };

    let allowlist = crate::evolution::allowed_tools(&cases);
    if allowlist.is_empty() {
        println!("  评估隔离：用例未声明期望工具，本轮退回「非危险工具」兜底。");
        println!(
            "           危险工具（{}）已隔离。",
            crate::evolution::DANGEROUS_TOOLS.join("、")
        );
        return;
    }

    println!(
        "  评估隔离：仅 {} 个工具可用（白名单），危险工具已隔离。",
        allowlist.len()
    );
    println!(
        "           可用：{}",
        allowlist.iter().cloned().collect::<Vec<_>>().join("、")
    );
    println!(
        "           已隔离：{}",
        crate::evolution::DANGEROUS_TOOLS.join("、")
    );
}
