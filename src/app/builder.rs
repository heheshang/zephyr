//! 组装终端应用：工具箱、agent 树、可选能力。
//!
//! # 组装顺序（顺序不可随意调换）
//!
//! ```text
//!   1. 工具箱         ── MCP 连接失败则回退到本地工具
//!   2. 可选能力       ── 记忆库 / 知识库（失败只 warning）
//   3. 工具再分配     ── calculator → math，web_search → researcher
//!   4. A2A peer 发现  ── 必须早于 agent 构造（工具箱建好就固定了）
//!   5. 采集层         ── 必须早于 agent 构造（观测器建好就固定了）
//!   6. agent 树       ── researcher / math / coder → assistant
//!   7. A2A 服务端     ── 一次性模式跳过
//! ```
//!
//! # 失败策略
//!
//! 除了"工具箱完全不可用"之外，所有可选能力的初始化失败都只打印 warning。
//! 一个 agent 框架不该因为记忆库建不起来就整个不能用。

use std::sync::Arc;

use crate::{
    agent::{
        callback::{
            after_tool_callback::search_compressor::SearchCompressor,
            before_llm_callback::{
                context_optimizer::ContextOptimizer, memory_injection::MemoryInjectionCallback,
                strategy_injection::StrategyInjectionCallback,
            },
        },
        context::ExecutionContext,
        model::Agent,
    },
    app::{
        App, Features,
        a2a::{A2AConfig, attach_peers, discover_peers, start_server},
        profiles::{ASSISTANT, CODER, MATH, RESEARCHER},
        prompts::defaults as default_prompts,
        render::styled,
    },
    constant::{
        BASH_TOOL_NAME, EVOLUTION_DB, EXECUTE_PYTHON_TOOL_NAME, GPT_6_LUNA_PRO_MODEL, KNOWLEDGE_DB,
        MEMORY_DB, SESSION_DB, STRATEGY_DB, TEXT_EMBEDDING_3_SMALL_MODEL, ZEPHYR_DIR,
        ZEPHYR_EMBEDDING_DIM_ENV, ZEPHYR_EMBEDDING_MODEL_ENV,
    },
    evolution::{EvolutionStore, LiveTree},
    knowledge::{
        embedder::ApiEmbedder, index::DEFAULT_EMBEDDING_DIM, knowledge_base::KnowledgeBaseManager,
    },
    memory::{memory_manager::TaskMemoryManager, strategy_manager::StrategyRuleManager},
    session::{
        session_manager::{InMemorySessionManager, SessionManager},
        sqlite_manager::SqliteSessionManager,
    },
    tool::{
        GithubStarsTool, ToolBox, build_basic_toolbox, build_toolbox,
        code::register_code_tools,
        knowledge_tool::{AddKnowledgeTool, SearchKnowledgeTool},
        memory_tool::RecallMemoryTool,
    },
};

use uuid::Uuid;

