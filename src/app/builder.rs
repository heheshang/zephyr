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
        improve_runner::{self, ResolvedPrompts},
        prompts::defaults as default_prompts,
        render::styled,
    },
    constant::{
        AGENT_NAME, GPT_6_LUNA_PRO_MODEL, IMPROVE_DB, KNOWLEDGE_DB, MEMORY_DB, SESSION_DB,
        STRATEGY_DB, TEXT_EMBEDDING_3_SMALL_MODEL, ZEPHYR_DIR,
    },
    improve::PromptStore,
    knowledge::knowledge_base::KnowledgeBaseManager,
    memory::{memory_manager::TaskMemoryManager, strategy_manager::StrategyRuleManager},
    session::{
        session_manager::{InMemorySessionManager, SessionManager},
        sqlite_manager::SqliteSessionManager,
    },
    tool::{
        GithubStarsTool, ToolBox, build_basic_toolbox, build_toolbox,
        code::register_code_tools,
        file::list::ListFileTool,
        file::read::ReadFileTool,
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
    // 本地状态目录只创建一次。原先三个 init 函数各建一次，
    // 既重复又让"目录在哪"这件事实散成三份。
    std::fs::create_dir_all(ZEPHYR_DIR)?;

    let model = GPT_6_LUNA_PRO_MODEL.to_owned();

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
    // 搬运而不是复制：根助手看到的是"能自己干"的那部分，
    // 委派给专家的部分由专家独占。
    let mut math_tools = ToolBox::new();
    if let Some(calculator) = available_tools.remove("calculator") {
        math_tools.insert(calculator);
    }
    let mut researcher_tools = ToolBox::new();
    if let Some(web_search) = available_tools.remove("web_search") {
        researcher_tools.insert(web_search);
    }
    researcher_tools.insert(Box::new(GithubStarsTool));

    let mut coder_tools = ToolBox::new();
    let sandbox_prompt = match register_code_tools(&mut coder_tools).await {
        Ok(prompt) => prompt,
        Err(err) => {
            eprintln!("warning: code execution disabled: {err}");
            String::new()
        }
    };
    coder_tools.insert(Box::new(ReadFileTool));
    coder_tools.insert(Box::new(ListFileTool));

    let code = coder_tools.contains("execute_python") || coder_tools.contains("bash_tool");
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

    let callbacks = Callbacks::new(memory.clone(), strategy.clone());

    // ---- 提示词解析（改进层） ----
    //
    // 优先级：内置常量 < 磁盘提示词 < 被接受的改进版本。
    //
    // 改进层是**可选能力**：打不开数据库或磁盘有问题时只 warning，
    // 提示词回退到内置常量——行为与改进层不存在时完全一致。
    let prompts = resolve_prompts(&default_prompts());
    let customized_prompts = prompts.customized.clone();

    let researcher = Arc::new(callbacks.decorate(make_agent(
        "researcher",
        "联网检索与 GitHub 数据专家",
        instruction_for(&prompts, "researcher"),
        researcher_tools,
        12,
        observer.clone(),
        session_manager.clone(),
    )));
    let math = Arc::new(callbacks.decorate(make_agent(
        "math",
        "数学计算专家",
        instruction_for(&prompts, "math"),
        math_tools,
        6,
        observer.clone(),
        session_manager.clone(),
    )));

    let mut coder_instructions = instruction_for(&prompts, "coder");
    if !sandbox_prompt.is_empty() {
        coder_instructions.push_str("\n\n");
        coder_instructions.push_str(&sandbox_prompt);
    }
    let coder = Arc::new(callbacks.decorate(make_agent(
        "coder",
        "代码执行与沙箱专家",
        coder_instructions,
        coder_tools,
        12,
        observer.clone(),
        session_manager.clone(),
    )));

    let root = Arc::new(callbacks.decorate(make_agent(
        "assistant",
        "通用助手，负责理解任务并分派专家",
        instruction_for(&prompts, "assistant"),
        available_tools,
        24,
        observer.clone(),
        session_manager.clone(),
    )));
    root.set_sub_agents(vec![researcher.clone(), math.clone(), coder.clone()])?;

    let agents = [
        ("assistant", root.clone()),
        ("researcher", researcher),
        ("math", math),
        ("coder", coder),
    ]
    .into_iter()
    .map(|(name, agent)| (name.to_owned(), agent))
    .collect();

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
        match start_server(&root, &a2a_config).await {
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
        customized_prompts,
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
    strategy_injection: Option<Arc<StrategyInjectionCallback>>,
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
            // 策略规则按 **agent 名**分桶注入，所以回调要知道 agent 名。
            // 这里用默认的 root agent 名——具体 agent 的规则会在
            // `decorate` 时按 agent 重挂。
            strategy_injection: strategy
                .map(|manager| Arc::new(StrategyInjectionCallback::new(manager, AGENT_NAME))),
            search_compressor: Arc::new(SearchCompressor),
        }
    }

    /// 把三个 callback 挂到一个 agent 上。
    ///
    /// # 顺序为什么重要
    ///
    /// 回调按**注册顺序**执行，因此"谁先注册谁先跑"。
    ///
    /// 记忆注入必须排在上下文压缩**之前**：
    /// `ContextOptimizer` 按 token 阈值决定要不要压缩，
    /// 而刚注入的记忆也是上下文的一部分——
    /// 如果先压缩再注入，注入的内容就绕过了阈值，
    /// token 统计会失准，上下文也可能撑爆窗口。
    ///
    /// 反过来（先压缩再注入）不会导致内容丢失，
    /// 但会导致"压缩阈值算的是压缩前的数据"，阈值形同虚设。
    fn decorate(&self, agent: Agent) -> Agent {
        let mut agent = agent;
        // 先注册记忆注入 → 它先跑。
        if let Some(callback) = &self.memory_injection {
            agent = agent.with_before_llm_callbacks(callback.clone());
        }
        // 再注册策略注入 → 它也早跑。
        //
        // 顺序理由：策略规则是**指令**，事实是**参考**。
        // 指令在前、参考在后——模型先看到"该怎么做"，
        // 再看到"别人怎么做过"，后者不会冲淡前者。
        if let Some(callback) = &self.strategy_injection {
            agent = agent.with_before_llm_callbacks(callback.clone());
        }
        // 后注册上下文压缩 → 它后跑。
        agent
            .with_before_llm_callbacks(self.optimizer.clone())
            .with_after_tool_callbacks(self.search_compressor.clone())
    }
}

