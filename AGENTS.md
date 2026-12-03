# AGENTS.md

## Learned User Preferences

- 使用简体中文进行提问和交流，回复也应使用简体中文。
- 常要求为具体源码文件添加详细的中文代码注释，并在合适处补充模块职责说明与 ASCII 流程图；此类任务应保持纯注释增量，不要改动既有代码逻辑。
- 需求描述往往简短且口语化，期望参照仓库现有代码设计与分层习惯自行补全实现。
- 期望模型名、端点等易漂移配置集中在 `src/constant.rs` 等常量处管理，不要在业务代码里硬编码字符串。
- 倾向用 git tag 记录阶段性学习/迭代进度，tag 名称采用 `epNN` 或 `NN-主题` 形式。
- 接受并期望较大的结构性改动（如按上游仓库结构整体覆盖代码树），只要有明确参照来源和验证结果。
- 期望 README 持续补充架构图、代码流程图、调用流程图、脑图等可视化说明，以加深对代码的理解。
- 期望「技术演进流程」章节有理有据、清晰明了，每阶段给出对应实现细节与可核对的提交信息。
- 习惯分阶段推进并要求每轮给出可验证结论（测试通过数、clippy 零警告、实际运行验证）。
- 倾向于把过大的单文件拆成子模块目录（如 `src/a2a/card/`、`src/a2a/task_store/`），并保持 import 集中在文件顶部。
- 期望整体通读代码后做「减法」式重构：删除死代码与重复实现、修复被绕过的字段，遵循简洁代码之道，而非堆叠新抽象。
- 偏好先在 `docs/design/` 写清设计决策与取舍，再按设计文档实施代码改造。
- 认可「一个字段一个方法」的封装风格，但要求**不新增徒增间接的别名层**——只有字段的方法等于 `Option::is_some()` 的别名，应直接用标准库方法；只有真正需要组合判断（如 `a2a_auth && a2a_addr.is_some()`）时才值得收进类型。
- 实现新功能前**先提交当前代码，再单独开一个分支**做实现（不要在已有未提交改动的工作区上叠加新特性）。

## Learned Workspace Facts