/// 组装应用。
///
/// `one_shot` 表示这是一次性模式（`cargo run -- "问题"`）：
/// 此时不启动 A2A 服务端——进程马上就退出，服务端没有存在的意义。
pub async fn build_app(one_shot: bool) -> anyhow::Result<App> {
    // 本地状态目录只创建一次。"目录在哪"这件事要只有一个来源，
    // 否则既重复又容易在别处漏掉。
    std::fs::create_dir_all(ZEPHYR_DIR)?;

    let model = ASSISTANT.model();

    // 会话持久化是可选能力：打不开库时回退内存实现，只 warning。
    let session_manager: Arc<dyn SessionManager> = match SqliteSessionManager::open(SESSION_DB) {
        Ok(manager) => Arc::new(manager),
        Err(error) => {
            eprintln!("warning: session persistence disabled: {error}");
            Arc::new(InMemorySessionManager::new())
        }
    };

    let (mut available_tools, mcp) = match build_toolbox().await {
        Ok(toolbox) => (toolbox, true),
        Err(err) => {
            eprintln!("warning: MCP unavailable ({err}); using local tools only");
            (build_basic_toolbox(), false)
        }
    };

    let memory = match init_memory(&model) {
        Ok(manager) => Some(Arc::new(manager)),
        Err(err) => {
            eprintln!("warning: long-term memory disabled: {err}");
            None
        }
    };

    // 知识库是可选能力：初始化失败时只打印 warning，不影响对话。
    let knowledge = match init_knowledge() {
        Ok(manager) => Some(Arc::new(manager)),
        Err(err) => {
            eprintln!("warning: knowledge base disabled: {err}");
            None
        }
    };

    // 专家 agent 各领一部分工具：把工具**从公共箱搬进专家箱**，
    // 避免同一个工具同时出现在根助手和专家的工具箱里。
    //
    // "谁拥有哪些工具"由 `profiles.rs` 声明；这里只负责按声明搬运。
    // 搬运而不是复制：根助手看到的是"能自己干"的那部分，
    // 委派给专家的部分由专家独占。
    available_tools.insert(Box::new(GithubStarsTool));

    let mut math_tools = MATH.take_tools(&mut available_tools);
    let mut researcher_tools = RESEARCHER.take_tools(&mut available_tools);
    let mut coder_tools = CODER.take_tools(&mut available_tools);

    let sandbox_prompt = match register_code_tools(&mut coder_tools).await {
        Ok(prompt) => prompt,
        Err(err) => {
            eprintln!("warning: code execution disabled: {err}");
            String::new()
        }
    };

    let code =
        coder_tools.contains(EXECUTE_PYTHON_TOOL_NAME) || coder_tools.contains(BASH_TOOL_NAME);
    let skills = sandbox_prompt.contains("Available Skills");

    for toolbox in [
        &mut available_tools,
        &mut researcher_tools,
        &mut math_tools,
        &mut coder_tools,
    ] {
        add_memory_tool(toolbox, &memory);
    }

    // 知识库检索给到根助手和 researcher（负责查资料的专家）；
    // 入库工具只给根助手，由它统一管理资料，避免各 Agent 重复写入。
    add_knowledge_tools(&mut available_tools, &knowledge);
    add_knowledge_tools(&mut researcher_tools, &knowledge);
    if let Some(manager) = &knowledge {
        available_tools.insert(Box::new(AddKnowledgeTool::new(manager.clone())));
    }

    // ---- 远端 A2A peer ----
    //
    // 必须在根助手**构造之前**发现 peer：工具箱是 `Arc<HashMap>`，
    // agent 一旦建好，工具就固定了，没法再往里塞远端 agent 工具。
    let a2a_config = A2AConfig::from_env();
    let peers = discover_peers(&a2a_config.peers, &a2a_config.token).await;
    let a2a_peer_names = attach_peers(&mut available_tools, peers);

    // ---- 采集层 ----
    //
    // 可选能力：初始化失败只 warning，不影响对话。
    // 采集层只负责产出 Transcript / Outcome，不做任何打分。
    //
    // **必须在 agent 树构造之前**：观测器是 agent 的一个字段，
    // agent 一旦建好就固定了。晚一步注入，agent 会带上默认的
    // `NullObserver`，span 会全部消失。
    let evaluator = match crate::app::evaluation::Evaluator::init(
        memory.is_some().then_some(MEMORY_DB),
        knowledge.is_some().then_some(KNOWLEDGE_DB),
    ) {
        Ok(evaluator) => std::sync::Arc::new(evaluator),
        Err(error) => {
            eprintln!(
                "{} 采集层未启用: {error:#}",
                crate::app::render::styled("!", "1;33")
            );
            // 降级路径也不 panic：连降级初始化都失败时，把错误交给上层，
            // 让调用方决定是否继续（这里用 `?` 传播）。
            std::sync::Arc::new(crate::app::evaluation::Evaluator::init(None, None)?)
        }
    };
    let observer = evaluator.observer();

    let strategy = match init_strategy(&model) {
        Ok(manager) => Some(Arc::new(manager)),
        Err(err) => {
            // 策略规则是**辅助功能**——初始化失败不该让整个程序起不来。
            tracing::warn!("strategy rule store unavailable: {err}");
            None
        }
    };

    let callbacks = Callbacks::new(memory.clone(), strategy);

    // ---- 初始提示词 ----
    //
    // 基线树使用内置提示词；之后的进化由 `LiveTree` 在回合边界热替换。
    let defaults = default_prompts();
    let instruction = |name: &str| defaults.get(name).cloned().unwrap_or_default();

    let researcher = Arc::new(callbacks.decorate(make_agent(
        &RESEARCHER,
        instruction(RESEARCHER.name),
        researcher_tools,
        observer.clone(),
        session_manager.clone(),
    )));
    let math = Arc::new(callbacks.decorate(make_agent(
        &MATH,
        instruction(MATH.name),
        math_tools,
        observer.clone(),
        session_manager.clone(),
    )));

    let mut coder_instructions = instruction(CODER.name);
    if !sandbox_prompt.is_empty() {
        coder_instructions.push_str("\n\n");
        coder_instructions.push_str(&sandbox_prompt);
    }
    let coder = Arc::new(callbacks.decorate(make_agent(
        &CODER,
        coder_instructions,
        coder_tools,
        observer.clone(),
        session_manager.clone(),
    )));

    let root = Arc::new(callbacks.decorate(make_agent(
        &ASSISTANT,
        instruction(ASSISTANT.name),
        available_tools,
        observer.clone(),
        session_manager.clone(),
    )));
    root.set_sub_agents(vec![researcher.clone(), math.clone(), coder.clone()])?;

    let evolution_store = match EvolutionStore::open(EVOLUTION_DB) {
        Ok(store) => Some(Arc::new(store)),
        Err(error) => {
            eprintln!("{} 进化状态仓库不可用: {error:#}", styled("!", "1;33"));
            None
        }
    };
    let live = Arc::new(LiveTree::new(
        root.clone(),
        session_manager.clone(),
        evolution_store.clone(),
    )?);
    let evolution_auto = crate::env::env_flag(crate::constant::EVOLUTION_AUTO_ENV, true);
    let evolution_every_turns =
        crate::env::env_usize(crate::constant::EVOLUTION_EVERY_TURNS_ENV, 10).max(1) as u64;
    if evolution_auto {
        println!(
            "{} 自动进化: 每 {evolution_every_turns} 个回合评估一次（ZEPHYR_EVOLUTION_AUTO=0 关闭）",
            styled("+", "1;32")
        );
    }

    let snapshot = live.current();
    let root = snapshot.root.clone();
    let agents = snapshot.agents.clone();

    let session_id = format!("chat-{}", Uuid::new_v4());
    let session = root
        .session_manager()
        .get_or_create(&session_id, None)
        .await?;

    // ---- A2A 服务端 ----
    //
    // 一次性模式下跳过：进程马上就要退出，服务端来不及被任何人调用，
    // 只是白占一个端口。peer 接入不受影响——那是为了让本次回答能
    // 跨进程委派。
    let a2a_addr = if one_shot {
        None
    } else {
        match start_server(&root, &live, &a2a_config).await {
            Ok(addr) => {
                println!("{} A2A 服务端: {addr}", styled("+", "1;32"));
                Some(addr)
            }
            Err(error) => {
                eprintln!("{} A2A 服务端未启动: {error:#}", styled("!", "1;33"));
                None
            }
        }
    };

    Ok(App {
        model,
        session_id,
        root,
        agents,
        context: ExecutionContext::new(session),
        memory,
        knowledge,
        a2a_addr,
        a2a_peer_names,
        evaluator,
        one_shot,
        live,
        evolution_store,
        evolution_auto,
        evolution_every_turns,
        turns_since_evolution: 0,
        evolution_running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        customized_prompts: Vec::new(),
        features: Features {
            mcp,
            code,
            skills,
            a2a_auth: a2a_config.auth_enabled(),
        },
    })
}

