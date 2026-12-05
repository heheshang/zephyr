//! 终端交互式应用的**组装层**。
//!
//! # 职责划分
//!
//! `main.rs` 只负责"进程的生命周期"：解析参数 → 启动 → REPL 循环 → 退出。
//! 真正组装的逻辑放在这里，按职责拆成若干子模块：
//!
//! ```text
//!   app/
//!   ├── mod.rs        ── App / Features 数据结构，模块入口
//!   ├── builder.rs    ── 组装工具箱、agent 树、可选能力
//!   ├── prompts.rs    ── 各 agent 的系统提示词
//!   ├── a2a.rs        ── A2A 配置、服务端启动、远端 peer 发现
//!   ├── input.rs      ── 终端输入读取
//!   ├── turn.rs       ── 执行一个用户回合（含工具审批）
//!   ├── commands.rs   ── 斜杠命令处理
//!   ├── evaluation.rs ── 采集层组装 + 回合收尾（Transcript / Outcome）
//!   ├── render.rs     ── 终端渲染（颜色 / Markdown / 横幅）
//!   └── help.rs       ── 帮助文本
//! ```
//!
//! # 数据流
//!
//! ```text
//!   main()
//!     │
//!     ├─▶ builder::build_app()
//!     │      ├── 工具箱（MCP + 本地工具）
//!     │      ├── agent 树（assistant / researcher / math / coder）
//!     │      ├── 可选能力（记忆库、知识库）
//!     │      └── A2A（服务端 + 远端 peer 工具）
//!     │
//!     ├─▶ loop
//!     │      ├── "/xxx" ──▶ commands::handle_command()
//!     │      └── "问题"  ──▶ turn::run_turn()
//!     │
//!     └─▶ 退出
//! ```

use crate::constant::ADD_KNOWLEDGE_TOOL_NAME;
pub mod a2a;
pub mod builder;
pub mod commands;
pub mod evaluation;
pub mod help;
pub mod input;
pub mod profiles;
pub mod prompts;
pub mod render;
pub mod turn;

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::{
    agent::{context::ExecutionContext, model::Agent},
    app::evaluation::SharedEvaluator,
    evolution::{EvolutionStore, LiveTree},
    knowledge::knowledge_base::KnowledgeBaseManager,
    memory::memory_manager::TaskMemoryManager,
};

pub use builder::build_app;

/// 启动时探测到的能力开关。
///
/// 终端横幅与 `/status` 需要如实反映"哪些能力真的可用"，
/// 因此这里记录的是**探测结果**，而不是"用户请求了什么"。
///
/// # 为什么只留这四项
///
/// 这里只保留**在 `App` 里找不到对应事实**的能力开关。
/// 凡是能从 `App` 的其他字段推导出来的，都不重复存一份——
///
/// | 能力 | 唯一事实来源 |
/// |---|---|
/// | 长期记忆 | `App::memory.is_some()` |
/// | 文档知识库 | `App::knowledge.is_some()` |
/// | A2A 服务端 | `App::a2a_addr.is_some()` |
/// | 远端 A2A peer 数 | `App::a2a_peer_names.len()` |
///
/// 重复存储会带来一个具体的坑：`App::memory` 初始化失败时 `None`，
/// 而 `Features::memory` 忘了同步成 `false`，
/// 终端就会显示"记忆：on"但实际什么也记不住。
/// 这种"两份状态不一致"的 bug 编译不报错、测试不报错，只在运行时显形。
#[derive(Debug, Clone, Copy, Default)]
pub struct Features {
    /// MCP 客户端是否连上了外部 MCP Server。
    ///
    /// 没有对应字段可推导：`MCP` 连上与否不影响任何 `App` 字段。
    pub mcp: bool,
    /// 沙箱代码执行是否可用。
    ///
    /// 没有对应字段可推导：沙箱是否起来只影响 `coder` 的工具箱内容。
    pub code: bool,
    /// 沙箱里是否发现了技能（skills）。
    ///
    /// 没有对应字段可推导：skills 只是一段系统提示词，不是独立能力。
    pub skills: bool,
    /// A2A 服务端是否开启了鉴权。
    ///
    /// 之所以保留：服务端**没启动**时，"开了鉴权"是误导；
    /// 因此这个开关只在服务端已启动时才有意义，
    /// 组合判断由 [`Features::a2a_auth_enabled`] 给出。
    pub a2a_auth: bool,
}