- Rust 项目，crate 名为 `zephyr`，edition 2024；`Cargo.toml` 中 `default-run = "zephyr"`，主入口 `src/main.rs`，另有 `src/bin/gaia.rs`。
- LLM 走百炼（DashScope）OpenAI 兼容网关，`.env` 中 `OPENAI_BASE_URL` 指向 `cn-beijing.maas.qianwenaiapi.com/compatible-mode/v1`，另有 `OPENAI_API_KEY`、`HF_TOKEN`、`TAVILY_API_KEY`；该网关只接受不带厂商前缀的模型名（`qwen-plus`/`qwen-max`/`qwen-turbo`/`qwen-vl-max`/`qwen-plus-latest`，embedding 用 `text-embedding-v3`），`provider/model` 形式会返回 `Model not exist` 或 404。embedding 接口单批请求条目不得超过 10 条（`EMBEDDING_BATCH_SIZE = 10` 定义在 `src/search/embedding.rs`，`embed_texts()` 内部已自动分批）。
- 启动时通过 `dotenv::dotenv()` 加载 `.env`（embedding、向量检索模块内部也会自行加载）；布尔型开关统一走 `src/env.rs` 的 `env_flag()` 解析，env 名常量集中在 `src/constant.rs`。
- 目录结构：`src/tool` 为扁平工具模块、`src/llm/{ask,llm_answer,llm_request,semaphore}.rs`、`src/agent/callback/*` 与 `src/agent/runtime/*`、`src/agent/observer.rs`（观测器契约）、`src/eval/*`（评估采集层）、`src/search`（chunking/embedding/similarity/vector_search）、`src/memory`、`src/session`、`src/knowledge`（文档知识库）、`src/a2a`（A2A 协议）、`src/app`（终端应用组装层，`main.rs` 只管进程生命周期）、`src/multi_agent`、`src/planning`、`src/sandbox`；设计决策文档在 `docs/design/`。
- git remote：`origin` 为 `heheshang/zephyr`，`upstream` 为 `solenovex/rust-ai-agent`；上游以 `epNN` 形式打 tag，本地保持与其文件树逐字节对齐。
- 本仓库的里程碑 tag（`ep04`~`ep19`、`interactive-terminal`、`refactor-after-ep10`、`refactor-simplify-core`）**指向本项目自己的提交**，而非 upstream 同名 tag 的提交——本地 `main` 是重写过的孤儿历史（根提交 `21a73df`），与 upstream 的 38 个提交无共同祖先。映射关系由 tree 哈希 / diff 行数 / 特征文件三重比对确定，记录在 README「技术演进流程」的阶段总览表。
- 记忆持久化使用 SQLite（`rusqlite` bundled）。主程序用 `.zephyr/memory.db` 与 `.zephyr/knowledge.db`（启动时 `create_dir_all`，**不清空**，数据跨会话保留）；`examples/memory_demo.rs` 仍用 `memory_test.db` 并在启动时清空以保证结果可复现。记忆注入顺序为先 `MemoryInjectionCallback` 再 `ContextOptimizer`（后者按 token 阈值触发上下文压缩）。
- `src/constant.rs` 内的模型常量被下游（如 `TaskMemoryManager` 的 embedding 模型）直接引用，修改时需同步确认调用点。
- `src/knowledge/` 是完整的检索链路：SQLite 落库 + sqlite-vec `vec0` 向量索引（近似最近邻，约 O(log N)）+ FTS5 BM25 关键词召回 + RRF 融合排序；`sqlite3_auto_extension` 是进程级钩子，必须在 `Connection::open` **之前**注册，否则报 `no such module: vec0`；`vec0` 建表时固定向量维度，换 embedding 模型需重建知识库。FTS5 自带分词器对中文不可用（`unicode61` 把整段中文当一个 token，`trigram` 要求 ≥3 字符导致两字查询搜不到），项目自实现 **bigram** 分词（`src/knowledge/tokenizer.rs`），且 bigram 切分后必须用 **OR** 而非 AND 查询；混合检索不套用 `min_similarity` 阈值（关键词路字面命中的余弦相似度可能很低），阈值只作用于 `search_vector_only()`。
- `src/a2a/` 实现 A2A 协议的 JSON-RPC over HTTP 绑定，与 MCP 分工是「MCP 调工具、A2A 调另一个 agent」；服务端配置（`A2A_DEFAULT_HOST=127.0.0.1`、`A2A_DEFAULT_PORT=8899`、`ZEPHYR_A2A_HOST/PORT/PEERS/TOKEN`）集中在 `src/constant.rs`，一次性模式（`cargo run -- "问题"`）不启动 A2A 服务端但照常接入远端 peer。
- `src/eval/` 是**采集层**（ep17 起）：只忠实产出 Transcript（完整轨迹）与 Outcome（环境终态），**不打分**；同一份事实两种投影——Transcript 经 OTLP → Langfuse（线上 Judge / Badcase 固化），Outcome 经 JSONL 落 `.zephyr/traces/*.jsonl` → DeepEval（CI 确定性门禁），回归用例携带 `success_criteria` 终态验收条件而非固定工具顺序。
- 可观测性的依赖方向是「后端 → agent」：`src/agent/observer.rs` 定义 `AgentObserver` 契约与 RAII 作用域（`AgentScope`/`ChatScope`/`ToolScope`），`src/eval/observer/otel.rs` 是唯一认识 `opentelemetry` 的后端，`src/agent/` 对 `opentelemetry` 零编译期依赖；async 运行时下 OTel 父子关系必须经 `ObserverContext` **显式传递**（线程局部"当前 span"在 await 点后不可靠，会让 trace 树静默平铺）。Langfuse 只接受 **OTLP over HTTP**（不支持 gRPC），且必须携带 `x-langfuse-ingestion-version: 4` 头，否则摄入延迟可达 10 分钟；相关开关/端点常量为 `ZEPHYR_OTEL_ENABLED`、`ZEPHYR_OTEL_RECORD_CONTENT`、`ZEPHYR_OTEL_TRACE_ID`、`ZEPHYR_EVAL_TRACE_ENABLED`、`LANGFUSE_HOST`、`LANGFUSE_PUBLIC_KEY`/`LANGFUSE_SECRET_KEY`。
- 采集层**默认开启**（`ZEPHYR_OTEL_ENABLED` / `ZEPHYR_EVAL_TRACE_ENABLED` 默认 `1`，设 `0` 才关闭）；缺凭据时**静默降级**为「不记录」只打一条 warning，不让主进程起不来。凭据来源顺序：进程环境变量 → 回退读 `docker/langfuse/.env`（`LANGFUSE_INIT_PROJECT_PUBLIC_KEY`/`_SECRET_KEY` + `NEXTAUTH_URL`），因此 `cargo run` 裸跑也能送到本地 Langfuse。
- OTel exporter 用 **async reqwest**（`opentelemetry-otlp` 的 `reqwest-client` feature），重试退避靠 `tokio::time::sleep`，所以批量处理器必须是 `span_processor_with_async_runtime` 版（线程版在裸线程上调用 async exporter 会 panic）。`Telemetry::init` 是公开 API 且可能在**同步上下文**里被调用，故在检测不到 Tokio runtime 时自建一个 **多线程** runtime（不能用 `current_thread`——它只在 `block_on` 期间驱动任务，`block_on` 返回后 worker 不再推进，`provider.shutdown()` 会永久卡死）。
- **核心类型已封装**（阶段 ㉑）：`Agent` 的字段全部私有，只提供只读访问器（`name()` / `description()` / `toolbox()` / `observer()` / `session_manager()` / `before_llm_callbacks()` 等）；`ToolBox` 已从 `type` 别名改为 `struct`（提供 `insert` / `insert_if_absent` / `remove` / `get` / `contains` / `names` / `len` / `is_empty`），**键取自 `tool.name()`** 而非调用点手写字符串，`names()` 已内建排序。新增代码应遵守这些封装，不要绕过访问器直接改字段。
- `ToolBox::insert` 是**后写覆盖**语义；远端 A2A peer 工具名不可覆盖本地工具，必须用 `insert_if_absent`（`src/app/a2a.rs` 已按此实现）。
- 会话里的工具审批结果通过 `session.state` 传递，键名与读写封装集中在 `src/agent/tool_confirmation.rs`（`TOOL_CONFIRMATIONS_KEY` / `set_tool_confirmations` / `take_tool_confirmations` / `has_tool_confirmations`）；`take` 是"取出即清除"的一次性语义，禁止再写裸字符串 `"tool_confirmations"`。
- `Features`（`src/app/mod.rs`）只保留 `App` 里推不出来的四项：`mcp` / `code` / `skills` / `a2a_auth`；记忆、知识库、A2A 服务端与 peer 数一律从 `App::memory` / `App::knowledge` / `App::a2a_addr` / `App::a2a_peer_names` 按需推导，避免两份状态不一致。
- 库层（`src/agent/`）**不打印**任何东西；终端回显由 `src/app/turn.rs` 的 `run_turn` 负责，终端输入读取在 `src/app/input.rs`（`main.rs` 只管进程生命周期）。
- 演示用的必然失败工具 `AlwaysFailingWikipediaTool` **不在** `build_basic_toolbox()` 里（生产路径不该带上它），需要它的示例显式插入（见 `examples/planning.rs`）。
- callback 按**注册顺序**执行；`src/app/builder.rs` 的 `Callbacks::decorate` 已修正为先注册 `MemoryInjectionCallback`、后注册 `ContextOptimizer`（记忆注入必须计入 token 阈值），并有单元测试锁定该顺序。
- **RSI 改进层**（`src/improve/`，分支 `feature/rsi-improve-loop`，ep20 起）：实现「可编辑目标 → 状态继承 → 提升/回滚」的骨架，是 RSI 综述里 Proposal→Feedback→Optimization 循环的落地。
  - `src/improve/target.rs`：可编辑目标抽象（**目前只支持提示词 τ1**）+ 候选校验（**强制要求证据引用，且理由中必须提及所引证据**）。
  - `src/improve/store.rs`：状态继承载体，`.zephyr/improve.db` 三张表——`proposals`（提案 + `parent_version` provenance）/ `evaluations`（评估证据 + `baseline_value`）/ `active_versions`（当前生效版本）。满足 RSI 综述对继承状态 *explicit / reloadable / versioned / traceable* 的四项要求。
  - `src/improve/prompt_store.rs`：提示词磁盘读写（`.zephyr/prompts/<agent>.md`）。
  - **提示词三级优先级：内置常量 < 磁盘 < 被接受的改进版本**。生效版本最高——未经评估的手工编辑**不应**覆盖有证据的继承状态，否则改进循环随时会断。
  - **依赖方向**：`src/improve/` 站在 `src/eval/` **上层**（消费者），对 `opentelemetry` 零依赖、**不自己埋点**。否则改进前后会出现两套轨迹口径，「改进到底有没有用」就永远无法回答。
  - 改进层是**可选能力**：不可用只 warning，提示词回退内置常量；`ZEPHYR_IMPROVE_ENABLED=0` 可完全关闭（常量在 `src/constant.rs`，开关走 `src/env.rs` 的 `env_flag()`）。
  - `/status` 显示 `customized prompts:`，让「当前跑的不是内置提示词」这件事可见。
  - `src/app/prompts.rs` 的常量**必须保留**——它们是提示词的兜底值。
  - `App` **没有** `improvement` 字段：改进层只在组装期读一次生效提示词，运行时不需要持有 store（少一处两份状态可能不一致的地方，与 `Features` 的设计意图一致）。