/// 组装一组共享的 callback。
///
/// 四个 callback 分别负责：
///
/// - `ContextOptimizer`：token 超阈值时压缩上下文；
/// - `MemoryInjectionCallback`：每轮 LLM 调用前注入相关长期记忆；
/// - `StrategyInjectionCallback`：把该 agent 的策略规则注入 instructions；
/// - `SearchCompressor`：工具返回结果过长时压缩。
struct Callbacks {
    optimizer: Arc<ContextOptimizer>,
    memory_injection: Option<Arc<MemoryInjectionCallback>>,
    strategy_manager: Option<Arc<StrategyRuleManager>>,
    search_compressor: Arc<SearchCompressor>,
}

impl Callbacks {
    fn new(
        memory: Option<Arc<TaskMemoryManager>>,
        strategy: Option<Arc<StrategyRuleManager>>,
    ) -> Self {
        Self {
            optimizer: Arc::new(ContextOptimizer::new(GPT_6_LUNA_PRO_MODEL)),
            memory_injection: memory.map(|manager| Arc::new(MemoryInjectionCallback::new(manager))),
            // 策略规则按 **agent 名**分桶，所以回调必须在 `decorate` 时
            // 按当前 agent 重新构造——不能在这里提前绑定一个默认名，
            // 否则所有 agent 都会读到同一个桶的规则。
            strategy_manager: strategy,
            search_compressor: Arc::new(SearchCompressor),
        }
    }