impl Features {
    /// A2A 鉴权是否**真的生效**。
    ///
    /// 服务端没起时说"已启用鉴权"是误导——没有服务端就没有鉴权可言。
    ///
    /// # 为什么保留这个组合判断
    ///
    /// `a2a_auth` 是"用户配置了 Token"，`a2a_addr.is_some()` 是"服务端真的在跑"。
    /// 两者**同时成立**才是"鉴权生效"——这正是需要收进类型的那种组合判断。
    /// 单独看任一个字段都不足以回答这个问题。
    ///
    /// 至于"A2A 服务端有没有启动"，直接用 `App::a2a_addr.is_some()` 即可，
    /// 不需要额外的方法——那只是 `is_some()` 的别名。
    pub fn a2a_auth_enabled(&self, a2a_addr: Option<&String>) -> bool {
        self.a2a_auth && a2a_addr.is_some()
    }
}

/// 终端应用的全部运行时状态。
pub struct App {
    /// 当前使用的模型名。
    pub model: String,
    /// 当前会话 id。
    pub session_id: String,
    /// 根 agent（协调员）。
    pub root: Arc<Agent>,
    /// agent 树按名字索引，方便 `/agents` `/tools` 查询。
    pub agents: HashMap<String, Arc<Agent>>,
    /// 当前执行上下文（携带会话与事件）。
    pub context: ExecutionContext,
    /// 长期记忆库（不可用时为 `None`）。
    pub memory: Option<Arc<TaskMemoryManager>>,
    /// 文档知识库（不可用时为 `None`）。
    pub knowledge: Option<Arc<KnowledgeBaseManager>>,
    /// 能力开关。
    pub features: Features,
    /// A2A 服务端地址（未启动时为 `None`）。
    pub a2a_addr: Option<String>,
    /// 已接入的远端 A2A agent 名称（对应工具箱里的同名工具）。
    pub a2a_peer_names: Vec<String>,
    /// 采集层：负责产出 Transcript 与 Outcome，不负责打分。
    pub evaluator: SharedEvaluator,
    /// 是否为一次性模式（`cargo run -- "问题"`）。
    ///
    /// 一次性模式下不启动 A2A 服务端——进程马上就退出，
    /// 服务端来不及被调用。这个标记让 `/a2a` 能解释原因，
    /// 而不是含糊地说"未启动"。
    pub one_shot: bool,
    /// 当前生效的进化树。每个回合开始时从这里取快照。
    pub live: std::sync::Arc<LiveTree>,
    /// 进化状态仓库（基因组 / 指标 / 激活历史）。
    pub evolution_store: Option<std::sync::Arc<EvolutionStore>>,
    /// 是否启用自动进化循环。
    pub evolution_auto: bool,
    /// 每多少个用户回合触发一次自动进化。
    pub evolution_every_turns: u64,
    /// 距离上次触发已经过去的用户回合数。
    pub turns_since_evolution: u64,
    /// 是否有进化循环正在后台运行（防止重复触发）。
    pub evolution_running: Arc<AtomicBool>,
    /// 哪些 agent 的系统提示词用了非内置默认值。
    ///
    /// 由改进层解析得出（磁盘提示词或被接受的改进版本）。
    /// `/status` 展示它，让用户知道"现在跑的不是内置提示词"——
    /// 否则提示词被改过这件事完全不可见。
    pub customized_prompts: Vec<String>,
}

/// 构造进化实验配置（自动调度与 `/evolve run` 共用）。
///
/// 所有成本/稳定性参数都从环境变量读取，避免两处写死不一致。
pub fn evolution_experiment_config(model: &str) -> crate::evolution::ExperimentConfig {
    let temperature = crate::env::env_f64(crate::constant::EVOLUTION_TEMPERATURE_ENV)
        .map(|value| value.clamp(0.0, 2.0) as f32)
        .unwrap_or(0.0);
    crate::evolution::ExperimentConfig {
        trials: crate::env::env_usize(crate::constant::EVOLUTION_TRIALS_ENV, 2).max(2),
        judge_model: Some(model.to_owned()),
        max_cases: Some(crate::env::env_usize(crate::constant::EVOLUTION_MAX_CASES_ENV, 6).max(2)),
        capture_outcome: true,
        blocked_tools: vec![ADD_KNOWLEDGE_TOOL_NAME.to_owned()],
        // 白名单由 `EvolutionCycle` 按用例推导后填入——
        // 这里构造时还没有用例集，填 `None` 走黑名单路径。
        tool_allowlist: None,
        // 课程顺序由 `EvolutionCycle` 按失败率排序后填入——
        // 同样需要用例集，这里填 `None` 走原始顺序。
        case_order: None,
        model_prices: HashMap::new(),
        temperature_override: Some(temperature),
    }
}