- **RSI 第二期**（`src/improve/{evidence,proposal,feedback,cycle}.rs` + `eval/feedback_gate.py`）：三阶段编排 Proposal→Feedback→Optimization。
  - **证据只来自带 `success_criteria` 的用例**（`eval/cases/regression.jsonl` + `eval/cases/examples/known_bad.jsonl`），**不来自 `.zephyr/traces/*.jsonl`**——实时轨迹只有「实际发生了什么」，没有「应该发生什么」，不构成失败的证据。常量在 `src/constant.rs`（`EVAL_REGRESSION_CASES` / `EVAL_KNOWN_BAD_CASES` / `IMPROVE_GATE_SCRIPT`）。
  - **判定口径只有一份**：`eval/feedback_gate.py` 复用 `eval/deterministic_metrics.py`，Rust 侧通过 stdin/stdout JSON 调用，**不重写任何判定逻辑**。否则会出现「改进门禁说通过、CI 说失败」。
  - **三条硬规则**：没有证据就没有提案 → 提案必须带证据（且拒绝幻觉引用，即引用输入里没有的 id）→ 只有通过评估才生效。改进循环不可能在没有依据的情况下改变系统行为。
  - **`auto_promote` 默认 `false`**：提升是人的决定。几条 badcase 不足以支撑自动提升，真正的 L4 递归需要的是**判定门槛**（第三期：pass^k Wilson 下界）。
  - **候选提示词必须整树替换**：`src/agent/tree.rs::derive_tree` 保留父子关系与工具箱/模型/步数/callback（变量隔离）。只替换根节点会得到**断链的树**——子 agent 消失、转移能力静默失效，这类 bug 编译与测试都通过、运行时才显形。
  - `Agent::toolbox()` 改返回 `Arc<ToolBox>`（原为 `&ToolBox`），让派生树与基线**共享**同一工具箱。
  - `/improve` 命令**只读**（展示生效版本与证据数量），**不触发**改进循环——改进要调 LLM、要跑评估，不该被随手敲的命令触发。