    /// 把回调挂到一个 agent 上。
    ///
    /// # 顺序为什么重要
    ///
    /// 回调按**注册顺序**执行，因此"谁先注册谁先跑"。
    ///
    /// 策略注入（指令）排在记忆注入（参考）**之前**：
    /// 模型先看到"该怎么做"，再看到"别人怎么做过"，
    /// 后者不会冲淡前者。
    ///
    /// 两者都必须排在上下文压缩**之前**：
    /// `ContextOptimizer` 按 token 阈值决定要不要压缩，
    /// 而刚注入的规则与记忆也是上下文的一部分——
    /// 如果先压缩再注入，注入的内容就绕过了阈值，
    /// token 统计会失准，上下文也可能撑爆窗口。
    ///
    /// 反过来（先压缩再注入）不会导致内容丢失，
    /// 但会导致"压缩阈值算的是压缩前的数据"，阈值形同虚设。
    fn decorate(&self, agent: Agent) -> Agent {
        let mut agent = agent;
        // 先注册策略注入（指令）→ 它先跑。
        // 按当前 agent 名构造，让规则落进正确的桶。
        if let Some(manager) = &self.strategy_manager {
            let agent_name = agent.name().to_owned();
            agent = agent.with_before_llm_callbacks(Arc::new(StrategyInjectionCallback::new(
                manager.clone(),
                agent_name,
            )));
        }
        // 再注册记忆注入（参考）→ 它后跑。
        if let Some(callback) = &self.memory_injection {
            agent = agent.with_before_llm_callbacks(callback.clone());
        }
        // 最后注册上下文压缩 → 它最后跑，能统计到上面两段注入。
        agent
            .with_before_llm_callbacks(self.optimizer.clone())
            .with_after_tool_callbacks(self.search_compressor.clone())
    }
}

/// 当前使用的 embedding 模型。
///
/// 环境变量优先，便于把 embedding 指向本地 Docker 服务（Ollama / TEI /
/// vLLM）；未设置时使用百炼默认模型。
fn embedding_model() -> String {
    crate::env::env_non_empty(ZEPHYR_EMBEDDING_MODEL_ENV)
        .unwrap_or_else(|| TEXT_EMBEDDING_3_SMALL_MODEL.to_owned())
}

/// 当前 embedding 维度。
///
/// 必须与模型实际输出一致；`vec0` 表建库后维度不可改。
fn embedding_dim() -> usize {
    crate::env::env_usize(ZEPHYR_EMBEDDING_DIM_ENV, DEFAULT_EMBEDDING_DIM).max(1)
}