/// 每轮最多评估多少个候选。
pub fn evolution_max_candidates() -> usize {
    crate::env::env_usize(crate::constant::EVOLUTION_MAX_CANDIDATES_ENV, 4).max(1)
}

/// 多代搜索的最大代数。
pub fn evolution_max_generations() -> usize {
    crate::env::env_usize(crate::constant::EVOLUTION_GENERATIONS_ENV, 1).max(1)
}

/// 生效版本明显退化时是否自动回滚。
pub fn evolution_auto_rollback() -> bool {
    crate::env::env_flag(crate::constant::EVOLUTION_AUTO_ROLLBACK_ENV, true)
}

/// 是否让 LLM 基于失败证据生成额外提示词候选。
pub fn evolution_llm_proposals() -> bool {
    crate::env::env_flag(crate::constant::EVOLUTION_LLM_PROPOSALS_ENV, true)
}

/// 单轮进化的 token 硬上限（0 或未设置 = 不限）。
///
/// 0 视为**不限**（与其它环境变量「0 = 没配」的惯例一致）。
pub fn evolution_max_tokens() -> Option<u64> {
    let value = crate::env::env_usize(crate::constant::EVOLUTION_MAX_TOKENS_ENV, 0);
    if value == 0 { None } else { Some(value as u64) }
}

/// 隐藏测试集占全部用例的比例。
///
/// 提案者看不到 holdout 的失败证据，但 holdout **仍然**参与判分。
/// 设为 0 可关闭切分。
pub fn evolution_holdout_ratio() -> f64 {
    crate::env::env_f64(crate::constant::EVOLUTION_HOLDOUT_RATIO_ENV)
        .map(|value| value.clamp(0.0, 1.0))
        .unwrap_or(crate::evolution::DEFAULT_HOLDOUT_RATIO)
}

impl App {
    /// 回合结束后按节奏触发一次后台进化。
    pub fn schedule_evolution_if_due(&mut self) {
        if self.one_shot || !self.evolution_auto {
            return;
        }
        if self.evolution_running.load(Ordering::SeqCst) {
            return;
        }
        self.turns_since_evolution += 1;
        if self.turns_since_evolution < self.evolution_every_turns {
            return;
        }
        self.turns_since_evolution = 0;

        let cases = match crate::evolution::load_default_cases() {
            Ok(cases) if !cases.is_empty() => cases,
            _ => return,
        };
        let cycle = crate::evolution::EvolutionCycle {
            baseline: self.live.baseline(),
            live: self.live.clone(),
            store: self.evolution_store.clone(),
            cases,
            registry: crate::evolution::load_registry(&self.model),
            config: evolution_experiment_config(&self.model),
            max_candidates: evolution_max_candidates(),
            max_generations: evolution_max_generations(),
            auto_rollback: evolution_auto_rollback(),
            llm_proposals: evolution_llm_proposals(),
            proposal_template: None,
            activate: true,
            // 后台自动进化触发的提升 = **自动**。
            auto_promote: true,
            max_tokens: evolution_max_tokens(),
            holdout_ratio: evolution_holdout_ratio(),
        };

        self.evolution_running.store(true, Ordering::SeqCst);
        let running = self.evolution_running.clone();
        tokio::spawn(async move {
            match cycle.run().await {
                Ok(outcome) => match outcome.promoted {
                    Some(genome) => eprintln!(
                        "evolution: activated generation {} ({})",
                        genome.generation, genome.id
                    ),
                    None => eprintln!("evolution: no candidate passed the gate"),
                },
                Err(error) => eprintln!("evolution: cycle failed: {error:#}"),
            }
            running.store(false, Ordering::SeqCst);
        });
    }
}