- **人工审批是工具级声明，不是回调扩展点**：`Tool::requires_confirmation()` 默认 `false`，只有 4 个会改变外部状态的工具覆写为 `true`（`delete_file` / `bash_tool` / `execute_python` / `upload_file`）。原 `BeforeToolCallback` / `ApprovalCallback` 已在提交 `120efee` 删除——那是一份**从未被实例化**的旁路（硬编码工具名白名单），不是活功能；不要以「恢复审批」为名把它加回来。
- **A2A 目前只接入 Trace 投影，没接入 Outcome 投影**：`Evaluator::finish_turn()` 的调用点只有 `src/app/turn.rs` 两处，而 A2A 服务端路径（`server/dispatch.rs` / `server/streaming.rs` → `server/executor.rs::run_agent` → `agent.run_in_context`）**完全绕开 `app/turn.rs`**，因此 A2A 请求不产生 `.zephyr/traces/*.jsonl`，DeepEval 确定性门禁也看不到 A2A 流量（`eval/cases/` 无 A2A 用例）。同时全仓**没有 W3C `traceparent` 传播**，跨进程调用时远端 agent 会另起一棵独立 trace 树，客户端侧只能看到 `execute_tool` span 的入参/出参，看不到远端内部的思考与工具调用。
- **`Makefile` 是任务编排的单一入口**（`.DEFAULT_GOAL := help`，`make help` 列全部目标）。关键链路：`make ask Q="问题"` 一键完成「载入 `docker/langfuse/.env` 的 Langfuse 密钥 → 开启 `ZEPHYR_OTEL_ENABLED`/`ZEPHYR_EVAL_TRACE_ENABLED` → 清空并重建轨迹目录 → 运行 agent → 用 `eval/show_trace.py` 回看 Langfuse span 树 → 跑 DeepEval 确定性门禁」；`make pipeline` 再加上 `langfuse-up`/`langfuse-ready`、契约校验与 pass^k 稳定性门禁，`make pipeline-local` 是无 Docker 的本地版。轨迹目录变量 `TRACE_DIR ?= .zephyr/traces`，与 Rust 侧 `constant::EVAL_TRACE_DIR` 保持一致。