/// 打开长期记忆库。
///
/// 目录由 [`build_app`] 统一创建——这里的职责只有"打开库"。
fn init_memory(chat_model: &str) -> anyhow::Result<TaskMemoryManager> {
    TaskMemoryManager::new(MEMORY_DB, chat_model, embedding_model())
}

/// 打开策略规则库。
///
/// 与记忆库共用 `.zephyr/` 目录，但用不同的 db 文件，互不干扰。
fn init_strategy(chat_model: &str) -> anyhow::Result<StrategyRuleManager> {
    StrategyRuleManager::new(STRATEGY_DB, chat_model, embedding_model())
}

/// 打开文档知识库。
///
/// 与记忆库共用 `.zephyr/` 目录，但用不同的 db 文件，互不干扰。
///
/// 用 [`KnowledgeBaseManager::with_embedder`] 而不是 `new`：
/// `ApiEmbedder` 的默认维度是 1024，本地模型往往不同（如 768），
/// 必须把 `ZEPHYR_EMBEDDING_DIM` 透传进去。
fn init_knowledge() -> anyhow::Result<KnowledgeBaseManager> {
    let embedder = Box::new(ApiEmbedder::new(embedding_model()).with_dim(embedding_dim()));
    KnowledgeBaseManager::with_embedder(KNOWLEDGE_DB, embedder)
}

/// 给 toolbox 挂上记忆检索工具。记忆库不可用时静默跳过。
fn add_memory_tool(toolbox: &mut ToolBox, memory: &Option<Arc<TaskMemoryManager>>) {
    if let Some(manager) = memory {
        toolbox.insert(Box::new(RecallMemoryTool::new(manager.clone())));
    }
}

/// 给 toolbox 挂上知识库检索工具。知识库不可用时静默跳过。
fn add_knowledge_tools(toolbox: &mut ToolBox, knowledge: &Option<Arc<KnowledgeBaseManager>>) {
    if let Some(manager) = knowledge {
        toolbox.insert(Box::new(SearchKnowledgeTool::new(manager.clone())));
    }
}