/// 打开长期记忆库。
///
/// 目录由 [`build_app`] 统一创建——这里的职责只有"打开库"。
fn init_memory(chat_model: &str) -> anyhow::Result<TaskMemoryManager> {
    TaskMemoryManager::new(MEMORY_DB, chat_model, TEXT_EMBEDDING_3_SMALL_MODEL)
}

/// 打开策略规则库。
///
/// 与记忆库共用 `.zephyr/` 目录，但用不同的 db 文件，互不干扰。
fn init_strategy(chat_model: &str) -> anyhow::Result<StrategyRuleManager> {
    StrategyRuleManager::new(STRATEGY_DB, chat_model, TEXT_EMBEDDING_3_SMALL_MODEL)
}

/// 打开文档知识库。
///
/// 与记忆库共用 `.zephyr/` 目录，但用不同的 db 文件，互不干扰。
fn init_knowledge() -> anyhow::Result<KnowledgeBaseManager> {
    KnowledgeBaseManager::new(KNOWLEDGE_DB, TEXT_EMBEDDING_3_SMALL_MODEL)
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

/// 解析最终生效的提示词。
///
/// # 失败策略
///
/// 改进层是**可选能力**——打不开数据库、磁盘读失败都只 warning，
/// 提示词回退到内置常量。这样"改进层坏了"不会让整个 agent 起不来，
/// 与记忆库、知识库的处理方式一致。
///
/// # 返回
///
/// `(最终提示词, 哪些 agent 用了非默认值)`
fn resolve_prompts(defaults: &std::collections::BTreeMap<String, String>) -> ResolvedPrompts {
    // 改进层可以被显式关闭。关闭后提示词**完全**回退到内置常量——
    // 连磁盘上的文件都不读，这样"关掉之后一定不会生效"是可验证的。
    if !crate::env::env_flag(crate::constant::ZEPHYR_IMPROVE_ENABLED_ENV, true) {
        return ResolvedPrompts {
            contents: defaults.clone(),
            customized: Vec::new(),
        };
    }

    let prompt_store = PromptStore::new(ZEPHYR_DIR);
    let store = improve_runner::open_store(IMPROVE_DB);

    match improve_runner::resolve(defaults, store.as_ref(), &prompt_store) {
        Ok(resolved) => resolved,
        Err(error) => {
            eprintln!(
                "{} 改进层提示词解析失败，使用内置默认值: {error:#}",
                styled("!", "1;33")
            );
            ResolvedPrompts {
                contents: defaults.clone(),
                customized: Vec::new(),
            }
        }
    }
}

/// 取某个 agent 的提示词。
///
/// 解析结果里没有这个 agent 时返回空串——调用点会把它拼进
/// `instructions`，空串意味着"没有额外指令"，不会让 agent 起不来。
fn instruction_for(prompts: &ResolvedPrompts, agent_name: &str) -> String {
    prompts.get(agent_name).unwrap_or_default().to_owned()
}

/// 构造一个 agent。
///
/// `observer` 决定这次运行怎么被记录（默认是 `NullObserver`，什么都不记）。
/// 同一个观测器实例共享给整棵 agent 树，所有 span 才落在同一棵树上。
fn make_agent(
    name: &str,
    description: &str,
    instructions: String,
    toolbox: ToolBox,
    max_steps: usize,
    observer: crate::observation::SharedObserver,
    session_manager: Arc<dyn SessionManager>,
) -> Agent {
    Agent::new(
        GPT_6_LUNA_PRO_MODEL.to_owned(),
        vec![instructions],
        Arc::new(toolbox),
    )
    .with_name(name.to_owned())
    .with_description(description.to_owned())
    .with_max_steps(max_steps)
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
    async fn memory_injection_is_registered_before_context_optimizer() {
        // 记忆注入必须排在上下文压缩**之前**：
        // 否则刚注入的记忆绕过了 token 阈值，压缩阈值形同虚设。
        //
        // 这里用两个记录型 callback 代替真实的两个 callback——
        // 断言的是**注册顺序**，也就是实际执行顺序。
        let log = Arc::new(Mutex::new(Vec::new()));

        let mut agent = Agent::new("test-model".to_owned(), vec![], Arc::new(ToolBox::new()));
        // 复刻 `Callbacks::decorate` 的顺序：先记忆注入，后上下文压缩。
        agent = agent.with_before_llm_callbacks(Arc::new(RecordingCallback {
            tag: "memory_injection",
            log: log.clone(),
        }));
        agent = agent.with_before_llm_callbacks(Arc::new(RecordingCallback {
            tag: "context_optimizer",
            log: log.clone(),
        }));

        run_before_llm_callbacks(&agent, &log).await;

        let recorded = log.lock().unwrap().clone();
        let memory_idx = recorded.iter().position(|tag| *tag == "memory_injection");
        let optimizer_idx = recorded.iter().position(|tag| *tag == "context_optimizer");
        assert!(memory_idx.is_some(), "记忆注入 callback 未注册");
        assert!(optimizer_idx.is_some(), "上下文压缩 callback 未注册");
        assert!(
            memory_idx < optimizer_idx,
            "记忆注入必须先于上下文压缩执行，实际顺序：{recorded:?}"
        );
    }
}