/// 构造一个 agent。
///
/// `observer` 决定这次运行怎么被记录（默认是 `NullObserver`，什么都不记）。
/// 同一个观测器实例共享给整棵 agent 树，所有 span 才落在同一棵树上。
fn make_agent(
    profile: &crate::app::profiles::AgentProfile,
    instructions: String,
    toolbox: ToolBox,
    observer: crate::observation::SharedObserver,
    session_manager: Arc<dyn SessionManager>,
) -> Agent {
    Agent::new(profile.model(), vec![instructions], Arc::new(toolbox))
        .with_name(profile.name.to_owned())
        .with_description(profile.description.to_owned())
        .with_max_steps(profile.max_steps)
        .with_observer(observer)
        .with_session_manager(session_manager)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::callback::before_llm_callback::BeforeLlmCallback;
    use crate::llm::llm_request::LlmRequest;
    use crate::session::model::Session;
    use std::sync::Mutex;

    /// 记录自己被调用的 callback。
    ///
    /// 用来验证"回调执行顺序"——这是**可观察**的行为，
    /// 而不是靠读代码推断的约定。
    struct RecordingCallback {
        tag: &'static str,
        log: Arc<Mutex<Vec<&'static str>>>,
    }

    #[async_trait::async_trait]
    impl BeforeLlmCallback for RecordingCallback {
        async fn before_llm_call(&self, _session: &mut Session, _llm_request: &mut LlmRequest) {
            self.log.lock().unwrap().push(self.tag);
        }
    }

    /// 跑一遍 agent 上的全部 `before_llm` callback，记录调用顺序。
    async fn run_before_llm_callbacks(agent: &Agent, log: &Arc<Mutex<Vec<&'static str>>>) {
        let mut session = Session::new("s1".to_owned(), None);
        let mut request = LlmRequest::new(Vec::new(), Vec::new());

        for callback in agent.before_llm_callbacks() {
            callback.before_llm_call(&mut session, &mut request).await;
        }

        // 借用检查：log 必须被用上，否则参数无意义。
        assert!(!log.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn before_llm_callbacks_run_in_registration_order() {
        // 回调按注册顺序执行——这是 `with_before_llm_callbacks` 的语义契约。
        let log = Arc::new(Mutex::new(Vec::new()));
        let agent = Agent::new("test-model".to_owned(), vec![], Arc::new(ToolBox::new()))
            .with_before_llm_callbacks(Arc::new(RecordingCallback {
                tag: "first",
                log: log.clone(),
            }))
            .with_before_llm_callbacks(Arc::new(RecordingCallback {
                tag: "second",
                log: log.clone(),
            }));

        run_before_llm_callbacks(&agent, &log).await;

        assert_eq!(*log.lock().unwrap(), vec!["first", "second"]);
    }

    #[tokio::test]
    async fn callbacks_run_strategy_then_memory_then_optimizer() {
        // 复刻 `Callbacks::decorate` 的顺序：
        // 策略（指令）→ 记忆（参考）→ 上下文压缩。
        //
        // 前两者都必须在压缩**之前**：否则刚注入的内容绕过了 token 阈值，
        // 压缩阈值形同虚设。策略在记忆之前，是因为指令应先于参考出现。
        let log = Arc::new(Mutex::new(Vec::new()));

        let mut agent = Agent::new("test-model".to_owned(), vec![], Arc::new(ToolBox::new()));
        for tag in [
            "strategy_injection",
            "memory_injection",
            "context_optimizer",
        ] {
            agent = agent.with_before_llm_callbacks(Arc::new(RecordingCallback {
                tag,
                log: log.clone(),
            }));
        }

        run_before_llm_callbacks(&agent, &log).await;

        assert_eq!(
            *log.lock().unwrap(),
            vec![
                "strategy_injection",
                "memory_injection",
                "context_optimizer"
            ]
        );
    }

    #[tokio::test]
    async fn strategy_rules_are_bound_to_each_agent_by_name() {
        // `decorate` 必须按 agent 名重新构造策略回调。
        // 如果复用一个固定名字（例如 "zephyr"）的回调，
        // 所有 agent 都会读到同一个桶的规则。
        use crate::memory::{strategy::StrategyRule, strategy_store::StrategyRuleStore};

        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("strategy.db");
        {
            let store = StrategyRuleStore::open(&db).unwrap();
            store
                .add(
                    "r-math",
                    &StrategyRule::new("math", "先化简再计算", "math"),
                    &[1.0, 0.0],
                )
                .unwrap();
        }

        let manager = Arc::new(
            StrategyRuleManager::new(
                db.to_str().unwrap(),
                GPT_6_LUNA_PRO_MODEL,
                TEXT_EMBEDDING_3_SMALL_MODEL,
            )
            .unwrap(),
        );
        let callbacks = Callbacks::new(None, Some(manager));

        let math = callbacks.decorate(
            Agent::new("test-model".to_owned(), vec![], Arc::new(ToolBox::new()))
                .with_name("math".to_owned()),
        );
        let coder = callbacks.decorate(
            Agent::new("test-model".to_owned(), vec![], Arc::new(ToolBox::new()))
                .with_name("coder".to_owned()),
        );

        let math_instructions = collect_instructions(&math).await;
        let coder_instructions = collect_instructions(&coder).await;

        assert!(
            math_instructions
                .iter()
                .any(|text| text.contains("先化简再计算")),
            "math agent 应拿到自己的规则，实际：{math_instructions:?}"
        );
        assert!(
            !coder_instructions
                .iter()
                .any(|text| text.contains("先化简再计算")),
            "coder agent 不应拿到 math 的规则，实际：{coder_instructions:?}"
        );
    }

    /// 跑一遍 agent 上的 `before_llm` callback，返回最终 instructions。
    async fn collect_instructions(agent: &Agent) -> Vec<String> {
        let mut session = Session::new("s1".to_owned(), None);
        let mut request = LlmRequest::new(Vec::new(), Vec::new());

        for callback in agent.before_llm_callbacks() {
            callback.before_llm_call(&mut session, &mut request).await;
        }

        request.instructions
    }
}
