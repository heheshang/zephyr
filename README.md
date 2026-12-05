# Zephyr

AI Agent framework in Rust.

基于 Rust 从零实现的 AI Agent 框架：自带 ReAct 式运行时、工具系统、会话管理、长期记忆（RAG）、上下文优化器、MCP 客户端、代码沙箱、技能（Skill）加载、多智能体编排与 **A2A 协议**（Agent 间跨进程调用），并附带 GAIA 基准评测入口。

- crate 名：`zephyr`（edition 2024）
- LLM 网关：百炼 DashScope 的 OpenAI 兼容接口（`async-openai`）
- 技术演进路线：[技术演进流程](#技术演进流程)（ep04 → ep19 + 2 个重构里程碑，共 24 个 tag，全部指向本项目自己的提交；2026-12 在 PR #1 中完成生产级加固；另有 4 个 `rsi-*` tag 记录早期改进主线（已被 evolution 引擎替换））
- 当前生产级能力：分层共享内核、LLM 超时/重试、SSE 流式输出、SQLite 会话与 A2A 任务持久化、文件工作区边界、工具输出不可信标记、OTel 脱敏、RAG 重排与 `recall@k` / `MRR` 评估、轨迹 token/成本记录、CI Rust 门禁
- 自我进化主线：`src/evolution/` 六维基因组（提示词 / 模型 / 步数 / max_tokens / temperature / 工具集 / 工具链路）——证据 → 候选 → 回放 → 多目标门槛 + 目标用例守卫 → `LiveTree` 热替换；状态落在 `.zephyr/evolution.db`
- 下一步（设计草案）：Tauri 2.0 综合 Agent 控制台——把已有的库层能力接成「可观察 / 可编辑 / 可度量 / 可自我迭代」的产品，见 [`docs/design/web3-agent-tauri.md`](docs/design/web3-agent-tauri.md)

---

## 目录

- [核心特性](#核心特性)
- [快速开始](#快速开始)
- [技术演进流程](#技术演进流程)
- [代码阅读路线](#代码阅读路线)
- [图解总览](#图解总览)
- [项目全景脑图](#项目全景脑图)
- [分层架构图](#分层架构图)
- [Agent 运行主流程](#agent-运行主流程)
- [模块详解](#模块详解)
- [回调机制（Callback）](#回调机制callback)
- [工具系统](#工具系统)
- [A2A 协议（Agent2Agent）](#a2a-协议agent2agent)
- [终端应用组装层](#终端应用组装层)
- [长期记忆系统](#长期记忆系统)
- [文档知识库（RAG）](#文档知识库rag)
- [上下文优化器](#上下文优化器)
- [会话与事件模型](#会话与事件模型)
- [GAIA 基准评测](#gaia-基准评测)
- [评估与可观测性架构](#评估与可观测性架构)
- [控制台与平台化（设计草案）](#控制台与平台化设计草案)
- [重构记录：简洁代码之道](#重构记录简洁代码之道)
- [配置项](#配置项)
- [目录结构](#目录结构)
- [开发约定](#开发约定)
- [已知限制与改进方向](#已知限制与改进方向)

---

## 核心特性

| 能力           | 说明                                                                                        | 主要代码位置                                                         |
| -------------- | ------------------------------------------------------------------------------------------- | -------------------------------------------------------------------- |
| ReAct 运行时   | `think → act → observe` 循环，最多 `max_steps` 步                                           | `src/agent/runtime/`                                                 |
| 工具系统       | 统一 `Tool` trait，schema 由 `schemars` 自动生成                                            | `src/tool.rs`、`src/tool/`                                           |
| 工具人工确认   | 危险工具挂起为 `PendingToolCall`，等待外部批准后恢复                                        | `src/session/tool_confirmation.rs`                                   |
| 会话管理       | `SessionManager` 抽象；默认 SQLite 持久化，打开失败回退内存实现                             | `src/session/sqlite_manager.rs`                                      |
| 事件溯源       | 所有消息 / 工具调用 / 工具结果统一记录为 `AgentEvent`                                       | `src/conversation.rs`                                                |
| 长期记忆       | SQLite 存储 + embedding 向量检索 + LLM 查重 + 自动注入                                      | `src/memory/`                                                        |
| 策略规则记忆   | 与事实分开存储：规则注入 instructions、按 agent 分桶、TTL 90 天 + 上限 50 条                | `src/memory/strategy*.rs`                                            |
| 六维进化基因组 | 提示词 / 模型 / 步数 / max_tokens / temperature / 工具集 / 工具链路                         | `src/evolution/genome.rs`                                            |
| 回放实验       | 同批用例、k 次、独立会话；回答用 Judge，工具/链路/延迟/token/成本为确定性指标               | `src/evolution/experiment.rs`、`metrics.rs`                          |
| 多目标门槛     | 回归 pass^k、工具/链路、延迟/token/成本预算 + McNemar                                       | `src/evolution/gate.rs`                                              |
| 提升审计       | 每次提升记账（维度/理由/判定原文/质量前后/自动或人工）；`/evolve-log` 查看                  | `src/evolution/store.rs`、`src/app/commands.rs`                      |
| 遗忘机制       | 淘汰被**明确证伪**的进化规则；原始提示词一条不少；提示词长度有界                            | `src/evolution/forgetting.rs`                                        |
| 隐藏测试集     | 提案者看不到 holdout 的失败证据；holdout 仍参与判分；劣化即硬否决                           | `src/evolution/holdout.rs`                                           |
| 评估隔离       | 评估期工具**白名单**；危险工具（删文件/跑代码/传文件）不在工具箱里；`/evolve` 可见          | `src/evolution/isolation.rs`                                         |
| 成本并列报告   | 内置**可核实**默认单价（带来源与生效月份）；三级覆盖；未命中则不编数字                      | `src/evolution/pricing.rs`                                           |
| 进化课程排序   | 按 tier → 失败率 → `case_id` 排学习数据；与 CI 侧规则**逐项一致**                           | `src/evolution/curriculum.rs`                                        |
| 目标口径统一   | 「必须修的」= 提案证据 = `pass_k < 1.0`（全部 tier）；门槛用 `pass_k` 判定                  | `src/evolution/gate.rs`                                              |
| 单轮预算       | `ZEPHYR_EVOLUTION_MAX_TOKENS` 硬上限；超限跳过候选且**可见**                                | `src/evolution/budget.rs`                                            |
| 目标用例守卫   | capability 失败用例必须提升通过率，否则拒绝“假进化”                                         | `src/evolution/gate.rs`、`cycle.rs`                                  |
| 热替换 / 回滚  | `LiveTree` 回合边界原子替换；回滚生成新代数；REPL 与 A2A 共用                               | `src/evolution/live.rs`                                              |
| 进化持久化     | `.zephyr/evolution.db`：基因组 / 逐次指标 / 激活历史 / 诊断字段                             | `src/evolution/store.rs`                                             |
| 成本维度       | 上下文阈值 / 压缩开关 / 记忆 top_k / 工具结果压缩与硬截断                                   | `src/session/cost.rs`、`src/evolution/genome.rs`                     |
| token 明细     | 指令 / 记忆 / 策略 / 历史 / 工具调用 / 工具结果 / 工具 schema                               | `src/execution.rs`、`src/eval/jsonl.rs`                              |
| LLM 提案       | 用失败证据（真实回答 + Judge 理由）生成带引用的候选规则；拒绝幻觉引用                       | `src/evolution/proposal.rs`                                          |
| 元改进         | 提案模板可版本化；用两轮普通进化探针的结果对比，而非模板文本                                | `src/evolution/meta.rs`                                              |
| 文档知识库     | 文档 → 切片 → embedding → SQLite 落库 → **混合检索（向量 + BM25 + RRF）→ 词覆盖重排**       | `src/knowledge/`                                                     |
| 检索评估       | `recall@k` / `MRR` 指标，可用小语料验证重排是否真的有用                                     | `src/knowledge/rerank.rs`                                            |
| 知识库工具     | `search_knowledge` / `add_knowledge`，Agent 主动检索与入库                                  | `src/tool/knowledge_tool.rs`                                         |
| 上下文优化     | token 计数、结果压缩、滑动窗口、增量摘要                                                    | `src/agent/callback/before_llm_callback/context_optimizer/`          |
| 结构化输出     | `ask::<T>()` 强制 JSON Schema 严格模式 + 指数退避重试                                       | `src/llm/ask.rs`                                                     |
| LLM 可靠性     | 统一超时 + 429/5xx 指数退避；流式失败且未吐字时自动回退到一次性请求                         | `src/llm/retry.rs`、`src/agent/runtime/think.rs`                     |
| 流式输出       | SSE content delta 实时输出；工具参数内部聚合；`ZEPHYR_STREAMING=0` 可退回完整 Markdown 渲染 | `src/agent/runtime/think.rs`、`src/app/turn.rs`                      |
| MCP 客户端     | 通过子进程 stdio 接入外部 MCP Server，动态注册工具                                          | `src/tool/mcp/`                                                      |
| 文件工具边界   | 读/列/删/解压受 `ZEPHYR_WORKSPACE_ROOT` 约束，拒绝 `..`、绝对路径与 symlink 逃逸            | `src/tool/file/policy.rs`                                            |
| 工具输出安全   | 外部工具结果包进 `<tool_output>` 并声明为不可信数据，防止 prompt injection                  | `src/conversation.rs`、`src/agent/model.rs`                          |
| 遥测脱敏       | OTel 内容属性导出前脱敏 `sk-*` / Bearer / JSON/env 里的 key、token                          | `src/eval/redact.rs`                                                 |
| A2A 协议       | Agent Card + JSON-RPC over HTTP：既能当服务端被调用，也能当客户端调远端                     | `src/a2a/`                                                           |
| A2A 异步/取消  | `returnImmediately` 真正后台执行；`CancelTask` 通过取消信号中止 LLM/工具                    | `src/a2a/server/dispatch.rs`、`src/a2a/server/executor.rs`           |
| A2A 任务持久化 | 任务 JSON 落 SQLite，重启后仍可按 `taskId` / `contextId` 查询与续接                         | `src/a2a/task_store/sqlite.rs`                                       |
| CI Rust 门禁   | PR/push 自动跑 `fmt` + `clippy -D warnings` + 全量测试（跳过网络用例）                      | `.github/workflows/eval-gate.yml`                                    |
| A2A 鉴权       | HTTP Bearer Token（常量时间比较），Agent Card 公开、`/rpc` 受保护                           | `src/a2a/auth.rs`                                                    |
| Agent 树       | `set_sub_agents` 组装父子关系，转移目标 = 子 + 父 + 兄弟                                    | `src/agent/tree.rs`                                                  |
| Agent 装配     | `AgentProfile` 声明名字/描述/步数/模型/工具归属；模型可用环境变量覆盖                       | `src/app/profiles.rs`                                                |
| 轨迹与成本     | `TraceRecord` 记录 model / token / steps / transfer_history / 估算成本                      | `src/eval/jsonl.rs`、`src/eval/cost.rs`                              |
| 终端组装层     | `main.rs` 只管进程生命周期，组装/命令/渲染/A2A 各自成模块                                   | `src/app/`                                                           |
| 规划工具       | `create_tasks` 任务清单，供复杂多步任务使用                                                 | `src/tool/planning.rs`、`src/planning/`                              |
| 反思工具       | `reflection` 显式暴露"是否需要重新规划"的决策点                                             | `src/tool/reflection.rs`                                             |
| 代码沙箱       | Podman 容器内跑 Python / Bash，宿主工具经 bridge 回调                                       | `src/sandbox/`、`src/tool/code/`                                     |
| 技能加载       | 扫描 `SKILL.md`，只把 name/description 注入提示词                                           | `src/skill.rs`                                                       |
| 多智能体       | Agent 树 + `transfer_to_agent` 交接 + Agent-as-Tool                                         | `src/multi_agent/`、`src/tool/transfer.rs`、`src/tool/agent_tool.rs` |
| 基准评测       | GAIA 数据集加载、附件下载、有/无工具对照评测                                                | `src/gaia/`                                                          |

---

## 快速开始

### 1. 环境准备

```bash
# Rust 工具链（edition 2024 需要 1.85+）
rustup update stable

# 安装依赖（MCP Server 需要 cargo run 子进程）
cargo build --release
```

### 2. 配置 `.env`

```bash
cp .env.example .env
```

| 变量                                                | 用途              | 说明                                                                                                                                      |
| --------------------------------------------------- | ----------------- | ----------------------------------------------------------------------------------------------------------------------------------------- |
| `OPENAI_BASE_URL`                                   | 网关地址          | 仓库 `.env.example` 默认 `https://openrouter.ai/api/v1`；实际使用百炼时改为 `https://cn-beijing.maas.qianwenaiapi.com/compatible-mode/v1` |
| `OPENAI_API_KEY`                                    | 网关密钥          | 必填                                                                                                                                      |
| `HF_TOKEN`                                          | HuggingFace Token | GAIA 数据集与附件下载用                                                                                                                   |
| `TAVILY_API_KEY`                                    | Tavily 搜索 Key   | `web_search` 工具用                                                                                                                       |
| `CODE_EXECUTION`                                    | 代码执行开关      | `off`（默认）/ `podman` / `docker`；设为后两者时启用沙箱内的 Python / Bash                                                                |
| `SANDBOX_WORKSPACE`                                 | 沙箱工作区        | 宿主目录挂载为容器内 `/workspace`，默认 `./workspace`                                                                                     |
| `UPLOAD_ROOT`                                       | 上传白名单根目录  | 仅该目录下的文件可被 `upload_file` 上传；不设则不注册上传工具                                                                             |
| `SKILLS_DIR`                                        | 技能目录          | 宿主目录只读挂载为 `/skills`，扫描其中的 `SKILL.md`                                                                                       |
| `ZEPHYR_A2A_HOST`                                   | A2A 监听地址      | 可选，默认 `127.0.0.1`（仅本机）；设为 `0.0.0.0` 对外暴露时务必配合 Token                                                                 |
| `ZEPHYR_A2A_PORT`                                   | A2A 监听端口      | 可选，默认 `8899`                                                                                                                         |
| `ZEPHYR_A2A_PEERS`                                  | 远端 A2A peer     | 可选，逗号分隔的远端 agent 地址（如 `http://10.0.0.2:8899,http://10.0.0.3:8899`），启动时自动发现并接成本地工具                           |
| `ZEPHYR_A2A_TOKEN`                                  | A2A Bearer Token  | 可选，设置后 `/rpc` 需要 `Authorization: Bearer <token>`；Agent Card 端点仍然公开                                                         |
| `ZEPHYR_WORKSPACE_ROOT`                             | 文件工具工作区    | 默认 `.`；文件读/列/删/解压不得越出该根目录                                                                                               |
| `ZEPHYR_STREAMING`                                  | 终端流式开关      | 默认 `1`；设 `0` 关闭流式并恢复 termimad Markdown 渲染                                                                                    |
| `ZEPHYR_LLM_REQUEST_TIMEOUT_SECS`                   | LLM 超时          | 默认 `120` 秒                                                                                                                             |
| `ZEPHYR_LLM_MAX_ATTEMPTS`                           | LLM 重试次数      | 默认 `3`，仅网络错误 / 429 / 5xx                                                                                                          |
| `ZEPHYR_LLM_MAX_TOKENS`                             | 单次回复上限      | 默认 `2048`；运行时夹到 `1 ~ 32768`                                                                                                       |
| `ZEPHYR_MODEL_ASSISTANT` 等                         | 按 agent 模型     | `ASSISTANT` / `RESEARCHER` / `MATH` / `CODER` 四个覆盖项，默认 `qwen-plus`                                                                |
| `ZEPHYR_PRICE_INPUT_PER_MTOK` / `_OUTPUT_`          | 成本单价          | 每百万 token 美元价；两者都设置才在轨迹里估算成本                                                                                         |
| `ZEPHYR_EVOLUTION_AUTO`                             | 自动进化开关      | 默认 `1`；设 `0` 只保留手动 `/evolve run`                                                                                                 |
| `ZEPHYR_EVOLUTION_EVERY_TURNS`                      | 自动进化间隔      | 默认 `10` 个用户回合                                                                                                                      |
| `ZEPHYR_EVOLUTION_TRIALS`                           | 每条用例试验次数  | 默认 `2`；越大越稳，成本越高                                                                                                              |
| `ZEPHYR_EVOLUTION_MAX_CASES`                        | 每轮用例上限      | 默认 `6`                                                                                                                                  |
| `ZEPHYR_EVOLUTION_MAX_CANDIDATES`                   | 每轮候选上限      | 默认 `4`                                                                                                                                  |
| `ZEPHYR_EVOLUTION_GENERATIONS`                      | 多代搜索上限      | 默认 `1`；设为 `2+` 时逐代继续改进                                                                                                        |
| `ZEPHYR_EVOLUTION_AUTO_ROLLBACK`                    | 自动回滚          | 默认 `1`；生效版本显著退化时回到父版本                                                                                                    |
| `ZEPHYR_EVOLUTION_LLM_PROPOSALS`                    | LLM 提案          | 默认 `1`；每代用失败证据生成一个额外提示词候选                                                                                            |
| `ZEPHYR_EVOLUTION_TEMPERATURE`                      | 评估温度          | 默认 `0.0`，并写入被提升的 genome                                                                                                         |
| `ZEPHYR_MODEL_REGISTRY` / `ZEPHYR_EVOLUTION_MODELS` | 模型注册表        | JSON 文件或逗号分隔模型名；配置单价后成本参与门槛                                                                                         |
| `ZEPHYR_OTEL_ENABLED` / `ZEPHYR_EVAL_TRACE_ENABLED` | 采集层开关        | 默认都开；设 `0` 关闭 OTLP 导出 / JSONL 轨迹落盘                                                                                          |
| `ZEPHYR_OTEL_TRACE_ID`                              | 上游 trace id     | 可选，32 位十六进制；把本次 span 挂到已存在的 trace 上                                                                                    |
| `OTEL_EXPORTER_OTLP_HEADERS`                        | OTLP 请求头       | 可选，显式设置 traces 端点时一并使用                                                                                                      |

> 注意：该网关只接受**不带厂商前缀**的模型名（例如 `qwen-plus`），`provider/model` 形式会返回 `Model not exist`。
> 代码在启动时通过 `dotenv::dotenv()` 加载 `.env`；`src/search/embedding.rs` 与 `vector_search.rs` 内部也会自行加载。

### 3. 运行

```bash
# 交互式终端 Agent（src/main.rs，行式 REPL，不进入 alternate screen）
cargo run
cargo run -- 你的问题          # 单次问答

# 多智能体演示（examples/multi_agent.rs）
cargo run --example multi_agent -- transfer
cargo run --example multi_agent -- sequential
cargo run --example multi_agent -- parallel
cargo run --example multi_agent -- loop
cargo run --example multi_agent -- agent-tool

# 记忆闭环演示（examples/memory_demo.rs）
cargo run --example memory_demo

# 端到端 RAG 演示（examples/web_rag.rs，搜索 → 切片 → 向量检索 → 压缩）
cargo run --example web_rag

# 规划式研究助手（examples/planning.rs，演示工具失败后的反思恢复）
cargo run --example planning

# 沙箱代码执行（examples/sandbox.rs，需 CODE_EXECUTION=podman 或 docker）
cargo run --example sandbox

# 文档知识库（RAG）演示（examples/knowledge_demo.rs）
cargo run --example knowledge_demo

# 混合检索对比演示（examples/hybrid_search_demo.rs）
cargo run --example hybrid_search_demo

# 知识库工具端到端演示（examples/knowledge_tool_demo.rs）
cargo run --example knowledge_tool_demo

# A2A 协议端到端演示（examples/a2a_demo.rs）
cargo run --example a2a_demo

# A2A 服务端（examples/a2a_serve.rs，只做服务端等外部客户端来调）
cargo run --example a2a_serve

# A2A 外部客户端（examples/a2a_client.rs，配合 a2a_serve 使用）
cargo run --example a2a_client

# A2A 鉴权端到端测试（examples/a2a_auth.rs）
cargo run --example a2a_auth

# GAIA 基准评测（src/bin/gaia.rs）
cargo run --bin gaia

# RSI 自我进化（在 REPL 内执行）
cargo run
#   /evolve            查看当前基因组与最近评估
#   /evolve run        立即跑一轮（证据 → 候选 → 回放 → 门槛 → 自动生效）
#   /evolve rollback   回滚到上一代内容（生成新代数）
#   /evolve-log        查看提升审计账（谁改的、为什么改、质量变化）

# 本地 MCP Server（wikipedia）
cargo run --bin wikipedia_mcp_server
```

### 4. 交互式主程序演示了什么

`src/main.rs` 驱动一个行式 REPL：保留终端滚动与复制粘贴，助手回答用 Markdown 渲染（`termimad`）。真正的装配与回合逻辑在 `src/app/`，主程序启动后是一棵 Agent 树：

```
assistant（根，24 步）
├── researcher  联网检索 + github_stars（12 步）
├── math        calculator（6 步）
└── coder       execute_python / bash_tool / upload_file / 文件工具（12 步）
```

- 根 Agent 通过 `transfer_to_agent` 把控制权交给专家，专家在**同一会话**里继续，因此能看到交接过程；
- 危险工具执行前挂起为 `PendingToolCall`，终端询问 `y/n` 后恢复执行；
- `/remember` 把当前会话沉淀为长期记忆，之后自动检索注入；
- `/knowledge` 列出知识库里的文档（Agent 也可用 `add_knowledge` 入库、`search_knowledge` 检索）；
- `/agents`、`/tools`、`/history` 可查看 Agent 树、工具清单与事件流；
- 启动时按需对外暴露 **A2A 服务端**（Agent Card + `/rpc`），并把远端 A2A agent 接成本地工具；`/a2a` 查看两端的现状。

```
/help        显示帮助
/new         开始新会话
/status      查看模型、会话与功能状态
/agents      查看 agent 树和转移目标
/tools       查看每个 agent 的工具
/history [n] 查看最近 n 条事件
/remember    把当前会话提取为长期记忆
/knowledge   列出知识库中的文档
/a2a         查看 A2A 服务端与已接入的远端 agent
/eval        查看评估采集层状态
/evolve      查看当前基因组与最近评估；/evolve run / rollback
/clear       清屏
/quit        退出
```

> MCP、沙箱、长期记忆、文档知识库、A2A 都是**可选能力**：启动失败时程序会打印 warning 并回退到基础工具集，不影响对话。

---

## 技术演进流程

本节按 git tag 记录的真实提交顺序，梳理 Zephyr 从"能调用 LLM"到"可运营的多智能体终端"的全过程。每个阶段都说明三件事：**当时要解决什么问题**、**代码上怎么落地**、**留下了什么可复用的结构**。

### 演进主线

```mermaid
timeline
    title Zephyr 技术演进（2026-11-16 → 2026-12-04）
    section 接入层
        ep04 LLM 接入 : stream / complete / 结构化输出
        ep05 工具抽象 : Tool trait + calculator
    section 外部能力
        ep06 MCP 协议 : rmcp 子进程 stdio
        ep08 回调扩展 : before/after tool 钩子
    section 运行时
        ep07 Agent 循环 : think-act-observe
        ep09 上下文优化 : compaction / 摘要 / 滑窗
        ep10 会话与审批 : SessionManager + 确认协议
        refactor-after-ep10 运行时拆分 : runtime 按职责拆解
    section 记忆
        ep11 长期记忆 : SQLite + embedding + 查重
        ep11-refactored 分层重构 : 目录即职责
    section 智能与执行
        ep12 规划与反思 : create_tasks / reflection
        ep13 代码沙箱 : podman 隔离执行
        ep14 多智能体 : transfer / workflow / Agent-as-Tool
        interactive-terminal 终端交互 : 行式 REPL + Agent 树
        ep15 文档知识库 : 切片 / 向量落库 / 混合检索
    section 协议化
        ep16 A2A 协议 : Agent Card + JSON-RPC over HTTP
        ep16 终端分层 : main.rs 只管生命周期
    section 可观测
        ep17 评估采集层 : OTel GenAI span 树 + JSONL 轨迹
        ep18 评测解耦 : Rust 只采集，Python 只评判
        ep19 A2A 模块化 : 按概念拆子模块，统一阻塞/流式
    section 自我进化
        六维基因组 : prompt / model / budget / tools / chain / temperature
        回放与目标守卫 : 只在目标用例改善时提升
        热替换与诊断 : LiveTree + actual_output / judge_reason
        真实进化 : capability 0/3 → 3/3
    section 重构
        简洁化重构 : 修被绕过的字段，删死代码
        核心封装重构 : ToolBox 具名类型 + Agent 字段私有化
    section 生产级加固
        分层共享内核 : conversation / execution / observation
        迭代 A 正确性与安全 : A2A 取消 / 文件边界 / 不可信输出
        迭代 B 可靠性与持久化 : 超时重试 / 流式 / SQLite
        迭代 C 装配与可观测 : AgentProfile / 轨迹成本 / RAG 重排
        pass^k 口径修正 : 无偏 pass^k + pass@1
    section 平台化（设计草案）
        控制台设计 : Tauri 2.0 / 可观察·可编辑·可度量
```

### 阶段总览

| 阶段               | tag / 提交                    | 本项目提交                                    | 日期       | 规模       | 解决的问题                                                   | 沉淀的核心结构                                                                                          |
| ------------------ | ----------------------------- | --------------------------------------------- | ---------- | ---------- | ------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------- |
| ① LLM 接入         | `ep04`                        | `21a73df`                                     | 2026-11-16 | 30 文件    | 怎么稳定地跟 LLM 对话、拿到可解析的结构化结果                | `llm/{stream,complete,structured}.rs`、`semaphore`                                                      |
| ② 工具抽象         | `ep05`                        | `9e72149`                                     | 2026-11-17 | 19 文件    | 怎么让模型"调用能力"，而不是只会说话                         | `Tool` trait、`ToolBox`                                                                                 |
| ③ MCP 接入         | `ep06`                        | `11f218f`                                     | 2026-11-17 | 12 文件    | 怎么复用外部已有工具服务，而不是重复造轮子                   | `McpClient`（rmcp 子进程 stdio）                                                                        |
| ④ Agent 运行时     | `ep07`                        | `1e63970`                                     | 2026-11-17 | 18 文件    | 怎么把"想→做→看结果"变成可循环的运行时                       | `Agent`、`ExecutionContext`、`Event`/`ContentItem`                                                      |
| ⑤ GAIA 评测        | `ep07-gaia`                   | `c6a7396`                                     | 2026-11-17 | 4 文件     | 怎么量化 Agent 到底比裸 LLM 强多少                           | 有/无工具对照评测流程                                                                                   |
| ⑥ 回调机制         | `ep08`                        | `5c75496`                                     | 2026-11-18 | 44 文件    | 怎么在不改动运行时核心的前提下插入横切逻辑                   | 三类 callback trait                                                                                     |
| ⑦ 上下文优化       | `ep09`                        | `7c27d67`                                     | 2026-11-20 | 15 文件    | 怎么让长会话不撑爆上下文                                     | `LlmRequest` + `ContextOptimizer`                                                                       |
| ⑧ 会话与审批       | `ep10`                        | `d66a45f`                                     | 2026-11-20 | 25 文件    | 怎么跨多轮保留状态，怎么在危险操作前停下来问人               | `SessionManager`、`confirmation.rs`                                                                     |
| ⑨ 长期记忆         | `ep11`                        | `32e99b4`                                     | 2026-11-22 | 148 文件   | 怎么让经验跨会话沉淀并复用                                   | `TaskMemoryManager` + SQLite                                                                            |
| ⑩ 分层重构         | `ep11-refactored`             | `32e99b4`                                     | 2026-11-22 | 148 文件   | 怎么让前 9 个阶段的代码摆放得可读                            | 目录即职责的模块布局                                                                                    |
| ⑪ 规划与反思       | `ep12`                        | `137f702`                                     | 2026-11-25 | 3 文件     | 怎么让模型显式管理待办、显式承认走错路                       | `create_tasks`、`reflection`                                                                            |
| ⑫ 代码沙箱         | `ep13`                        | `b1329ef`                                     | 2026-11-27 | 23 文件    | 怎么让模型安全地执行真实代码                                 | `sandbox/`（podman + bridge）                                                                           |
| ⑬ 多智能体         | `ep14`                        | `2dd43fa`                                     | 2026-11-27 | 29 文件    | 怎么把单一 Agent 拆成有分工的团队                            | `multi_agent/`、`TransferTool`、`AgentTool`                                                             |
| ⑭ 终端交互         | `interactive-terminal`        | `c599d2b`                                     | 2026-11-28 | 11 文件    | 怎么让框架成为可日常使用的终端产品                           | 行式 REPL、Agent 树装配                                                                                 |
| ⑮ 运行时拆分       | `refactor-after-ep10`         | `7c27d67`                                     | 2026-11-20 | 15 文件    | 怎么让过大的 runtime.rs 职责单一                             | `agent/runtime/` 按职责拆分                                                                             |
| ⑯ 本项目增强       | （持续叠加）                  | 多提交                                        | —          | —          | 上游没有的能力怎么持续长在本项目上                           | 技能加载、github_stars、上下文优化增强等                                                                |
| ⑰ 文档知识库       | `ep15`                        | `022c7cc`                                     | 2026-11-28 | 20 文件    | 怎么让外部文档变成可检索的向量知识库                         | `src/knowledge/`、混合检索、知识库工具                                                                  |
| ⑱ A2A 协议         | `ep16`                        | `dc4d564`                                     | 2026-11-28 | 21 文件    | 怎么让 Agent 跨进程互相调用                                  | `src/a2a/`、Agent Card、JSON-RPC、SSE                                                                   |
| ⑲ 终端分层重构     | （同 `ep16`）                 | `041cf33`                                     | 2026-11-28 | 9 文件     | 怎么让 `main.rs` 只管进程生命周期                            | `src/app/`、`src/agent/tree.rs`                                                                         |
| ⑳ 评估采集层       | `ep17`                        | `4398bd7`                                     | 2026-11-29 | 38 文件    | 怎么让 Agent 的每一步可被外部框架评判                        | `src/eval/`、`eval/`、`docker/langfuse/`                                                                |
| ㉑ 评测解耦        | `ep18`                        | `ccb358b`                                     | 2026-11-29 | —          | 怎么让评测代码与 agent 运行时彻底解耦                        | `src/eval/` 只采集，`eval/` 只评判                                                                      |
| ㉒ A2A 模块化      | `ep19`                        | `254f1bc`                                     | 2026-11-29 | —          | 怎么让 A2A 层按职责拆分、统一阻塞/流式处理                   | `src/a2a/{card,client,server,task_store}/`                                                              |
| ㉓ 简洁化重构      | `refactor-simplify-core`      | `120efee`                                     | 2026-11-30 | —          | 怎么修复被绕过的字段、删死代码、消重复                       | `Agent::model` 修复、锁中毒不 panic                                                                     |
| ㉔ 核心封装重构    | `refactor-core-encapsulation` | `8401bac`                                     | 2026-12-02 | 38 文件    | 怎么让"已经写好的意图"真正落到代码里                         | `ToolBox` 具名类型、`Agent` 字段私有化、`src/app/input.rs`                                              |
| ㉕ 生产级加固      | PR #1（无新 tag）             | `6f75892` / `58ad50f` / `93e8221` / `98a72a8` | 2026-12-04 | 约 80 文件 | 怎么从"能跑"走到"可生产"：分层、取消、持久化、成本、安全边界 | `conversation` / `execution` / `observation` 内核、SQLite 会话/任务、`AgentProfile`、RAG 重排、轨迹成本 |
| ㉖ RSI 进化引擎 v2 | 无新 tag                      | `a95159c` / `8f695d4` / `a525a11` 等          | 2026-12-04 | 约 30 文件 | 怎么让 Agent 在六个维度上用证据改进自己，并热替换生效        | `src/evolution/`、六维基因组、目标守卫、`LiveTree`、诊断落库                                            |

> **tag 与提交的对应关系说明**：
>
> - 里程碑 tag（`ep04`~`ep19`）**指向本项目自己的提交**，而非 upstream 同名 tag；
> - 部分 tag 指向的是该阶段的**最后一个提交**（因此含 docs 回填），
>   而阶段总览表里给出的 `041cf33` / `0174e3b` 是该阶段的**特性提交**——
>   两者都在历史里，只是角色不同；
> - `refactor-*` 两个 tag 是本项目独有的重构里程碑，不对应 upstream 阶段。

---

### 阶段 ① LLM 接入层（ep04）

**问题**：一切从"能不能稳定地跟模型说话并拿到 JSON"开始。这个阶段还没有 Agent，只有一个 LLM 工具箱。

**实现细节**：

`src/llm/` 下分出四条并行的调用路径，各自有明确的适用场景：

```mermaid
flowchart LR
    A["llm/"] --> B["stream.rs<br/>SSE 增量输出"]
    A --> C["complete.rs<br/>一次性补全"]
    A --> D["structured.rs<br/>JSON Schema 严格模式"]
    A --> E["semaphore.rs<br/>全局并发上限"]
```

结构化输出是这个阶段最关键的技术决策。用 `schemars` 从 Rust 类型反推 JSON Schema，再以 `strict: true` 交给网关：

```rust
let schema = schemars::schema_for!(ActionPlan);
let format_setting = ResponseFormat::JsonSchema {
    json_schema: ResponseFormatJsonSchema {
        name: "action_plan".into(),
        schema: schema.as_value().clone(),
        strict: Some(true),
        ..Default::default()
    },
};
```

`strict: true` 意味着模型**不能**返回 schema 之外的字段，`serde_json::from_str` 的解析失败率因此从"经常失败"降到"极少失败"。这一条后来被完整继承到 `src/llm/ask.rs`，成为整个记忆模块与评测模块的解析基础。

流式实现用 `async_stream::stream!` 把 `create_stream` 的 chunk 逐个 yield，并借助 `backon` 的指数退避处理重试：

```rust
let mut stream = client.chat().create_stream(request).await?;
while let Some(response_result) = stream.next().await {
    match response_result {
        Ok(chunk) => {
            if let Some(choice) = chunk.choices.first()
                && let Some(new_text) = &choice.delta.content {
                    yield Ok(new_text.clone())
            }
        }
        Err(err) => yield Err(err.into()),
    }
}
```

**沉淀**：`llm/semaphore.rs` 里的全局 `Semaphore` 在这一阶段就存在，最初用于 GAIA 批量调用限流；后来成为所有并发 LLM 调用的统一入口。

**同时发生的事**：GAIA 评测的骨架也在这个阶段搭起来了（`gaia/{dataset,evaluator,models,solver}.rs`），但当时只能做"裸 LLM 单次调用"，还没有工具。

---

### 阶段 ② 工具抽象（ep05）

**问题**：要让模型调用能力，必须给每个能力定义**统一契约**：名字、描述、参数 schema、执行方式。

**实现细节**：`src/tools/tool.rs` 定义了此后一直没变的 trait 骨架：

```rust
#[async_trait::async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn parameters(&self) -> Value;
    async fn execute(&self, args_json: &str) -> anyhow::Result<String>;
    fn definition(&self) -> anyhow::Result<ChatCompletionTools> { /* 默认实现 */ }
}
```

关键设计是 `definition()` 作为**默认方法**：子类只管实现 `name` / `description` / `parameters` / `execute` 四件事，OpenAI 的 `tools` 数组元素由基类统一打包，不会出现各家工具的 schema 格式不一致。

参数 schema 不手写 JSON，而是用类型系统生成：

```rust
fn parameters(&self) -> Value {
    serde_json::to_value(schema_for!(CalculatorArgs))
        .expect("Failed to serialize CalculatorArgs schema")
}
```

`CalculatorArgs` 既是参数定义，也是反序列化目标——一份类型同时服务于"告诉模型要传什么"和"解析模型传了什么"，避免了 schema 与解析逻辑漂移。

目录结构上，每个工具拆成 `xxx.rs`（trait 实现）+ `xxx/definition.rs`（schema）+ `xxx/execute.rs`（业务），是典型的 Rust 模块化惯用法。

**沉淀**：`Tool` trait、`ToolBox = HashMap<String, Box<dyn Tool>>`（按名索引，O(1) 查找）、`definition()` 默认实现。这三样东西到今天的 `src/tool.rs` 里只改了签名（`execute` 多了 `context` 参数、多了 `requires_confirmation`），骨架完全保留。

> **后续演进**：`ToolBox` 在阶段 ㉔ 从类型别名升为**具名 `struct`**，
> 收进了"插入时键取自 `tool.name()`""`names()` 内建排序"
> "远端工具名不覆盖本地工具"三条规则。详见[阶段 ㉔](#阶段-㉔-核心封装重构把已经写好的意图落到代码里)。

---

### 阶段 ③ MCP 接入（ep06）

**问题**：工具越写越多，能不能直接接现成的工具服务？MCP（Model Context Protocol）就是干这个的。

**实现细节**：`src/tools/mcp/client.rs` 用 `rmcp` 库把 MCP Server 当作**子进程**拉起，走 stdio 通信：

```rust
pub async fn connect() -> Result<Self> {
    let service = ()
        .serve(TokioChildProcess::new(Command::new("cargo").configure(
            |cmd| { cmd.args(["run", "--quiet", "--bin", "expense_mcp_server"]); },
        ))?)
        .await?;
    Ok(Self { service })
}
```

拿到工具列表后，把 rmcp 的 `Tool` 适配成本项目的 `Tool` trait（`mcp/tool.rs`），于是 MCP 工具和本地工具在 Agent 眼里完全一样。

调用结果的处理值得注意——MCP 返回的是 content block 数组，需要过滤出文本块再拼接：

```rust
let text = result.content.iter()
    .filter_map(|block| block.as_text().map(|t| t.text.clone()))
    .collect::<Vec<_>>()
    .join("\n");
```

同时新增了 `src/bin/expense_mcp_server.rs` 作为本仓库自带的 MCP Server，实现"既当客户端又当服务端"的双向验证。

**沉淀**：MCP 的接入方式（子进程 stdio + `list_tools` + `call_tool`）此后完全没变，只是服务端从 `expense_mcp_server` 换成了 `wikipedia_mcp_server`。

---

### 阶段 ④ Agent 运行时（ep07）

**问题**：把"模型说要调工具"变成"真的去调、调完把结果喂回去、继续想"的循环。这是整个框架的心脏。

**实现细节**：`src/agent/` 出现，四个文件各司其职：

```mermaid
flowchart TD
    R["runtime.rs<br/>Agent 主循环"] --> C["context.rs<br/>ExecutionContext"]
    R --> E["event.rs<br/>Event / ContentItem"]
    R --> T["tools/tool.rs<br/>ToolBox"]
```

`ExecutionContext` 是"一次执行"的临时态：

```rust
pub struct ExecutionContext {
    pub execution_id: String,
    pub current_step: usize,
    pub events: Vec<Event>,
}
```

`Event` / `ContentItem` 用了**二分联合**建模，这是本项目最重要的一个架构决策：

```rust
pub enum ContentItem {
    Message { role: String, content: String },
    ToolCall { tool_call_id: String, name: String, arguments: Value },
    ToolResult { tool_call_id: String, name: String, status: ToolResultStatus, content: String },
}
```

把"消息 / 工具调用 / 工具结果"统一进一个枚举，好处是**整个会话历史只有一个类型**（`Vec<Event>`），任何地方都能遍历，不需要为工具调用单独维护一条并行历史。

主循环则是标准的 ReAct：

```rust
loop {
    if context.current_step >= self.max_steps {
        anyhow::bail!("Agent exceeded the maximum of {} steps without a final answer", self.max_steps);
    }
    let messages = self.build_messages(&context)?;
    // ... 调用模型 → 有 tool_calls 就执行工具 → 结果写回 context → 继续
}
```

`max_steps` 保护是硬性熔断：模型可能反复调同一个工具，不设上限就会烧钱。

**沉淀**：`Agent`、`ExecutionContext`、`Event`/`ContentItem`、ReAct 循环——这四样构成了后来所有阶段的地基。

---

### 阶段 ⑤ GAIA 对照评测（ep07-gaia）

**问题**：Agent 写完了，怎么证明它有用？

**实现细节**：GAIA（General AI Assistant Assessment）提供带附件的多步推理题。评测设计成**两组对照**：

```mermaid
flowchart LR
    subgraph G1["无工具组"]
        G1A["题目文本"] --> G1B["LLM 单次调用<br/>JSON Schema 严格模式"] --> G1C["直接输出答案"]
    end
    subgraph G2["带工具组"]
        G2A["题目 + 附件路径"] --> G2B["Agent::run<br/>完整 ReAct 循环"] --> G2C["final_answer 产出答案"]
    end
    G1 --> CMP["准确率对比"]
    G2 --> CMP
```

判分故意做得很朴素（去空白、忽略大小写、全等），因为 GAIA 的标准答案本身就是"尽量少的词"，复杂归一化反而会引入判分争议。

**沉淀**：评测方法论。这套"同一批题目、有无工具两组、准确率对照"的框架一直沿用到今天的 `src/gaia/`，README 里记录的实测结果是：无工具 12.73%，有工具 24.85%。

---

### 阶段 ⑥ 回调机制（ep08）

**问题**：陆续会需要"在调 LLM 前做 X"、"在调工具前做 Y"、"在工具返回后做 Z"。每加一个就要改运行时核心，运行时就会被撑成意大利面。

**实现细节**：解法是**回调 trait**。`src/callback.rs` 定义三个扩展点：

```mermaid
flowchart TD
    REQ["prepare_llm_request"] --> BL["BeforeLlmCallback<br/>(session, request) 可改写请求"]
    BL --> THINK["think()"]
    THINK --> ACT["act(tool_call)"]
    ACT --> BT["BeforeToolCallback<br/>(ctx, tool_call) → Option&lt;String&gt;"]
    BT --> EXEC["tool.execute()"]
    EXEC --> AT["AfterToolCallback<br/>(ctx, tool_call, result) → Option&lt;String&gt;"]
```

三者都返回 `Option<String>`，语义统一为**短路**：

- `BeforeToolCallback` 返回 `Some(文案)` → 拦截工具执行，该文案作为工具结果
- `AfterToolCallback` 返回 `Some(文案)` → 用该文案替换原工具结果
- 返回 `None` → 放行

这个阶段落地了两个真实回调：

**`ApprovalCallback`（before_tool）** —— 危险工具白名单：

```rust
const DANGEROUS_TOOLS: &[&str] = &["delete_file", "send_email", "execute_sql"];
```

命中后从 stdin 读一行，`y` 放行（返回 `None`），`n` 或非法输入返回错误文案（返回 `Some`）——LLM 会看到"用户拒绝执行"，并自行调整策略，而不是直接崩掉。

> **后续演进**：`ApprovalCallback` 与 `BeforeToolCallback` 扩展点已在重构中移除。
> 审批改为由工具自己声明 `requires_confirmation() -> bool`（默认 `false`），
> 理由见「[工具审批：requires_confirmation](#工具审批requires_confirmation--终端交互)」。
> `BeforeLlmCallback` / `AfterToolCallback` 两个扩展点保留——它们服务的
> 是"每个请求/每个工具都要经过的横切加工"，这才是回调机制擅长的场景。

**`SearchCompressor`（after_tool）** —— web_search 结果超过 2000 字符时自动压缩：

```rust
const COMPRESS_THRESHOLD: usize = 2000;
const CHUNK_SIZE: usize = 500;
const CHUNK_OVERLAP: usize = 50;
const TOP_K: usize = 3;
```

流程是：把长结果切片 → 向量检索 query 相关的 top-3 → 拼回压缩文本。这个回调实际上**复用**了同期建设的 `knowledge_base`（RAG）模块——一个能力被两个场景共享。

**沉淀**：三扩展点机制。此后 `ContextOptimizer`、`MemoryInjectionCallback` 全都是挂在这个机制上的新回调，运行时核心再没改过结构。

---

### 阶段 ⑦ 上下文优化（ep09）

**问题**：长会话必然撑爆上下文。要么截断，要么压缩，但直接截断会把工具调用和结果配对拆散，触发 API 报错。

**实现细节**：这个阶段先做了一件基础工作——把"发给 LLM 的请求"从 `runtime.rs` 里抽成独立类型 `src/agent/llm_request.rs`：

```rust
pub struct LlmRequest {
    pub instructions: Vec<String>,
    pub contents: Vec<ContentItem>,
    pub tools: Option<Vec<Box<dyn Tool>>>,
    pub tool_choice: ToolChoice,
}
```

有了可改写的请求对象，`ContextOptimizer` 才能作为 `BeforeLlmCallback` 挂上去。它提供三种手段，按代价从低到高依次尝试：

```mermaid
flowchart TD
    A["count_tokens(model, request)<br/>tiktoken cl100k_base"] --> B{"token > threshold?"}
    B -->|no| Z(["直接返回"])
    B -->|yes| C["① Compaction<br/>按工具名规则把大结果换成占位文本"]
    C --> D{"仍超阈值?"}
    D -->|no| Z
    D -->|yes| E["② Summarization<br/>LLM 生成中段摘要"]
    E --> F["③ SlidingWindow<br/>保留首条 user + 最近 N 条"]
```

三种手段的关键实现细节：

**Compaction（规则压缩）** —— 用一张工具名 → 占位文本的规则表，把大块内容替换掉：

```rust
TOOLRESULT_COMPACTION_RULES = {
    "read_file"  => "File content from {file_path}. Re-read if needed.",
    "web_search" => "Search results processed. Query: {query}. Re-search if needed.",
}
```

`{file_path}` / `{query}` 从对应的 `ToolCall.arguments` 里提取。压缩后模型仍知道"这里有内容、需要时可以重新读"，但 token 降了三个数量级。

> 规则表的**键必须与 `Tool::name()` 完全一致**，否则规则永不命中。
> 这条不变量现在由 `compaction_rule_keys_match_real_tool_names` 测试锁定
> （历史上表里写的是 `tavily_search` / `create_file`——都不是真实工具名，
> 压缩因此从未真正发生过）。

**Summarization（增量摘要）** —— 关键是不每次重做，而是靠 session state 里的两个键做增量：

```
session.state["last_summary_idx"]  → 上次摘要覆盖到的内容下标
session.state["context_summary"]   → 已累积的摘要全文
```

下一轮只摘要 `[last_summary_idx+1 .. len-keep_recent]` 这一段，摘要文本追加到旧摘要后面。`keep_recent` 默认 5，即永远保留最近 5 条原文不摘要。

**SlidingWindow（滑动窗口）** —— 保留首条 user 消息 + 最近 N 条，其余裁掉。

**最容易被忽略的实现难点：孤儿 ToolCall 修复**。裁剪历史时，如果某个 `ToolResult.tool_call_id` 对应的 `ToolCall` 被裁掉了，OpenAI 接口会直接报错（tool message 找不到对应 assistant tool_calls）。因此裁剪后必须做一次"配对修复"：

```
裁剪前:  [user] [call_A] [result_A] [call_B] [result_B] [call_C] [result_C]
                            ↑ 被裁掉
裁剪后:  [user]              [call_C] [result_C]
                              └─ 补回 call_B，保证 result_B 有对应 call
```

实现方式是：从保留下来的片段收集所有 `ToolCall.tool_call_id`，找出 id 不在其中（孤儿）的 `ToolResult`，再回到 `session.events` 里把对应的 `ToolCall` 找回并插回。

**沉淀**：`LlmRequest` 抽象 + 三种优化手段 + 孤儿修复。这一层逻辑此后基本没变，只是被重构到 `src/agent/callback/before_llm_callback/context_optimizer/` 下。

---

### 阶段 ⑧ 会话管理与工具审批（ep10）

**问题**：两个具体痛点。一是**跨多轮**——`run()` 结束后上下文就没了，没法连续对话；二是**危险操作**——早期基于 `before_tool` 回调的阻塞式 stdin 读取只能用于交互式终端，嵌进服务就废了。

**实现细节**：

**会话抽象** —— `src/session/` 引入 `Session` 与 `SessionManager`：

```rust
#[derive(Serialize, Deserialize)]
pub struct Session {
    pub session_id: String,
    pub user_id: Option<String>,
    pub events: Vec<AgentEvent>,
    pub state: HashMap<String, Value>,   // 扩展状态字典
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub pending_tool_calls: Vec<PendingToolCall>,
}
```

`state: HashMap<String, Value>` 是刻意设计的**弱类型扩展槽**：框架不认识的键（`tool_confirmations`、`context_summary`、`last_summary_idx`）都放这里，避免为了加一个状态就给 `Session` 加字段。`SessionManager` 是 trait，默认实现是 **SQLite**（`SqliteSessionManager`，`.zephyr/sessions.db`），把整个 `Session` 序列化成 JSON 落库；打开失败时回退 `InMemorySessionManager`。两阶段审批因此可以跨进程重启继续生效。

**两阶段审批协议** —— 这是本项目"人工介入"的核心机制，跨越两次 `run()` 调用：

```mermaid
sequenceDiagram
    participant U as 宿主应用
    participant A as Agent
    participant S as SessionManager
    Note over U,S: ——— 第 1 次 run() ———
    U->>A: run(prompt, session_id, None)
    A->>A: requires_confirmation() == true
    A->>A: 记 ToolCall 事件 + add_pending_tool_call
    A->>S: save(session)
    A-->>U: AgentResult(output=None, status=PendingConfirmation)
    Note over U,S: ——— 宿主收集决定 ———
    U->>A: run(prompt, session_id, Some(confirmations))
    A->>A: state["tool_confirmations"] = JSON
    A->>A: process_confirmations()
    A->>A: approved → 执行（参数可被改写）<br/>rejected → ToolResult(Error, reason)
    A->>A: 清空 pending_tool_calls 与 state
    A->>S: save(session)
    A-->>U: AgentResult(output, Complete)
```

两个设计细节值得强调：

1. **审批结果放在 `session.state` 里跨调用传递**，而不是靠内存传递——因此"挂起 → 外部批准 → 恢复"这三步可以发生在**不同的 `run()` 调用**之间。默认的 SQLite 会话存储让这个协议在**进程重启后**仍然成立。
2. **`ToolConfirmation.modified_arguments`** 允许审批者在批准的同时**改写工具参数**。例如批准 `delete_file` 但把路径换成别的目录，这比简单的 yes/no 实用得多。

同时，这个阶段把 `runtime.rs` 按职责拆开（`refactor-after-ep10`），工具执行逻辑独立到 `src/agent/runtime/act.rs`（当时叫 `tool_exec.rs`，后随运行时拆分一并改名）。

**沉淀**：`SessionManager` 抽象、`state` 扩展字典、两阶段审批协议。这三样到今天仍是同一套语义。

---

### 阶段 ⑨ 长期记忆（ep11）

**问题**：会话内的上下文能记住，但**跨会话**的经验完全丢失。一个反复犯的错误，Agent 每次都要重犯。

**实现细节**：核心是 `src/memory/manager.rs` 的 `TaskMemoryManager`，一条完整的写入链路包含 6 步：

```mermaid
flowchart TD
    E["events"] --> S1["① format_execution_history<br/>压成纯文本，Tool Result 截断 500 字符"]
    S1 --> S2["② extract_memory<br/>LLM 结构化输出 ask::&lt;TaskMemory&gt;"]
    S2 --> S3["③ embed_text('Task: ' + summary)"]
    S3 --> S4["④ store.query(embedding, TOP_K=3)<br/>过滤 similarity ≥ 0.8"]
    S4 --> S5{"有候选?"}
    S5 -->|no| S9
    S5 -->|yes| S6["⑤ is_duplicate<br/>LLM 判定 ADD / SKIP"]
    S6 --> S7{"判为重复?"}
    S7 -->|yes| SX["跳过存储"]
    S7 -->|no| S9
    S9["⑥ store.add(uuid, memory, embedding)<br/>SQLite INSERT"]
```

沉淀下来的记忆结构：

```rust
pub struct TaskMemory {
    pub task_summary: String,           // 问题摘要（中性描述，不含结果）
    pub approach: String,               // 实际使用的方法
    pub final_answer: String,
    pub is_correct: bool,
    pub error_analysis: Option<String>,
}
```

几个关键决策：

**（1）查重标准包含"结果"**，所以比较文本必须带上 `final_answer`：

```rust
fn render_for_dedup(mem: &TaskMemory) -> String {
    format!("task_summary: {}, approach: {}, final_answer: {}, is_correct: {}",
        mem.task_summary, mem.approach, mem.final_answer, mem.is_correct)
}
```

判重语义：同问题+不同方法 **或** 不同结果 → 新信息（ADD）；同问题+同方法+同结果 → 重复（SKIP）。

**（2）查重失败默认返回 false（继续存储）**。理由是记忆是辅助功能，宁可多存也不要因一次 LLM 抖动丢掉经验——这是"失败偏向可用"的取舍。

**（3）`Mutex<Connection>` 包裹 SQLite 连接**。注释里写清了原因：

```rust
/// 用 Mutex 包裹 Connection：rusqlite::Connection 内部用 RefCell
/// 做单线程内部可变性，天生不满足 Sync。Tool trait 要求
/// `Send + Sync`（因为要塞进 Box<dyn Tool> 在多线程 runtime 里跑），
/// Mutex<T> 只要 T: Send 就自动是 Sync。
```

这是"类型系统约束驱动设计"的典型例子：不是先想到要加锁，而是 `Tool: Send + Sync` 这个约束逼出来的。

**（4）注入用 `Mutex<Option<CachedRecall>>` 缓存**，避免同一 query 反复 embedding：

```
每轮请求 → 取最近一条 user 消息作为 query
   ├─ 缓存命中（同 query）→ 直接复用文本
   ├─ 未命中 → search(query, top_k=3)
   │     ├─ 命中 → 缓存 (query, Some(text))
   │     ├─ 空结果 → 缓存 (query, None)（避免反复空检索）
   │     └─ 出错 → 不缓存，下次重试
```

这里有个 Rust 特有的坑：因为 `MutexGuard` 不能跨 `.await` 持有，代码把"查缓存"和"写缓存"拆成了两个独立函数。

**沉淀**：`TaskMemoryManager`、`TaskMemory`、`TaskMemoryStore`（SQLite）、`MemoryInjectionCallback`。注入文本格式固定为：

```
以下是过去解决类似问题的记录:
<PAST_EXPERIENCES> ... </PAST_EXPERIENCES>
请参考成功的方法,避免重复失败的尝试。
```

---

### 阶段 ⑩ 分层重构（ep11-refactored）

**问题**：到 ep11 为止，代码是"边写边长"出来的。目录名与职责已经开始错位（例如 `src/tools/` 复数、`src/callback/` 与 `src/agent/callback/` 语义重复），继续加功能只会更乱。

**实现细节**：这一次重构改动 **148 个文件、+4809 / -8409 行**，是一次整体搬迁而非局部修补。核心规则是"**目录名 = 职责名**"：

| 重构前                                              | 重构后                                       | 变化原因                                       |
| --------------------------------------------------- | -------------------------------------------- | ---------------------------------------------- |
| `src/tools/`                                        | `src/tool/`                                  | 与 `Tool` trait 同名，扁平化后每个工具一个文件 |
| `src/callback/` + `src/agent/callback.rs`           | `src/agent/callback/before_llm_callback/` 等 | 回调按**触发时机**分目录，名字自带语义         |
| `src/knowledge_base/`                               | `src/search/`                                | 它不是"知识库"，而是"检索能力"，与 memory 解耦 |
| `src/memory/manager.rs`                             | `src/memory/memory_manager.rs`               | 避免与 `memory` 模块名混淆                     |
| `src/tools/xxx/{impl,execute,definition}.rs` 三段式 | `src/tool/xxx.rs` 单文件                     | 三段式在 Rust 里割裂了同一个类型的上下文       |
| `src/agent/llm_request.rs`                          | `src/llm/llm_request.rs`                     | `LlmRequest` 是 LLM 协议层的事，不属于 agent   |
| `src/gaia/models.rs`                                | `src/gaia/model.rs`                          | 与 Rust 类型命名惯例一致                       |

> **注意 `src/knowledge/` 与历史 `src/knowledge_base/` 的区别**：
> 历史上的 `src/knowledge_base/` 只是切片 + embedding + 检索的**原语集合**，
> 没有存储层，每次检索都要把候选重新算一遍向量，所以当时判定它"不是知识库"
> 而并入了 `src/search/`。
> 后来新增的 `src/knowledge/` 才是真正的**文档知识库**：切片向量落到 SQLite，
> 检索时直接查库，并提供入库 / 删除 / 列表等完整管理能力。
> 两者是**互补**关系，不是重复：`src/search/` 提供原语，`src/knowledge/` 提供落地。

重构后的 `src/agent/callback/` 目录本身就是一种文档：

```
src/agent/callback/
├── before_llm_callback.rs          trait 定义
├── before_llm_callback/
│   ├── memory_injection.rs         记忆注入
│   └── context_optimizer.rs        上下文优化
│       ├── compaction.rs
│       └── summarization.rs
├── after_tool_callback.rs
└── after_tool_callback/search_compressor.rs
```

## **沉淀**：这是整个项目**最重要的一次投资**。此后所有新功能（沙箱、多智能体、技能）都只是往这套目录里填文件，没有任何一次再做过结构性重排。

### 阶段 ⑪ 规划与反思（ep12）

**问题**：Agent 缺少两种表达：一是"我现在有哪些待办"（进度不可见），二是"我刚才走错了"（模型很难自我否定）。

**实现细节**：

**`create_tasks`（规划）** —— 让模型显式维护任务清单。数据结构极简：

```rust
pub struct Task { pub content: String, pub status: TaskStatus }
pub enum TaskStatus { Pending, InProgress, Completed }
```

`Display` 实现直接渲染成 Markdown 风格清单，让进度**显式出现在对话历史里**：

| 状态         | 渲染           |
| ------------ | -------------- |
| `Pending`    | `[ ] 内容`     |
| `InProgress` | `[>] **内容**` |
| `Completed`  | `[x] ~~内容~~` |

关键约束是模型**每次必须重新生成整个清单**并更新状态，而不是做增量修改——这样清单永远是当前状态的完整快照，不存在状态漂移。

**`reflection`（反思）** —— 参数只有两个字段：

```rust
pub struct ReflectionArgs {
    pub analysis: String,
    pub need_replan: bool,
}
```

它的作用不是"让模型再想一遍"，而是**制造一个显式的决策点**：模型必须写下问题出在哪，并明确声明是否需要重新规划。`need_replan` 为真时，配合 `create_tasks` 就能触发一次计划重排。

同阶段还加了 `AlwaysFailingWikipediaTool`——一个**故意失败**的工具，用来演示模型在工具报错后的恢复行为。今天它**不在 `build_basic_toolbox` 里**（生产路径不该带上一个必然失败的工具），需要它的示例显式插入即可，见 `examples/planning.rs`。

**沉淀**：`planning/` 模块、`create_tasks` 工具、`reflection` 工具。

---

### 阶段 ⑫ 代码沙箱（ep13）

**问题**：让模型执行真实代码是能力跃迁，但也是最大的安全风险。直接在宿主跑 Python 等于把机器交给模型。

**实现细节**：`src/sandbox/` 的架构是**容器隔离 + 宿主桥接**两层：

```mermaid
flowchart TD
    subgraph HOST["宿主进程"]
        A["Agent"] --> T["execute_python / bash_tool"]
        T --> EX["CodeExecutor trait<br/>run_python / run_bash / write_file"]
        subgraph P["PodmanSandbox"]
            P1["podman/docker run<br/>--network=none<br/>--read-only<br/>--memory=512m<br/>--pids-limit=256"]
        end
        EX --> P
        P <-->|"stdio JSON 协议"| BR["runner.py<br/>沙箱内常驻进程"]
        BR --> BRIDGE["_call_tool<br/>宿主工具回调"]
    end
```

安全策略写在 `PodmanConfig` 的默认值里（`binary` 决定用 Podman 还是 Docker）：

```rust
PodmanConfig {
    binary: "podman",                  // 或 "docker"
    memory: "512m",
    cpus: 1.0,
    pids_limit: 256,
    network: NetworkPolicy::Disabled,   // 默认断网
    read_only_rootfs: true,             // 根文件系统只读
    lifetime: Duration::from_secs(300),// 会话最长 5 分钟
    exec_timeout: Duration::from_secs(30),
    ..PodmanConfig::new(workspace)
}
```

**宿主桥接（bridge）** 是设计上最巧的一环。沙箱里的 Python 可以直接调用宿主上的工具（比如查 Wikipedia 版本历史），做法是：

1. 宿主为每个 `SandboxTool` 生成一段 Python stub 注入沙箱：

```rust
pub fn python_stub(tool: &dyn SandboxTool) -> String {
    format!(
        "def {name}(**kwargs):\n    \"\"\"{desc}\"\"\"\n    return _call_tool(\"{name}\", kwargs)\n"
    )
}
```

2. `runner.py` 收到调用后，通过 stdin 把 JSON 发回宿主；
3. 宿主执行真正的工具，把结果写回 stdout；
4. Python stub 返回结果。

注意 `SandboxTool` 的签名**故意不带 `ExecutionContext`**——沙箱内的代码不能依赖 Agent 状态，这是有意的隔离边界。

**配置开关**（`.env`）：

```
CODE_EXECUTION=off|podman|docker  # off = 禁用
SANDBOX_WORKSPACE=./workspace # 挂载为 /workspace
UPLOAD_ROOT=                  # 上传白名单根目录
SKILLS_DIR=                   # 只读挂载为 /skills
```

`register_code_tools` 在 `CODE_EXECUTION` 未开启时直接返回空，工具也不注册——沙箱是完全可选的能力。

**沉淀**：`sandbox/` 模块（`config` / `podman` / `runner` / `bridge` / `workspace`）、`execute_python` / `bash_tool` / `upload_file` 三个工具。

---

### 阶段 ⑬ 多智能体（ep14）

**问题**：单个 Agent 什么都会一点但什么都不精，而且不同子任务需要不同的工具集、不同的系统提示、不同的步数预算。

**实现细节**：这一阶段实现了**两种不同的协作模式**，它们的语义差别很大：

| 模式                 | 上下文                         | 控制权                                       | 典型场景             |
| -------------------- | ------------------------------ | -------------------------------------------- | -------------------- |
| **Transfer**（交接） | **同一 session**，共享全部历史 | 转移后**不返回**原 agent，由专家直接回答用户 | 路由到专业领域       |
| **Agent-as-Tool**    | 子代理**全新 session**         | 返回后控制权回到调用方                       | 并行调研、作为子能力 |

**Transfer 模式**通过动态生成的 `transfer_to_agent` 工具实现。这个工具每步都根据当前 Agent 树重新生成：

```rust
pub fn transfer_tool_definition(&self) -> Option<ChatCompletionTools> {
    let targets = self.transfer_targets();
    if targets.is_empty() { return None; }
    match TransferTool::new(targets).definition() { ... }
}
```

刻意**不做缓存**：Agent 建立父子关系后兄弟节点才可见，按需生成比构造时缓存更不容易产生过期数据。

Rust 特有的实现难点是**父子循环引用**：`Arc<Agent>` 持子节点、子节点需要 `Weak<Agent>` 指回父节点，否则 `Arc` 计数永远不归零。所以用了 `OnceLock`：

```rust
sub_agents: OnceLock<Vec<Arc<Agent>>>,   // 强引用：持有子节点
parent: OnceLock<Weak<Agent>>,            // 弱引用：指回父节点，避免泄漏
```

因为 Rust 必须先有 `Arc<Self>` 才能创建 `Weak<Self>`，树的组装被拆成两步：

```rust
let math = Arc::new(Agent::new(...));
let router = Arc::new(Agent::new(...));
router.set_sub_agents(vec![math])?;
```

`set_sub_agents` 里做了一整套校验：同级重名、单父节点、整棵树重名、环形引用。单元测试覆盖了这些边界：

```rust
#[test] fn an_agent_cannot_have_two_parents() { ... }
#[test] fn duplicate_names_across_branches_are_rejected() { ... }
#[test] fn cycles_are_rejected() { ... }
```

**运行时交接**发生在一步结束之后，而不是在 `Tool::execute` 里：

```rust
// 一步结束后检查转移请求
if let Some(target_name) = context.transfer_to.take() {
    if context.transfer_count >= MAX_TRANSFERS { /* 熔断，防止无限来回 */ }
    let next_agent = self.find_transfer_target(&target_name)?;
    context.current_step = 0;                    // 每个 agent 有自己的步数预算
    context.transfer_count += 1;
    context.transfer_history.push(format!("{} -> {}", self.name, next_agent.name));
    return Box::pin(next_agent.run_in_context(context)).await;  // 递归装箱，避免无限大小 Future
}
```

两个细节：交接前先 `save` 一次会话，避免接手的 agent 中途失败丢会话；`Box::pin` 是因为递归调用会产生无限大小的 Future，必须装箱。

**Workflow 编排**（`src/multi_agent/workflow/`）提供三种组合：

| 工作流               | 语义                                      | 上下文处理                                         |
| -------------------- | ----------------------------------------- | -------------------------------------------------- |
| `SequentialWorkflow` | 串行流水线，后一个看得到前一个的工作      | 共享同一 context                                   |
| `ParallelWorkflow`   | 并行分叉，各分支基于同一初始状态          | 每个分支拿 context **副本**，结果按 agent 顺序合并 |
| `LoopWorkflow`       | 循环直到达标（如评分 ≥ 85）或达到最大轮数 | 共享，writer ↔ reviewer 反复迭代                   |

`LoopWorkflow` 的终止条件是它比 `Sequential` 多出来的东西——串行工作流跑一次就完，循环工作流需要"够好了才停"。

**沉淀**：`AgentNode` trait（统一 `Agent` 与 `Workflow` 的节点接口）、`TransferTool`、`AgentTool`、`multi_agent/workflow/` 三种编排。

---

### 阶段 ⑭ 终端交互产品化（interactive-terminal）

**问题**：框架能力已经齐了，但用户面对的仍然是一个需要写代码才能用的库。

**实现细节**：`src/main.rs` 被重写为**行式 REPL**，关键技术选择：

```mermaid
flowchart TD
    A["stdin 读一行"] --> B{"以 / 开头?"}
    B -->|是| C["handle_command<br/>/help /new /status /agents /tools /history<br/>/remember /knowledge /a2a /eval /clear /quit"]
    B -->|否| D["run_turn"]
    D --> E["run_in_context(root)"]
    E --> F{"AgentStatus"}
    F -->|Complete| G["termimad 渲染 Markdown"]
    F -->|PendingConfirmation| H["终端 y/n 询问"]
    H -->|最多 5 轮| E
    F -->|Error| I["打印错误"]
```

刻意**不进入 alternate screen**：这样用户可以正常滚动、复制粘贴上一轮的输出。`termimad` 的 `MadSkin` 负责把回答渲染成终端 Markdown。

Agent 树在启动时一次性装配，工具按专长分配：

```
assistant（根，24 步）：文件、规划、反思、记忆、MCP
├── researcher（12 步）：web_search + github_stars
├── math（6 步）：calculator
└── coder（12 步）：execute_python + bash_tool + upload_file + 文件工具
```

`/status`、`/agents`、`/tools`、`/history` 这些命令把框架的内部状态（Agent 树、工具清单、事件流）**暴露给用户看**——既是调试手段，也是产品能力。

沙箱 prompt 会被拼接进 coder 的系统提示：

```rust
let mut coder_instructions = CODER_INSTRUCTIONS.to_owned();
if !sandbox_prompt.is_empty() {
    coder_instructions.push_str("\n\n");
    coder_instructions.push_str(&sandbox_prompt);
}
```

**沉淀**：一个可以直接当产品用的终端 Agent。

---

### 阶段 ⑮ 运行时拆分（refactor-after-ep10）

**问题**：ep10 之后 `src/agent/runtime.rs` 已经膨胀到 1400+ 行，Agent 循环、LLM 请求构造、工具执行、事件发射全塞在一个文件里。改一个分支要翻半屏，稍有不慎就踩到别的逻辑。

**实现细节**：按**职责**而不是按"函数多少"来拆——把三块最重的逻辑独立成文件：

```
src/agent/runtime.rs        # 只留主循环：think → act → observe
src/agent/llm_request.rs    # 事件 → OpenAI messages 的翻译层
src/agent/tool_exec.rs      # 工具调用的执行、确认挂起与恢复
src/agent/confirmation.rs   # 审批数据结构与两阶段恢复协议
```

**关键点**：拆分的判据是"这段逻辑会不会独立演进"。`llm_request` 会随协议变化而变（换 Anthropic API 只改这一个文件），`tool_exec` 会随工具生态扩张而变，两者都是独立演进的，因此独立；反之 `AgentEvent` / `ContentItem` 是跨阶段共用的数据模型，留在 `agent/` 根目录。

**沉淀**：一个"改一个分支不用翻半屏"的运行时内核，也是后续 `agent/runtime/{step,think}.rs` 进一步细化的基础。

---

### 阶段 ⑯ 本项目独有的增强

在按 upstream 里程碑推进（ep04 → ep15）的同时，本项目还叠加了一批上游没有的能力：

| 提交                              | 内容                                                            |
| --------------------------------- | --------------------------------------------------------------- |
| `e098a0f` / `adb6cf0` / `024582e` | 新增 LLM 前后与任务结束回调、交互式审批回调                     |
| `7c27d67`                         | 上下文优化器重构 + `test_context_optimizer` 示例                |
| `edff725` / `ff12606`             | Agent 执行流程增强、工具执行的**用户反馈机制**                  |
| `32e99b4`                         | 覆盖为 upstream `ep11-refactored` 代码结构（tree 逐字节一致）   |
| `4ca37e8`                         | 项目从 `study-agent` 更名为 `zephyr`                            |
| `137f702` / `b1329ef`             | 新工具入库、新依赖与环境变量                                    |
| `c599d2b`                         | `.gitignore` / Cargo 更新，工具功能增强                         |
| `022c7cc`                         | 文档知识库（`src/knowledge/`）+ 知识库工具                      |
| `f3b05a4`                         | README 补充 `ep15` 阶段说明                                     |
| `6f6b670` / `1fee181`             | README 文档维护与里程碑 tag 映射表校正                          |
| `041cf33`                         | A2A 协议实现（`src/a2a/`）+ 四个 A2A 示例                       |
| `041cf33`                         | 终端分层重构（`src/app/`）+ Agent 树抽离（`src/agent/tree.rs`） |

同时新增了几个本项目独有的模块：

**`src/skill.rs`（技能加载）** —— 一种"渐进式披露"的提示词技术：

```rust
/// A skill: a folder containing a `SKILL.md`. Only `name` and `description` go into the prompt;
/// the full instructions are read on demand, which keeps the prompt small.
pub struct SkillInfo {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}
```

只把 `name` + `description` 注入系统提示，完整指令由模型自己在沙箱里 `cat /skills/<name>/SKILL.md` 读取。这样无论装多少技能，提示词都不会膨胀。技能目录被只读挂载进沙箱。

**`src/tool/github_stars.rs`** —— 精确查询 GitHub Star 数（避免模型凭记忆编造数字）。

---

### 阶段 ⑰ 文档知识库（ep15）

**问题**：`src/search/` 只提供了切片、embedding、余弦相似度这些**检索原语**，每次检索都要把候选重新算一遍向量，没有落库；而且只有向量召回，遇到专有名词、型号、缩写时经常召回不到。项目里一直缺一个能把外部资料（技术文档、笔记、网页）真正沉淀下来的知识库。

**实现细节**：新增 `src/knowledge/` 模块，补齐「文档 → 切片 → embedding → 落库 → 混合检索 → 拼进 prompt」完整链路：

| 文件                              | 职责                                                        |
| --------------------------------- | ----------------------------------------------------------- |
| `src/knowledge/model.rs`          | 领域模型：`Document`、`Chunk`、`SearchHit`                  |
| `src/knowledge/store.rs`          | SQLite 存储层：文档表、切片表、FTS5 虚表                    |
| `src/knowledge/index.rs`          | `sqlite-vec` 的 `vec0` 向量索引（**建连接前必须注册扩展**） |
| `src/knowledge/tokenizer.rs`      | 中英混合分词（中文 bigram + 英文词干）                      |
| `src/knowledge/embedder.rs`       | `Embedder` trait 抽象（可注入假实现便于测试）               |
| `src/knowledge/hybrid.rs`         | 混合检索：向量 + BM25(FTS5) → RRF 融合排序                  |
| `src/knowledge/knowledge_base.rs` | 入库 / 混合检索 / 删除 / 列表的编排层                       |

两个关键设计：

1. **向量与关键词双路召回**。纯向量检索对"Rust 的 `Rc` 和 `Arc` 区别"这类精确词匹配很弱，于是用 SQLite FTS5 建关键词虚表，与 `vec0` 向量表各自召回，再用 **RRF（Reciprocal Rank Fusion）** 融合两路排名——不需要训练、不需要调权重，效果稳定。
2. **Agent 可主动调用知识库**。新增 `src/tool/knowledge_tool.rs`，提供 `search_knowledge`（语义检索，返回带来源的原文片段）与 `add_knowledge`（文档入库：切片 + 向量 + 落库）两个工具，让模型自己决定何时检索、何时写入，而不是靠框架硬塞上下文。

**沉淀**：一个既能被人主动查询、也能被 Agent 自主检索的文档知识库。

---

### 阶段 ⑱ A2A 协议：Agent 之间的跨进程调用（ep16）

**问题**：多智能体编排（ep14）解决的是**同一个进程内**的 agent 委派——`transfer_to_agent` 直接调另一个 `Agent` 的方法，对方是"函数"而不是"同事"。但现实中经常需要把一个 agent 暴露给**别的系统**（另一个团队写的服务、一套不同的技术栈），这时共享内存行不通，必须有一层跨进程的协议。MCP 在这里帮不上忙：MCP 暴露的是**工具**（被动函数），而对端是一个**自主体**——它有自己的模型、自己的工具、自己的多步规划，甚至会反过来找你确认信息。

**实现细节**：新增 `src/a2a/` 模块，实现 [A2A 协议](https://a2a-protocol.org) 的 **JSON-RPC over HTTP** 绑定：

| 文件                          | 职责                                                          |
| ----------------------------- | ------------------------------------------------------------- |
| `src/a2a/types.rs` + `types/` | 数据模型：`Task` / `Message` / `Part` / `Artifact` / 流式事件 |
| `src/a2a/jsonrpc.rs`          | JSON-RPC 2.0 信封 + 方法名常量 + HTTP 头服务参数解析          |
| `src/a2a/error.rs`            | 9 个 A2A 错误 → JSON-RPC 错误码的完整映射                     |
| `src/a2a/card.rs` + `card/`   | Agent Card（自描述清单）+ Skill / Interface / 鉴权方案声明    |
| `src/a2a/auth.rs`             | HTTP Bearer Token 鉴权（常量时间比较）                        |
| `src/a2a/server/`             | 服务端：Agent Card + `POST /rpc` + 方法分派 + SSE             |
| `src/a2a/client/`             | 客户端：发现 + 发消息 + 查任务                                |
| `src/a2a/client_tool.rs`      | 把远端 A2A agent 包装成本地 `Tool`                            |
| `src/a2a/task_store/`         | 任务存储（SQLite / 内存 / Session 桥接）+ 任务状态机          |
| `src/a2a/sse.rs`              | SSE 流解析（服务端与客户端共用同一套规则）                    |

关键设计：

1. **`contextId` 复用 `Session.session_id`**。A2A 的 Task 是跨请求实体，项目里的 Session 是"一次对话的上下文"，语义相近但不完全一致（Session 装的是内部 `AgentEvent`，Task 对外暴露 `history` 与 `artifacts`）。因此做了一层桥接：任务状态与产物放 `TaskStore`，agent 的实际运行上下文放 Session，两者用同一个 id 关联。多轮对话天然共享历史。
2. **Agent Card 从 `Agent` 自动生成**。`Agent.name` → `card.name`，`Agent.description` → `card.description`，每个子 agent 一条委派 skill，每个工具一条能力 skill。系统提示词（`instructions`）**不进 skill**——它是写给模型看的内部指令，不是给客户端看的能力声明。这样一个纯本地的 `Agent` 就能零成本暴露成 A2A 端点。
3. **能力未声明就不许调用**。服务端卡片未声明 `streaming` 时，流式方法返回 `UnsupportedOperationError`（`-32004`），而不是"尽力而为"。
4. **错误码跨进程不失真**。`A2AError::from_rpc(code, message)` 能从远端返回的错误码还原错误类型，`-32002`（任务不可取消）在客户端仍然是"不可取消"，而不是笼统的"内部错误"。

**沉淀**：一个既能被外部系统发现和调用、又能主动调用远端 agent 的双向协议层。

---

### 阶段 ⑲ 终端分层重构：`main.rs` 只管生命周期（ep16）

**问题**：`src/main.rs` 在 A2A 接入后膨胀到 758 行，混杂了工具箱装配、agent 树构造、MCP/记忆库/知识库初始化、A2A 服务端启动、斜杠命令分发、终端渲染、帮助文本——七种关注点挤在一个文件里。每次加能力都要在同一个文件里找位置。

**实现细节**：拆成 `src/app/` 目录，`main.rs` 只剩"解析参数 → 组装应用 → REPL 循环 → 退出"：

```
src/app/
├── mod.rs        ── App / Features 数据结构，模块入口
├── builder.rs    ── 组装工具箱、agent 树、可选能力
├── prompts.rs    ── 各 agent 的系统提示词
├── a2a.rs        ── A2A 配置、服务端启动、远端 peer 发现
├── input.rs      ── 终端输入读取（REPL 的一行输入）
├── turn.rs       ── 执行一个用户回合（含工具审批）
├── commands.rs   ── 斜杠命令处理
├── evaluation.rs ── 采集层组装 + 回合收尾（Transcript / Outcome）
├── render.rs     ── 终端渲染（颜色 / Markdown / 横幅）
└── help.rs       ── 帮助文本
```

同时把 **Agent 树**从 `src/agent/model.rs` 抽到 `src/agent/tree.rs`（`model.rs` 一度有 424 行，且同时承担"行为"与"拓扑"两种关注点）。`tree.rs` 负责 `set_sub_agents` 的组树校验（重名、双父、环形引用）与转移目标计算（子 + 父 + 兄弟）。

```mermaid
flowchart TD
    M["main.rs<br/>进程生命周期"] --> B["app::builder::build_app&#40;&#41;"]
    B --> T1["工具箱（MCP + 本地工具）"]
    B --> T2["可选能力（记忆库 / 知识库）"]
    B --> T3["A2A peer 发现<br/>必须早于 agent 构造"]
    T3 --> T4["agent 树<br/>researcher / math / coder → assistant"]
    T4 --> T5["A2A 服务端<br/>一次性模式跳过"]
    M --> L["REPL 循环"]
    L --> C["/xxx → app::commands"]
    L --> R["问题 → app::turn::run_turn"]
```

**为什么 peer 发现必须早于 agent 构造**：工具箱是 `Arc<HashMap>`，agent 一旦建好，工具就固定了，没法再往里塞远端 agent 工具。这个顺序约束写在了 `builder.rs` 的模块注释里，避免后人踩坑。

**沉淀**：一个"入口只做装配、业务各归其位"的终端应用骨架；新增一项能力只需要在 `builder.rs` 里加一段、在 `commands.rs` 里加一条命令。

---

### 阶段 ⑳ 评估采集层：让 Agent 的每一步都能被外部框架评判（ep17）

**问题**：前面的 19 个阶段把 Agent 的能力做到了"能用"，但**"好用吗"这个问题一次都没被真正回答过**。ep07 的 GAIA 基准能对比"有工具 vs 无工具"，但那是单点、离线、一次性问卷式的评测；它回答不了：

- 线上某次运行为什么慢？
- 哪一步选错了工具？
- 这次改动让成功率掉了 5% 还是在噪声范围内？
- 上周那条失败的对话，怎么变成今天 CI 里的一条保护网？

要回答这四个问题，需要的不是"再加一个评测脚本"，而是**一套让 Agent 运行过程成为可消费数据的基础设施**。

**实现细节**：新增 `src/eval/` 采集层 + `eval/` Python 评判层 + `docker/langfuse/` 本地中间件：

| 目录                     | 职责                                                  |
| ------------------------ | ----------------------------------------------------- |
| `src/eval/genai.rs`      | GenAI 语义约定属性构造器（span 树 + 父子关系）        |
| `src/eval/transcript.rs` | Transcript：完整轨迹（消息 / 工具调用 / 结果）        |
| `src/eval/outcome.rs`    | OutcomeSnapshot：环境终态快照                         |
| `src/eval/jsonl.rs`      | JSONL 轨迹落盘（DeepEval 的输入契约）                 |
| `src/eval/telemetry.rs`  | OTLP HTTP 导出到 Langfuse + 幂等关闭                  |
| `eval/`（Python）        | 确定性指标、pass^k 稳定性门禁、观测聚合、Badcase 回流 |
| `docker/langfuse/`       | Langfuse v4 本地栈（ClickHouse + Redis + MinIO）      |

关键设计：

1. **采集层不内置任何评分逻辑**。Rust 侧只产出 Transcript 和 Outcome，"好不好"的判断交给外部框架（Langfuse 做线上 Judge，DeepEval 做 CI 门禁）。这样 Rust 侧保持薄而稳定，评分策略可以独立演进。
2. **一份事实，两个投影**。同一份运行既导出成 OTLP span 树（给人看、在 Langfuse 里做 Judge），也落盘成 JSONL 行（给机器看、在 CI 里做确定性断言）。两个投影**同源于会话事件流**，不会出现"说法不一"。
3. **严格遵循 OTel GenAI 语义约定**，因此外部平台零适配消费，不需要写任何中间转换代码。根 span 必须是 `invoke_agent`，必须带 `gen_ai.conversation.id`，推理 span 必须带 `gen_ai.input.messages` / `gen_ai.output.messages`。
4. **根 span 的内容要回填**。根 span 建立时本次运行还没发生，输出要等循环跑完才知道。而 Langfuse trace 详情页展示的 input/output 正是取根 span 的属性——所以回合结束后必须从事件流重建 Transcript 并回填。失败时同样回填：**失败 trace 是 Badcase 回流的入口**，只记一行错误消息就等于没有归因证据。
5. **关闭必须幂等**。`Telemetry` 有显式 `shutdown()`，`Drop` 里兜底再调一次，`Evaluator` 的 `Drop` 也会调——关闭动作可能发生两次，而 `SdkTracerProvider::shutdown` 不可重入。用原子标志把关闭变成幂等操作，消除"假故障"告警。
6. **pass^k 才是生产门禁**。`pass@k` 是能力上限（至少对一次），`pass^k` 是用户一致性（必须全对）。用户不会接受"重试几次总有一次对"。阈值用 Wilson 置信下界自校准：k=3 时阈值取 0.4385（3/3 的下界），而不是拍脑袋写 1.0——后者会让**每一次运行都被拦**，门禁立刻失去意义。

```mermaid
flowchart LR
    A["Agent 运行时<br/>src/agent/runtime/"] --> B["src/eval/<br/>采集层"]
    B --> C1["OTLP span 树"]
    B --> C2["JSONL 轨迹"]
    C1 --> D1["Langfuse<br/>线上 Judge / Badcase"]
    C2 --> D2["DeepEval<br/>CI 确定性门禁"]
    D2 --> E["pass^k 稳定性门禁"]
    D1 --> F["失败 trace"]
    F --> G["eval/cases/*.jsonl<br/>回归用例"]
    G --> E
```

**沉淀**：一个"运行时只负责记录、评判权交给外部"的采集层。它的价值在第一次 Badcase 回流时才完全兑现——从那天起，评估集不再是一份静态清单，而是随真实失败持续生长的回归网。

---

### 阶段 ㉑ 评测与运行时解耦（ep18）

**问题**：ep17 把评估采集层塞进了 `src/eval/`，但它同时承担了两类职责：

- **采集**：把运行时事件变成 span 树与 JSONL 行；
- **评判**：判断"这次运行好不好"。

第二类职责本来就不该在 Rust 进程里——评分标准会随业务经验频繁调整，
而 Agent 运行时的正确性不应该跟着一起抖。更具体的问题是：
Python 侧的评测脚本（DeepEval / Langfuse Judge）与 Rust 侧的运行时**互相引用**，
形成一条双向依赖——Rust 里 `require` Python 脚本，Python 里 `import` Rust 的输出格式。

**实现细节**：把采集层与评判层**沿数据流**切开，边界落在 JSONL 行上：

```text
  src/eval/          ── 只采集：Transcript + Outcome → JSONL
       │  （同一份事实的两种投影）
       ├── OTLP span 树 ──▶ Langfuse：线上 Judge / Badcase 固化
       └── JSONL 行    ──▶ eval/*.py：CI 确定性门禁 / pass^k
```

| 改动              | 做法                                               |
| ----------------- | -------------------------------------------------- |
| 评判逻辑移出 Rust | `src/eval/` 只保留采集；判定交给 `eval/`（Python） |
| 双向依赖改成单向  | Python 侧只读 JSONL，不再被 Rust 侧调用            |
| 新增数据契约测试  | `eval/test_contracts.py` 保护两侧的字段契约        |
| 设计决策独立成文  | `docs/design/eval-decoupling.md`                   |

**为什么这个边界重要**：契约一旦破掉，CI 门禁会**静默地永远通过**——
这是最危险的故障：门禁看起来在工作，实际上什么都没检查。
所以 `test_contracts.py` 只用标准库、不装 pytest 也能跑，且放在 CI 的第一步。

**验证**：`python3 eval/test_contracts.py` 通过；CI 门禁在零 LLM 调用下可运行。

---

### 阶段 ㉒ A2A 模块化（ep19）

**问题**：`src/a2a/` 在 ep16 一次性铺开后，单文件迅速膨胀：
`card.rs` / `types.rs` / `client.rs` / `server.rs` 各自都混着
"数据模型"与"行为"两类关注点。而 A2A 规范本身把这两者分得很清楚
（Agent Card 是自描述清单，Task/Message 是协议数据模型）。

同时暴露出一处**行为不一致**：阻塞发送与流式发送是两条独立实现的路径，
它们对"任务没完成时怎么办"的处理并不一致——同一个请求，
走 `/rpc` 和走 SSE 会得到不同的任务状态语义。

**实现细节**：

| 改动                  | 做法                                                            |
| --------------------- | --------------------------------------------------------------- |
| 按概念拆子模块        | `card/` `types/` `client/` `server/` `task_store/`              |
| 数据模型与行为分离    | `types/` 只放协议类型，`client/` `server/` 只放行为             |
| 统一阻塞/流式任务处理 | 两条路径共用同一套任务生命周期函数（`task_store/lifecycle.rs`） |

**沉淀**：`src/a2a/` 的目录结构本身就是规范结构的映射——
读 `card/` 知道"我是什么"，读 `types/` 知道"协议长什么样"，
读 `server/` 知道"怎么被调用"。

---

### 阶段 ㉓ 简洁代码之道（refactor-simplify-core）

**问题**：通读代码后发现的不是"结构不对"，而是**同一份事实存在多个副本**，
以及**某些字段被绕过**。这类缺陷的特征是：编译通过、测试通过、运行时静默出错。

**实现细节**：一次纯「减法」式改造，详见[重构记录](#重构记录简洁代码之道)。要点：

| 缺陷                             | 修正                               |
| -------------------------------- | ---------------------------------- |
| `Agent::model` 字段被绕过        | `think()` 改用 `self.model()`      |
| `SessionManager` 锁用 `unwrap()` | 锁中毒返回 `Err`，不放大成进程崩溃 |
| 六元组返回                       | 抽成具名结构                       |
| 死代码 / 重复实现                | 删除                               |

**验证**：新增 3 个测试（`env::env_flag` 默认值、`get_or_create` 复用语义、
`create` 拒绝重复 id），覆盖新抽出的公共逻辑。

---

### 阶段 ㉔ 核心封装重构：把"已经写好的意图"落到代码里

**问题**：前 20 个阶段把功能做到了"能用"，但通读代码后发现一类**结构性问题**：很多设计意图只写在文档和注释里，代码本身并没有强制它们。典型的是三处：

1. `Agent` 提供了完整的 builder（`with_name` / `with_observer` / …），但字段同时也是 `pub`——任何不变量都能被一句话无声打破。
2. `ToolBox` 是裸 `HashMap<String, Box<dyn Tool>>`，工具名是散落各处的裸字符串，每个调用点各写一遍 `to_owned()` 和 `sort()`。
3. `Features` 里存着 `memory` / `knowledge` / `a2a_server` / `a2a_peers` 四个布尔/计数，与 `App` 的字段**重复**——两份状态可能不一致，而不一致不会报错。

这类问题的共同特征是：**编译通过、测试通过、运行时静默失效**。比如 `agent.observer = Arc::new(NullObserver::new())` 会让整棵 agent 树的 span 全部消失，不会有任何报错。

**实现细节**：这是一次「减法」式改造，不新增抽象层。

| 改动                    | 做法                                                                            |
| ----------------------- | ------------------------------------------------------------------------------- |
| `Agent` 字段私有化      | 全部字段转私有，提供 `name()` / `toolbox()` / `observer()` 等只读访问器         |
| `ToolBox` 变成具名类型  | `type` 别名 → `struct`，提供 `insert` / `insert_if_absent` / `remove` / `names` |
| 会话状态键集中管理      | `TOOL_CONFIRMATIONS_KEY` + `set_tool_confirmations` / `take_tool_confirmations` |
| `Features` 去掉重复状态 | 只留 `App` 里推不出来的四项，其余按需从 `App` 推导                              |
| 演示工具移出生产工具箱  | `AlwaysFailingWikipediaTool` 从 `build_basic_toolbox()` 删除，示例显式插入      |
| 修正 callback 顺序      | `MemoryInjectionCallback` 改到 `ContextOptimizer` **之前**注册                  |
| 库层不打印              | 删除 `Agent::run` 的 `println!`；`read_input` 移到 `src/app/input.rs`           |

关键设计：

1. **`ToolBox::names()` 内建排序**。工具箱底层是 `HashMap`，遍历顺序随机；`/tools` 输出和 Agent Card 生成都依赖稳定顺序。此前每个调用点各写一遍 `sort()`——既冗余又容易漏。收进类型后，调用点只剩一行 `toolbox.names()`。
2. **`insert_if_absent` 把规则收进类型**。远端 A2A agent 的工具名可能撞上本地工具名（如 `calculator`）。此前这条规则写在 `app/a2a.rs` 的手写 `if` 里；现在由工具箱自己的语义保证——**远端工具名永远不覆盖本地工具**。
3. **`take_tool_confirmations` 消灭 panic 路径**。原先 `model.rs` 里是 `contains_key` → `get().unwrap()` → `remove` 三步，最后那个 `unwrap()` 在状态被并发改动的极端情况下会 panic。封装成"取出即清除"后，panic 路径消失，且"取出即清除"的一次性语义被显式表达出来。
4. **callback 顺序必须用测试锁住**。记忆注入排在上下文压缩**之前**，因为刚注入的记忆也是上下文的一部分——先压缩再注入会让注入内容绕过 token 阈值，阈值形同虚设。这条顺序是**语义**而非实现细节，一次"整理 builder 代码"的无心改动就会悄悄翻转它。

```mermaid
flowchart TD
    subgraph 改造前
        A1["Agent { pub name, pub observer, ... }"] --> A2["调用点直接改字段<br/>编译通过 / 静默失效"]
        A3["ToolBox = HashMap&lt;String, Box&lt;dyn Tool&gt;&gt;"] --> A4["每个调用点手写 to_owned / sort"]
        A5["Features { memory, knowledge, ... }"] --> A6["与 App 字段重复<br/>可能不一致"]
    end
    subgraph 改造后
        B1["Agent { 私有字段 }"] --> B2["只读访问器<br/>不变量无法被绕过"]
        B3["struct ToolBox"] --> B4["insert_if_absent / names()<br/>规则收进类型"]
        B5["Features { mcp, code, skills, a2a_auth }"] --> B6["其余从 App 推导<br/>唯一事实来源"]
    end
    A1 -.-> B1
    A3 -.-> B3
    A5 -.-> B5
```

**验证**：`cargo clippy --all-targets` 零警告；`cargo test` 从 284 增至 **295 passed / 0 failed**（新增 11 条断言，覆盖工具箱语义、审批结果往返、callback 顺序）；REPL 冒烟测试确认 `/status` `/agents` `/tools` 输出正确且工具列表顺序稳定。

设计决策与取舍详见 [`docs/design/core-refactor.md`](docs/design/core-refactor.md)。

---

### 阶段 ㉕ 生产级加固：分层内核、可靠性、可观测性（PR #1）

**问题**：到阶段 ㉔，功能已经齐全，但从"完整 agent"的角度看仍有四类硬伤：

1. **基础类型锁在编排层**。`AgentEvent` / `ExecutionContext` / `AgentObserver` / `PendingToolCall` 定义在 `agent` 里，导致 `llm`、`session`、`tool` 与 `agent` 互相依赖（三个模块环），`eval`、`memory` 也反向依赖 `agent`。Rust 允许同 crate 内循环引用，编译器不会阻止这种分层退化。
2. **A2A 的异步与取消是假的**。`returnImmediately` 只把任务置为 `working` 就返回，没有后台执行；`CancelTask` 只改状态，不终止正在跑的 LLM/工具。
3. **安全边界缺失**。文件工具可读任意路径；外部工具结果直接进上下文，prompt injection 没有显式标记；OTel 默认录制完整内容且不脱敏。
4. **生产运行能力缺失**。LLM 主路径没有超时/重试；没有真流式；Session 与 A2A Task 只在内存；轨迹里没有 token/成本/步数/转移路径；RAG 只有 RRF，没有重排与检索指标。

**实现**：拆成一次分层重构 + 三个迭代，全部在 PR #1 中完成。

| 部分     | 关键改动                                                                                                                                                                                                    |
| -------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 分层重构 | 新增 `conversation`（事件模型）、`execution`（执行上下文/终态/观测载体）、`observation`（观测契约）、`session::tool_confirmation`（审批）；旧路径保留为 re-export；`tests/layer_boundaries.rs` 锁定依赖方向 |
| 迭代 A   | A2A `returnImmediately` 真正后台执行；`CancelTask` 通过 `Cancellation` 中止 LLM/工具；文件工具受 `ZEPHYR_WORKSPACE_ROOT` 约束；工具输出包 `<tool_output>`；OTel 内容脱敏                                    |
| 迭代 B   | `llm::retry` 统一超时/429/5xx 退避；`think` 支持 SSE 流式与失败回退；SQLite 会话/任务持久化；CI 增加 `fmt`/`clippy`/`test`                                                                                  |
| 迭代 C   | `AgentProfile` 统一工具归属/步数/模型；`TraceRecord` 落 token/成本/步数/转移；RAG 重排 + `recall@k`/`MRR`                                                                                                   |

分层方向最终收敛为：

```text
app（组装）
  ↓
agent / evolution / a2a / multi_agent（编排与适配）
  ↓
tool / knowledge / memory / llm / eval（能力）
  ↓
observation → execution → conversation / session（共享内核）
```

**提交与验证**：

| 内容                   | 提交               |
| ---------------------- | ------------------ |
| 分层重构               | `6f75892`          |
| 迭代 A：正确性与安全   | `58ad50f`          |
| 迭代 B：可靠性与持久化 | `93e8221`          |
| 迭代 C：装配与可观测性 | `98a72a8`          |
| 合并到 main            | `47559b9`（PR #1） |

```text
cargo fmt --check                          通过
cargo clippy --all-targets -D warnings     零警告
cargo test --all-targets（跳过 3 个网络用例）
→ 438 passed / 0 failed / 3 ignored
```

**取舍**：本轮没有引入新依赖（取消用 `tokio::sync::watch`），也没有把 A2A 做成 token 级流式——协议本身只定义状态/产物事件；没有内置模型价格表，成本只在显式配置单价时估算；文件边界与工具输出包装是**可执行约束 + 提示**，不是完整沙箱。

---

### 阶段 ㉖ RSI 进化引擎 v2：六维基因组、回放门槛与热替换

**问题**：早期 RSI 只进化提示词，且提升后必须重启进程才能生效；没有工具、模型、预算维度，也没有目标用例守卫。真实跑了几轮后暴露四个问题：

1. 聚合指标会掩盖目标用例——候选靠其他用例提升也能过门槛；
2. 评估固定 temperature=0，生产走网关默认，评估结果不可复现；
3. Judge 把「必须调用 reflection 工具」误读成「回答文本必须复述 reflection」；
4. 候选提示不知道工具归属，告诉 assistant「调用 calculator」，但 calculator 属于 math。

**实现**：用 `src/evolution/` 整体替换旧 `src/improve/`，以 `Genome` 为中心。

| 文件            | 职责                                                                        |
| --------------- | --------------------------------------------------------------------------- |
| `genome.rs`     | 六维基因组；从基线树捕获；校验；`derive_tree_with` 全维度派生               |
| `case.rs`       | 从 `eval/cases/` 加载能力 / 回归用例                                        |
| `metrics.rs`    | 工具准确率、链路 LCS、回答准确率、延迟、token、成本；pass^k 与交集工具      |
| `judge.rs`      | 用 LLM 判 `success_criteria`；明确「Tools called 是工具调用要求的权威事实」 |
| `candidate.rs`  | 六维候选生成：提示词按失败类型拆分，工具缺失按归属生成 transfer 提示        |
| `experiment.rs` | 同批用例、k 次、独立会话回放；固定评估温度；落逐次诊断                      |
| `gate.rs`       | 多目标门槛 + **目标用例守卫** + McNemar + 延迟/token/成本预算               |
| `live.rs`       | `LiveTree` 快照：回合/任务边界原子替换，回滚生成新代数                      |
| `store.rs`      | `.zephyr/evolution.db`：genomes / evaluations / activations / state         |
| `cycle.rs`      | 证据 → 候选 → 回放 → 判定 → 自动生效的完整编排                              |
| `registry.rs`   | 模型注册表；支持 `ZEPHYR_MODEL_REGISTRY` 单价                               |

**六个进化维度**：

| 维度         | 基因                   | 候选来源                             | 主要指标                     | 硬约束                           |
| ------------ | ---------------------- | ------------------------------------ | ---------------------------- | -------------------------------- |
| 回答准确率   | `instructions`         | 工具 / 链路 / 答案三类失败提示       | Judge + 终态断言             | 回归集 pass^k 不得下降           |
| 工具准确率   | `enabled_tools`        | 禁用反复多余的工具；重新启用误删工具 | expected tools + 参数        | 不得禁用通过用例中实际用过的工具 |
| 工具链路     | `tool_chain`           | 失败用例的期望顺序                   | LCS F1                       | 链路分数不得下降 > 0.05          |
| 响应时间     | `max_steps` / `model`  | 步数预算、模型替换                   | p50 / p95 延迟               | p95 不超过基线 1.5× + 250ms      |
| token 使用量 | `max_tokens` / `model` | token ×2 / ÷2、模型替换              | input/output/total tokens    | 不超过基线 1.3×                  |
| 模型替换     | 每 agent `model`       | 模型注册表                           | 准确率 × 延迟 × token × 成本 | 回归集不得退化                   |

**闭环**：

```text
  失败用例（capability + regression）
        │
        ▼
  候选生成（六维；提示词按工具/链路/答案拆分）
        │
        ▼
  回放（同批用例、k 次、独立会话、固定温度）
        │
        ▼
  多目标门槛
    ├─ 样本不足 → needs_more_evidence
    ├─ 回归集 / 工具 / 链路 / 延迟 / token / 成本退化 → reject
    ├─ 目标 capability 通过率未提升 → reject
    └─ 工具/链路提升、延迟或 token 改善、McNemar 显著 → accept
        │
        ▼
  LiveTree 原子热替换（下一回合/任务生效）
        │
        └─ 还有代数 → 以接受基因为起点继续下一轮
```

**关键设计决策**：

- **目标用例守卫**：本轮由未通过的 capability 用例触发时，候选必须让该用例的**通过率**高于基线，否则拒绝。否则「靠其他用例提升」会掩盖目标问题。
- **工具归属感知**：缺失工具属于当前 agent → 直接调用提示；属于其他 agent → 生成「先 transfer 给 owner，再由它调用」的规则，并显式覆盖「能自己完成就不转移」的默认策略。
- **提示去字面化**：提示不再嵌入 `case.input`，避免对单条用例过拟合。
- **评估温度持久化**：候选 genome 写入评估时的 temperature，线上与评估一致。
- **诊断落库**：`RunMetrics` 保存 `actual_output` 与 `judge_reason`，Judge 误判可事后定位。
- **多代搜索与 Pareto**：每代以上一代接受的基因为起点；多个候选通过时只在 Pareto 前沿里挑综合质量最高者，避免单项刷分。
- **自动回滚**：生效版本相对父版本在回归/回答/工具指标上显著退化时，自动回到父版本；只在样本口径一致时比较，阈值保守。
- **成本维度**：`CostConfig` 随 genome 生效（上下文阈值、压缩开关、记忆 top_k、工具结果压缩/硬截断），回调在运行时读取；全绿后仍可继续做成本优化。
- **token 结构归因**：`TokenBreakdown` 记录 instructions / memory / strategy / history / tool_calls / tool_results / tool_schema，落 JSONL 与进化数据库；实测 tool_schema 约占 71%。
- **延迟判定用中位数**：p95 在 8 次样本下几乎等于最大值，一次网络抖动就能制造 70% 的假收益；延迟守卫与收益都用中位数，p95 只保留 60s 绝对异常上限。
- **LLM 提案**：把失败证据（输入、实际工具、最终回答、Judge 理由）交给 LLM 生成带引用的规则；Rust 侧拒绝幻觉引用、空规则与超长规则，候选仍由回放与门槛决定。
- **元改进**：只改「提案模板」这一个元目标；默认模板与严格模板各跑一轮普通进化探针，比较**最佳被接受候选的质量**，显著更好才写入 `meta_state`。探针 `activate=false`，不会改动线上 agent。
- **代数单调**：候选代数取「全局最大代数 + 1」，回滚也生成新代数，历史只增不减。
- **只激活生效版本**：`LiveTree` 维护不可变 baseline；REPL 每回合、A2A 每个任务取一次快照，任务中途不换版本。

**真实进化记录（2026-12-04）**：

| 轮次 | 发现                                                    | 修复                                                                                      | 结果                                                                                                             |
| ---- | ------------------------------------------------------- | ----------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------- |
| 1    | 提示词候选修好 capability，但被延迟门槛拒绝             | 延迟预算 1.3× → 1.5×                                                                      | 仍无提升                                                                                                         |
| 2    | 候选靠其他用例提升，目标 capability 仍 0/3              | 新增目标用例守卫                                                                          | 拒绝假进化                                                                                                       |
| 3    | 工具提示说「调用 calculator」，但 assistant 没有该工具  | 工具归属感知 + 强 transfer 规则                                                           | capability 2/3，自动提升                                                                                         |
| 4    | 评估 temp=0 与生产不一致；Judge 要求回答复述 reflection | 温度持久化 + Judge 口径修正 + 诊断落库                                                    | capability 3/3，最终 12/12                                                                                       |
| 5    | 单代贪心无法在全部通过后继续优化成本                    | 多代搜索 + Pareto 选择 + 全绿成本候选                                                     | 第 1 代 8/8 生效；第 2 代预算候选 8/8 但“不比基线更好”被拒                                                       |
| 6    | 只调 max_tokens 对 4k 上下文几乎无效                    | 新增上下文阈值 / 压缩 / 记忆 top_k / 工具结果硬截断                                       | 5 个成本候选全部 8/8，但 token 仅 4124–4155（基线 4147），无一项达 20% 改善                                      |
| 7    | token 到底花在哪不清楚；p95 异常导致假提升              | 新增 token 结构归因；延迟收益改用中位数                                                   | tool_schema 占 70.8%；compaction 假提升被回滚，重跑后正确拒绝                                                    |
| 8    | 固定模板无法提出新假设；p95 上限仍会误杀好候选          | LLM 基于失败证据提案；延迟守卫也改用中位数                                                | 提案通过引用校验并被回放，但未修好 capability，门槛拒绝；好候选不再被 44.8s 异常误杀                             |
| 9    | 提案模板本身是否更好没有依据                            | 元改进：默认 vs 严格模板各跑一轮探针，比较被接受候选质量                                  | 严格模板产出了带证据的提案，但两个模板都没有被接受的候选，未激活                                                 |
| 10   | LLM 不知道工具属于哪个 agent                            | 提案模板加入 Team tools，严格模板要求写 transfer 覆盖规则                                 | 候选规则合法且更具体，但模型仍只调 reflection，元改进仍未激活                                                    |
| 11   | 确定性候选**已经修好**目标用例，却被回归守卫挡下        | Judge 纠错：只因「验收条件从未提及的路由工具」而判负的判定无效；路由工具默认对 Judge 隐去 | 解除「transfer 规则 → 出现 transfer_to_agent → Judge 判负 → 候选被拒 → 规则永远无法生效」的死锁                  |
| 12   | 一条用例从第 4 代起**永远过不了门槛**                   | 工具入参匹配从「完全相等」放宽为「覆盖」（结构化值仍严格相等）                            | 42 次连续失败（答案全对、工具全 0）→ 3 次通过；该用例不再锁死进化                                                |
| 13   | 修复后的候选仍被门槛拒绝                                | 无需修复——McNemar 样本量不足，**如实报 needs_more_evidence**                              | 最佳候选 15/18（基线 14/18），修复 1 条 / p=1.000，门槛诚实拒绝                                                  |
| 14   | 门槛只有两档，「变好了但证据不足」被误报成「没变好」    | 门槛补齐三档，与 `promotion_gate.py` 逐条对齐；加跨语言一致性守卫                         | 「拒绝」拆成「拒绝 / 证据不足」两档；Rust 与 Python 对同一组输入结论一致（5 条 parity 测试）                     |
| 15   | 进化循环离「真的自我进化」还差什么？没有外部基准        | 对照 2026 年 RSI 共识做差距分析；落地 P0（提升审计账）与成本分母（token 预算）            | 新增 `activation_audit` + `/evolve-log`；`ZEPHYR_EVOLUTION_MAX_TOKENS` 预算；差距分析文档列出 8 条共识的逐条对照 |

**第 12 轮：一条被措辞锁死的用例**。数据库里 42 条连续失败记录，每一条都长这样：

| 用例                             | 运行次数 | answer_accuracy | tool_accuracy   |
| -------------------------------- | -------- | --------------- | --------------- |
| `capability:multi-hop-retrieval` | 42       | 1.0（全部正确） | 0.0（全部为 0） |

期望入参 `search_knowledge(query="向量索引 关键词召回")`，agent 实际传
`"向量索引构建方法 关键词召回技术"`——**语义更具体、答案完全正确**，
却因字符串不等被判 `tool_accuracy=0.0`，`pass` 随之失败。

根因在 `tool_accuracy`：它对**所有**入参一律按完全相等比较。那测的是
「记不记得夹具原文」，不是「做没做对」。自由文本（查询词、摘要）没有唯一正确答案，
逐字复述是错误的判定口径。

改法分两档：

- **结构化值**（数字 / 布尔 / null / 数组 / 对象）→ 仍然要求**完全相等**。
  `{"first_number": 2}` 与 `{"first_number": 3}` 是不同的计算，不能放宽；
- **自由文本** → 要求**覆盖**：期望的每个 bigram 都被实际文本覆盖即通过。
  实际文本可以更长更具体，但不能丢掉期望里的内容。

一个实现细节值得记：bigram 必须**按空白切分后逐 token 取，不跨词边界**。
期望串 `"向量索引 关键词召回"` 整体取 bigram 会产生跨词边界的 `引关`
（是「索引」尾字接「关键词」首字，纯切分产物），而实际串里「索」接的是「构」，
于是 `引关` 不存在，被误判为「没覆盖」。**跨词边界的 bigram 衡量的是切分方式，不是内容。**

**第 13 轮：门槛的诚实与「样本不足」的代价**。修复后最佳候选
`g8-prompt-16402293292695475550` 达到：

| 基因组                                   | 通过数 | 质量  | 回答  |
| ---------------------------------------- | ------ | ----- | ----- |
| `g4-prompt-14942540067505487404`（基线） | 14/18  | 0.825 | 0.833 |
| `g8-prompt-16402293292695475550`（候选） | 15/18  | 0.925 | 1.000 |

质量涨了 0.1、回答准确率到了 1.000，却仍被拒绝：

```text
不比基线更好：质量 0.825 -> 0.925，修复 1 / 退化 0，p=1.000
```

因为**只有 1 条用例的通过状态变了**。McNemar 配对检验在 b=0, c=1 时
p=1.000，远未达显著。这是设计的诚实立场：设计文档早就写明
「修复 3 条不够显著（p=0.25），需 6 条（p=0.031）」——修复 1 条本就更难
与运气区分。门槛没有把噪音当成果，这是对的。

**但它也暴露了一个真实问题**：门槛只有「通过 / 不通过」两档，
「样本不足」与「没有改进」共用同一个 `Reject`。第 13 轮的候选显然**比基线好**
（15/18 vs 14/18，回答 0.833 → 1.000），却被报成「不比基线更好」——
这句话在字面上是错的。正确表述应该是「**证据不足以确认**更好」。

> 这一档与第三期 `promotion_gate.py` 的三档口径（`accept` / `needs_more_evidence` / `reject`）
> **没有对齐**。进化门槛缺少中间档，导致「确实变好但样本不足」被误报为「没变好」。
> 这是下一轮该修的地方。

**第 14 轮：把门槛补齐到三档**。上面那段「下一轮该修」已经修掉了（`81f0b14`）。

Python 侧（`eval/promotion_gate.py`）本来就是三档，**漂移的是 Rust 侧**：

| 情形                   | 结论                  | 含义                     |
| ---------------------- | --------------------- | ------------------------ |
| 有退化                 | `reject`              | 证据充分，确实更差       |
| 无修复（持平）         | `reject`              | 持平不算改进             |
| 有修复但配对检验不显著 | `needs_more_evidence` | **证据不足，不能下结论** |
| 有修复且配对检验显著   | `accept`              | 证据充分，确实更好       |
| 样本不足               | `needs_more_evidence` | 证据不足，不能下结论     |

改完之后，第 13 轮那个候选的结论从

```text
[拒绝] 不比基线更好：质量 0.825 -> 0.925，修复 1 / 退化 0，p=1.000
```

变成

```text
[证据不足] 候选修复了 1 条用例，但配对检验未达显著（p=1.000 ≥ 0.05）——
             修复数量太少，还可能是运气；需要更多证据才能确认
```

**「样本不足必须单列」是 RSI 改进循环的核心取舍**，两头的后果都很糟：

- 当成「通过」→ 用噪音改系统，循环变成随机游走；
- 当成「拒绝」→ 证据永远攒不够，循环永远不前进。

正确做法是**明确承认「不知道」**，然后去攒更多证据。

界面也跟着可区分了——`Decision::verdict_label()` 给出
`[通过]` / `[拒绝]` / `[证据不足]` 三种标签。「变好了但证据不足」与「没变好」
是两种完全不同的下一步：前者该去攒证据，后者该放弃这条线索。
混成一句「不比基线更好」会让改进循环不知道往哪走。

**跨语言一致性守卫**（`tests/evolution_gate_parity.rs`，5 条）：

> 把同一组运行结果喂给 Rust 门槛与 Python 门禁，断言结论一致。
>
> 单元测试只能锁住**各自**的分支，锁不住「两边对同一组输入给出同一结论」。
> 一旦分叉就会出现两种难查的故障：进化循环报「通过」而 CI 说「失败」
> （候选被提升后又被 CI 拦下），或者进化循环报「证据不足」而 CI 说「通过」
> （改进循环永远不前进，但 CI 明明认为这条路走得通）。
>
> 这条守卫**确实会失败**——把 `NeedsMoreEvidence` 改回 `Reject`，
> 正好两条覆盖该档的测试转红。不是摆设。

**第 15 轮：对照 2026 年 RSI 共识做差距分析，并落地 P0**。

第 14 轮之后停在一个问题上：**这个进化循环离「真的自我进化」还差什么？**
仓库的设计文档 `docs/design/rsi-self-improvement.md` 是**照两篇综述写的**
（阿里综述的五级标尺 + RSI 综述的状态继承判据），
但没有回答「2026 年一线团队实际形成了什么共识」。

于是对照 [《看懂 RSI：2026 年 AI 自我进化的 8 个主流共识》](https://mp.weixin.qq.com/s/T_Z1d-2vvl42JYvtbEnGdw)
逐条比了一遍，结论写进 `docs/design/rsi-gap-vs-2026-consensus.md`：

| #   | 文章共识                                 | Zephyr 状态                         | 严重度 |
| --- | ---------------------------------------- | ----------------------------------- | ------ |
| 1   | 狭义 RSI 已发生，离奇点还远              | ✅ 达成（L4）                       | —      |
| 2   | 五级阶梯，别把脚本重试当自进化           | ⚠️ **用的另一套阶梯**               | 中     |
| 3   | 冻结底座模型，先改外围 Harness           | ✅ 强项                             | —      |
| 4   | 实证演化取代数学证明                     | ✅ **已补齐**（隔离沙箱）           | —      |
| 5   | 天花板卡在「裁判」手里                   | ✅ **已补齐**（隐藏测试集）         | —      |
| 6   | 只加记忆不裁剪会变蠢；只看提分不算账     | ✅ **已补齐**（遗忘 + 预算 + 单价） | —      |
| 7   | 执行可自动化，但「主厨品味」仍是人类瓶颈 | ✅ **已修正**（可审计可回滚）       | —      |
| 8   | 内部高权限 Agent 的安全边界              | ✅ **已补齐**（工具白名单）         | —      |

**最严重的是第 7 条**。文章说「AI 是不知疲倦的帮厨，主厨还得是人」，
而仓库的自动进化**不需要任何人工确认**就热替换生效版本：

```rust
// src/app/mod.rs —— 后台自动进化
activate: true,      // → run() 末尾直接 self.live.activate(genome)?
```

后台路径只往 stderr 打一行 `evolution: activated generation N`——
用户在 REPL 里**完全看不见**自己跑的是哪个版本、为什么换的。

这违反了三处约定：文章第 7、8 条；仓库**自己的**设计文档
（「`auto_promote` 默认 `false`，提升是人的决定」）；
以及仓库既有约定（「改配置一律需重启生效」——热替换恰恰绕过了它）。

**但不能简单改成「不许自动提升」**——门槛已经在守不越权的门：
退化即拒、持平即拒、目标用例没改善即拒、McNemar 不显著即 `needs_more_evidence`。
文章批评的不是「自动」，是「自动**且不可见**」。

**所以做法是：自动提升保留，但每次提升都记账。**

新增 `activation_audit` 表，记录维度 / 理由 / 门槛判定原文 / 质量前后 /
自动还是人工；新增 `/evolve-log` 命令查看：

```text
== 提升审计（最新的在前）==
g7 [自动] prompt -> 质量 0.825 -> 0.925：质量 0.825 -> 0.925，修复 6 / 退化 0
    理由：把工具结果先总结再回答
    genome：g7-prompt-... @ 2026-12-05T...
```

「变了什么、依据是什么」随时可查，发现变差能**精确退回**出问题的那一次，
而不是靠记忆猜。

**顺带补上第 6 条的「成本分母」**：单轮 token 硬上限
（`ZEPHYR_EVOLUTION_MAX_TOKENS`，设计见 `docs/design/evolution-token-budget.md`）。

结构上限（用例条数 / 重复次数 / 候选数 / 代数）管的是「跑多少条用例」，
管不住「花了多少 token」——单条用例的 token 用量不是常数，
且进化循环自己就能把成本推上去（提示词变长抬高每轮输入 token，
`max_steps` 维度还能合法调大步数）。

实测（`ZEPHYR_EVOLUTION_MAX_TOKENS=1000`）：

```text
本轮 token 用量：7896 / 预算 1000（跳过 5 个候选）
```

基线评估本身就超了（3948 × 2 trials = 7896），5 个候选全被跳过，
且**可见**——用户能区分「没找到改进」（已收敛）与「预算掐断了」（该加预算）。
超限是**跳过**而不是报错：超限不是故障，是正常的停止条件；
报错会让整轮进化消失，用户只看到「没找到改进」。

**剩下的差距**（按收益/风险排序，见差距分析文档）：

| 优先级 | 动作                                             | 对应文章条目 |
| ------ | ------------------------------------------------ | ------------ |
| P1     | ~~**进化层遗忘机制**~~ ✅ 已完成                 | #6           |
| P1     | ~~**隐藏测试集**~~ ✅ 已完成                     | #5           |
| P2     | ~~**进化评估沙箱**~~ ✅ 已完成（工具白名单）     | #4 #8        |
| P2     | ~~成本与能力并列报告（默认单价表）~~ ✅ 已完成   | #6           |
| P3     | ~~并列记录两套五级阶梯~~ ✅ 已完成               | #2           |
| P3     | ~~进化课程排序（按失败率排学习数据）~~ ✅ 已完成 | #2           |

**第 15 轮续：补上进化层的遗忘机制**（文章第 6 条的 Contextual Drag）。

仓库的**记忆层**做对了淘汰（`src/memory/strategy_store.rs`：
TTL 90 天 + 上限 50 条 + 先删过期再删最旧），但**进化层完全没有**——
提示词只增不减。

实际数据印证：当前生效的 `g4` 基因组，assistant 的 `instructions` 已有 3 条，
其中 `[1]` `[2]` 都是历次进化加的规则，而它们来自**被拒绝**的候选。
每轮 token 在涨，规则互相稀释，而边际收益在静默递减。

**核心约束：只能删「进化加的」，不能删「原有的」。**

`instructions` 里混着两类内容：

| 来源                               | 能不能删    |
| ---------------------------------- | ----------- |
| 原始提示词（`src/app/prompts.rs`） | ❌ 绝对不能 |
| 进化加的规则（历次候选追加）       | ✅ 应该删   |

分不清这两者，淘汰逻辑就会**随机删掉原始提示词**——进化把 agent 的
基础人格删了，而门槛只看「用例通过率」，根本发现不了。

判定用两个来源，**显式记账优先**：

1. `AgentGenome::evolved_hints`（新增字段）——权威来源；
2. 基线逐字比对——老数据（`evolved_hints` 为空）时的兜底。

**淘汰规则必须保守**——只淘汰**明确拒绝**（持平 / 退化）的规则。
`needs_more_evidence` **不触发**淘汰：那只是「还不知道」，不是「已知有害」；
LLM 有采样随机性，同一条规则可能这次没生效、下次生效。

- 一次最多淘汰 1 条，只淘汰最老的那条（避免提示词剧烈抖动、
  保证每次变化可归因）；
- 放在**轮首**做：本轮评估的就是「已清理过的」提示词，效果立刻可见；
- 待淘汰清单**跨轮持久**（新增 `rejected_hints` 表）——被证伪的规则
  恰恰是上一轮产生的，清单只在内存里的话下一轮开始时就是空的；
- 淘汰后清账，否则同一条规则会被反复尝试删除（每次都是空转）。

`/evolve` 输出新增「本轮淘汰了 N 条已被证伪的进化规则」——
遗忘是静默的话，就没人知道进化在删东西，而「进化会删东西」
本身就是需要被信任的事。

关键不变量（集成测试 `tests/evolution_forgetting.rs` 锁定）：
**连续 8 轮「加了又被证伪」，提示词长度必须回到原始状态**——
而不是每轮 +1 无限增长。

**第 15 轮续二：补上隐藏测试集**（文章第 5 条的 Reward Hacking 防线）。

提案者（看失败证据）与门槛（判分）用**同一批用例**时，
「针对这批用例过拟合」和「真的变好了」在指标上不可区分：

```text
提案者看到「用例 c1 期望调用 calculator」
  → 写一条「遇到算术题必须调用 calculator」
  → 这条规则只对 c1 有效，对别的算术题可能有害
  → 门槛在 c1 上看到指标变好 → 提升
  → 下一个算术用例上线，这条规则反而有害，但没人知道
```

**「隐藏」的准确含义**：不是「不参与判定」，是「**不参与提案**」。
holdout **仍然**参与基线评估、候选评估与门槛判定——
否则两者不在同一批上，指标根本不可比。

效果是**自我强化**的：真正通用的规则（对 holdout 也有效）→ 通过；
只对可见集有效的规则 → 在 holdout 上劣化 → 被拒。

切分规则（`src/evolution/holdout.rs`）：

- **只从回归用例切**——capability 是「新能力」，本来就要驱动进化，
  从里面切走等于把新能力藏起来，那是**削弱**进化，不是隔离过拟合；
- **上限 1/3**——判分集太小则指标方差大到「修复 1 条」与「修复 0 条」
  分不出来；
- **归属只由 `case_id` 自身决定**——「排序后取前 N 个」「每隔 K 个取一个」
  都依赖池子的大小或顺序，新增一条用例后面所有用例的归属都会变，
  历史指标全部作废。

门槛侧加**硬否决**（`decide_holdout`）：**只在 holdout 上单独判**。
一个「可见集大胜、holdout 完败」的候选会被总体提升掩盖（可见集占 80%）。
口径是「**不得劣化**」而不是「必须改善」——holdout 的作用是**检验**
「规则是不是只对可见集有效」，不是提供额外信息；
要求它也改善会让门槛过严（样本只有 1 条时改善与否几乎全是噪声）。

**踩到一个真实坑**：FNV-1a 单独用在短且相似的 id 上
（`regression:c00` … `regression:c09`）**高位几乎不变**——
实测这 10 个 id 的归一化值全部落在 `0.3092` 附近，完全无法区分。
用高位做阈值切分的话，要么全选要么全不选，隐藏测试集就名存实亡了。
修法是 FNV-1a 之后加 splitmix64 式的位混合，
测试 `similar_case_ids_hash_to_different_buckets` 锁住。

真实用例实测（9 条 → 可见 7 / 隐藏 2，隐藏的两条都是 `known-bad`）：

```text
$ cargo run --example holdout_preview
总计 9 条用例
可见 7 条：
  - capability:reflect-before-calc [capability]
  - regression:calculator-basic [regression]
  ...
隐藏 2 条（提案者看不到）：
  - known-bad:calculator-wrong-operator [regression]
  - known-bad:search-wrong-tool [regression]
```

`/evolve` 输出新增「判分集：可见 N 条 / 隐藏 M 条」——
用户要能区分「进化整体表现好」与「进化在 80% 的用例上表现好」。

新环境变量：`ZEPHYR_EVOLUTION_HOLDOUT_RATIO`（默认 0.2，设 0 关闭切分）。

**顺带一个发现**：`regression:structured-output` 的模型**幻觉了一次工具调用**——
它没调 `search_knowledge`，而是直接把一段伪造的 `<tool_output name="search_knowledge">`
写进回答里（内容里的 `retrieval_design.md` 在仓库里根本不存在）。
Judge 被这段伪造输出骗过，给了 `answer_accuracy = 1.0`；
但确定性指标看到 `tools_called = []`，判 `tool_accuracy = 0.0` → 用例失败。

> **确定性指标挡住了 Judge 没挡住的事**：伪造的工具输出骗得过语义判定，
> 骗不过「到底调了哪些工具」这个事实。采集层与判定层的分离在这里体现了价值。

**第 11 轮的死锁值得单独记一笔**。数据库里那张表是决定性证据：

| 基因组                          | capability  | regression |
| ------------------------------- | ----------- | ---------- |
| `g1-prompt-3053758851854511141` | 1/1 ✅ 修好 | 2/3 ❌     |
| genesis（基线）                 | 0/1         | 3/3        |

被拒的那次失败里 `success=1`、`tool_accuracy=1.0`、`chain_score=1.0`——**确定性指标全部通过**，
只有 Judge 的 `answer_accuracy=0.0`，理由是 _"the 'Tools called' section also includes
'transfer_to_agent'"_。而那条回归用例的验收条件只要求「calculator 被调用一次」。

也就是说：**规则让 assistant 转移给 math → 出现 transfer_to_agent → Judge 判负 →
候选被拒 → 规则永远无法生效**。靠提示词措辞堵不住——判定提示里本来就写着
"Do not fail a run solely because ... routing tools like transfer_to_agent"，
Judge 照样这么判。因此纠错放在 Rust 侧：判定理由若把**验收条件从未提及的路由工具**
当作失败依据，该判定无效。

这也解释了为什么第 10 轮「模型仍只调 reflection」：不是提案不够好，是**修好提案的候选
永远进不来**。第 10 轮与第 11 轮修的是同一个问题的两侧——第 10 轮让提案**写得对**，
第 11 轮让写得对的提案**能活下来**。

最终基线：

```text
质量 0.987 | 回答 1.000 | 工具 1.000 | 链路 0.917
通过 12/12 | capability 3/3 | p95 8.25s | 平均 token 4,086
```

生产路径用 JSONL 轨迹复核：

```text
tools: reflection → transfer_to_agent → calculator
output: 计算步骤：使用 calculator 工具执行 2 + 2。结果：4
genome: g1-prompt-10166563872272453870 | generation: 1
```

**提交与验证**：

| 内容                               | 提交                  |
| ---------------------------------- | --------------------- |
| 六维引擎与热替换                   | `a95159c`             |
| `/evolve` 成本参数共用             | `69bdb73`             |
| 知识库夹具 + 工具策略保护          | `0e286fe`             |
| capability 用例独立优先加载        | `ec9d394`             |
| 延迟门槛 1.5×                      | `5ebf22b`             |
| 提示词拆分 + 评估温度固定          | `cc2f5bd`             |
| 目标用例守卫                       | `6927d92`             |
| 归属感知提示 + 去字面化 + 代数单调 | `1c37a80`             |
| 强化跨 agent 算术规则              | `99fc610` / `a525a11` |
| 诊断落库 + 交集判定 + 温度持久化   | `8f695d4`             |
| 多代搜索 + Pareto + 自动回滚       | `e4daeb4`             |
| 成本维度与工具结果截断             | `f08eb5d`             |
| token 结构 + 中位数延迟门槛        | `aa55eaf`             |
| LLM 提示词提案 + 中位延迟守卫      | `25fe974`             |
| 元改进：提案模板对比               | `7aa5080`             |
| 提案模板加入工具归属               | `3f9761d`             |
| Judge 路由工具纠错 + 归属单一来源  | `5e9b68a`             |
| 工具入参匹配放宽为「覆盖」         | `4162f84`             |
| 门槛三档对齐 + 跨语言 parity 守卫  | `81f0b14`             |
| 格式化只作用于 Rust 文件           | `9bf04c5`             |
| 单轮 token 预算 + 提升审计账       | `0fd448c`             |
| 进化层遗忘机制（淘汰被证伪的规则） | `a8987c5`             |
| 隐藏测试集（提案可见集 ≠ 判分集）  | `82eb77b`             |

```text
make fmt-check                          通过（只查 .rs，不动 markdown）
cargo clippy --all-targets -D warnings  零警告
cargo test --lib                        99 条 evolution 测试通过
cargo test --test evolution_gate_parity 6 条跨语言一致性测试通过
cargo test --test evolution_forgetting  6 条遗忘链路集成测试通过
cargo test --test evolution_holdout     6 条隐藏测试集集成测试通过
cargo test                              496 条全部通过
```

**取舍与边界**：

- 全自动提升是**明确选择**，但不是无约束：目标守卫、回归门禁、延迟/token/成本预算共同兜底。
- capability 仍有偶发波动（曾出现 2/3）；`temperature=0` 降低但不完全消除模型随机性。
- 模型替换依赖 `ZEPHYR_MODEL_REGISTRY` 提供单价；未配置时成本为 `null`。
- 自动进化每 N 回合触发一次，回放会消耗真实 token；`ZEPHYR_EVOLUTION_TRIALS / MAX_CASES / MAX_CANDIDATES / EVERY_TURNS` 可控制成本。
- 只热替换 genome 覆盖的维度（提示词、模型、步数、token、温度、工具集、链路）；新增工具/agent 拓扑仍需重启。

---

**第 16 轮：补上进化评估的隔离边界**（文章第 4、8 条）。

原状是**黑名单**（`blocked_tools` 默认只挡 `add_knowledge`）——
评估期 agent 的工具箱里照样挂着 `bash_tool` / `execute_python` /
`delete_file` / `upload_file`。一次「进化」= 一次不受限的代码执行。

第一反应是「把评估搬进 Podman 容器」。**但那是错的**：

```text
评估用例实际用到的工具：calculator / search_knowledge / reflection
                          └── 没有一条需要跑代码、删文件或上传文件
```

危险工具之所以在评估期可用，只是因为「agent 有这个工具箱」——
它们是**被顺带挂上去的**，不是被**需要的**。

而危险工具真正的风险是**对外部状态的副作用**：
`delete_file` 删的是宿主工作区的真实文件，`upload_file` 读的是宿主任意文件。
**容器化解决不了这两个**——文件工具走的是宿主路径。

所以正确的解法不是「在笼子里跑危险工具」，而是「**不给它危险工具**」：
副作用**物理上不可能发生**，复杂度几乎为零（`enabled_tools` 是既有机制）。

白名单**从用例自己推导**（`expected_tools` ∪ 控制流工具），加新用例不用改代码：

```text
用例 c1.expected_tools = ["calculator"]
用例 c2.expected_tools = ["search_knowledge"]
  ↓
白名单 = {calculator, search_knowledge}
       ∪ {transfer_to_agent, reflection, final_answer}   ← 控制流工具
  ↓
评估期工具箱：只剩这 5 个
```

三条硬约束（`Genome::apply_isolation`）：

1. **只留工具箱里真有的工具**——白名单里的 `reflection` 如果这个 agent 没有，
   留着会让 `validate` 报 "enables unknown tool"；
2. **受保护工具必须留下**（`transfer_to_agent` / `final_answer`）——
   隔离也不能禁它们，否则 `validate` 报 "cannot disable protected tool"；
3. **工具箱为空时不做限制**——保留「未限制」，
   否则 agent 连工具都没有，评估直接失能。

`/evolve` **显示**隔离状态——静悄悄的隔离一旦失效没人知道：

```text
评估隔离：仅 5 个工具可用（白名单），危险工具已隔离。
         可用：calculator、final_answer、reflection、search_knowledge、transfer_to_agent
         已隔离：delete_file、bash_tool、execute_python、upload_file
```

设计文档：[`docs/design/evolution-isolation.md`](docs/design/evolution-isolation.md)。

---

**第 17 轮：成本与能力并列报告**（文章第 6 条的「分母」）。

原状：仓库有 `mean_cost_usd`，但单价要**手工配**
（`ZEPHYR_PRICE_INPUT_PER_MTOK` / `..._OUTPUT_PER_MTOK`），
缺配置时是 `None`——**成本维度直接不可用**，门槛里那条「成本超 30% 就拒绝」
形同虚设。

原约定「不内置价格表」的意图是对的：**臆造的价格比没有价格更坏**。
但它有个副作用：默认情况下看不到分母。

关键区分是「不内置**无法核实**的价格」≠「不内置**任何**价格」：

```text
百炼托管模型的公开定价是【事实】，不是臆造——只是会漂移。
```

所以内置默认价 + 三条约束一起上：

1. **只内置仓库实际在用的模型**（`qwen-plus` / `qwen-max` / `text-embedding-v3`）；
2. **每条价格带来源与生效月份**（`source` / `as_of`），
   用户能判断这个数字有多新；
3. **内置表未命中 → 成本仍是 `None`**，**不编数字**。

三级优先级（从低到高）：

```text
内置默认价（人民币 0.8元 / 2元 每百万 token）
  ↓
模型注册表逐模型配置（美元）
  ↓
ZEPHYR_PRICE_INPUT_PER_MTOK / OUTPUT_PER_MTOK（美元，最高）
```

内置表是**人民币**（与百炼公布的计价单位一致），
对外一律**美元**——换算走 `ZEPHYR_CNY_USD_RATE`（默认 `0.14`）。
汇率也是会漂移的事实，所以**显式可配**，不拍脑袋写死。

`/evolve` 现在**并列**显示能力与成本（两个量纲不求平均）：

```text
能力  质量 0.892  回答 0.944  工具 0.833  链路 0.778
成本  $0.000554/次   （分母：文章第 6 条说的「烧了多少」）
      价格来源：百炼公开定价（2026-12）
时延  p95 14475ms   token 单次均值 3960
```

成本**不进门槛指标**——它不是能力，只能做硬约束。

设计文档：[`docs/design/evolution-pricing.md`](docs/design/evolution-pricing.md)。

---

**第 18 轮：进化课程排序**（文章第 2 条的 L3「自己规划学习数据、任务课程」）。

原状是**纯位置截断**：

```rust
let cases = match config.max_cases {
    Some(limit) => &cases[..cases.len().min(limit)],   // ← 按文件顺序
    None => cases,
};
```

`max_cases` 默认 6 而全部用例有 9 条——每次评估只跑前 6 条，
哪 6 条取决于文件里的顺序，**不取决于「哪条更需要修」**。

后果很具体：被挤出去的用例**完全不被评估**，
候选在那几条上的退化就看不见——**指标不可比**，退化被系统性漏掉。

CI 侧其实已经有正确实现（`eval/case_tiers.py` 的 `order_curriculum`），
关键是**进化侧必须用同一条规则**——否则 CI 与进化对「先跑哪条」
有不同答案，而 CI 的失败不可复现就等于没有门禁。

`src/evolution/curriculum.rs` 沿用同一套排序键：

```text
阻塞优先 → tier 顺序 → 失败率降序 → case_id 兜底
```

⚠️ **tier 必须排在失败率之前**。tier 表达的是「这条用例有多重要」
（定性），失败率表达的是「它有多容易挂」（定量）——
**定量不该压过定性**。回归用例哪怕从没挂过，也该先于能力用例跑。
这条最初在 CI 侧写反了，是 `test_the_curriculum_puts_blocking_cases_first`
抓出来的；进化侧直接沿用正确的那版。

失败率用 **`1 - pass_k`** 而不是 `1 - pass_at_1`——
「一条用例在 k 次里失败过一次」对用户就是「时好时坏」，
那是真正的不稳定，比「偶尔失败一次」更该先修。

两处接入，**排序只排一次**：

| 位置     | 原状                               | 现在               |
| -------- | ---------------------------------- | ------------------ |
| 评估用例 | `&cases[..min(max_cases)]`（位置） | 课程顺序前 N 条    |
| 提案证据 | `capability` 且 `pass_at_1 < 1.0`  | 课程顺序的失败用例 |

**排序只有一处**——两处各排一次会得出不同结果，
提案看的是「先修哪条」，评估看的是「先测哪条」，
两者不一致时指标与证据就对不上。

⚠️ **holdout 绝不因排序被挤出评估集**——
那样「隐藏测试集」就名存实亡了。

`/evolve` 显示课程顺序：

```text
课程顺序：先修 3 条失败用例（9 条用例按课程排序评估）
  regression:calculator-basic [regression] 失败率 100%
  capability:reflect-before-calc [capability] 失败率 50%
  ……
```

设计文档：[`docs/design/evolution-curriculum.md`](docs/design/evolution-curriculum.md)。

---

**第 21 轮：进化目标口径统一**。

补完课程排序后，进化层里**同一个概念有三种定义**。
「本轮必须修好的用例」（`required_cases`）与
「门槛如何判定候选修好了」（`decide_with_targets`），
在 tier 选择和通过率口径上都与层内其它地方不一致：

| 位置             | 原定义                                      | 口径                      |
| ---------------- | ------------------------------------------- | ------------------------- |
| `required_cases` | `tier == "capability" && pass_at_1 < 1.0`   | 只看能力用例；`pass_at_1` |
| 门槛目标判定     | `candidate.pass_at_1 <= baseline.pass_at_1` | `pass_at_1`               |
| 提案证据         | `pass_k < 1.0`                              | `pass_k`                  |
| 课程排序         | `1 - pass_k`                                | `pass_k`                  |

**缺陷 ①：回归用例失败不进「必须修」清单。**

门槛确实单独保护回归集（`regression_pass_k` 下降即拒），
但那是**整体均值**口径，掩盖单条退化：

> 一条回归用例从「3/3 全对」变成「2/3」，
> 另一条从「3/3」变成「3/3」——均值不变，**门槛放行**。

而提案证据层（`pass_k < 1.0`）本来就会把它算作失败，
但门槛的「必须修」清单里没有它，**候选可以绕开它通过门槛**。

**缺陷 ②：门槛用 `pass_at_1` 而全层用 `pass_k`。**

一条用例 3 次里对 2 次：`pass_at_1 = 0.67`（看起来「还行」），
但 `pass_k = 0`（**时好时坏**）。提案证据层要改进它，
门槛却用 `pass_at_1` 比较——候选把比例从 0.67 提到 0.75 就能过，
**而它依然时好时坏**。

修正后三处口径**完全一致**：

```text
提案证据：pass_k < 1.0（全部 tier）  ←  谁要改进什么
必须修的：pass_k < 1.0（全部 tier）  ←  门槛逼着修什么
门槛判定：pass_k 上升                ←  怎么算修好了
```

⚠️ **门槛偏严是安全的方向**：少提升几个候选，但不会变坏；
偏松则用噪音改系统，循环变成随机游走。
代价是「更稳定但仍不稳定」的候选（`0/3 → 2/3`）会被拒——
这**也是有意的**：「更稳定」不等于「修好了」，
用户看到的仍是「时好时坏」。

设计文档：[`docs/design/evolution-target-alignment.md`](docs/design/evolution-target-alignment.md)。

---

### 演进规律总结

把 26 个阶段串起来看，有十条贯穿始终的技术规律：

**规律一：先立契约，再填实现。** 每个阶段都先定义 trait（`Tool`、`SessionManager`、`CodeExecutor`、`AgentNode`、`SandboxTool`），实现可以后补、可以替换。这让 `ToolBox` 里既有本地工具、又有 MCP 工具、又有 Agent-as-Tool，对 Agent 而言毫无区别。

**规律二：横切能力一律走回调，不改运行时。** 压缩、记忆注入、搜索结果压缩，全部通过 `BeforeLlmCallback` / `AfterToolCallback` 挂载。运行时核心从 ep08 之后再没改过结构——新增能力不需要重新审视主循环。

**规律三：状态与协议解耦。** `AgentEvent` / `ContentItem` 是内部事件模型，`LlmRequest::build_message()` 负责翻译成 OpenAI 的 `messages`。因此换成 Anthropic 的 API 只需要改一个文件。

**规律四：失败偏向可用。** 查重失败 → 继续存储；记忆检索出错 → 不缓存下次重试；MCP 起不来 → 回退基础工具集；沙箱不可用 → 关闭代码执行但保留对话。辅助能力失败不应该拖垮主流程。

**规律五：一切可观测。** 从 ep07 的 `tracing` 日志，到 ep08 的审批回调输出，到 ep14 的 `/status` `/agents` `/history` 命令，到每一步的 `transfer_history` 路径记录。Agent 的多步行为本质上是黑盒，不给观察窗口就无法调试。

**规律六：能力先声明，再执行。** MCP 的工具靠 JSON Schema 自描述；A2A 的能力靠 Agent Card 的 `capabilities` 自描述——未声明 `streaming` 就返回 `-32004`，而不是"试试看"。声明与执行分离，是跨进程协作不产生误解的前提。

**规律七：运行时只记录，评判权外置。** ep17 之后，Rust 侧不再承担"好不好"的判断——它只产出 Transcript 与 Outcome，语义评分交给 Langfuse 的 Judge，确定性断言交给 DeepEval。这条规律的实质是**把易变的策略从稳定的内核里剥离出去**：评分标准会随业务经验频繁调整，而 Agent 运行时的正确性不应该跟着一起抖。

**规律八：意图要落到类型里，不能只写在文档里。** 阶段 ㉔ 之前，"observer 必须在构造 agent 树之前注入""远端工具名不能覆盖本地工具""记忆注入必须先于上下文压缩"这三条都只存在于注释和口头约定中——任何一次顺手重构都可能翻转它们，而**编译和测试都不会报错**。阶段 ㉔ 把它们分别收进了 `Agent` 的私有字段、`ToolBox::insert_if_absent`、以及一条顺序断言测试。判断一条约定是否值得写进类型，标准很简单：**它被违反时会不会留下痕迹**。会留下静默痕迹的（如上三条），就该由类型或测试兜底；会立刻 panic 或编译失败的（如函数签名），反而不需要额外保护。

> 这条规律在更小的地方同样成立：上下文压缩的规则表曾写着 `tavily_search`、
> `search_web`、`create_file`——**三个都不是真实工具名**，于是压缩从未真正发生过，
> 而且没有任何报错。现在规则表的键与真实工具名的一致性由
> `compaction_rule_keys_match_real_tool_names` 测试锁住。

**规律九：把隐式边界变成可执行约束。** 阶段 ㉕ 处理的四类问题有一个共同点：它们此前都只靠"约定"维持——模块分层靠目录习惯、取消靠状态字段、文件访问靠模型自觉、成本靠事后估。一旦约定没被遵守，系统不会报错，只会**静默变差**。因此本轮把每条边界都变成可执行物：依赖方向由 `tests/layer_boundaries.rs` 守护；取消由 `Cancellation` + `select!` 落实；文件访问由 canonicalize + 工作区根拦截；外部内容由 `<tool_output>` 标记；成本由 `TraceRecord` 的 token 字段承载。**边界只有能被检查，才算真的存在。**

**规律十：改进必须建立在可重放的事实上。** 阶段 ㉖ 暴露了一个反直觉的教训：把历史失败轨迹交给判定器，判定结果**恒为失败**——因为历史轨迹里的工具调用是已发生的事实，与候选提示词无关。判定器本身没错，错的是喂给它的东西。修复不是"把判定器调聪明"，而是**用候选真的跑一遍**。这条规律可以推广到所有评估：**被评价的对象必须能被候选改变**，否则指标只是一盏永远亮的红灯。

### 技术选型速查

| 领域        | 选型                                       | 为什么                                                     |
| ----------- | ------------------------------------------ | ---------------------------------------------------------- |
| LLM SDK     | `async-openai`                             | OpenAI 兼容协议可复用多家网关（百炼 / OpenRouter）         |
| Schema 生成 | `schemars`                                 | 从 Rust 类型反推 JSON Schema，杜绝手写 schema 漂移         |
| 协议适配    | `rmcp`                                     | 官方 MCP Rust 实现，支持子进程 stdio 传输                  |
| 结构化解析  | `serde_json` + `strict: true`              | 网关侧强制约束 + 本地反序列化双保险                        |
| 重试        | `backon` 指数退避                          | 声明式写法，`when(is_retryable)` 精确控制可重试类型        |
| 取消        | `tokio::sync::watch`                       | 幂等广播、后到者仍能读到已取消；不引入新依赖               |
| 流式        | `async-openai` `create_stream` + `futures` | 逐 chunk 聚合内容/工具调用，失败可回退                     |
| 持久化      | `rusqlite`（bundled）                      | 单文件、零运维；`bundled` 免去系统装 SQLite                |
| 相似度      | 余弦相似度                                 | 向量归一化后等价于点积，实现简单                           |
| 沙箱        | Podman                                     | rootless 容器，网络默认关闭，根文件系统只读                |
| Token 计数  | `tiktoken-rs`                              | 与主流模型 tokenizer 一致，阈值判断可靠                    |
| 终端渲染    | `termimad`                                 | 终端内 Markdown 渲染，不侵入 alternate screen              |
| A2A 服务端  | `axum`                                     | 轻量异步 HTTP 框架，原生支持 SSE 流式响应                  |
| A2A 流式    | `async-stream` + `mpsc`                    | 把 agent 的执行过程转成 SSE 事件流                         |
| 密钥比对    | `subtle`                                   | 常量时间比较，避免响应耗时侧信道逐字节猜密钥               |
| 可观测性    | `opentelemetry` + `opentelemetry-otlp`     | 遵循 GenAI 语义约定，Langfuse 等平台零适配消费             |
| 轨迹存储    | JSONL（每行一个 `TraceRecord`）            | 与 DeepEval `LLMTestCase` 一一对应，便于流式追加与离线重放 |
| 稳定性门禁  | Wilson 置信下界 + McNemar                  | 小样本下界自校准，避免"每次都拦"的假回归                   |
| 观测存储    | Langfuse v4（ClickHouse）                  | trace 树原生存储，支撑 trace-level Judge 与采样            |

---

## 代码阅读路线

第一次读这个项目，按下面的顺序最容易建立整体认知。每个阶段都对应一组"必须读懂的文件"。

```mermaid
flowchart LR
    S1["① 骨架<br/>5 个文件"]
    S2["② 数据模型<br/>3 个文件"]
    S3["③ 单步流程<br/>4 个文件"]
    S4["④ 扩展点<br/>2 个文件"]
    S5["⑤ 能力模块<br/>按需"]
    S6["⑥ 采集层<br/>4 个文件"]
    S7["⑦ 改进层<br/>5 个文件"]
    S1 --> S2 --> S3 --> S4 --> S5
    S5 --> S6 --> S7

    style S1 fill:#e8f4ff
    style S2 fill:#e8f8f0
    style S3 fill:#fff4e6
    style S4 fill:#f0e8ff
    style S5 fill:#f5f5f5
    style S6 fill:#eef7ee
    style S7 fill:#fdf0e6
```

### 阶段 ① 骨架：先看清"一次 run 做了什么"

| 顺序 | 文件                                 | 读它是为了知道                                 |
| ---- | ------------------------------------ | ---------------------------------------------- |
| 1    | `src/main.rs` + `src/app/builder.rs` | 进程生命周期、依赖怎么装配、Agent 怎么被配置   |
| 2    | `src/agent/runtime.rs`               | 主循环长什么样、取消/重规划/转移的优先级       |
| 3    | `src/agent/runtime/step.rs`          | 一步 = 准备请求 → 调 LLM → 执行工具 → 判定终局 |
| 4    | `src/agent/model.rs`                 | `Agent` 有哪些字段、回调怎么注册、请求怎么准备 |
| 5    | `src/agent/runtime/think.rs`         | 请求长什么样、超时/重试、流式聚合与失败回退    |

> 读完这 5 个文件，就应该能画出"一次 `run()` 的完整流程图"。

### 阶段 ② 数据模型：把概念对应到类型

| 顺序 | 文件                   | 读它是为了知道                                                   |
| ---- | ---------------------- | ---------------------------------------------------------------- |
| 6    | `src/conversation.rs`  | `AgentEvent` / `ContentItem` 三种内容如何组织历史                |
| 7    | `src/session/model.rs` | `Session` 三块数据（events / state / pending_tool_calls）        |
| 8    | `src/execution.rs`     | `ExecutionContext` 与 `Session` 的区别（前者是单次执行的临时态） |

### 阶段 ③ 单步流程：把工具与确认机制吃透

| 顺序 | 文件                               | 读它是为了知道                                |
| ---- | ---------------------------------- | --------------------------------------------- |
| 9    | `src/agent/runtime/act.rs`         | 工具怎么执行、回调怎么短路、确认怎么挂起      |
| 10   | `src/tool.rs`                      | `Tool` trait 契约、`build_toolbox()` 装配逻辑 |
| 11   | `src/session/tool_confirmation.rs` | 审批数据结构和两阶段恢复协议                  |
| 12   | `src/llm/llm_request.rs`           | 事件如何翻译成 OpenAI 的 `messages`           |

### 阶段 ④ 扩展点：理解框架的"可插拔"设计

| 顺序 | 文件                                        | 读它是为了知道          |
| ---- | ------------------------------------------- | ----------------------- |
| 13   | `src/agent/callback/before_llm_callback.rs` | 回调 trait 的签名与语义 |
| 14   | `src/agent/callback/after_tool_callback.rs` | 同上                    |

### 阶段 ⑤ 能力模块：按兴趣深入

| 方向     | 文件                                                          | 亮点                                     |
| -------- | ------------------------------------------------------------- | ---------------------------------------- |
| 记忆     | `src/memory/memory_manager.rs`                                | 提取 → embedding → 查重 → 存储的完整链路 |
| 上下文   | `src/agent/callback/before_llm_callback/context_optimizer.rs` | token 预算管理三种手段                   |
| 检索     | `src/knowledge/knowledge_base.rs`                             | 向量 + BM25 混合检索与 RRF 融合          |
| 评测     | `src/gaia/`                                                   | 有/无工具对照实验                        |
| MCP      | `src/tool/mcp/client.rs`                                      | 子进程 stdio 协议                        |
| 沙箱     | `src/sandbox/podman.rs` + `bridge.rs`                         | 容器隔离 + 宿主工具回调                  |
| 多智能体 | `src/multi_agent/workflow/`                                   | 串行 / 并行 / 循环三种编排               |
| 技能     | `src/skill.rs`                                                | 只注入 name/description 的渐进式披露     |
| A2A      | `src/a2a/{types,card,jsonrpc}.rs`                             | 协议数据模型 + 自描述清单 + RPC 信封     |
| 终端组装 | `src/app/builder.rs` + `src/agent/tree.rs`                    | 依赖装配顺序 + Agent 树的组树校验        |
| 可观测   | `src/eval/{genai,transcript,telemetry}.rs`                    | span 树构造 + 事件流重建 + 幂等关闭      |

> `src/search/vector_search.rs` 是**无索引的暴力检索**（全量算余弦），
> 用于演示 RAG 管线；知识库走的是 `src/knowledge/` 的 sqlite-vec 近似最近邻。

### 阶段 ⑥ 评估采集层：理解"运行时只记录"的边界

| 顺序 | 文件                        | 读它是为了知道                             |
| ---- | --------------------------- | ------------------------------------------ |
| 16   | `src/eval/mod.rs`           | 采集层的对外接口：`Evaluator` 暴露了什么   |
| 17   | `src/eval/transcript.rs`    | Transcript 怎么从 `AgentEvent` 重建        |
| 18   | `src/eval/genai.rs`         | GenAI 语义约定的属性名与 span 层级约束     |
| 19   | `src/eval/telemetry.rs`     | OTLP exporter 怎么装配、为什么关闭必须幂等 |
| 20   | `src/eval/observer/otel.rs` | `AgentObserver` 契约怎么落到 OTel span 树  |

> 读完这 4 个文件，就应该能画出"一次运行如何变成 span 树与 JSONL 行"的流程图，
> 并说清楚为什么内容回填发生在回合结束之后。

### 阶段 ⑦ 改进层：理解「证据 → 候选 → 回放 → 判定」

| 顺序 | 文件                          | 读它是为了知道                               |
| ---- | ----------------------------- | -------------------------------------------- |
| 21   | `src/evolution/genome.rs`     | 六维基因组如何从基线树捕获、校验与全维度派生 |
| 22   | `src/evolution/metrics.rs`    | 工具/链路/回答/延迟/token/成本如何计算与聚合 |
| 23   | `src/evolution/candidate.rs`  | 候选从哪来；工具归属与“至少两条失败证据”规则 |
| 24   | `src/evolution/experiment.rs` | 回放为什么必须独立会话、固定温度、整树派生   |
| 25   | `src/evolution/gate.rs`       | 多目标门槛 + 目标用例守卫 + McNemar          |

> 判定逻辑只有 `gate.rs` 一份；LLM Judge 只评回答语义，不决定是否提升。

### 容易踩坑的三个点

```mermaid
flowchart TD
    P1["① 压缩规则表的键<br/>必须等于真实 Tool.name&#40;&#41;<br/>写错则规则永不命中"]
    P2["② 审批结果跨调用传递<br/>run&#40;&#41; 需显式传 confirmations<br/>或直接写 session.state"]
    P3["③ transfer 走动态工具<br/>think&#40;&#41; 必须用 request.tools<br/>不能重新取 tool_definitions"]

    style P1 fill:#fff4e6
    style P2 fill:#fff4e6
    style P3 fill:#fff4e6
```

补充说明：

- **①** `ContextOptimizer` 的压缩规则表以**工具名**为键。历史上表里写的是 `tavily_search` / `search_web` / `create_file`——都不是真实工具名（真实的是 `web_search`），于是**压缩从未真正发生过**，而且没有任何报错。现在由 `compaction_rule_keys_match_real_tool_names` 测试锁住这条不变量。
- **②** `prepare_llm_request` 检测的是 `session.pending_tool_calls` + `session.state["tool_confirmations"]` 的组合。通过 `Agent::run(prompt, id, Some(confirmations))` 走标准入口，或像 `src/app/turn.rs` 那样用 `set_tool_confirmations()` 写入状态再调 `run_in_context` 都可以。**不要写裸字符串** `"tool_confirmations"`——键名与读写封装集中在 `src/session/tool_confirmation.rs`。
- **③** `think()` 必须用 `llm_request.tools` 而不是 `self.tool_definitions()`，否则动态生成的 `transfer_to_agent` 会被丢掉。

---

## 图解总览

全篇用 50+ 张图串起整个项目。建议按下表顺序阅读：

| #   | 图                            | 所在小节                                  | 类型            | 回答什么问题                        |
| --- | ----------------------------- | ----------------------------------------- | --------------- | ----------------------------------- |
| 1   | 演进主线时间线                | [技术演进流程](#技术演进流程)             | timeline        | 26 个阶段怎么走过来的？             |
| 2   | 项目全景脑图                  | [项目全景脑图](#项目全景脑图)             | mindmap         | 这个项目有哪些部分？                |
| 3   | 模块依赖关系图                | [分层架构图](#分层架构图)                 | flowchart       | 模块之间怎么依赖？                  |
| 4   | 层级职责速览                  | [分层架构图](#分层架构图)                 | flowchart       | 五层职责怎么划？                    |
| 5   | Agent 主流程（入口 + 主循环） | [Agent 运行主流程](#agent-运行主流程)     | flowchart       | `run()` 前后做了什么？              |
| 6   | Agent 状态机                  | [Agent 运行主流程](#agent-运行主流程)     | stateDiagram    | `run()` 可能返回哪些状态？          |
| 7   | 单步决策树                    | [Agent 运行主流程](#agent-运行主流程)     | flowchart       | LLM 响应三种分支分别怎么走？        |
| 8   | 工具执行细节                  | [Agent 运行主流程](#agent-运行主流程)     | flowchart       | `act.rs` 里发生了什么？             |
| 9   | 工具确认时序图                | [Agent 运行主流程](#agent-运行主流程)     | sequenceDiagram | 人工审批如何跨两次 `run()`？        |
| 10  | 回调三个扩展点                | [回调机制](#回调机制callback)             | flowchart       | 回调能改写什么？                    |
| 11  | 回调顺序对比                  | [回调机制](#回调机制callback)             | flowchart       | 为什么记忆注入要在优化前？          |
| 12  | `Tool` trait 装配             | [工具系统](#工具系统)                     | flowchart       | schema 怎么变成 LLM 的 tools？      |
| 13  | 工具来源分类                  | [工具系统](#工具系统)                     | flowchart       | 内置/沙箱/MCP/Agent 工具怎么统一？  |
| 14  | `final_answer` 终局判定       | [工具系统](#工具系统)                     | flowchart       | 什么时候算"答完了"？                |
| 15  | `build_toolbox()` 组装        | [工具系统](#工具系统)                     | flowchart       | 工具从哪来？                        |
| 16  | MCP 动态工具时序              | [工具系统](#工具系统)                     | sequenceDiagram | 子进程 MCP 怎么跑？                 |
| 17  | 记忆写入 / 读取流程           | [长期记忆系统](#长期记忆系统)             | flowchart       | 记忆怎么存、怎么查？                |
| 18  | 记忆闭环时序                  | [长期记忆系统](#长期记忆系统)             | sequenceDiagram | 写入→检索→注入完整链路？            |
| 19  | 上下文优化四种手段            | [上下文优化器](#上下文优化器)             | flowchart       | token 超了怎么办？                  |
| 20  | 核心类型关系图                | [会话与事件模型](#会话与事件模型)         | classDiagram    | 类型之间什么关系？                  |
| 21  | GAIA 评测流程                 | [GAIA 基准评测](#gaia-基准评测)           | flowchart       | 有/无工具如何对照？                 |
| 22  | RAG 检索管线                  | [模块详解](#模块详解)                     | flowchart       | 切片→向量化→排序怎么做？            |
| 23  | 沙箱宿主桥接时序              | [模块详解](#模块详解)                     | sequenceDiagram | 沙箱里的代码怎么回调宿主工具？      |
| 24  | 三种工作流上下文语义          | [模块详解](#模块详解)                     | flowchart       | 串行/并行/循环怎么共享上下文？      |
| 25  | 终端组装顺序                  | [终端应用组装层](#终端应用组装层)         | flowchart       | 为什么 peer 发现要早于 agent 构造？ |
| 26  | 一个回合的状态机              | [终端应用组装层](#终端应用组装层)         | flowchart       | 审批挂起后怎么恢复？                |
| 27  | A2A 与终端应用的集成          | [A2A 协议](#a2a-协议agent2agent)          | flowchart       | 两个方向怎么接进来的？              |
| 28  | 采集层双投影流向              | [评估与可观测性架构](#评估与可观测性架构) | flowchart       | 一份事实怎么变成两种投影？          |
| 29  | RSI 改进循环                  | [模块详解](#模块详解)                     | flowchart       | 证据如何驱动提示词变更？            |

> **图例约定**：
> 🟦 蓝 = 入口/数据流　🟧 橙 = Agent 编排　🟪 紫 = 扩展点/回调　🟩 绿 = 能力模块　🟥 红 = 错误/失败路径

---

## 项目全景脑图

```mermaid
mindmap
  root((Zephyr<br/>Rust AI Agent))
    入口层
      main.rs
        终端交互式 Agent
        行式 REPL
        只管进程生命周期
      app/
        builder 依赖装配
        a2a 服务端 + peer 发现
        turn 回合执行
        commands 斜杠命令
        render 终端渲染
      bin/gaia.rs
        GAIA 基准评测
        有工具 vs 无工具
      bin/wikipedia_mcp_server.rs
        本地 MCP Server
      examples/web_rag.rs
        端到端 RAG
      examples/planning.rs
        规划式研究助手
      examples/multi_agent.rs
        transfer / sequential
        parallel / loop
        agent-tool
      examples/memory_demo.rs
        记忆闭环
      examples/sandbox.rs
        沙箱代码执行
      examples/a2a_demo.rs
        A2A 协议端到端
      examples/a2a_serve.rs
        A2A 服务端
      examples/a2a_client.rs
        A2A 外部客户端
      examples/a2a_auth.rs
        A2A 鉴权测试
    Agent 编排层
      model.rs
        Agent 结构体
        builder 式回调注册
        prepare_llm_request
        process_confirmations
        Agent 树 set_sub_agents
      runtime.rs
        主循环
        max_steps 保护
        转移交接
      runtime/step.rs
        单步编排
        终局判定
      runtime/think.rs
        LLM 请求组装
        tools / tool_choice
        超时 / 重试
        SSE 流式聚合
      runtime/act.rs
        工具执行
        确认挂起
        转移拦截
        取消检查
        前后置回调
      tree.rs
        set_sub_agents 组树校验
        转移目标 = 子 + 父 + 兄弟
    共享内核
      conversation.rs
        AgentEvent
        ContentItem
          Message
          ToolCall
          ToolResult
      execution.rs
        ExecutionContext
        Cancellation
        ObserverContext
        token / step / transfer 状态
      observation.rs
        AgentObserver 契约
        AgentScope / ChatScope / ToolScope
      session/tool_confirmation.rs
        PendingToolCall
        ToolConfirmation
    回调层
      before_llm
        StrategyInjectionCallback
          策略规则注入 instructions
          按 agent 分桶 + 60s 缓存
        MemoryInjectionCallback
          历史经验自动注入
          查询词缓存
        ContextOptimizer
          token 计数
          compaction 压缩
          summarization 摘要
      after_tool
        SearchCompressor
          web_search 结果压缩
    工具层
      Tool trait
        name / description
        parameters schemars
        execute
        requires_confirmation
      build_toolbox
        build_basic_toolbox
      内置工具
        calculator
        web_search Tavily
        read_file
        list_files
        delete_file
        unzip_file
        read_media
        create_tasks
        reflection
        final_answer 需显式插入
        recall_memory
        github_stars
      沙箱工具
        execute_python
        bash_tool
        upload_file
      Agent 化工具
        transfer_to_agent
        AgentTool 包装器
      MCP 动态工具
        McpClient 子进程
        McpTool 适配
    多智能体层
      AgentNode trait
      workflow
        sequential
        parallel
        loop
    A2A 协议层
      Agent Card
        skills 自描述能力
        securitySchemes
      jsonrpc
        PascalCase 方法名
        HTTP 头服务参数
      error
        A2A 错误 → JSON-RPC 码
      server
        /.well-known/agent-card.json
        POST /rpc
        SSE 流式
      client
        discover / send_text
        多轮自动续用 contextId
      client_tool
        A2ATool 跨进程委派
      task_store
        SQLite / InMemory / Session 桥接
        任务状态机 + 后台执行/取消
      auth
        Bearer Token
        常量时间比较
    沙箱层
      config 环境变量开关
      podman 容器执行器
        网络默认关闭
        根文件系统只读
      runner.py stdio 协议
      bridge 宿主工具回调
    记忆层
      TaskMemoryManager
        save 写入
        search 检索
        LLM 查重
      TaskMemoryStore
        SQLite
        全表余弦排序
      prompt.rs
        抽取提示词
        查重提示词
      StrategyRuleManager
        distill 提取规则
        Add / Skip / Update / Delete
        TTL 90 天 + 上限 50 条
      StrategyRuleStore
        SQLite（.zephyr/strategy.db）
        毫秒时间戳淘汰最旧
    LLM 接入层
      ask::&lt;T&gt;
        JSON Schema 严格模式
        指数退避重试
      LlmRequest
        build_message
      TextAnswer
      semaphore
        并发上限 3
    检索层
      embedding
      chunking
        固定长度 + 重叠
      similarity
        余弦相似度
      vector_search
    会话层
      Session
        events
        state
        pending_tool_calls
      SessionManager
        SQLite 默认 / InMemory 回退
    规划层
      Task
      TaskStatus
        Pending
        InProgress
        Completed
      技能层
      skill.rs
        SKILL.md frontmatter 解析
        只注入 name / description
    评估采集层
      genai.rs
        GenAI 语义约定属性
        span 树构造
      transcript.rs
        完整轨迹
      outcome.rs
        环境终态快照
      jsonl.rs
        JSONL 轨迹落盘
        token / steps / transfer_history
      cost.rs
        token → 成本估算
      redact.rs
        遥测内容脱敏
      telemetry.rs
        OTLP HTTP 导出
        幂等关闭
      app/evaluation.rs
        /eval 状态命令
    自我进化层
      src/evolution/
        genome 六维基因组
        metrics 工具 / 链路 / 延迟 / token
        candidate 工具归属 + 三类提示
        experiment 回放 + 固定温度
        gate 目标守卫 + 多目标门槛
        live 热替换 / 回滚
        store evolution.db + 诊断
      /evolve
        status / run / rollback
    基础设施
      constant.rs
        模型名 / 工具名
        SYSTEM_INSTRUCTION（仅示例用）
      LLM 网关
        DashScope 兼容模式
      SQLite 文件
      MCP stdio
      Podman 容器
      Tavily / HF / GitHub
```

---

## 分层架构图

### 模块依赖关系

```mermaid
flowchart TB
    subgraph ENTRY["入口层 src/ · src/bin/ · examples/"]
        MAIN["main.rs<br/>终端交互式 Agent"]
        APP["app/<br/>builder / turn / commands / render"]
        GAIA["bin/gaia.rs<br/>GAIA 评测"]
        MCPBIN["bin/wikipedia_mcp_server.rs"]
        EX1["examples/web_rag.rs"]
        EX2["examples/planning.rs"]
        EX3["examples/multi_agent.rs"]
        EX4["examples/memory_demo.rs"]
        EX5["examples/sandbox.rs"]
        EX6["examples/knowledge_demo.rs<br/>examples/hybrid_search_demo.rs"]
        EX7["examples/a2a_demo.rs<br/>a2a_serve / a2a_client / a2a_auth"]
    end

    subgraph AGENT["Agent 编排层 src/agent/"]
        MODEL["model.rs<br/>Agent / 回调注册"]
        TREE["tree.rs<br/>Agent 树 / 转移目标"]
        RUNTIME["runtime.rs<br/>主循环 + 转移交接"]
        STEP["runtime/step.rs<br/>单步编排"]
        THINK["runtime/think.rs"]
        ACT["runtime/act.rs"]
    end

    subgraph KERNEL["共享内核 src/conversation.rs · execution.rs · observation.rs · session/"]
        CTX["execution.rs<br/>ExecutionContext / Cancellation"]
        EVENT["conversation.rs<br/>AgentEvent / ContentItem"]
        OBS["observation.rs<br/>AgentObserver / scope"]
        CONF["session/tool_confirmation.rs<br/>PendingToolCall"]
    end

    subgraph MULTI["多智能体层 src/multi_agent/"]
        MA["node.rs<br/>AgentNode trait"]
        MWF["workflow/<br/>sequential / parallel / loop"]
    end

    subgraph A2A["A2A 协议层 src/a2a/"]
        ATYPES["types/<br/>Task / Message / Part"]
        ACARD["card/<br/>Agent Card / Skill"]
        ARPC["jsonrpc.rs + error.rs"]
        ASRV["server/<br/>handlers / dispatch / task<br/>executor / streaming"]
        ACLI["client/<br/>discovery / messaging / tasks"]
        ASTORE["task_store/<br/>存储 + 状态机"]
        AAUTH["auth.rs<br/>Bearer Token"]
    end

    subgraph CALLBACK["回调层 src/agent/callback/"]
        MEM["before_llm<br/>MemoryInjectionCallback"]
        STR["before_llm<br/>StrategyInjectionCallback"]
        OPT["before_llm<br/>ContextOptimizer"]
        COMP["after_tool<br/>SearchCompressor"]
    end

    subgraph TOOLS["工具层 src/tool/"]
        TOOL["tool.rs<br/>Tool trait + build_toolbox"]
        BUILTIN["calculator / web_search<br/>file/* / recall_memory / planning<br/>reflection / github_stars"]
        KTOOL["knowledge_tool.rs<br/>search_knowledge / add_knowledge"]
        CODET["code/<br/>execute_python / bash / upload"]
        AGTT["agent_tool.rs<br/>Agent-as-Tool"]
        A2ATOOL["a2a/client_tool.rs<br/>A2A 远端 Agent 工具"]
        TRF["transfer.rs<br/>transfer_to_agent"]
        MCPC["mcp/client.rs<br/>mcp/mcp_tool.rs"]
    end

    subgraph SANDBOX["沙箱层 src/sandbox/"]
        SBOX["podman.rs<br/>容器执行器"]
        SBRIDGE["bridge.rs<br/>宿主工具回调"]
        SCFG["config.rs<br/>环境变量开关"]
    end

    subgraph MEMORY["记忆层 src/memory/"]
        MGR["memory_manager.rs<br/>TaskMemoryManager"]
        STORE["store.rs<br/>TaskMemoryStore (SQLite)"]
        SREG["strategy_manager.rs<br/>StrategyRuleManager"]
        SRSTORE["strategy_store.rs<br/>StrategyRuleStore (SQLite)"]
        MEMPROMPT["prompt.rs"]
    end

    subgraph LLM["LLM 接入层 src/llm/"]
        ASK["ask.rs<br/>ask::&lt;T&gt;"]
        REQ["llm_request.rs<br/>LlmRequest"]
        ANS["llm_answer.rs<br/>TextAnswer"]
        SEM["semaphore.rs"]
    end

    subgraph SEARCH["检索层 src/search/"]
        EMB["embedding.rs"]
        CHUNK["chunking.rs"]
        SIM["similarity.rs"]
        VEC["vector_search.rs"]
    end

    subgraph KNOW["知识库层 src/knowledge/"]
        KBMGR["knowledge_base.rs<br/>KnowledgeBaseManager"]
        KBSTORE["store.rs<br/>KnowledgeStore (SQLite)"]
        KBIDX["index.rs<br/>vec0 + FTS5 索引"]
        KBTOK["tokenizer.rs<br/>中英混合分词"]
        KBHYB["hybrid.rs<br/>RRF 融合"]
        KBMODEL["model.rs<br/>Document / Chunk"]
        KBEMB["embedder.rs<br/>Embedder trait"]
    end

    subgraph SESSION["会话层 src/session/"]
        SM["session_manager.rs<br/>SessionManager"]
        SMODEL["model.rs<br/>Session"]
    end

    subgraph PLAN["规划层 src/planning/"]
        TASK["task.rs<br/>Task / TaskStatus"]
    end

    subgraph CONST["基础设施"]
        CONSTANT["constant.rs<br/>模型名 / 工具名 / 提示词"]
    end

    subgraph EVAL["评估采集层 src/eval/"]
        EGENAI["genai.rs<br/>GenAI 属性构造"]
        ETRANS["transcript.rs<br/>完整轨迹"]
        EOUT["outcome.rs<br/>环境终态"]
        EJSONL["jsonl.rs<br/>JSONL 落盘"]
        ETELE["telemetry.rs<br/>OTLP HTTP 导出"]
    end

    subgraph EVOLUTION["自我进化层 src/evolution/"]
        EVO["genome / metrics / candidate<br/>experiment / gate / live / store"]
    end

    subgraph EXT["外部服务"]
        GATEWAY["DashScope<br/>OpenAI 兼容网关"]
        MCPSRV["MCP Server<br/>(子进程 stdio)"]
        TAVILY["Tavily Search"]
        HF["HuggingFace Dataset"]
        DB[("SQLite 文件")]
        PODMAN["Podman 容器"]
        GH["GitHub API"]
        LANGFUSE["Langfuse<br/>Judge / 观测"]
    end

    MAIN --> APP
    APP --> AGENT
    APP --> MEMORY
    APP --> TOOLS
    APP --> SANDBOX
    APP --> MULTI
    APP --> A2A
    MAIN --> AGENT
    MAIN --> MEMORY
    MAIN --> TOOLS
    MAIN --> SANDBOX
    MAIN --> MULTI
    GAIA --> AGENT
    GAIA --> TOOLS
    GAIA --> HF
    EX1 --> SEARCH
    EX1 --> TOOLS
    EX2 --> AGENT
    EX2 --> TOOLS
    EX3 --> MULTI
    EX4 --> MEMORY
    EX5 --> SANDBOX
    EX6 --> KNOW
    EX7 --> A2A
    EX7 --> AGENT
    MCPBIN -.stdio.-> MCPC

    AGENT --> CALLBACK
    AGENT --> TOOLS
    AGENT --> LLM
    AGENT --> SESSION
    AGENT --> MULTI
    MODEL --> TREE

    MODEL --> TOOL
    RUNTIME --> STEP
    STEP --> THINK
    STEP --> ACT
    ACT --> TOOL
    THINK --> REQ
    THINK --> TOOL

    MEM --> MGR
    OPT --> REQ
    COMP -.-> ACT

    TOOL --> BUILTIN
    TOOL --> MCPC
    TOOL --> CODET
    TOOL --> AGTT
    TOOL --> KTOOL
    TOOL --> A2ATOOL
    MODEL --> TRF
    BUILTIN --> TAVILY
    BUILTIN --> GH
    MCPC --> MCPSRV
    AGTT --> AGENT
    KTOOL --> KBMGR

    A2A --> AGENT
    A2A --> SESSION
    ACARD --> ATYPES
    ARPC --> ATYPES
    ASRV --> ARPC
    ASRV --> ACARD
    ASRV --> ASTORE
    ASRV --> AGENT
    ASRV --> AAUTH
    ACLI --> ARPC
    ACLI --> ACARD
    ASTORE --> ATYPES
    ACLI -.-> A2ATOOL
    A2ATOOL -.-> ASRV

    CODET --> SANDBOX
    SANDBOX --> PODMAN
    SBRIDGE -.-> BUILTIN
    SCFG -.-> SANDBOX

    MULTI --> AGENT

    MGR --> STORE
    MGR --> MEMPROMPT
    MGR --> EMB
    MGR --> ASK
    STORE --> DB

    EMB --> GATEWAY
    ASK --> GATEWAY
    THINK --> GATEWAY
    VEC --> EMB
    VEC --> SIM
    VEC --> CHUNK

    KBMGR --> KBSTORE
    KBMGR --> KBMODEL
    KBMGR --> KBEMB
    KBMGR --> CHUNK
    KBEMB --> EMB
    KBSTORE --> DB
    KBSTORE --> KBIDX
    KBIDX --> KBTOK
    KBSTORE --> KBHYB
    KBHYB --> KBIDX

    SM --> SMODEL
    TOOL --> PLAN
    AGENT -.-> CONST
    SEM -.-> GAIA

    AGENT --> EVAL
    EVAL --> ETRANS
    EVAL --> EOUT
    EJSONL --> ETRANS
    ETELE --> EGENAI
    ETELE --> LANGFUSE

    APP --> EVOLUTION
    EVOLUTION --> EVAL
    EVOLUTION --> AGENT
    EVOLUTION --> DB
    STR --> SRSTORE
    SREG --> SRSTORE

    classDef entry fill:#e8f4ff,stroke:#4a90d9
    classDef agent fill:#fff4e6,stroke:#e8912d
    classDef cb fill:#f0e8ff,stroke:#8b5cf6
    classDef tool fill:#e8f8f0,stroke:#22a06b
    classDef mem fill:#ffe8ec,stroke:#d6405f
    classDef llm fill:#e6f7f7,stroke:#17a2b8
    classDef ext fill:#f5f5f5,stroke:#888
    classDef a2a fill:#e8f4ff,stroke:#4a90d9,stroke-width:2px
    classDef eval fill:#eef7ee,stroke:#5a9e5a
    classDef evolution fill:#fdf0e6,stroke:#d97706
    classDef kernel fill:#eef2ff,stroke:#4f46e5

    class MAIN,APP,GAIA,MCPBIN,EX1,EX2,EX3,EX4,EX5,EX6,EX7 entry
    class MODEL,TREE,RUNTIME,STEP,THINK,ACT,MA,MWF agent
    class CTX,EVENT,OBS,CONF kernel
    class MEM,STR,OPT,COMP cb
    class TOOL,BUILTIN,MCPC,CODET,AGTT,A2ATOOL,TRF,SBOX,SBRIDGE,SCFG,KTOOL tool
    class MGR,STORE,SREG,SRSTORE,MEMPROMPT mem
    class KBMGR,KBSTORE,KBMODEL,KBEMB,KBIDX,KBTOK,KBHYB tool
    class ASK,REQ,ANS,SEM llm
    class ATYPES,ACARD,ARPC,ASRV,ACLI,ASTORE,AAUTH a2a
    class EGENAI,ETRANS,EOUT,EJSONL,ETELE eval
    class EVO evolution
    class GATEWAY,MCPSRV,TAVILY,HF,DB,PODMAN,GH,LANGFUSE ext
```

### 层级职责速览

```mermaid
flowchart LR
    L1["入口层<br/>main / app / gaia / examples"]
    L2["编排层<br/>agent / evolution / a2a / multi_agent"]
    L3["能力层<br/>tool / memory / llm / knowledge / eval / search"]
    L4["共享内核<br/>conversation / execution / observation / session"]
    L5["基础设施<br/>constant / SQLite / 外部服务"]

    L1 --> L2 --> L3 --> L4 --> L5

    style L1 fill:#e8f4ff
    style L2 fill:#fff4e6
    style L3 fill:#e8f8f0
    style L4 fill:#eef2ff
    style L5 fill:#f5f5f5
```

| 层       | 位置                                                                                                                                  | 职责                           | 关键规则                                       |
| -------- | ------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------ | ---------------------------------------------- |
| 入口层   | `src/main.rs`、`src/app/`、`src/bin/`、`examples/`                                                                                    | 装配依赖、驱动场景             | 不写业务逻辑，只做装配                         |
| 编排层   | `src/agent/`、`src/evolution/`、`src/a2a/`、`src/multi_agent/`、`src/gaia/`                                                           | 控制循环、跨进程/多 agent      | 只依赖能力层与共享内核                         |
| 能力层   | `src/tool/`、`src/memory/`、`src/llm/`、`src/knowledge/`、`src/search/`、`src/eval/`、`src/sandbox/`、`src/planning/`、`src/skill.rs` | 提供具体能力                   | 相互之间尽量不横向依赖                         |
| 共享内核 | `src/conversation.rs`、`src/execution.rs`、`src/observation.rs`、`src/session/`                                                       | 共享模型、执行上下文、观测契约 | 不得依赖上层；`tests/layer_boundaries.rs` 守护 |
| 基础设施 | `src/constant.rs`、`src/env.rs`、SQLite、外部服务                                                                                     | 配置与 IO                      | 配置不硬编码在业务代码                         |

---

## Agent 运行主流程

### 1. 入口与上下文准备

```mermaid
flowchart TD
    START(["agent.run::&lt;T&gt;()"]) --> GET["session_manager.get_or_create(session_id)"]
    GET --> CTX["ExecutionContext::new&#40;session&#41;<br/>execution_id = uuid v4<br/>current_step = 0"]
    CTX --> EVT{"user_prompt 非空?"}
    EVT -->|yes| ADDEVT["追加 AgentEvent&#40;author=user, Message&#41;"]
    EVT -->|no| CONF
    ADDEVT --> CONF{"tool_confirmations 非空?"}
    CONF -->|yes| SETSTATE["session.state&#91;'tool_confirmations'&#93; = JSON"]
    CONF -->|no| LOOP
    SETSTATE --> LOOP["进入主循环"]

    style START fill:#e8f4ff
    style LOOP fill:#fff4e6
```

`Session` 承载三类数据：

| 字段                                       | 用途                                                                  |
| ------------------------------------------ | --------------------------------------------------------------------- |
| `events: Vec<AgentEvent>`                  | 完整对话/工具历史，是 LLM 请求的唯一来源                              |
| `state: HashMap<String, Value>`            | 扩展状态：`tool_confirmations`、`context_summary`、`last_summary_idx` |
| `pending_tool_calls: Vec<PendingToolCall>` | 等待人工确认的工具调用                                                |

### 2. 主循环

```mermaid
flowchart TD
    LOOP{{"loop"}} --> CANCEL{"context.cancelled?"}
    CANCEL -->|yes| BAIL3["bail! 'agent run cancelled'"]
    CANCEL -->|no| GUARD{"current_step >= max_steps?"}
    GUARD -->|yes| BAIL["bail! 'exceeded max steps'"]
    GUARD -->|no| STEP["step&#40;&client, &mut context&#41;<br/>select! 取消信号"]

    STEP --> RES{"StepResult"}
    RES -->|"Final(s)"| PARSE{"has_final_answer_tool?"}
    PARSE -->|yes| JSON["s 作为 JSON 解析"]
    PARSE -->|no| TEXT["s 作为 String"]
    JSON --> SAVE1["session_manager.save&#40;session&#41;"]
    TEXT --> SAVE1
    SAVE1 --> RETC["return AgentResult&#40;output, Complete&#41;"]

    RES -->|"Continue"| INC["current_step += 1"]
    INC --> REPLAN{"replan_requested?"}
    REPLAN -->|yes| DROP["清空 assistant/tool 轨迹<br/>保留 user 消息"]
    DROP --> LOOP
    REPLAN -->|no| PEND{"pending_tool_calls 非空?"}
    PEND -->|yes| SAVE2["session_manager.save&#40;session&#41;"]
    SAVE2 --> RETP["return AgentResult&#40;None, PendingConfirmation&#41;"]
    PEND -->|no| TRF{"transfer_to 有值?"}
    TRF -->|yes| TRFC{"transfer_count >= MAX_TRANSFERS?"}
    TRFC -->|yes| BAIL2["bail! 'transfer exceeded max'"]
    TRFC -->|no| TRFH["找目标 agent<br/>current_step = 0<br/>save&#40;session&#41;<br/>递归 run_in_context"]
    TRF -->|no| LOOP

    style BAIL fill:#ffe8ec
    style BAIL2 fill:#ffe8ec
    style BAIL3 fill:#ffe8ec
    style RETC fill:#e8f8f0
    style RETP fill:#fff4e6
    style TRFH fill:#f0e8ff
    style DROP fill:#f0e8ff
```

> **重规划优先于审批，审批优先于转移**：`replan_requested` 先清空错误思路；同一步里既请求了危险工具又请求了 transfer 时，先处理审批，否则 pending 会留在错误的 agent 上。取消检查在循环顶部与 `step` 的 `select!` 中各做一次，确保 LLM/工具等待也能被中止。

```mermaid
stateDiagram-v2
    [*] --> Idle: run&#40;&#41; 进入
    Idle --> Running: step&#40;&#41;
    Running --> Idle: StepResult 继续
    Running --> Completed: StepResult 终局
    Running --> AwaitingApproval: 产生 pending_tool_calls
    AwaitingApproval --> Running: 下次 run&#40;&#41; 携带 ToolConfirmation
    Idle --> Failed: 超过 max_steps / LLM 错误
    Running --> Failed: LLM 错误 / 空响应
    Running --> Canceled: Cancellation
    Completed --> [*]
    Failed --> [*]
    Canceled --> [*]

    note right of AwaitingApproval
        AgentStatus 为 PendingConfirmation
        output = None
        session 已 save
    end note
```

### 3. 单步决策树

```mermaid
flowchart TD
    A["prepare_llm_request&#40;&#41;"] --> B{"pending_tool_calls 非空<br/>且 state 有 tool_confirmations?"}
    B -->|yes| PC["process_confirmations&#40;&#41;"]
    PC --> PC1["approved → 按（可被修改的）参数执行工具"]
    PC --> PC2["rejected → ToolResult&#40;Error, reason&#41;"]
    PC --> PC3["无对应确认 → ToolResult&#40;Error&#41;"]
    PC1 --> PCE["写入 tool 事件<br/>清空 pending_tool_calls 与 state"]
    PC2 --> PCE
    PC3 --> PCE
    B -->|no| D

    D["tool_choice = has_final_answer ? Required : Auto"] --> E["contents = session.events 摊平"]
    E --> F["LlmRequest::new&#40;instructions, contents&#41;"]
    F --> G["before_llm_callbacks 顺序执行"]
    G --> G1["① MemoryInjectionCallback<br/>注入历史经验"]
    G1 --> G2["② ContextOptimizer<br/>压缩 / 摘要上下文"]
    G2 --> H["think&#40;&#41; → LLM 请求"]

    H --> I{"响应类型"}
    I -->|"有 tool_calls"| J["act_all&#40;&#41;"]
    I -->|"仅 content"| K["记 assistant 事件"]
    I -->|"空响应"| L["bail! 'Empty response from model'"]

    K --> K1{"has_final_answer_tool?"}
    K1 -->|yes| M["StepResult::Continue"]
    K1 -->|no| N["StepResult::Final&#40;content&#41;"]

    J --> J1{"每个 tool_call"}
    J1 --> J2["工具不存在?"]
    J2 -->|yes| J3["ToolResult&#40;Error, unknown tool&#41;"]
    J2 -->|no| J4{"requires_confirmation&#40;&#41;?"}
    J4 -->|yes| J5["记 ToolCall 事件<br/>add_pending_tool_call<br/>→ 挂起"]
    J4 -->|no| J9["tool.execute&#40;args, ctx&#41;"]
    J9 --> J10["after_tool_callbacks"]
    J10 --> J11["SearchCompressor<br/>web_search 结果 ≥2000 字符 → top3"]
    J11 --> J3E["记 ToolResult 事件"]
    J3 --> J3E
    J5 --> O
    J3E --> O

    O{"final_answer_output&#40;&#41;<br/>倒序找 final_answer 的成功结果"} -->|yes| P["StepResult::Final&#40;json&#41;"]
    O -->|no| Q["StepResult::Continue"]

    style L fill:#ffe8ec
    style P fill:#e8f8f0
    style J5 fill:#fff4e6
```

### 4. 工具执行细节（`act.rs`）

```mermaid
flowchart TD
    T0["act_all&#40;&tool_calls&#41;"] --> T1{"ChatCompletionMessageToolCalls"}
    T1 -->|"Function"| T2{"tool.requires_confirmation&#40;&#41;"}
    T1 -->|"Custom"| TC["记 ToolResult&#40;Error,<br/>'Custom tool call not implemented'&#41;"]

    T2 -->|true| TP["记 AgentEvent&#40;assistant, ToolCall&#41;<br/>+ add_pending_tool_call&#40;确认文案&#41;<br/>continue 下一个"]
    T2 -->|false| TA["act&#40;tool_call, ctx&#41;"]

    TA --> TA1["记 AgentEvent&#40;assistant, ToolCall&#41;"]
    TA1 --> TA5["execute_tool&#40;name, args_json, ctx&#41;<br/>找不到工具 → Error 文案"]
    TA5 --> TA6["按 Ok/Err 映射为 Success/Error"]
    TA6 --> TA7["after_tool_callbacks 逐个调用<br/>任一返回 Some 即短路"]
    TA7 --> TA8{"短路?"}
    TA8 -->|yes| TA9["用回调结果替换原结果"]
    TA8 -->|no| TA10["保留原结果"]
    TA9 --> TA11["记 AgentEvent&#40;agent, ToolResult&#41;"]
    TA10 --> TA11
    TC --> TA11

    style TP fill:#fff4e6
    style TA7 fill:#f0e8ff
```

### 5. 工具确认的两阶段协议

这是 Agent 支持"人工介入"的核心机制，跨越两次 `run()` 调用：

```mermaid
sequenceDiagram
    autonumber
    participant U as 用户/宿主应用
    participant A as Agent
    participant L as LLM
    participant T as Tool
    participant S as SessionManager

    Note over A,S: ——— 第 1 次 run() ———

    U->>A: run(prompt, session_id, None)
    A->>S: get_or_create(session_id)
    S-->>A: Session
    A->>L: think() → 请求 delete_file
    L-->>A: tool_calls[delete_file]
    A->>A: requires_confirmation&#40;&#41; == true
    A->>A: 记 Event&#40;assistant, ToolCall&#41;
    A->>A: session.add_pending_tool_call&#40;确认文案&#41;
    A->>S: save(session)
    A-->>U: AgentResult &#40;output=None,<br/>status=PendingConfirmation&#41;

    Note over U,S: ——— 宿主弹出确认框，收集决定 ———

    U->>A: run(prompt, session_id,<br/>Some&#40;vec&#91;ToolConfirmation&#93;&#41;&#41;)
    A->>S: get_or_create(session_id) → 同一 Session
    A->>A: state&#91;'tool_confirmations'&#93; = JSON
    A->>A: prepare_llm_request&#40;&#41;
    A->>A: 检测 pending_tool_calls + state
    A->>A: process_confirmations&#40;&#41;

    alt approved = true
        A->>T: execute&#40;可能已被 modified_arguments 改写的参数&#41;
        T-->>A: 执行结果
        A->>A: 记 ToolResult&#40;Success&#41;
    else approved = false
        A->>A: 记 ToolResult&#40;Error, reason&#41;
    end

    A->>A: 清空 pending_tool_calls 与 state
    A->>L: think() 继续下一步
    L-->>A: 后续响应
    A->>S: save(session)
    A-->>U: AgentResult &#40;output, Complete&#41;
```

`ToolConfirmation.modified_arguments` 允许审批者在批准的同时**修改工具参数**（如把 `delete_file` 的路径改掉）。

```mermaid
flowchart LR
    subgraph P1["第 1 次 run&#40;&#41;"]
        A1["LLM 请求 delete_file"] --> A2["requires_confirmation == true"]
        A2 --> A3["记 ToolCall 事件"]
        A3 --> A4["add_pending_tool_call"]
        A4 --> A5["step → Continue"]
        A5 --> A6["save&#40;session&#41;"]
        A6 --> A7["返回 PendingConfirmation"]
    end

    subgraph HOST["宿主应用"]
        H1["展示 confirmation_message"]
        H2["收集 approved / reason /<br/>modified_arguments"]
    end

    subgraph P2["第 2 次 run&#40;&#41;"]
        B1["run&#40;..., Some&#40;confirmations&#41;&#41;"]
        B1 --> B2["state&#91;'tool_confirmations'&#93;"]
        B2 --> B3["process_confirmations"]
        B3 --> B4{"approved?"}
        B4 -->|yes| B5["执行工具&#40;用改写后的参数&#41;"]
        B4 -->|no| B6["ToolResult&#40;Error, reason&#41;"]
        B5 --> B7["继续 think"]
        B6 --> B7
    end

    A7 --> H1 --> H2 --> B1

    style A7 fill:#fff4e6
    style B4 fill:#f0e8ff
```

## 模块详解

### `src/agent/` — Agent 编排

| 文件                   | 职责                                                                                                                                                                                               |
| ---------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `model.rs`             | `Agent` 结构体、回调注册 builder（`with_max_steps` / `with_before_llm_callbacks` / `with_observer` / `with_session_manager` 等）、`prepare_llm_request`、`process_confirmations`、`AgentResult<T>` |
| `tree.rs`              | Agent 树：`set_sub_agents` 组树校验（重名 / 双父 / 环形）、`transfer_targets`（子 + 父 + 兄弟）、`find_transfer_target`                                                                            |
| `runtime.rs`           | 主循环、步数上限保护、取消检查、转移交接、最终结果反序列化                                                                                                                                         |
| `runtime/step.rs`      | 单步编排：`think` → 分支决策 → `act_all` → 终局判定                                                                                                                                                |
| `runtime/think.rs`     | 组装请求（model / 可配置 max_tokens / tools / tool_choice）；超时/重试；SSE 流式聚合与失败回退；usage 回填                                                                                         |
| `runtime/act.rs`       | 工具调用执行、确认挂起、转移工具拦截、前后置回调调用、取消检查、事件写入                                                                                                                           |
| `context.rs`           | **兼容路径**：re-export `crate::execution::{ExecutionContext, MAX_REPLANS}`                                                                                                                        |
| `event.rs`             | **兼容路径**：re-export `crate::conversation::{AgentEvent, ContentItem, ...}`                                                                                                                      |
| `tool_confirmation.rs` | **兼容路径**：re-export `crate::session::tool_confirmation::{...}`                                                                                                                                 |
| `observer.rs`          | **兼容路径**：re-export `crate::observation::{AgentObserver, ...}` 与 `crate::execution::ObserverContext`                                                                                          |

`Agent` 的 builder 风格让装配非常直观：

```rust
let agent = Agent::new(
    GPT_6_LUNA_PRO_MODEL.to_owned(),
    vec!["You are a helpful study assistant for children.".to_owned()],
    Arc::new(toolbox),
)
.with_max_steps(10)
.with_before_llm_callbacks(Arc::new(MemoryInjectionCallback::new(memory_manager.clone())))
.with_before_llm_callbacks(Arc::new(
    ContextOptimizer::new(GPT_6_LUNA_PRO_MODEL).with_token_threshold(1000),
))
// 观测器：决定这次运行怎么被记录。默认是 NullObserver（什么都不记）。
.with_observer(observer);
```

> `think()` 使用 `self.model()` 发起请求，不再硬编码模型常量。模型由 `AgentProfile` 的 `default_model` + `ZEPHYR_MODEL_*` 覆盖共同决定；`ExecutionContext.model` 记录最后实际执行的模型，供轨迹与成本观测使用。
>
> 阶段 ㉕ 把共享类型下沉到中立层：事件模型在 `src/conversation.rs`，执行上下文/终态/观测载体在 `src/execution.rs`，观测契约在 `src/observation.rs`，工具审批在 `src/session/tool_confirmation.rs`。`agent/` 下的同名模块只保留 re-export，既有路径继续可用。

#### 观测器契约（`observation.rs`）

运行时**只说"发生了什么"**，不决定"怎么记录"。记录策略全部由实现 `AgentObserver` 的后端负责：

```rust
pub trait AgentObserver: Send + Sync {
    fn start_agent(&self, ctx: &mut ObserverContext, session_id: &str, agent_name: &str) -> AgentScope;
    fn start_chat(&self, ctx: &ObserverContext, model: &str, input: &str) -> ChatScope;
    fn start_tool(&self, ctx: &ObserverContext, call_id: &str, name: &str, arguments: &Value) -> ToolScope;
}
```

三个要点：

1. **作用域而非回调**。span 需要"开始"与"结束"两个时刻配对，而 callback 是"事件发生后的一个点"——承载不了。三个 scope 类型都是 RAII：`Drop` 时自动结束 span，早退路径（`?` 提前返回、before-callback 短路）**不会漏掉 `end()`**。
2. **显式传递父子关系**。OTel 的父子关系默认走线程局部的"当前 span"，而 agent 循环是 `async` 的——线程在 await 点被调度走后，"当前 span"就不再可靠（症状是 trace 树碎成平铺的一堆 span，且**没有任何报错**）。所以 `ExecutionContext` 显式携带 `ObserverContext`，每次建 span 时从它取父上下文。
3. **`agent` 模块对 `opentelemetry` 零编译期依赖**。后端私有的上下文（OTel 的 `opentelemetry::Context`）经 `Arc<dyn Any>` 做类型擦除装进 `ObserverContext`（定义在 `src/execution.rs`，因为它是执行上下文的一个字段）——`src/agent/` 只认识 `src/observation.rs` 里的 `AgentObserver` 契约，`src/eval/observer/otel.rs` 是唯一知道 OTel 细节的地方。

依赖方向是「后端 → observation 契约」：

```text
  src/observation.rs           ← 契约（trait + scope + AgentOutcome + NullObserver）
         ▲              ▲
         │ 使用          │ 实现
  src/agent/      src/eval/observer/otel.rs    ← 后端（唯一知道 opentelemetry 的地方）
```

### `src/multi_agent/` — 多智能体

| 文件                     | 职责                                                            |
| ------------------------ | --------------------------------------------------------------- |
| `node.rs`                | `AgentNode` trait，`Agent` 的实现（重置步数预算、注入用户消息） |
| `workflow/sequential.rs` | 串行流水线                                                      |
| `workflow/parallel.rs`   | 并行分叉 + 事件合并                                             |
| `workflow/loop.rs`       | 循环 + 可插拔停止条件 + `max_iterations` 上限                   |

### `src/evolution/` — RSI 进化引擎

进化引擎回答：Agent 能不能在**六个维度**上基于证据改进自己，并自动热替换生效？
它站在采集层 `src/eval/` 的**上层**，只消费轨迹、用例与指标，不自己埋点。

| 文件                 | 职责                                                                                                                                 |
| -------------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| `genome.rs`          | 六维基因组：instructions / model / max_steps / max_tokens / temperature / enabled_tools / tool_chain；从基线树捕获、校验、全维度派生 |
| `case.rs`            | 从 `eval/cases/capability.jsonl` 与 `regression.jsonl` 加载用例；capability 优先                                                     |
| `metrics.rs`         | 工具准确率、链路 LCS、回答准确率、延迟、token、成本；pass^k 与多次试验交集                                                           |
| `judge.rs`           | LLM Judge 评 `success_criteria`；明确“Tools called 是工具调用要求的权威事实”                                                         |
| `candidate.rs`       | 候选生成：提示词拆成工具/链路/答案三类；工具缺失按归属生成 txfer 提示或直接调用提示                                                  |
| `experiment.rs`      | 同批用例、k 次、独立会话回放；评估温度固定并落库                                                                                     |
| `gate.rs`            | 多目标门槛 + **目标用例守卫** + McNemar + 延迟/token/成本预算                                                                        |
| `live.rs`            | `LiveTree`：不可变 baseline + 快照原子替换；回滚生成新代数                                                                           |
| `store.rs`           | `.zephyr/evolution.db`：genomes / evaluations / activations / state；落 `actual_output` / `judge_reason`                             |
| `cycle.rs`           | 证据 → 候选 → 回放 → 判定 → 自动生效的编排                                                                                           |
| `registry.rs`        | 模型注册表（`ZEPHYR_MODEL_REGISTRY` / `ZEPHYR_EVOLUTION_MODELS`）                                                                    |
| `proposal.rs`        | LLM 基于失败证据提出带引用的规则；校验幻觉引用/长度/理由提及                                                                         |
| `meta.rs`            | 元改进：默认/严格提案模板各跑一轮探针，按被接受候选质量决定是否激活                                                                  |
| `../session/cost.rs` | `CostConfig`：上下文阈值 / 压缩 / 记忆 top_k / 工具结果压缩与硬截断，随 genome 注入 `Session.state`                                  |
| `../execution.rs`    | `TokenBreakdown`：每次请求的 token 结构，随轨迹落库                                                                                  |

```mermaid
flowchart TD
    E["失败用例<br/>capability + regression"] --> C["候选生成<br/>六维；提示词拆分"]
    C --> R["回放<br/>同批用例 × k 次 × 独立会话"]
    R --> G["多目标门槛<br/>目标守卫 + 回归/工具/链路/延迟/token"]
    G -->|accept| L["LiveTree 热替换<br/>下一回合/任务生效"]
    G -->|reject| X["归档为负面证据"]
    G -->|needs_more_evidence| W["继续攒证据"]
    L --> D[".zephyr/evolution.db<br/>genome / metrics / activation"]
```

**六维基因组**：提示词、模型、步数、max_tokens、temperature、工具集、工具链路。
每次候选只允许改变目标维度，其余继承 baseline，保证指标可归因。

**三条硬规则**：回归集不得退化 → 目标 capability 用例通过率必须提升 →
提升必须是数据显著或成本改善，否则拒绝。

**目标用例守卫**：如果本轮由失败的 capability 用例触发，候选必须让该用例
通过率高于基线；否则即使总体质量更高也拒绝。这防止“靠其他用例提升”的假进化。

**热替换**：`LiveTree` 保留启动时的 baseline，新树从 baseline 全维度派生；
REPL 每回合、A2A 每个任务取一次快照，任务中途不换版本；回滚生成新代数。

> **工具归属**：缺失工具属于当前 agent → 直接调用提示；属于其他 agent →
> 「先 transfer 给 owner，再由它调用」，并显式覆盖「能自己完成就不转移」的默认策略。

**使用**：

```text
/evolve            查看当前基因组与最近评估
/evolve run        立即跑一轮（会调用 LLM，消耗真实 token）
/evolve rollback   回滚到上一代内容（生成新代数）
```

自动调度默认开启：每 `ZEPHYR_EVOLUTION_EVERY_TURNS` 个回合后台评估一次；
`ZEPHYR_EVOLUTION_AUTO=0` 可关闭。成本由 `ZEPHYR_EVOLUTION_TRIALS` /
`MAX_CASES` / `MAX_CANDIDATES` 控制。

### `src/llm/` — LLM 接入层

| 文件             | 职责                                                                                                                           |
| ---------------- | ------------------------------------------------------------------------------------------------------------------------------ |
| `ask.rs`         | 泛型结构化调用：`ask::<T>()` 强制 JSON Schema 严格模式（`additionalProperties: false` + 全字段 required），超时 + 指数退避重试 |
| `retry.rs`       | 统一超时、429/5xx 退避、最大尝试次数与 `is_retryable` 判定；主循环与 `ask` 共用                                                |
| `llm_request.rs` | `LlmRequest` 聚合 instructions + contents + tool_choice，`build_message()` 把 `ContentItem` 翻译成 OpenAI message 数组         |
| `llm_answer.rs`  | `TextAnswer { text: String }` —— 最小可用的结构化输出载体                                                                      |
| `semaphore.rs`   | 全局 `Semaphore`，并发上限 3，用于 GAIA 批量评测限流                                                                           |

#### `ask::<T>()` 结构化调用流程

```mermaid
flowchart TD
    A["ask::&lt;T&gt;&#40;model, prompt&#41;"] --> B["schema_for!&#40;T&#41;<br/>生成 JSON Schema"]
    B --> C["enforce_strict_schema&#40;&#41;<br/>递归为每个 object 加上<br/>additionalProperties=false<br/>+ 全字段 required"]
    C --> D["构造请求<br/>response_format = JsonSchema&#40;strict=true&#41;"]
    D --> E{"retry&#40;backon 指数退避<br/>max_times=3&#41;"}
    E --> F["client.chat&#40;&#41;.create&#40;request&#41;"]
    F --> G{"结果"}
    G -->|"Ok"| H{"message.refusal?"}
    G -->|"Err 且可重试"| E
    G -->|"Err 且不可重试"| X(["返回 Err"])
    H -->|"有 refusal"| Y(["Err 'LLM refused to answer'"])
    H -->|"无"| I{"content 存在?"}
    I -->|no| Z(["Err 'LLM returned empty content'"])
    I -->|yes| J["serde_json::from_str::&lt;T&gt;&#40;content&#41;"]
    J --> K(["Ok&#40;T&#41;"])

    style C fill:#f0e8ff
    style K fill:#e8f8f0
```

#### `is_retryable` 判定（`src/llm/retry.rs`）

```mermaid
flowchart TD
    A["OpenAIError"] --> B{"Reqwest&#40;&#41;?"}
    B -->|是| C["可重试<br/>网络层错误"]
    B -->|否| D{"ApiError?"}
    D -->|是| E{"type ==<br/>rate_limit_exceeded<br/>或 server_error?"}
    E -->|是| C
    E -->|否| F["不可重试"]
    D -->|否| F

    style C fill:#e8f8f0
    style F fill:#ffe8ec
```

```rust
fn is_retryable(e: &OpenAIError) -> bool {
    match e {
        OpenAIError::Reqwest(_) => true,                       // 网络层错误
        OpenAIError::ApiError(api) => matches!(
            api.api_error.r#type.as_deref(),
            Some("rate_limit_exceeded" | "server_error")      // 限流 / 服务端错误
        ),
        _ => false,
    }
}
```

#### `LlmRequest::build_message()` 翻译规则

| ContentItem            | 生成的 message                                                                   |
| ---------------------- | -------------------------------------------------------------------------------- |
| `Message{role:"user"}` | `user` message                                                                   |
| `Message{role:其他}`   | `assistant` message                                                              |
| `ToolCall`             | 追加到**上一条 assistant message** 的 `tool_calls`；若无则新建 assistant message |
| `ToolResult`           | `tool` message（携带 `tool_call_id`）                                            |

```mermaid
flowchart LR
    subgraph IN["输入 contents"]
        I1["Message&#40;user&#41;"]
        I2["Message&#40;assistant&#41;"]
        I3["ToolCall"]
        I4["ToolResult"]
    end

    subgraph OUT["输出 messages"]
        O1["user message"]
        O2["assistant message"]
        O3["assistant message<br/>&#40;合并 tool_calls&#41;"]
        O4["tool message<br/>&#40;tool_call_id&#41;"]
    end

    I1 --> O1
    I2 --> O2
    I3 -->|"若上一条是 assistant<br/>→ 追加 tool_calls"| O3
    I3 -->|"否则新建<br/>assistant message"| O3
    I4 --> O4

    style IN fill:#fff4e6
    style OUT fill:#e8f4ff
```

### `src/search/` — 检索层

| 文件               | 职责                                                                                                            |
| ------------------ | --------------------------------------------------------------------------------------------------------------- |
| `embedding.rs`     | `embed_texts()` / `embed_text()`，调用 OpenAI 兼容 embedding 接口并按 `index` 排序还原顺序；单批 10 条自动分批  |
| `chunking.rs`      | `fixed_length_chunking(text, chunk_size, overlap)` 固定长度滑动切片；`chunking_with_offsets()` 额外返回原文偏移 |
| `similarity.rs`    | `cosine_similarity(a, b)` 余弦相似度                                                                            |
| `vector_search.rs` | `vector_search(query, chunks, top_k)`：查询与候选同时 embedding，按相似度降序取 top_k                           |

#### RAG 检索管线

```mermaid
flowchart TD
    subgraph CH["① 切片 chunking.rs"]
        C1["原始文本"] --> C2["fixed_length_chunking&#40;text,<br/>chunk_size=500, overlap=50&#41;"]
        C2 --> C3["Vec&lt;String&gt;<br/>step = chunk_size - overlap"]
    end

    subgraph EM["② 向量化 embedding.rs"]
        E1["query 文本"] --> E3["embed_text&#40;query&#41;"]
        E2["所有 chunks"] --> E4["embed_texts&#40;chunks&#41;"]
        E3 --> E5["按 index 排序还原顺序"]
        E4 --> E5
    end

    subgraph VS["③ 排序检索 vector_search.rs"]
        V1["cosine_similarity&#40;query_emb, chunk_emb&#41;"] --> V2["按相似度降序排序"]
        V2 --> V3["take&#40;top_k&#41;"]
    end

    C3 --> E2
    E5 --> V1
    V3 --> OUT(["Vec&lt;SearchHit&gt;<br/>&#123;text, similarity&#125;"])

    style CH fill:#e8f8f0
    style EM fill:#f0e8ff
    style VS fill:#fff4e6
```

#### 切片算法示意

```
text = "abcdefghij", chunk_size = 5, overlap = 2  →  step = 5 - 2 = 3

start=0  → [0..5)  "abcde"
start=3  → [3..8)  "defgh"
start=6  → [6..10) "ghij"   （end == len，结束）

重叠部分保证语义连续性，避免答案正好被切在边界上
```

> embedding 接口单批最多 **10** 条，超出会报 `batch size is invalid`。
> `embed_texts()` 内部已按 10 条自动分批，调用方可以传任意长度的列表。
> （早期文档写的是 20，是未实测的估计值，实际调用会 400。）

### `src/knowledge/` — 文档知识库（RAG）

`src/search/` 提供的是**检索原语**（切片、embedding、余弦相似度），每次调用都得把候选重新算一遍向量，没有落库。本模块补上完整链路：**文档 → 切片 → 向量入库 → 混合检索 → 拼进 prompt**。

| 文件                | 职责                                                                       |
| ------------------- | -------------------------------------------------------------------------- |
| `model.rs`          | `Document`（原始文档）、`Chunk`（切片+向量）、`SearchHit` / `SearchResult` |
| `store.rs`          | `KnowledgeStore`：SQLite 持久化 + 混合检索编排                             |
| `index.rs`          | `KnowledgeIndex`：vec0 向量索引 + FTS5 关键词索引（含同步触发器）          |
| `tokenizer.rs`      | 中英混合分词器（中文 bigram + 英文整词）                                   |
| `hybrid.rs`         | RRF（Reciprocal Rank Fusion）融合多路召回结果                              |
| `rerank.rs`         | 可插拔重排器（默认词覆盖率）+ `recall@k` / `MRR` 评估                      |
| `embedder.rs`       | `Embedder` trait；`ApiEmbedder` 走接口，`FakeEmbedder` 供离线测试          |
| `knowledge_base.rs` | `KnowledgeBaseManager`：编排切片 → embedding → 落库 → 混合检索 → 重排      |

#### 与 `src/memory/` 的区别

两者都用 SQLite + embedding，但语义完全不同，所以独立成模块：

|          | `src/memory/`（长期记忆）            | `src/knowledge/`（文档知识库） |
| -------- | ------------------------------------ | ------------------------------ |
| 存什么   | LLM 抽取的**解题经验**（结构化字段） | **原始文档**（原样保留全文）   |
| 检索目标 | 找到**相似问题**                     | 找到**相关段落**               |
| 内容来源 | Agent 执行事件                       | 用户导入的文档                 |
| 注入方式 | `MemoryInjectionCallback` 自动注入   | 工具调用 / 手动拼 prompt       |

#### 混合检索流程

检索是**两路召回 + RRF 融合**：

```mermaid
flowchart TD
    subgraph ADD["写入路径 add_document&#40;title, source, content&#41;"]
        A0(["文档全文"]) --> A1["chunking_with_offsets&#40;<br/>chunk_size=500, overlap=50&#41;"]
        A1 --> A2["标题 + 切片文本"]
        A2 --> A3["Embedder::embed&#40;&#41;<br/>分批调用 embedding 接口"]
        A3 --> A4["chunks 表<br/>文本 + 向量 blob"]
        A4 --> A5["触发器自动同步<br/>vec0 向量索引 + FTS5 关键词索引"]
    end

    subgraph SRCH["检索路径 search&#40;query, top_k&#41;"]
        Q0(["查询文本"]) --> Q1["Embedder::embed&#40;query&#41;"]
        Q0 --> Q6["tokenizer::tokenize_or&#40;&#41;<br/>中文 bigram + 英文整词"]
        Q1 --> Q2["vec0 KNN<br/>近似最近邻 O&#40;log N&#41;"]
        Q6 --> Q3["FTS5 BM25<br/>倒排索引"]
        Q2 --> Q4["两路结果转排名列表"]
        Q3 --> Q4
        Q4 --> Q5["RRF 融合<br/>score = Σ 1&#40;k + rank&#41;"]
        Q5 --> Q8["取 top_k * 2 候选<br/>Reranker::rerank<br/>词覆盖率 + 相似度"]
        Q8 --> Q7(["Vec&lt;SearchHit&gt;<br/>带 title / source / offset"])
    end

    A5 --> Q2
    A5 --> Q3

    style ADD fill:#e8f8f0
    style SRCH fill:#fff4e6
```

> **标题参与 embedding**：同一段文字在不同文档里语义可能完全不同，
> 把标题拼进向量文本能让"讲 Rust 的文档"和"讲 Python 的文档"区分开。

#### 数据表

```sql
documents (id, title, source, content, created_at)

chunks    (id, document_id → documents ON DELETE CASCADE,
           start_offset, text, embedding)      -- embedding 为小端 f32 blob

-- 向量索引：sqlite-vec 的 vec0 虚表，自带近似最近邻索引
chunk_embeddings (chunk_id, embedding float[1024] distance_metric=cosine)

-- 关键词索引：FTS5 倒排索引 + BM25
chunk_fts (chunk_id UNINDEXED, tokens, tokenize='unicode61')
```

两张索引表都由**触发器**与 `chunks` 保持同步，删除文档时索引自动清理，不留孤儿数据。

#### 三个关键设计

**1. 为什么用 RRF 而不是加权分数相加**

向量检索返回余弦相似度（0~1，越大越像），关键词检索返回 BM25 分数（负值，越小越相关）。两者量纲完全不同，没有可比基准 —— 归一化加权会随查询漂移，直接相加则 BM25 的负值会抵消向量分数。

RRF 只用**排名**不用分数，天然规避量纲问题：

```text
score(d) = Σ  1 / (k + rank_i(d))
           i
```

被两路同时命中的文档会累积得分，这正是混合检索想要的行为。

**2. 中文分词为什么要自己写**

SQLite FTS5 自带分词器对中文支持很差：`unicode61` 把整段中文当一个 token；`trigram` 要求 ≥3 字符，导致 **2 字查询（"面积"）完全搜不到** —— 而这在中文里非常常见。

本模块自己把中文切成 **bigram**（相邻两字）再写进 FTS5：

```text
"圆的面积公式"  →  圆的 的面 面积 积公 公式
```

英文不能这么切（"TCP" 切成 "TC"/"CP" 就搜不到了），所以**连续 ASCII 字母数字整体保留为一个 token**：

```text
"TCP 是面向连接的协议"  →  TCP 是面 面向 向连 连接 接的 的协 协议
```

每个 token 都被双引号包裹，避免 FTS5 把 `*`、`(` 等字符当成语法。

**3. 关键词路为什么用 OR 而不是 AND**

bigram 切分后，一个长查询会拆出多个 bigram，而这些 bigram 未必出现在同一篇文档里。用 AND 的话只要缺一个 bigram 就**完全召回不到任何结果**（实测确认），等于关键词路失效。

用 OR 放宽召回，再交给 BM25 按词频与 IDF 重排。

#### 检索方式

| 方法                    | 用途                                  | 阈值过滤 |
| ----------------------- | ------------------------------------- | -------- |
| `search()`（默认）      | 混合检索，RRF 融合                    | 不套阈值 |
| `search_vector_only()`  | 纯向量；语义相近但用词不同也能找到    | 套阈值   |
| `search_keyword_only()` | 纯 BM25；专有名词、函数名、错误码更准 | 不套阈值 |

> **混合路径为什么不套 `min_similarity` 阈值**：
> 阈值是针对余弦相似度设计的，但关键词路的命中是**字面精确匹配**。
> 查 `std::Vec` 这类专有名词时，字面命中的片段余弦相似度可能只有 0.2，
> 套用阈值会把最精准的命中过滤掉，关键词路等于白做。
> 两路命中本身就是"相关"的证据，质量由 RRF 排名和 `top_k` 截断保证。

#### 用法

```rust
use zephyr::{
    constant::TEXT_EMBEDDING_3_SMALL_MODEL,
    knowledge::knowledge_base::KnowledgeBaseManager,
};

let kb = KnowledgeBaseManager::new("knowledge.db", TEXT_EMBEDDING_3_SMALL_MODEL)?
    .with_chunking(500, 50)
    .with_top_k(5);

// 入库
kb.add_document("Rust 所有权", "https://doc.rust-lang.org/...", "所有权是...").await?;

// 检索
let result = kb.search("Rust 的借用规则是什么", 3).await?;
for hit in &result.hits {
    println!("{:.3} {} — {}", hit.similarity, hit.title, hit.text);
}

// 直接得到可放进 prompt 的上下文
let context = kb.search_and_format("所有权解决什么问题", 2).await?;
```

完整演示：`cargo run --example knowledge_demo`

#### 已知限制

- **向量维度不可变**：`vec0` 虚表的维度在建表时固定，换 embedding 模型或维度需要**重建库**，
  否则写入会被 sqlite-vec 拒绝（`Dimension mismatch`）。`ApiEmbedder::with_dim()` 可显式指定。
- **bigram 的固有代价**：中文按相邻两字切分会引入一些无意义的跨字组合
  （"面积"与"积累"共享"积"），这一点靠 BM25 的 IDF 加权缓解，罕见字的 bigram 权重更高。
- **向量召回是近似的**：`vec0` 用近似最近邻，召回结果可能与暴力检索略有差异，
  追求绝对精确可调用 `search_vector_only()` 走暴力路径。
- **混合路径不套相似度阈值**：这是有意为之（见上文"混合路径为什么不套 `min_similarity` 阈值"），
  代价是混合检索的结果里可能混入相关性一般的片段，依赖 `top_k` 截断控制规模。

### `src/planning/` — 任务规划

极简的任务清单模型，用于让 LLM 在复杂任务中显式维护"待办"：

```rust
pub struct Task { pub content: String, pub status: TaskStatus }

pub enum TaskStatus { Pending, InProgress, Completed }
```

`Display` 实现直接渲染成 Markdown 风格的状态清单：

| 状态         | 渲染           |
| ------------ | -------------- |
| `Pending`    | `[ ] 内容`     |
| `InProgress` | `[>] **内容**` |
| `Completed`  | `[x] ~~内容~~` |

```mermaid
stateDiagram-v2
    [*] --> Pending: create_tasks 初始
    Pending --> InProgress: 模型把某项标记为进行中
    InProgress --> Completed: 该项完成
    Completed --> Pending: 下轮重新生成清单时回退
    Pending --> InProgress

    note right of Completed
        渲染为 [x] ~~内容~~
    end note
```

`CreateTasksTool` 要求模型**每次重新生成整个清单**并更新状态，从而把进度显式暴露在对话历史里。

```mermaid
flowchart LR
    A["LLM 决定下一步"] --> B["调用 create_tasks&#40;tasks[]&#41;"]
    B --> C["CreateTasksArgs 反序列化<br/>&#40;status 枚举校验&#41;"]
    C --> D["create_tasks&#40;&tasks&#41;<br/>渲染成 Markdown 清单"]
    D --> E["返回文本 → 作为 tool result<br/>写入会话历史"]
    E --> F["LLM 看到进度，继续执行"]

    style E fill:#e8f8f0
```

---

### `src/sandbox/` — 代码沙箱

让模型执行真实代码是能力跃迁，也是最大的安全风险。`src/sandbox/` 的做法是**容器隔离 + 宿主桥接**两层。

| 文件           | 职责                                                            |
| -------------- | --------------------------------------------------------------- |
| `config.rs`    | 从环境变量读取开关与路径，`settings_from(get)` 便于测试注入假值 |
| `podman.rs`    | `PodmanSandbox`：拉起容器、执行命令、处理 stdio 协议            |
| `runner.rs`    | 内嵌 `runner.py` 源码，沙箱内常驻进程                           |
| `bridge.rs`    | `SandboxTool` trait、Python stub 生成、宿主侧 dispatch          |
| `workspace.rs` | 工作区路径校验，防止沙箱内路径逃逸                              |

#### 安全默认值

```rust
PodmanConfig {
    memory: "512m",
    cpus: 1.0,
    pids_limit: 256,
    network: NetworkPolicy::Disabled,   // 默认断网
    read_only_rootfs: true,             // 根文件系统只读
    lifetime: Duration::from_secs(300),// 会话最长 5 分钟
    exec_timeout: Duration::from_secs(30),
}
```

#### 宿主桥接

沙箱里的 Python 可以直接调用宿主上的工具。做法是宿主为每个 `SandboxTool` 生成一段 stub 注入沙箱：

```rust
pub fn python_stub(tool: &dyn SandboxTool) -> String {
    format!(
        "def {name}(**kwargs):\n    \"\"\"{desc}\"\"\"\n    return _call_tool(\"{name}\", kwargs)\n"
    )
}
```

```mermaid
sequenceDiagram
    autonumber
    participant PY as 沙箱内 Python
    participant RUN as runner.py
    participant HOST as 宿主 Rust
    participant T as 宿主工具
    PY->>RUN: get_wikipedia_revisions("Rust")
    RUN->>HOST: stdio JSON tool_call
    HOST->>T: WikipediaRevisions::call(args)
    T-->>HOST: Ok(value)
    HOST-->>RUN: stdio JSON result
    RUN-->>PY: 返回值
```

`SandboxTool` 的签名**故意不带 `ExecutionContext`**——沙箱内的代码不能依赖 Agent 状态，这是有意的隔离边界。

#### 开关

`CODE_EXECUTION` 未开启时 `register_code_tools` 直接返回空，工具也不注册，沙箱是完全可选的能力。

`CODE_EXECUTION` 的取值同时决定「是否启用」与「用哪个容器运行时」：

| 值                          | 行为                                                           |
| --------------------------- | -------------------------------------------------------------- |
| 未设置 / `off` / `disabled` | 禁用沙箱                                                       |
| `podman`                    | 用 Podman 跑容器（默认推荐）                                   |
| `docker`                    | 用 Docker 跑容器；`--timeout` 这类 Podman 专属 flag 会自动跳过 |

运行时名字大小写不敏感，且允许首尾空白。解析规则集中在
`src/sandbox/config.rs` 的 `ContainerRuntime::parse`。

---

### `src/multi_agent/` — 多智能体编排

| 文件                     | 职责                                                 |
| ------------------------ | ---------------------------------------------------- |
| `node.rs`                | `AgentNode` trait，统一 Agent 与 Workflow 的节点接口 |
| `workflow/sequential.rs` | 串行流水线，后一个看得到前一个的工作                 |
| `workflow/parallel.rs`   | 并行分叉，各分支基于同一初始状态                     |
| `workflow/loop.rs`       | 循环直到满足停止条件或达到最大轮数                   |

`AgentNode` 的设计使得 `Agent` 和 `Workflow` 可以互相嵌套：

```rust
#[async_trait]
pub trait AgentNode: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str { "" }
    async fn execute(
        &self,
        user_input: Option<String>,
        context: ExecutionContext,
    ) -> anyhow::Result<AgentResult<serde_json::Value>>;
}
```

`user_input = None` 表示"继续"，不再追加新的用户消息——这是 `ParallelWorkflow` 给每个分支喂同一初始上下文的方式。

#### 三种工作流的上下文语义

```mermaid
flowchart TB
    subgraph SEQ["SequentialWorkflow"]
        S1["researcher"] --> S2["writer"] --> S3["editor"]
        S1 -.->|"共享 context<br/>后一个看到前一个"| S2
    end
    subgraph PAR["ParallelWorkflow"]
        P0["初始 context"] --> P1["optimist"]
        P0 --> P2["pessimist"]
        P0 --> P3["realist"]
        P1 --> PM["按 agent 顺序合并事件"]
        P2 --> PM
        P3 --> PM
    end
    subgraph LOOP["LoopWorkflow"]
        L1["writer 起草"] --> L2["reviewer 评分"]
        L2 --> L3{"stop_condition 满足?"}
        L3 -->|否| L1
        L3 -->|是| L4["结束"]
        L3 -->|"达到 max_iterations"| L5["强制结束并告警"]
    end
```

`ParallelWorkflow` 的关键实现是给每个分支一份 **context 副本**：

```rust
let base_len = context.session.events.len();
let results = try_join_all(
    self.agents.iter().map(|agent| agent.execute(None, context.clone())),
).await?;
```

合并时只取各分支**新增**的事件（从 `base_len` 之后开始），避免重复写入初始历史。

`LoopWorkflow` 的停止条件是可插拔的闭包，`max_iterations` 是必填的（为 0 直接报错）：

```rust
pub type StopCondition = Arc<dyn Fn(&AgentResult<serde_json::Value>, usize) -> bool + Send + Sync>;

LoopWorkflow::new(vec![writer, reviewer], 4)
    .with_stop_condition(|result, _iteration| {
        result.output["score"].as_u64().unwrap_or(0) >= 85
    })
```

跑到 `max_iterations` 仍未满足条件时会打 warning 并返回最后一次结果，不会无限循环。

#### 两种协作模式对比

| 模式              | 上下文                     | 控制权           | 典型场景         |
| ----------------- | -------------------------- | ---------------- | ---------------- |
| **Transfer**      | 同一 session，共享全部历史 | 转移后**不返回** | 路由到专业领域   |
| **Agent-as-Tool** | 子代理**全新 session**     | 返回后回到调用方 | 并行调研、子能力 |

---

### `src/skill.rs` — 技能加载

一种"渐进式披露"的提示词技术：只把 `name` 和 `description` 注入系统提示，完整指令由模型自己在沙箱里读取。

```rust
/// A skill: a folder containing a `SKILL.md`. Only `name` and `description` go into the prompt;
/// the full instructions are read on demand, which keeps the prompt small.
pub struct SkillInfo {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}
```

frontmatter 解析只按第一个冒号切分，因此描述里可以包含冒号：

```rust
pub fn parse_frontmatter(content: &str) -> HashMap<String, String> { ... }
```

生成的提示词形如（第一行是 `## Available Skills` 标题）：

```
[标题] Available Skills
Skills are installed at `/skills`. Read the SKILL.md file before using a skill.

- **pdf-merge**: Merge multiple PDF files into one. Use when: the user wants to combine PDFs.

To use a skill:
    cat /skills/<skill-name>/SKILL.md
```

无论装多少技能，注入提示的 token 数都是常数级的。

---

### `src/a2a/` — A2A 协议层

详细说明见 [A2A 协议（Agent2Agent）](#a2a-协议agent2agent)，这里只列文件职责：

| 文件                  | 职责                                                                                           |
| --------------------- | ---------------------------------------------------------------------------------------------- |
| `types.rs` + `types/` | `Task` / `TaskStatus` / `TaskState` / `Message` / `Part` / `Role` / `Artifact` / 流式事件      |
| `error.rs`            | `A2AError`（13 个变体）↔ JSON-RPC 错误码双向映射、`from_rpc` 还原语义                          |
| `jsonrpc.rs`          | `JsonRpcRequest` / `JsonRpcResponse`、方法名常量、服务参数解析与请求校验                       |
| `card.rs` + `card/`   | `AgentCard`、从 `Agent` 自动生成、`securitySchemes` 声明                                       |
| `auth.rs`             | `Authenticator` trait、`BearerTokenAuthenticator`（常量时间比较）                              |
| `task_store/`         | `TaskStore` trait、`SqliteTaskStore`、`InMemoryTaskStore`、`SessionTaskStore`、`TaskLifecycle` |
| `server/`             | `A2AServer` / `A2AServerState` 路由装配、HTTP 端点、任务准备、方法分派、协议↔runtime 桥、SSE   |
| `client/`             | `A2AClient`：`discover` / `send_text` / `send_streaming` / `get_task` / `cancel_task`          |
| `client_tool.rs`      | `A2ATool`：把远端 agent 包装成本地 `Tool`（schema 来自对方 Agent Card）                        |
| `sse.rs`              | SSE 帧解析，服务端与客户端共用同一套规则                                                       |

### `src/app/` — 终端组装层

| 文件                | 职责                                                                                         |
| ------------------- | -------------------------------------------------------------------------------------------- |
| `mod.rs`            | `App`（运行时状态）、`Features`（能力探测结果）、模块入口                                    |
| `builder.rs`        | 按 profile 组装工具箱、agent 树、四个回调、可选能力、A2A 两端                                |
| `profiles.rs`       | `AgentProfile`：名字/描述/步数/默认模型/工具归属；`take_tools` 从共享池搬运工具              |
| `prompts.rs`        | `ROOT_INSTRUCTIONS` / `RESEARCHER_INSTRUCTIONS` / `MATH_INSTRUCTIONS` / `CODER_INSTRUCTIONS` |
| `a2a.rs`            | `A2AConfig::from_env`、`start_server`、`discover_peers`、`attach_peers`                      |
| `input.rs`          | `read_input`：读一行终端输入（`\` 结尾可续行）                                               |
| `turn.rs`           | `run_turn`：回合状态机、工具审批询问与恢复、终端流式输出与答案渲染                           |
| `commands.rs`       | 斜杠命令分发（查询 / 变更 / 控制三类）                                                       |
| `evaluation.rs`     | `Evaluator`：组装采集层 + 回合收尾（Transcript / Outcome → JSONL）                           |
| `gate_writeback.rs` | 把 CI 门禁报告回写成 `EvaluationRecord`，让改进历史与 CI 历史对账                            |
| `runner.rs`         | `run_with_instructions`：整树派生 agent 并替换任意多个 agent 的提示词（试跑用）              |
| `render.rs`         | `styled` 着色、`render_markdown`（termimad）、横幅、`status_text`                            |
| `help.rs`           | `HELP` 常量：`/help` 与 `--help` 的内容                                                      |

---

## 回调机制（Callback）

框架在两个时机提供回调扩展点，均为 `Arc<dyn Trait>`，注册顺序即执行顺序，且**一旦某个回调返回 `Some` 就短路**。

> 早期版本还有第三个扩展点 `BeforeToolCallback`，用于实现"危险工具白名单"。
> 该职责后来由 `Tool::requires_confirmation()` 承担（工具自己声明是否需要审批），
> 回调扩展点只剩下面两个——它们服务的都是"每个请求/每个工具都要经过的横切加工"。

### 两个扩展点

```mermaid
flowchart TD
    subgraph BL["before_llm_callbacks"]
        BL1["签名: &#40;session: &mut Session,<br/>llm_request: &mut LlmRequest&#41;<br/>无返回值，可自由改写 request"]
    end

    subgraph AT["after_tool_callbacks"]
        AT1["签名: &#40;ctx, tool_call,<br/>tool_result: &str&#41; → Option&lt;String&gt;"]
        AT2["Some&#40;str&#41; = 用该文案替换原工具结果"]
        AT3["None = 保留原工具结果"]
    end

    REQ["prepare_llm_request&#40;&#41;"] --> BL1
    BL1 --> LLM["think&#40;&#41; → LLM 请求"]

    LLM --> ACT["act&#40;tool_call&#41;"]
    ACT --> EXEC["tool.execute&#40;&#41;"]
    EXEC --> AT1
    AT1 --> AT2
    AT1 --> AT3

    style BL fill:#f0e8ff
    style AT fill:#e8f8f0
```

### 内置回调一览

| 回调                        | 类型       | 触发条件                                 | 行为                                                                     |
| --------------------------- | ---------- | ---------------------------------------- | ------------------------------------------------------------------------ |
| `StrategyInjectionCallback` | before_llm | 每轮 LLM 请求                            | 按 `agent_name` 注入策略规则到 instructions（不包标签，60 秒缓存）       |
| `MemoryInjectionCallback`   | before_llm | 每轮 LLM 请求                            | 以最近一条 user 消息为 query 检索历史记忆，命中则追加 system instruction |
| `ContextOptimizer`          | before_llm | 每轮 LLM 请求                            | 统计 token，超阈值时做压缩/摘要                                          |
| `SearchCompressor`          | after_tool | 工具名 == `web_search` 且结果长度 ≥ 2000 | 切片后向量检索，压缩为 top-3 相关片段                                    |

### 回调顺序的重要性

`src/app/builder.rs` 的 `Callbacks::decorate` 按固定顺序注册（注册顺序即执行顺序）：

```rust
// 先注册策略注入（指令）→ 它先跑；按当前 agent 名构造，规则落进正确的桶。
agent = agent.with_before_llm_callbacks(strategy_callback_for(agent.name()));
// 再注册记忆注入（参考）。
agent = agent.with_before_llm_callbacks(memory_injection.clone());
// 最后注册上下文压缩 → 它最后跑，统计到前两段注入。
agent
    .with_before_llm_callbacks(optimizer.clone())
    .with_after_tool_callbacks(search_compressor.clone())
```

```mermaid
flowchart LR
    subgraph WRONG["❌ 顺序错误"]
        W1["ContextOptimizer<br/>统计 token&#40;不含记忆&#41;"] --> W2["压缩 / 摘要"]
        W2 --> W3["MemoryInjectionCallback<br/>追加记忆文本"]
        W3 --> W4["最终 token 超出预期阈值"]
    end

    subgraph RIGHT["✅ 顺序正确"]
        R1["MemoryInjectionCallback<br/>追加记忆文本"] --> R2["ContextOptimizer<br/>统计 token&#40;含记忆&#41;"]
        R2 --> R3["压缩 / 摘要"]
        R3 --> R4["最终 token 受控"]
    end

    style WRONG fill:#ffe8ec
    style RIGHT fill:#e8f8f0
```

原因：策略规则与记忆都会往 `instructions` 里追加文本，若先做上下文优化再注入，注入的内容不会被计入优化时的 token 统计，可能导致真实请求体超出预期阈值。策略排在记忆之前，则是因为**指令应先于参考**出现——模型先看到"该怎么做"，再看到"别人怎么做过"。

### 工具审批：`requires_confirmation` + 终端交互

审批不再走 `before_tool` 回调，而是**由工具自己声明**是否需要确认：

```rust
fn requires_confirmation(&self) -> bool {
    true   // 只有会改变外部状态的工具才覆写为 true
}
```

`Tool` trait 的默认值是 `false`——只读工具（calculator、web_search、read_file…）
不需要用户点头，否则终端会变成点不完的弹窗。

会改变外部状态的工具覆写为 `true`：`delete_file`、`execute_python`、`bash_tool`、`upload_file`。

```mermaid
flowchart TD
    A["act_all: tool_call = delete_file"] --> B{"tool.requires_confirmation&#40;&#41;?"}
    B -->|no| Z["直接执行"]
    B -->|yes| C["记 ToolCall 事件<br/>add_pending_tool_call&#40;确认文案&#41;"]
    C --> D["回合挂起<br/>AgentStatus::PendingConfirmation"]
    D --> E["终端打印确认文案<br/>用户 y/n"]
    E --> F{"用户选择"}
    F -->|"y"| G["写入 state&#91;'tool_confirmations'&#93;<br/>重新进入 agent 循环"]
    F -->|"n"| H["ToolResult&#40;Error,<br/>'Tool execution was rejected by user.'&#93;"]

    style G fill:#e8f8f0
    style H fill:#ffe8ec
```

用户拒绝时，模型看到的是一条 `ToolResult` 错误文案，而不是崩溃——
它可以据此调整策略（比如改用别的工具或直接向用户解释）。

**为什么不用 `before_tool` 回调**：审批是**工具自身的属性**，不是横切能力。
回调机制适合"每个工具都要经过的加工"（如压缩结果），而"这个工具危不危险"
是工具自己的事，写成 trait 方法比再引入一个回调点更直接，也少一层间接。

---

## 工具系统

### `Tool` trait

```rust
#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn parameters(&self) -> serde_json::Value;
    async fn execute(&self, args_json: &str, context: &ExecutionContext) -> anyhow::Result<String>;
    fn requires_confirmation(&self) -> bool { false }   // 默认不需确认
    // 默认实现
    fn confirmation_message_template(&self) -> &str;
    fn get_confirmation_message(&self, arguments: &serde_json::Value) -> String;
    fn definition(&self) -> anyhow::Result<ChatCompletionTools>;
}
```

`requires_confirmation()` **默认返回 `false`**——只读工具（calculator、web_search、
read_file…）不需要用户点头，否则终端会变成点不完的弹窗。
只有会改变外部状态的工具才覆写为 `true`：`delete_file`、`execute_python`、
`bash_tool`、`upload_file`。

`definition()` 把 `name` / `description` / `parameters` 打包成 OpenAI 的 `tools` 数组元素；`parameters()` 通常由 `schemars::schema_for!(Args)` 自动生成，无需手写 JSON。

```mermaid
flowchart LR
    subgraph T["Tool 实现"]
        T1["name&#40;&#41;"]
        T2["description&#40;&#41;"]
        T3["parameters&#40;&#41;<br/>schema_for!&#40;Args&#41;"]
        T4["execute&#40;args_json, ctx&#41;"]
        T5["requires_confirmation&#40;&#41;"]
    end

    T1 --> D["definition&#40;&#41;"]
    T2 --> D
    T3 --> D
    D --> DEF["ChatCompletionTools::Function<br/>&#123;name, description, parameters&#125;"]
    DEF --> TOOLS["Agent::tool_definitions&#40;&#41;<br/>→ LLM 的 tools 数组"]

    style T fill:#e8f8f0
    style DEF fill:#f0e8ff
```

### 内置工具清单

| 工具名              | 类型   | 说明                                                                                                 |
| ------------------- | ------ | ---------------------------------------------------------------------------------------------------- |
| `calculator`        | 内置   | 表达式求值                                                                                           |
| `web_search`        | 内置   | Tavily 联网搜索，返回原始文本                                                                        |
| `read_file`         | 内置   | 读取文件，自动识别 txt / csv / spreadsheet / image                                                   |
| `list_files`        | 内置   | 列目录                                                                                               |
| `delete_file`       | 内置   | 删除文件（`requires_confirmation() == true`，走挂起-审批协议）                                       |
| `unzip_file`        | 内置   | 解压 zip                                                                                             |
| `read_media`        | 内置   | 读取 PDF / 图片 / 音频                                                                               |
| `create_tasks`      | 内置   | 维护任务清单（规划）                                                                                 |
| `reflection`        | 内置   | 写下问题分析并声明是否需要重新规划                                                                   |
| `recall_memory`     | 内置   | 工具式记忆检索（与自动注入互补）                                                                     |
| `search_knowledge`  | 可选   | 文档知识库语义检索，返回带来源的原文片段                                                             |
| `add_knowledge`     | 可选   | 把文档写入知识库（切片 + 向量 + 落库）                                                               |
| `final_answer`      | 需显式 | 输出结构化答案（`FinalAnswerTool<T>`）；存在时 `tool_choice` 强制 `Required`。**终端助手不装此工具** |
| `github_stars`      | 内置   | 精确查询 GitHub 仓库 Star 数                                                                         |
| `execute_python`    | 可选   | 沙箱内执行 Python（需 `CODE_EXECUTION=podman` 或 `docker`）                                          |
| `bash_tool`         | 可选   | 沙箱内执行 Shell 命令                                                                                |
| `upload_file`       | 可选   | 上传文件到沙箱（需 `UPLOAD_ROOT`）                                                                   |
| `transfer_to_agent` | 动态   | 请求把控制权交给其他 Agent（按 Agent 树每步生成）                                                    |
| `<MCP 工具>`        | 动态   | 由 MCP Server `list_tools()` 动态注册                                                                |

工具按来源分三类，**对 Agent 完全一致**——都只有 name / description / parameters / execute：

```mermaid
flowchart LR
    subgraph SRC["来源"]
        S1["内置工具<br/>src/tool/"]
        S2["沙箱工具<br/>src/tool/code/"]
        S3["MCP 工具<br/>src/tool/mcp/"]
        S4["Agent 工具<br/>src/tool/agent_tool.rs"]
    end
    SRC --> BOX["ToolBox<br/>具名类型（HashMap 内建）"]
    BOX --> LLM["tools 数组 → LLM"]
```

### `final_answer` 的特殊地位

`final_answer` 是框架的"终局信号"：

- 工具箱中存在它 → `tool_choice = Required`，模型**必须**调用某个工具（不能直接输出文本）
- 一旦 `final_answer` 工具执行成功 → `final_answer_output()` 倒序扫描事件找到它 → `StepResult::Final`
- 有该工具时，最终输出按 JSON 解析为 `T`（如 `TextAnswer { text }` 或 `GaiaOutput`）；否则纯文本包装为 `String`

> **它不在 `build_basic_toolbox()` 里**。`FinalAnswerTool<T>` 是**泛型**的：
> `T` 决定 schema 与解析目标，`T: Serialize + DeserializeOwned + JsonSchema`。
> 框架无法替调用方猜一个 `T`，因此由使用者显式插入——
> `src/bin/gaia.rs` 插 `FinalAnswerTool::<GaiaOutput>`，
> 示例插 `FinalAnswerTool::<TextAnswer>`。
>
> **终端助手刻意不插**：终端要的是自然语言 Markdown 回答，
> 而 `final_answer` 会强制模型把答案包成 `{"text": "..."}`。
> 不插它，`tool_choice` 就是 `Auto`，模型可以直接输出文本。

```mermaid
flowchart TD
    A["工具箱"] --> B{"contains_key&#40;'final_answer'&#41;?"}
    B -->|yes| C["tool_choice = Required<br/>模型必须调用工具"]
    B -->|no| D["tool_choice = Auto<br/>模型可直接输出文本"]

    C --> E["final_answer 执行成功"]
    E --> F["final_answer_output&#40;&#41;<br/>倒序扫描事件找成功结果"]
    F --> G["StepResult::Final&#40;json&#41;"]
    G --> H["serde_json::from_value::&lt;T&gt;&#40;&#41;<br/>→ AgentResult.output"]

    D --> I["模型输出纯 content"]
    I --> J["StepResult::Final&#40;content&#41;"]
    J --> H

    style C fill:#fff4e6
    style G fill:#e8f8f0
```

### `build_toolbox()` 组装流程

```mermaid
flowchart TD
    A(["build_toolbox&#40;&#41;"]) --> B["build_basic_toolbox&#40;&#41;"]
    B --> B1["calculator, web_search, unzip_file,<br/>list_files, delete_file, read_file,<br/>read_media, create_tasks, reflection"]
    B1 --> C["McpClient::connect&#40;&#41;"]
    C --> C1["cargo run --quiet --bin wikipedia_mcp_server<br/>&#40;stdin/stdout 子进程&#41;"]
    C1 --> C2["mcp_client.list_tools&#40;&#41;"]
    C2 --> C3["每个 Tool 包成 McpTool"]
    C3 --> D["按 name&#40;&#41; 收进 ToolBox<br/>（具名类型，键取自 tool.name&#40;&#41;）"]
    B1 --> D

    style C fill:#f0e8ff
    style D fill:#e8f8f0
```

`build_basic_toolbox()` 只装本地工具，**不依赖 MCP**——`src/app/builder.rs` 在 MCP 启动失败时回退到它，保证对话能力不受影响。

沙箱工具走另一条路：`register_code_tools(&mut toolbox)` 在 `CODE_EXECUTION=podman` 或 `docker` 时启动容器并插入 `execute_python` / `bash_tool` / `upload_file`，同时返回一段描述沙箱能力的系统提示文本。

`src/app/builder.rs` 在 `build_toolbox()` 之后按 Agent 角色挂载依赖外部状态的工具：

| 工具               | 挂载位置               | 依赖                        |
| ------------------ | ---------------------- | --------------------------- |
| `recall_memory`    | 全部 4 个 agent        | `Arc<TaskMemoryManager>`    |
| `search_knowledge` | assistant + researcher | `Arc<KnowledgeBaseManager>` |
| `add_knowledge`    | 仅 assistant           | `Arc<KnowledgeBaseManager>` |

> **`final_answer` 不在终端工具箱里**。它是**结构化输出**工具
> （`FinalAnswerTool<T>`，泛型参数是答案类型），主要用于 GAIA 评测
> （`GaiaOutput`）与示例（`TextAnswer`）。终端助手的答案直接取模型的
> `content` 文本，因此终端走的是 `tool_choice = Auto` 而非 `Required`——
> 这正是终端能自然输出 Markdown 回答、而不是被迫包一层 JSON 的原因。

知识库工具同理，依赖 `Arc<KnowledgeBaseManager>`，由 `add_knowledge_tools()` 按 Agent 角色分别挂载：

| Agent        | 挂载的知识库工具                     | 理由                                          |
| ------------ | ------------------------------------ | --------------------------------------------- |
| assistant    | `search_knowledge` + `add_knowledge` | 根助手负责统一管理资料，避免多 Agent 重复写入 |
| researcher   | `search_knowledge`                   | 负责查资料的专家，只读                        |
| math / coder | 无                                   | 与资料检索无关                                |

### MCP 动态工具

```mermaid
sequenceDiagram
    autonumber
    participant A as Agent
    participant L as LLM
    participant MT as McpTool
    participant MC as McpClient
    participant S as wikipedia_mcp_server

    A->>A: build_toolbox&#40;&#41; → McpClient::connect&#40;&#41;
    A->>MC: spawn 子进程
    MC->>S: rmcp 握手
    A->>MC: list_tools&#40;&#41;
    MC->>S: tools/list
    S-->>MC: Tool 列表
    MC-->>A: Vec of rmcp Tool
    A->>A: 每个包成 McpTool 放进 ToolBox

    Note over A,S: ——— 运行期 ———

    A->>L: think&#40;&#41;，tools 含 MCP 工具
    L-->>A: tool_calls&#40;get_wikipedia_page&#41;
    A->>MT: McpTool::execute&#40;args_json, ctx&#41;
    MT->>MC: call_tool&#40;name, arguments&#41;
    MC->>S: tools/call
    S-->>MC: content 内容块
    MC->>MC: 过滤 text 块并 join&#40;'\\n'&#41;
    MC-->>MT: String
    MT-->>A: 工具结果字符串
    A->>A: 记 ToolResult 事件
```

---

## A2A 协议（Agent2Agent）

本项目实现了 [A2A 协议](https://a2a-protocol.org) 的 **JSON-RPC over HTTP** 绑定，让 Agent 既能作为 A2A **服务端**被外部系统发现和调用，也能作为 A2A **客户端**去调用远端的 Agent。

### A2A 与 MCP 的分工

这是两个最容易混淆的概念，本项目里两者并存：

|            | MCP                  | A2A                               |
| ---------- | -------------------- | --------------------------------- |
| 解决什么   | Agent 怎么调**工具** | Agent 怎么和**另一个 Agent** 对话 |
| 对端是什么 | 被动的函数（无状态） | 自主体（有自己的模型与工具）      |
| 能力描述   | 工具的 JSON Schema   | Agent Card 里的 **Skill**         |
| 传输       | stdio / HTTP         | HTTP + JSON-RPC（SSE 流式）       |
| 本项目模块 | `src/tool/mcp/`      | `src/a2a/`                        |

类比：MCP 是 Agent 调用**函数**；A2A 是 Agent 调用**同事**（同事会自己判断、可能多轮沟通）。

### 端到端流程

```
  服务端 A                                      客户端 B
  ────────                                      ────────
  GET /.well-known/agent-card.json  ◄────────────┤  discover()
        │                                        │
        └──► AgentCard{name, description,        │
             skills[], capabilities,              │
             supportedInterfaces[]}               │
                                                 │
  POST /rpc  {method:"SendMessage"}  ◄───────────┤  send_text()
        │                                        │
        ├──▶ Agent::run_in_context()             │
        │                                        │
        └──► {result:{task:{status, artifacts}}}  │
                                                 │
  POST /rpc  {method:"GetTask"}      ◄───────────┤  get_task()
        └──► {result:{task:{...}}}               │
```

### 快速上手

服务端：

```rust
use zephyr::a2a::server::A2AServer;

let agent = std::sync::Arc::new(Agent::new(model, instructions, toolbox));
// rpc_url 必须是可直接调用的 JSON-RPC 端点（规范要求卡片里就是这个地址）
let server = A2AServer::from_agent(agent, "http://127.0.0.1:8080/rpc", "0.1.0")?;
server.serve("127.0.0.1:8080".parse()?).await?;
```

客户端：

```rust
use zephyr::a2a::client::A2AClient;

let client = A2AClient::discover("http://127.0.0.1:8080").await?;
let task = client.send_text("用一句话解释什么是 TCP 三次握手").await?;
```

把远端 A2A Agent 变成本地工具（与 `AgentTool` 的进程内调用并列）：

```rust
use zephyr::a2a::client_tool::A2ATool;

let tool = A2ATool::new(A2AClient::discover("http://remote:8080").await?);
toolbox.insert("expert".to_owned(), Box::new(tool));
```

### 规范一致性

实现严格遵循 A2A 规范 v1.0 的关键约束：

| 规范条目          | 实现                                                                      |
| ----------------- | ------------------------------------------------------------------------- |
| 5.5 JSON 字段命名 | 全部 **camelCase**（`contextId` / `messageId` / `defaultInputModes`）     |
| 5.5 枚举值        | **SCREAMING_SNAKE_CASE**（`TASK_STATE_WORKING` / `ROLE_USER`）            |
| 5.6.1 时间戳      | ISO 8601 UTC 毫秒精度（`2026-01-01T00:00:00.000Z`）                       |
| 4.1.6 Part        | OneOf：`text` / `raw` / `url` / `data` 只允许一个（用枚举建模守住不变量） |
| 3.3.4 能力校验    | 未声明 `streaming` 时流式操作返回 `UnsupportedOperationError`（`-32004`） |
| 3.2.4 历史长度    | `historyLength` 的三态语义（不限 / 0 / n）                                |
| 5.4 错误码        | 9 个 A2A 错误到 JSON-RPC 错误码的完整映射，跨进程传输后语义不丢失         |
| 8.2 / 14.3 发现   | `/.well-known/agent-card.json`                                            |
| 9.2 服务参数      | `A2A-Version` / `A2A-Extensions` 通过 HTTP 头传递                         |
| 9.4.2 流式        | SSE（`text/event-stream`），每事件是一个完整 JSON-RPC 信封                |

### 与项目既有能力的关系

```
  Agent（进程内）                Agent（远程）
  ──────────────                ──────────────
  AgentTree / 父子关系           Agent Card / Skill
  AgentTool（进程内委派）        A2ATool（跨进程委派）
  Session（对话上下文）          Task + contextId（跨请求生命周期）
  transfer_to_agent（交接）      SendMessage（远程调用）
```

A2A 的 `contextId` 复用项目的 `Session.session_id`，因此同一个上下文下的多轮消息天然共享对话历史——客户端会自动记住服务端分配的 `contextId` 并在下一轮带回。

### 模块结构

```
src/a2a/
├── types.rs                     # 数据模型入口
├── types/
│   ├── message.rs               # Message / Part / Role
│   ├── task.rs                  # Task / TaskStatus / TaskState
│   └── stream.rs                # 流式事件类型
├── error.rs                     # A2A 错误 → JSON-RPC 错误码映射
├── jsonrpc.rs                   # JSON-RPC 2.0 信封 + 方法名常量 + 请求校验
├── card.rs                      # Agent Card（自描述清单）
├── card/
│   ├── interface.rs             # AgentInterface / Capabilities / Provider
│   ├── skill.rs                 # AgentSkill + 鉴权方案声明
│   └── build.rs                 # 从项目 Agent 生成 skill 的映射
├── auth.rs                      # HTTP Bearer Token 鉴权
├── task_store/                  # 任务存储与状态机
│   ├── mod.rs                   # TaskStore trait + 公开导出
│   ├── memory.rs                # InMemoryTaskStore
│   ├── sqlite.rs                # SqliteTaskStore（持久化）
│   ├── session.rs               # SessionTaskStore（复用 SessionManager）
│   └── lifecycle.rs             # 状态机 + 历史裁剪 + 产物拼接（纯函数）
├── server/                      # 服务端
│   ├── mod.rs                   # A2AServer / A2AServerState + 路由装配
│   ├── handlers.rs              # HTTP 端点与鉴权
│   ├── task.rs                  # 任务校验 / 定位 / 合并（阻塞与流式共用）
│   ├── dispatch.rs              # 方法分派
│   ├── executor.rs              # 协议 ↔ runtime 桥
│   └── streaming.rs             # SSE 响应
├── client/                      # 客户端
│   ├── mod.rs                   # A2AClient + 调用原语
│   ├── discovery.rs             # Agent Card 发现
│   ├── messaging.rs             # 发消息（阻塞 / 流式）
│   └── tasks.rs                 # 查询 / 列表 / 取消 / 扩展卡片
├── client_tool.rs               # 把远端 A2A agent 包装成本地 Tool
└── sse.rs                       # SSE 解析（服务端/客户端共用）
```

### 支持的 JSON-RPC 方法

| 方法                   | 说明                                                         | 流式 |
| ---------------------- | ------------------------------------------------------------ | ---- |
| `SendMessage`          | 阻塞执行 agent；`returnImmediately` 时后台执行并立即返回任务 | 否   |
| `SendStreamingMessage` | 发消息并以 SSE 推送状态与产物                                | 是   |
| `GetTask`              | 按任务 id 查询状态与产物                                     | 否   |
| `ListTasks`            | 按 `contextId` / 状态列出任务                                | 否   |
| `CancelTask`           | 触发取消信号并置为 `Canceled`，中止执行中的 LLM/工具         | 否   |
| `SubscribeToTask`      | 订阅已有任务的流式更新（暂未实现，返回 `-32004`）            | 否   |
| `GetExtendedAgentCard` | 返回扩展版 Agent Card                                        | 否   |

方法名用 **PascalCase**（JSON-RPC 绑定规范的要求），不是 REST 风格的 `send-message`。

### 鉴权

服务端可开启 HTTP Bearer Token 鉴权：

```bash
export ZEPHYR_A2A_TOKEN=secret
```

客户端相应地带上凭据：

```rust
let client = A2AClient::discover_with_auth("http://127.0.0.1:8899", "secret").await?;
```

鉴权行为：

| 请求                                | 结果                    |
| ----------------------------------- | ----------------------- |
| `GET /.well-known/agent-card.json`  | **200**（卡片始终公开） |
| `POST /rpc` 无 `Authorization` 头   | 401 + `-32010`          |
| `POST /rpc` 错误的 token            | 401 + `-32010`          |
| `POST /rpc` 非 `Bearer` 前缀        | 401 + `-32010`          |
| `POST /rpc` 正确的 `Bearer <token>` | 200，正常执行 agent     |

两个设计取舍：

- **Agent Card 始终公开**。客户端要先拿到卡片才知道该用什么凭据（`securitySchemes` 就在卡片里）。若卡片也要鉴权，客户端就陷入"不知道要发什么头"的死结。因此只保护 `/rpc`。
- **常量时间比较**。token 比对用 `subtle` crate 的常量时间算法，避免通过响应耗时侧信道逐字节猜测密钥。

### 与终端应用的集成

`src/app/a2a.rs` 把 A2A 接入终端应用，两个方向都是**可选能力**（任一环节失败只打印 warning，不影响主对话）：

```mermaid
flowchart LR
    ENV["环境变量<br/>ZEPHYR_A2A_*"] --> CFG["A2AConfig::from_env&#40;&#41;"]
    CFG --> PEER["discover_peers&#40;&#41;<br/>启动时发现远端"]
    CFG --> SRV["start_server&#40;&#41;<br/>对外暴露根助手"]
    PEER --> ATT["attach_peers&#40;&#41;<br/>包装成 A2ATool 挂进工具箱"]
    ATT --> TOOLBOX["根助手工具箱"]
    TOOLBOX --> ROOT["assistant agent"]
    SRV --> ROOT
```

关键约束：**peer 发现必须早于 agent 构造**。工具箱是 `Arc<HashMap>`，agent 一旦建好，工具就固定了，没法再往里塞远端 agent 工具。

远端 agent 的工具名取自对方 Agent Card 的 `name`，但**必须去重**：远端 agent 可能与本地 agent 同名（本项目根助手就叫 `assistant`），多个 peer 之间也可能同名。冲突时追加 `-2`、`-3` 后缀，且**不覆盖**已有工具——覆盖会让某个远端 agent 凭空消失，极难排查。

一次性模式（`cargo run -- "问题"`）**不启动** A2A 服务端：进程马上就要退出，服务端来不及被任何人调用，只是白占一个端口。但 peer 接入不受影响——那是为了让本次回答能跨进程委派。`/a2a` 命令会如实区分"未启动"与"一次性模式不启动"。

### 演示

四个示例，分别回答不同的问题：

| 示例         | 角色                          | 回答什么问题                                 |
| ------------ | ----------------------------- | -------------------------------------------- |
| `a2a_demo`   | 客户端 + 服务端在同一进程     | A2A 协议实现本身是否正确                     |
| `a2a_serve`  | 只做服务端，复用完整 agent 树 | 本系统的 agent runtime 在 A2A 下能否正常工作 |
| `a2a_client` | 纯外部客户端                  | 外部第三方系统能否真的把活儿派给本项目       |
| `a2a_auth`   | 鉴权端到端                    | 开启 Bearer Token 后各条路径的行为是否正确   |

```bash
cargo run --example a2a_demo
cargo run --example a2a_serve     # 另开终端
cargo run --example a2a_client
cargo run --example a2a_auth
```

`a2a_demo` 覆盖：Agent Card 发现 → 阻塞式 `SendMessage` → 多轮对话（自动续用 contextId）→ SSE 流式 → 远端 Agent 作为本地工具被委派 → `GetTask` / `ListTasks` / `CancelTask`。

`a2a_serve` 复用与 `src/main.rs` 一致的完整 agent 树（assistant / researcher / math / coder），因此凡是经过 A2A 路径的执行都会真实走一遍 runtime——包括 agent 树转移、工具调用、上下文优化、长期记忆注入。

---

## 终端应用组装层

`src/app/` 是终端应用的**组装层**。`src/main.rs` 只负责**进程的生命周期**：

```text
  解析参数 ──▶ 组装应用 ──▶ REPL 循环 ──▶ 退出
```

具体逻辑按职责拆进 `src/app/`：

| 文件            | 职责                                        |
| --------------- | ------------------------------------------- |
| `mod.rs`        | `App` / `Features` 数据结构，模块入口       |
| `builder.rs`    | 组装工具箱、agent 树、可选能力              |
| `prompts.rs`    | 各 agent 的系统提示词                       |
| `a2a.rs`        | A2A 配置、服务端启动、远端 peer 发现        |
| `input.rs`      | 终端输入读取                                |
| `turn.rs`       | 执行一个用户回合（含工具审批）              |
| `commands.rs`   | 斜杠命令处理                                |
| `evaluation.rs` | 采集层组装 + 回合收尾（Transcript/Outcome） |
| `render.rs`     | 终端渲染（颜色 / Markdown / 横幅）          |
| `help.rs`       | 帮助文本                                    |

### 组装顺序（顺序不可随意调换）

```text
  1. 工具箱         ── MCP 连接失败则回退到本地工具
  2. 可选能力       ── 记忆库 / 知识库（失败只 warning）
  3. 工具再分配     ── calculator → math，web_search → researcher
  4. A2A peer 发现  ── 必须早于 agent 构造（工具箱建好就固定了）
  5. 采集层         ── 必须早于 agent 构造（观测器建好就固定了）
  6. agent 树       ── researcher / math / coder → assistant
  7. A2A 服务端     ── 一次性模式跳过
```

> **第 4、5 步的顺序不是随意的**：agent 的工具箱与观测器都是**构造时固定**的字段。
> 晚一步注入，工具会凭空消失（远端 peer 工具）、span 会全部消失（`NullObserver`），
> 而且**编译与测试都不会报错**。

### 失败策略

除了"工具箱完全不可用"之外，所有可选能力的初始化失败都只打印 warning：

```text
  MCP 起不来      → warning + 回退 build_basic_toolbox&#40;&#41;
  记忆库建不起来  → warning + 关闭 recall_memory
  知识库建不起来  → warning + 关闭知识库工具
  沙箱不可用      → warning + 关闭代码执行，保留对话
  A2A peer 不可达 → warning + 其余 peer 照常接入
  A2A 服务端起不来 → warning + 对话不受影响
```

一个 agent 框架不该因为记忆库建不起来就整个不能用。

### 一个回合的状态机

```
  用户输入
      │
      ▼
  run_in_context&#40;&#41;
      │
      ├── Complete ──────────────▶ 打印答案，保存会话，结束
      │
      ├── PendingConfirmation ───▶ 询问用户 → 写确认结果 → 继续跑
      │        ▲                          │
      │        └──────────────────────────┘
      │
      └── Error ─────────────────▶ 中断
```

审批轮次上限为 5，防止"确认一次又请求一次"的无限循环把会话卡死。

---

## 长期记忆系统

记忆是本项目区别于通用 Agent 框架的重点：Agent 每完成一次任务，会把**解题过程**沉淀为结构化记忆，下次遇到相似问题时自动注入。

### 整体流程

```mermaid
flowchart TD
    subgraph SAVE["写入路径 memory_manager.save&#40;&events&#41;"]
        S0(["events"]) --> S1["① format_execution_history&#40;&#41;<br/>压成纯文本<br/>&#40;Tool Result 截断 500 字符&#41;"]
        S1 --> S2["② extract_memory&#40;history&#41;<br/>LLM 结构化输出 ask::&lt;TaskMemory&gt;"]
        S2 --> S3{"成功?"}
        S3 -->|no| SX1["warn 日志 → Ok&#40;None&#41;"]
        S3 -->|yes| S4["③ embed_text&#40;'Task: ' + task_summary&#41;"]
        S4 --> S5{"成功?"}
        S5 -->|no| SX2["warn 日志 → Ok&#40;None&#41;"]
        S5 -->|yes| S6["④ store.query&#40;embedding, TOP_K=3&#41;<br/>过滤 similarity ≥ 0.8"]
        S6 --> S7{"候选非空?"}
        S7 -->|no| S9
        S7 -->|yes| S8["⑤ is_duplicate&#40;new, candidates&#41;<br/>LLM 判断 ADD / SKIP"]
        S8 --> S8A{"判为重复?"}
        S8A -->|yes| SX3["Ok&#40;None&#41; 跳过存储"]
        S8A -->|no| S9
        S9["⑥ store.add&#40;uuid, memory, embedding&#41;<br/>SQLite INSERT"]
        S9 --> S10(["Ok&#40;Some&#40;memory_id&#41;&#41;"])
    end

    subgraph SEARCH["读取路径 memory_manager.search&#40;query, top_k&#41;"]
        Q0(["query"]) --> Q1["embed_text&#40;query&#41;"]
        Q1 --> Q2["store.query&#40;embedding, top_k&#41;<br/>全表扫描 + 余弦相似度 + 排序截断"]
        Q2 --> Q3["过滤 similarity ≥ 0.5"]
        Q3 --> Q4(["Vec&lt;TaskMemory&gt;"])
    end

    style SX1 fill:#ffe8ec
    style SX2 fill:#ffe8ec
    style SX3 fill:#ffe8ec
    style S10 fill:#e8f8f0
    style Q4 fill:#e8f8f0
```

### 记忆闭环时序

```mermaid
sequenceDiagram
    autonumber
    participant U as 用户
    participant A as Agent
    participant M as TaskMemoryManager
    participant L as LLM
    participant E as Embedding API
    participant D as SQLite

    Note over U,D: ——— 阶段一：写入 ———

    U->>A: run&#40;"圆的直径 10cm,面积?"&#41;
    A->>L: think&#40;&#41;
    L-->>A: tool_calls&#40;calculator&#41;
    A->>A: calculator → 78.5
    A-->>U: AgentResult&#40;TextAnswer&#41;

    U->>A: 追加家长反馈事件&#40;"答对了,方法 πr²"&#41;
    U->>M: save&#40;&events&#41;
    M->>M: format_execution_history&#40;events&#41;
    M->>L: ask::TaskMemory&#40;抽取提示词&#41;
    L-->>M: TaskMemory&#40;summary, approach,<br/>final_answer=78.5, is_correct=true&#41;
    M->>E: embed_text&#40;"Task: 圆的面积"&#41;
    E-->>M: embedding
    M->>D: query&#40;embedding, 3&#41; 取近邻
    D-->>M: 近邻记忆
    M->>L: ask::DuplicateCheckResult&#40;查重提示词&#41;
    L-->>M: ADD
    M->>D: INSERT task_memories
    M-->>U: Some&#40;memory_id&#41;

    Note over U,D: ——— 阶段二：直接检索验证 ———

    U->>M: search&#40;"半径 3cm 的圆面积", 3&#41;
    M->>E: embed_text&#40;query&#41;
    M->>D: query&#40;embedding, 3&#41;
    D-->>M: 命中 1 条
    M-->>U: Vec of TaskMemory

    Note over U,D: ——— 阶段三：新会话自动注入 ———

    U->>A: run&#40;"圆的直径 20cm,面积?"&#41; 新 session_id
    A->>M: MemoryInjectionCallback.before_llm_call
    M->>E: embed_text&#40;最近 user 消息&#41;
    M->>D: query&#40;embedding, 3&#41;
    D-->>M: 命中历史经验
    M-->>A: 格式化记忆文本
    A->>A: append_instruction&#40;"PAST_EXPERIENCES 块"&#41;
    A->>L: think&#40;&#41; 带历史经验的请求
    L-->>A: 参考"先除以 2 求半径"的方法
    A-->>U: AgentResult&#40;正确答案&#41;
```

### 两种记忆使用方式对比

```mermaid
flowchart LR
    subgraph AUTO["自动注入 MemoryInjectionCallback"]
        A1["每轮 LLM 请求自动执行"] --> A2["LLM 不可见<br/>&#40;不进 ToolBox&#41;"]
        A2 --> A3["内容进 system instruction"]
    end

    subgraph TOOL["工具式召回 RecallMemoryTool"]
        T1["LLM 主动调用 recall_memory"] --> T2["LLM 可见<br/>&#40;是 ToolBox 一员&#41;"]
        T2 --> T3["返回文本作为 tool result"]
    end

    MGR[("共享<br/>Arc&lt;TaskMemoryManager&gt;")]
    FMT["共享格式化逻辑<br/>format_memories&#40;&#41;"]

    AUTO --- MGR
    TOOL --- MGR
    AUTO --- FMT
    TOOL --- FMT

    style AUTO fill:#f0e8ff
    style TOOL fill:#e8f8f0
```

### 数据结构

```mermaid
classDiagram
    class TaskMemory {
        +String task_summary
        +String approach
        +String final_answer
        +bool is_correct
        +Option~String~ error_analysis
        +to_embedding_text() String
    }

    class DuplicateCheckResult {
        +MemoryDecision decision
        +String reason
        +is_duplicate() bool
    }

    class MemoryDecision {
        <<enumeration>>
        ADD
        SKIP
    }

    class TaskMemoryStore {
        -Mutex~Connection~ conn
        +open(path) TaskMemoryStore
        +init_schema(conn)
        +add(id, memory, embedding)
        +query(query_embedding, top_k) Vec~(f32, TaskMemory)~
    }

    class TaskMemoryManager {
        -TaskMemoryStore store
        -String chat_model
        -String embedding_model
        +save(events) Option~String~
        +search(query, top_k) Vec~TaskMemory~
        -extract_memory(history) TaskMemory
        -is_duplicate(new, existing) bool
        -format_execution_history(events) String
        -render_for_dedup(mem) String
    }

    TaskMemoryManager --> TaskMemoryStore : 组合
    TaskMemoryManager --> TaskMemory : 产出
    DuplicateCheckResult --> MemoryDecision : 组合
```

```rust
pub struct TaskMemory {
    pub task_summary: String,        // 问题摘要（中性描述，不含结果）
    pub approach: String,            // 实际使用的方法/公式/工具
    pub final_answer: String,        // 最终答案
    pub is_correct: bool,            // 是否正确（即使事后被纠正也算 false）
    pub error_analysis: Option<String>, // 错误时必须非空
}
```

### SQLite 表结构

表名 `task_memories`：

| 列               | 类型             | 说明                   |
| ---------------- | ---------------- | ---------------------- |
| `id`             | TEXT PK          | uuid v4                |
| `task_summary`   | TEXT NOT NULL    | 问题摘要               |
| `approach`       | TEXT NOT NULL    | 方法                   |
| `final_answer`   | TEXT NOT NULL    | 答案                   |
| `is_correct`     | INTEGER NOT NULL | 0/1                    |
| `error_analysis` | TEXT             | 错误分析               |
| `embedding_text` | TEXT NOT NULL    | 参与 embedding 的文本  |
| `embedding`      | TEXT NOT NULL    | JSON 序列化的 f32 向量 |
| `created_at`     | INTEGER NOT NULL | Unix 时间戳            |

> 当前实现是**全表扫描 + 内存计算余弦相似度**，数据量大时应换成向量索引（如 HNSW / sqlite-vec）。

### 关键阈值常量

```rust
const DUPLICATE_CANDIDATE_THRESHOLD: f32 = 0.8;  // 低于此相似度不查重，直接存
const SEARCH_MIN_SIMILARITY: f32 = 0.5;          // 低于此相似度不返回，避免污染上下文
const DUPLICATE_CHECK_TOP_K: usize = 3;          // 查重时最多取多少条近邻
const TOOL_RESULT_PREVIEW_CHARS: usize = 500;    // 工具结果在历史里最多保留字符数
```

### 查重语义

`DUPLICATE_CHECK_PROMPT` 定义的判重标准：

- 同一问题 + 不同方法 **或** 不同结果 → 算**新信息**（ADD）
- 同一问题 + 相同方法 + 相同结果 → 算**重复**（SKIP）

由于判重标准包含"相同结果"，传给 LLM 的比较文本必须带上 `final_answer`：

```rust
fn render_for_dedup(mem: &TaskMemory) -> String {
    format!(
        "task_summary: {}, approach: {}, final_answer: {}, is_correct: {}",
        mem.task_summary, mem.approach, mem.final_answer, mem.is_correct
    )
}
```

查重失败时**默认返回 false（继续存储）** —— 记忆是辅助功能，宁可多存也不要因一次 LLM 抖动丢掉经验。

### 自动注入的缓存机制

`MemoryInjectionCallback` 内部有一个 `Mutex<Option<CachedRecall>>`：

```
每轮请求 → 取最近一条 user 消息作为 query
   │
   ├─ 缓存命中（同 query）→ 直接复用文本，不重复 embedding
   ├─ 未命中 → search(query, top_k=3)
   │     ├─ 命中 → 缓存 (query, Some(text))
   │     ├─ 空结果 → 缓存 (query, None)（避免反复空检索）
   │     └─ 出错 → 不缓存，下一步重试
   ▼
注入的 instruction：
  以下是过去解决类似问题的记录:
  <PAST_EXPERIENCES> ... </PAST_EXPERIENCES>
  请参考成功的方法,避免重复失败的尝试。
```

> 由于 `MutexGuard` 不能跨 `.await` 持有，代码把"查缓存"和"写缓存"拆成两个独立函数。
> 注入内容只存在于当次的 `LlmRequest`（每步重建），所以每步都要重新注入。

### 策略规则记忆（事实之外的第二类记忆）

任务事实回答「**这次做了什么**」，策略规则回答「**下次该怎么做**」。两者语义不同，
存储、治理与注入方式也不同：

|          | 任务事实（`TaskMemoryManager`） | 策略规则（`StrategyRuleManager`）      |
| -------- | ------------------------------- | -------------------------------------- |
| 提取内容 | 问题、方法、答案、对错          | 可复用的行为指引                       |
| 冲突处理 | 相同则跳过                      | **判优**：Add / Skip / Update / Delete |
| 注入形态 | `<PAST_EXPERIENCES>` 参考片段   | instructions 行为指引（**不包标签**）  |
| 淘汰     | 无                              | TTL 90 天 + 上限 50 条，超量淘汰最旧   |

**规则不包标签**的原因：包起来模型会把它当成"别人的做法"，而不是"我要遵守的规则"。
**规则必须更严治理**的原因：事实过时只是"参考错了"，规则过时是"行为错了"。

四态更新语义：

| 决策     | 含义             | 对旧规则                                         |
| -------- | ---------------- | ------------------------------------------------ |
| `Add`    | 新增             | —                                                |
| `Skip`   | 已有相同规则     | 不变                                             |
| `Update` | 新规则取代旧规则 | 标记 `superseded_by`，**不删除**（保留演化历史） |
| `Delete` | 旧规则已过时     | 彻底移除                                         |

- 只有相似度 ≥ `0.7` 的旧规则才会交给 LLM 判优；更低相似度大概率讲的是别的事。
- 判优失败按 `Add` 处理（保守）：跳过会让新规则永远进不来，覆盖可能误删正确旧规则。
- 规则检索**不用 sqlite-vec 的 ANN**——规则有 50 条上限，全量算余弦成本可忽略，
  而近似排序可能漏掉卡在阈值边界的那条。
- `created_at` 用**毫秒**精度：秒级精度下同批规则时间戳相同，淘汰顺序会变得不确定。
- 注入走 `StrategyInjectionCallback`，按 `agent_name` 分桶、带 60 秒缓存；
  加载失败**不缓存**，下一步重试。

## 文档知识库（RAG）

`src/memory/` 存的是**解题经验**，`src/knowledge/` 存的是**原始文档**。后者补上了项目里缺失的一环：把外部资料（技术文档、笔记、网页）建成可检索的向量库。

### 与检索层的关系

`src/search/` 提供的是**检索原语**，没有存储层：

```text
vector_search(query, chunks, top_k)
  → 把 chunks 全部重新 embedding  ← 每次检索都重算，且受单批 10 条限制
  → 算余弦相似度排序
```

`src/knowledge/` 在这之上加了**落库**与**混合检索**：

```text
add_document(title, source, content)
  → chunking_with_offsets()      切片，带原文偏移
  → Embedder::embed()            分批调用 embedding 接口
  → SQLite 写入 documents + chunks
  → 触发器自动同步 vec0 向量索引 + FTS5 关键词索引

search(query, top_k)              ← 默认：混合检索
  ├─ 向量路：vec0 近似最近邻，O(log N)
  ├─ 关键词路：FTS5 BM25 倒排索引
  └─ RRF 融合 → SearchResult
```

### 三个已解决的问题

**1. 全表扫描 + 内存算余弦** → 改为 **sqlite-vec 的 `vec0` 虚表**

向量存进 `vec0` 虚表，它自己维护近似最近邻索引，查询约 O(log N)，
距离由 C 扩展计算，省掉逐条反序列化。降级路径 `search_vector_only()` 仍保留全表扫描，
但只在索引不可用时使用。

**2. 只有向量召回，没有关键词召回** → 补上 **FTS5 + BM25**

SQLite 内置 FTS5 虚表提供倒排索引与 BM25 排序。为解决中文分词，
自研 `tokenizer.rs`：中文切 bigram、英文保留整词，token 用双引号包裹防止 FTS5 语法注入。
查询侧用 OR 语义（bigram 切分后 AND 会导致完全召回不到），BM25 负责重排。

两路结果用 **RRF** 融合 —— 只用排名不用分数，规避余弦相似度与 BM25 分数的量纲差异。

**3. 同 id 重复入库残留旧切片** → 改为**幂等入库**

`add_document_with_id()` 现在先 `replace_chunks()` 删除该文档的旧切片再写新切片。
触发器保证向量索引与 FTS 索引同步清理。空内容重新入库也会清掉旧切片。

### 设计要点

**标题参与 embedding**：同一段文字在不同文档里语义可能完全不同，把标题拼进向量文本能让"讲 Rust 的文档"和"讲 Python 的文档"区分开。

**切片保留原文偏移**：`chunking_with_offsets()` 在 `fixed_length_chunking()` 之外额外返回 `start_offset`，命中后可以回到原文定位，为将来的"命中片段前后扩 N 字符"留出空间。

**Embedder 可替换**：`Embedder` trait 抽象出向量化，让单元测试能注入 `FakeEmbedder` 离线跑，将来换本地模型也不必改动检索链路。

**标题/来源随命中返回**：`SearchHit` 带 `title` / `source`，格式化进 prompt 后模型既知道出处，也能判断可信度。

**混合路径不套相似度阈值**：阈值是针对余弦相似度设计的，但关键词路命中是字面精确匹配 ——
查 `std::Vec` 这类专有名词时，字面命中的片段余弦相似度可能只有 0.2，
套用阈值会把最精准的命中误杀。两路命中本身就是"相关"的证据，质量由 RRF 排名保证。

### 用法

```rust
use zephyr::{
    constant::TEXT_EMBEDDING_3_SMALL_MODEL,
    knowledge::knowledge_base::KnowledgeBaseManager,
};

let kb = KnowledgeBaseManager::new("knowledge.db", TEXT_EMBEDDING_3_SMALL_MODEL)?
    .with_chunking(500, 50)
    .with_top_k(5);

kb.add_document("Rust 所有权", "https://doc.rust-lang.org/...", "所有权是...").await?;

let result = kb.search("Rust 的借用规则是什么", 3).await?;
let context = result.format();   // 直接拼进 prompt

// 也可以只走某一路
let vec_only = kb.search_vector_only("借用规则", 3).await?;
let kw_only  = kb.search_keyword_only("std::Vec", 3).await?;
```

> **建库时的维度**：`vec0` 虚表的向量维度在建表时固定，
> 必须与 embedding 模型输出一致（`text-embedding-v3` 是 1024 维）。
> 换模型换维度需要**重建库**，否则写入会被 sqlite-vec 拒绝。

### 作为 Agent 工具

`src/tool/knowledge_tool.rs` 把知识库包装成两个工具，让 Agent 自己决定何时检索：

| 工具               | 作用                            | 挂载位置                  |
| ------------------ | ------------------------------- | ------------------------- |
| `search_knowledge` | 混合检索，返回带标题/来源的片段 | assistant、researcher     |
| `add_knowledge`    | 文档入库（切片 + 向量 + 落库）  | assistant（统一管理资料） |

```rust
use zephyr::tool::knowledge_tool::{AddKnowledgeTool, SearchKnowledgeTool};

toolbox.insert(
    "search_knowledge".to_owned(),
    Box::new(SearchKnowledgeTool::new(kb.clone())),
);
```

`search_knowledge` 的 `top_k` 会被夹到 `[1, 20]`——LLM 可能给出离谱的值，不设防会一次拉回几十个片段撑爆上下文。

交互模式里知识库是**可选能力**：初始化失败只打印 warning 并跳过工具注册，不影响对话。`/knowledge` 命令可以查看库里有哪些文档。

演示：

- `cargo run --example knowledge_demo` —— 纯 API 层的入库与检索
- `cargo run --example knowledge_tool_demo` —— Agent 通过工具检索的完整链路
- `cargo run --example hybrid_search_demo` —— 三种检索方式的效果对比

## 上下文优化器

`ContextOptimizer` 解决长会话 token 膨胀问题，是 `before_llm_callback` 中可改写 `LlmRequest` 的典型范例。

### 四种手段总览

> 「四种」= **token 计数 + 压缩 + 摘要 + 阈值判定**。下面的表把计数与判定
> 单独列出，方便对照实现。

```mermaid
flowchart TD
    A["before_llm_call&#40;session, llm_request&#41;"] --> B["count_token&#40;request&#41;<br/>tiktoken o200k_base"]
    B --> C{"enable_compaction<br/>&& token > threshold?"}
    C -->|yes| D["compact&#40;&#41;<br/>按工具名规则压缩内容"]
    C -->|no| E
    D --> E{"enable_summarization<br/>&& token > threshold?"}
    E -->|yes| F["summarize&#40;&#41;<br/>LLM 生成摘要 → append_instruction"]
    E -->|no| G(["返回，请求继续"])
    F --> G

    style D fill:#f0e8ff
    style F fill:#f0e8ff
```

| 手段       | 文件                   | 触发                            | 做法                                                                                   |
| ---------- | ---------------------- | ------------------------------- | -------------------------------------------------------------------------------------- |
| token 计数 | `context_optimizer.rs` | 每次请求                        | `tiktoken-rs` 的 `o200k_base` 编码，指令按 `4 + tokens` 累加，消息按 `4 + tokens` 累加 |
| 压缩       | `compaction.rs`        | `enable_compaction` 且超阈值    | 按工具名规则把大内容替换为占位文本                                                     |
| 摘要       | `summarization.rs`     | `enable_summarization` 且超阈值 | LLM 摘要中段历史，作为 instruction 追加                                                |

### 压缩规则表

```rust
// ToolCall 参数压缩
// 当前为空表：本项目没有"参数里带大块正文"的工具。
// 历史遗留的 "create_file" 从来不是真实工具名，规则一直是死代码，已删除。
TOOLCALL_COMPACTION_RULES = {}

// ToolResult 内容压缩
// 键必须与 Tool::name() 完全一致，否则规则永不命中。
TOOLRESULT_COMPACTION_RULES = {
    "read_file"  → "File content from {file_path}. Re-read if needed.",
    "web_search" → "Search results processed. Query: {query}. Re-search if needed.",
}
```

> **这条规则表曾经全是死代码**：`search_web` / `tavily_search` / `create_file`
> 三个键都不是本项目的真实工具名（真实的是 `web_search`，且项目里没有
> `create_file`），所以压缩**从未真正发生过**——而且没有任何报错，
> 只是内容悄悄没被压缩。现已修正，并加了
> `compaction_rule_keys_match_real_tool_names` 测试锁住这条不变量。

`{file_path}` / `{query}` 会从对应的 `ToolCall.arguments` 中提取（`file_path` 或 `path` / `query`），替换成占位说明，大幅削减 token。

```mermaid
flowchart LR
    subgraph BEFORE["压缩前"]
        B1["ToolCall&#40;read_file,&#41;<br/>&#123;file_path: '/tmp/a.txt'&#125;"]
        B2["ToolResult&#40;read_file, Success,&#41;<br/>'文件的前 5000 行……&#41;"]
    end

    subgraph AFTER["压缩后"]
        A1["ToolCall&#40;read_file,&#41;<br/>&#123;file_path: '/tmp/a.txt'&#125;"]
        A2["ToolResult&#40;read_file, Success,&#41;<br/>'File content from /tmp/a.txt.<br/>Re-read if needed.'"]
    end

    B1 --> A1
    B2 -->|"按规则表替换<br/>并从 arguments 提取<br/>&#123;file_path&#125;"| A2

    style AFTER fill:#e8f8f0
```

### 摘要的增量机制

摘要不是每次重做，而是靠 `session.state` 里两个键做增量：

```
session.state["last_summary_idx"]  → 上次摘要覆盖到的内容下标
session.state["context_summary"]  → 已累积的摘要全文
```

```mermaid
flowchart TD
    A["contents 数组"] --> B["找首条 user 消息下标 user_message_idx"]
    B --> C["preserved_start = contents&#91;0..=user_idx&#93;"]
    B --> D["remaining = contents&#91;user_idx+1..&#93;"]
    D --> E{"remaining.len&#40;&#41; > keep_recent<br/>&#40;默认 5&#41;?"}
    E -->|no| E1(["直接返回，不摘要"])
    E -->|yes| F["end = contents.len&#40;&#41; - keep_recent"]
    F --> G{"start = last_summary_idx + 1<br/>&#40;首次为 user_idx + 1&#41;"}
    G --> H{"end <= start?"}
    H -->|yes| H1(["无需摘要，直接返回"])
    H -->|no| I["to_summarize = contents&#91;start..end&#93;"]
    I --> J["format_history&#40;&#41;<br/>Message 500 字符 / ToolResult 200 字符"]
    J --> K["LLM 生成摘要&#40;max_tokens=512&#41;"]
    K --> L["full_summary = 旧摘要 + '\\n\\n' + 新摘要"]
    L --> M["append_instruction&#40;'&#91;Summary of earlier progress&#93;...'&#41;"]
    M --> N["更新 state&#91;'last_summary_idx'&#93;<br/>state&#91;'context_summary'&#93;"]
    N --> O["重建 contents =<br/>preserved_start + 孤儿 ToolCall + preserved_end"]

    style K fill:#f0e8ff
    style M fill:#f0e8ff
```

### 孤儿 ToolCall 修复

裁剪历史时，某个 `ToolResult` 的 `tool_call_id` 若对应的 `ToolCall` 被裁掉了，OpenAI 接口会报错。因此在滑动窗口与摘要中都会：

```mermaid
flowchart TD
    A["preserved_end 片段"] --> B["收集其中所有 ToolCall 的 tool_call_id"]
    A --> C["找出 ToolResult 中 id 不在集合内的<br/>&#40;即孤儿&#41;"]
    C --> D["从 session.events 里找回这些孤儿 ToolCall"]
    D --> E["最终 contents =<br/>preserved_start + 找回的 ToolCall + preserved_end"]

    style E fill:#e8f8f0
```

```
裁剪前:  [user] [call_A] [result_A] [call_B] [result_B] [call_C] [result_C] ...
                            ↑ 被裁掉
裁剪后:  [user]              [call_C] [result_C]
                              └─ 补回 call_B，保证 result_B 有对应 call
```

### 默认配置

```rust
ContextOptimizer::new(model)
// 默认值：token_threshold = 20_000
//         enable_compaction = false
//         enable_summarization = true
//         summarization_keep_recent = 5
```

可用 builder 调整：

```rust
ContextOptimizer::new(GPT_6_LUNA_PRO_MODEL)
    .with_token_threshold(1000)                 // 调低阈值便于演示
```

> `enable_compaction` 当前没有公开 builder，只能直接改字段（`pub`），默认关闭。

## 会话与事件模型

### 核心类型关系图

```mermaid
classDiagram
    class Agent {
        -String name
        -String description
        -String model
        -Vec~String~ instructions
        -Arc~ToolBox~ toolbox
        -usize max_steps
        -Vec~AfterToolCallback~ after_tool_callbacks
        -Vec~BeforeLlmCallback~ before_llm_callbacks
        -Arc~SessionManager~ session_manager
        -SharedObserver observer
        -bool disallow_transfer_to_peers
        +name&#40;&#41; &str
        +description&#40;&#41; &str
        +model&#40;&#41; &str
        +instructions&#40;&#41; &amp;\[String\]
        +toolbox&#40;&#41; &amp;ToolBox
        +max_steps&#40;&#41; usize
        +before_llm_callbacks&#40;&#41; &amp;\[Arc~BeforeLlmCallback~\]
        +after_tool_callbacks&#40;&#41; &amp;\[Arc~AfterToolCallback~\]
        +session_manager&#40;&#41; &amp;Arc~SessionManager~
        +observer&#40;&#41; &amp;SharedObserver
        +run&#40;T&#41;&#40;prompt, session_id, confirmations&#41; AgentResult~T~
        +run_in_context&#40;ctx&#41; AgentResult~Value~
        +prepare_llm_request&#40;ctx&#41; LlmRequest
        +execute_tool&#40;name, args, ctx&#41; &#40;status, content&#41;
        +tool_definitions&#40;&#41; Vec~ChatCompletionTools~
        +transfer_tool_definition&#40;&#41; Option~ChatCompletionTools~
        +transfer_targets&#40;&#41; Vec~Arc~Agent~~
        +find_transfer_target&#40;name&#41; Option~Arc~Agent~~
        +set_sub_agents&#40;subs&#41; Result
        +has_final_answer_tool&#40;&#41; bool
    }
```

> **字段私有化**（阶段 ㉔）：`Agent` 的字段全部私有，只提供只读访问器。
> builder（`with_name` / `with_observer` / …）承载着若干不变量，
> 公开字段会让这些不变量可以被一句话无声打破——
> 例如 `agent.observer = Arc::new(NullObserver::new())` 会让整棵 agent 树的
> span 全部消失，且**编译与测试都不会报错**。

    class ExecutionContext {
        +String execution_id
        +usize current_step
        +usize total_steps
        +Session session
        +Option~String~ transfer_to
        +usize transfer_count
        +Vec~String~ transfer_history
        +bool replan_requested
        +usize replan_count
        +ObserverContext observer
        +String trace_id
        +u64 input_tokens
        +u64 output_tokens
        +String model
        +Option~Cancellation~ cancellation
        +Option~SharedTokenSink~ token_sink
        +new&#40;session&#41; ExecutionContext
        +begin_turn&#40;&#41;
        +record_transfer&#40;from, to&#41; usize
        +last_transfer_target&#40;&#41; Option~str~
        +record_usage&#40;input, output&#41;
        +total_tokens&#40;&#41; u64
        +increment_step&#40;&#41;
        +request_replan&#40;&#41; bool
        +replan&#40;&#41; usize
        +set_trace_id&#40;id&#41;
        +is_streaming&#40;&#41; bool
    }

    class Session {
        +String session_id
        +Option~String~ user_id
        +Vec~AgentEvent~ events
        +State state
        +DateTime created_at
        +DateTime updated_at
        +Vec~PendingToolCall~ pending_tool_calls
        +add_event&#40;event&#41;
        +add_pending_tool_call&#40;call&#41;
    }

    class AgentEvent {
        +String id
        +String execution_id
        +DateTime timestamp
        +String author
        +Vec~ContentItem~ content
    }

    class ContentItem {
        <<enumeration>>
        Message
        ToolCall
        ToolResult
    }

    class Message {
        +String role
        +String content
    }

    class ToolCall {
        +String tool_call_id
        +String name
        +Value arguments
    }

    class ToolResult {
        +String tool_call_id
        +String name
        +ToolResultStatus status
        +String content
    }

    class ToolResultStatus {
        <<enumeration>>
        Success
        Error
    }

    class PendingToolCall {
        +ChatCompletionMessageToolCall tool_call
        +String confirmation_message
    }

    class ToolConfirmation {
        +String tool_call_id
        +Option~String~ reason
        +bool approved
        +Option~ToolArguments~ modified_arguments
    }

    class AgentResult~T~ {
        +Option~T~ output
        +ExecutionContext context
        +AgentStatus status
    }

    class AgentStatus {
        <<enumeration>>
        Complete
        PendingConfirmation
        Error
    }

    class LlmRequest {
        +Vec~String~ instructions
        +Vec~ContentItem~ contents
        +Option~Vec~Box~Tool~~ tools
        +ToolChoice tool_choice
        +append_instruction&#40;String&#41;
        +build_message&#40;&#41; Vec~ChatCompletionRequestMessage~
    }

    class ToolChoice {
        <<enumeration>>
        Auto
        Required
    }

    Agent --> ExecutionContext : 持有
    ExecutionContext --> Session : 持有
    Session --> AgentEvent : 聚合
    Session --> PendingToolCall : 聚合
    AgentEvent --> ContentItem : 聚合
    ContentItem --> Message
    ContentItem --> ToolCall
    ContentItem --> ToolResult
    ToolResult --> ToolResultStatus
    AgentResult~T~ --> ExecutionContext
    AgentResult~T~ --> AgentStatus
    PendingToolCall ..> ToolConfirmation : 由其解除
    Agent --> LlmRequest : 构造
    LlmRequest --> ToolChoice
    Agent --> Tool : 通过 ToolBox
    Agent --> "Arc~Agent~" : sub_agents 强引用 / parent 弱引用
    Agent --> AgentNode : 可作为节点执行

````

### Agent 树的引用关系

`Agent` 之间用 `Arc` 强引用持有子节点、用 `Weak` 弱引用指回父节点，避免引用环导致内存泄漏：

```mermaid
flowchart TD
    ROOT["router (Arc)"] -->|"sub_agents: OnceLock&lt;Vec&lt;Arc&lt;Agent&gt;&gt;&gt;"| A["math (Arc)"]
    ROOT -->|"sub_agents"| B["search (Arc)"]
    A -.->|"parent: OnceLock&lt;Weak&lt;Agent&gt;&gt;"| ROOT
    B -.->|"parent: Weak"| ROOT
    A -.->|"parent: Weak"| B2["sibling 可见"]
````

因为 Rust 必须先有 `Arc<Self>` 才能创建 `Weak<Self>`，树的组装被拆成两步：

```rust
let math = Arc::new(Agent::new(...).with_name("math".into()));
let router = Arc::new(Agent::new(...).with_name("router".into()));
router.set_sub_agents(vec![math])?;
```

`set_sub_agents` 内置的校验：同级重名、已有父节点、整棵树重名、环形引用。任何一项不通过都会整体拒绝，避免留下"挂了一半"的树。

### 事件信封

```rust
pub struct AgentEvent {
    pub id: String,                     // uuid v4
    pub execution_id: String,           // 同一次 run() 共享
    pub timestamp: DateTime<Utc>,
    pub author: String,                 // "user" | "assistant" | "agent" | "tool"
    pub content: Vec<ContentItem>,
}
```

`ContentItem` 是三分联合：

```mermaid
flowchart LR
    CI["ContentItem"] --> M["Message<br/>&#40;role, content&#41;<br/>纯对话"]
    CI --> TC["ToolCall<br/>&#40;tool_call_id, name, arguments&#41;<br/>模型发起调用"]
    CI --> TR["ToolResult<br/>&#40;tool_call_id, name,<br/>status, content&#41;<br/>工具返回<br/>status: Success | Error"]
```

事件流示例：

```
[user]      Message("圆的直径是 10 厘米,面积?")
[assistant] ToolCall{ calculator, {"expr":"3.14*5*5"} }
[agent]     ToolResult{ calculator, Success, "78.5" }
[assistant] ToolCall{ final_answer, {"text":"78.5 平方厘米"} }
[agent]     ToolResult{ final_answer, Success, "{\"text\":\"78.5 平方厘米\"}" }
```

`session.events` 摊平成 `contents` 后由 `LlmRequest::build_message()` 还原成 OpenAI 的 `messages` 数组，**事件模型与 LLM 协议解耦**。

```mermaid
flowchart LR
    E["session.events<br/>Vec&lt;AgentEvent&gt;"] --> F["flat_map content"]
    F --> C["Vec&lt;ContentItem&gt;"]
    C --> BM["LlmRequest::build_message&#40;&#41;"]
    BM --> M1["system message<br/>&#40;每条 instruction 一条&#41;"]
    BM --> M2["user / assistant message"]
    BM --> M3["assistant message<br/>+ tool_calls 数组"]
    BM --> M4["tool message<br/>+ tool_call_id"]

    style E fill:#fff4e6
    style M1 fill:#e8f4ff
    style M4 fill:#e8f8f0
```

### 状态字典

`Session.state` 是一个 `HashMap<String, serde_json::Value>`，框架内部占用这些键：

| 键                   | 写入方             | 含义                  |
| -------------------- | ------------------ | --------------------- |
| `tool_confirmations` | `Agent::run` 入参  | 待处理的审批结果 JSON |
| `context_summary`    | `ContextOptimizer` | 累积摘要全文          |
| `last_summary_idx`   | `ContextOptimizer` | 上次摘要覆盖到的下标  |

---

## GAIA 基准评测

`src/bin/gaia.rs` 提供 GAIA（General AI Assistant Assessment）基准的**有工具 / 无工具对照评测**。

### 评测流程

```mermaid
flowchart TD
    START(["gaia_experiment&#40;&#41;"]) --> LOAD["load_gaia_dataset&#40;&#41;<br/>HuggingFace 拉取&#40;需 HF_TOKEN&#41;"]
    LOAD --> DL["download_gaia_dataset_attachments&#40;&#41;<br/>下载附件到本地缓存目录"]
    DL --> STAT["统计: 总题数 / 带附件数 / 带 zip 数"]

    STAT --> G1{{"group 1: 无工具"}}
    G1 --> G1A["JoinSet 并发 spawn 每题"]
    G1A --> G1B["get_semaphore&#40;&#41;.acquire&#40;&#41;<br/>全局并发上限 3"]
    G1B --> G1C["evaluate_gaia_single&#40;problem, model&#41;"]
    G1C --> G1D["solve_gaia_problem_with_retry<br/>纯 LLM&#40;JSON Schema 严格模式&#41;<br/>backon 指数退避 ×3"]
    G1D --> G1E["汇总: 评测数 / 失败数 / 准确率"]

    STAT --> G2{{"group 2: 带工具"}}
    G2 --> G2A["build_toolbox&#40;&#41; + final_answer"]
    G2A --> G2B["JoinSet 并发 spawn 每题"]
    G2B --> G2C["evaluate_gaia_single_with_tools"]
    G2C --> G2D["solve_problem_with_tools<br/>Agent::run::&lt;GaiaOutput&gt;<br/>完整 ReAct 循环"]
    G2D --> G2E["汇总: 评测数 / 失败数 / 准确率"]

    G1E --> OUT
    G2E --> OUT(["对比输出两组准确率"])

    style G1 fill:#f5f5f5
    style G2 fill:#e8f8f0
    style OUT fill:#e8f4ff
```

```mermaid
flowchart LR
    subgraph NOG["无工具组"]
        N1["题目文本"] --> N2["LLM 单次调用<br/>response_format = JsonSchema"]
        N2 --> N3["GaiaOutput&#40;is_solvable,<br/>unsolvable_reason, final_answer&#41;"]
        N3 --> N4["is_correct&#40;prediction, answer&#41;"]
    end

    subgraph WITH["带工具组"]
        W1["题目文本 + 附件路径"] --> W2["Agent::run::&lt;GaiaOutput&gt;"]
        W2 --> W3["ReAct 循环<br/>可用 calculator / web_search /<br/>read_file / unzip_file / MCP"]
        W3 --> W4["final_answer 工具<br/>产出 GaiaOutput"]
        W4 --> W5["is_correct&#40;prediction, answer&#41;"]
    end

    style WITH fill:#e8f8f0
```

两种模式对比输出：

```
Without tools done: 165 evaluated, 3 failed, accuracy = 12.73%
With tools done:    165 evaluated, 1 failed, accuracy = 24.85%
```

### 判分逻辑

```rust
fn is_correct(prediction: &str, answer: &str) -> bool {
    if prediction.is_empty() { false }
    else { prediction.trim().to_lowercase() == answer.trim().to_lowercase() }
}
```

即去除首尾空白后忽略大小写做全等比较 —— 因此提示词要求模型输出"数字或尽量少的词"。

### GAIA 输出结构

```mermaid
classDiagram
    class GaiaOutput {
        +bool is_solvable
        +String unsolvable_reason
        +String final_answer
    }

    class GaiaRow {
        +String task_id
        +String question
        +String level
        +String final_answer
        +Option~String~ file_name
        +Option~String~ file_path
    }

    class GaiaEvalResult {
        +String task_id
        +String model
        +bool correct
        +Option~bool~ is_solvable
        +Option~String~ prediction
        +String answer
        +Option~String~ unsolvable_reason
        +Option~String~ error
    }

    GaiaRow --> GaiaOutput : 题目 → 求解结果
    GaiaOutput --> GaiaEvalResult : 转换并判分
```

```rust
#[schemars(deny_unknown_fields)]
pub struct GaiaOutput {
    pub is_solvable: bool,
    pub unsolvable_reason: String,
    pub final_answer: String,
}
```

模型先自评"能否解决"，不可解则给出原因，避免为不可解题强行编造答案。

---

## 评估与可观测性架构

### 核心分工：采集层只做一件事，评判层承担全部智能

这条路线成立的前提是一个清晰的分工判断：

- **Rust 采集层**：忠实地产出 **Transcript**（完整轨迹）和 **Outcome**（环境终态），
  **不内置任何评分逻辑**。
- **外部评估框架**：负责打分、门禁、数据集管理、Badcase 回流。

Grader 的职责是对 Transcript 或 Outcome 打分，而不是让采集层去判断"好不好"。
因此 Rust 侧保持薄而稳定，评分、门禁、数据集管理和 Badcase 回流全部交给外部框架。

```text
┌────────────────────────────────────────────────────────────────────┐
│  第 1 层：Rust 采集（src/eval/）                                  │
│                                                                    │
│  Transcript ──┬── OTLP HTTP ──▶ Langfuse：线上 Judge / Badcase    │
│               └── JSONL ──────▶ DeepEval：CI 门禁 / pass^k        │
└────────────────────────────────────────────────────────────────────┘
```

两个下游消费的是**同一份事实的两种投影**：

| 投影         | 面向谁          | 适合回答的问题                 |
| ------------ | --------------- | ------------------------------ |
| OTLP span 树 | 人 / Langfuse   | "哪里慢？""哪一步错了？"       |
| JSONL 行     | 机器 / DeepEval | "工具调对了吗？""终态对了吗？" |

### 第 1 层：Rust 采集 —— 严格遵循 OpenTelemetry GenAI 语义约定

采集层能否被外部框架**零适配**消费，取决于埋点是否遵循行业标准。
OpenTelemetry GenAI 语义约定是 Langfuse 等平台原生接受的规范，
Rust 侧的 span 只要符合这套约定，就可以直接通过 OTLP 导出，**不需要任何中间转换代码**。

#### span 硬约束

| 规则             | 具体要求                                                                           | 依据                                           |
| ---------------- | ---------------------------------------------------------------------------------- | ---------------------------------------------- |
| 根 span 类型     | `gen_ai.operation.name` 必须为 `invoke_agent` 或 `invoke_workflow`                 | GenAI 语义约定                                 |
| 会话标识         | 根 span 必须设置 `gen_ai.conversation.id`                                          | 否则 Langfuse 无法把分散的 span 聚合成一次 run |
| 推理 span 的内容 | 必须包含 `gen_ai.input.messages` 和 `gen_ai.output.messages`                       | Judge 能够评分的前提                           |
| 工具执行 span    | 必须设置 `gen_ai.tool.call.id`，且与对应的 `tool_call` / `tool_call_response` 匹配 | 调用-响应对账                                  |
| 失败 span        | 必须设置 `status = ERROR` 和 `error.type`                                          | 外部框架区分"正常完成"与"异常终止"             |

> **最容易忽略但至关重要的一点**：内容录制必须显式开启。
> 如果推理 span 只记录 Token 数和延迟而不记录 `gen_ai.input.messages` /
> `gen_ai.output.messages`，外部 Judge 将没有输入可供评判，在线评估环节会**直接失效**。
> 本项目默认 `ZEPHYR_OTEL_RECORD_CONTENT=1`。

#### 导出实现要点

Rust 侧不手写 OTLP 序列化逻辑，用 `opentelemetry-otlp` 的 HTTP exporter 装配：

| 配置项     | 值                                                     | 说明                               |
| ---------- | ------------------------------------------------------ | ---------------------------------- |
| 端点       | `https://cloud.langfuse.com/api/public/otel/v1/traces` | 自托管时改 `LANGFUSE_HOST`         |
| 认证       | `Authorization: Basic base64(public_key:secret_key)`   | Langfuse 用 Basic Auth             |
| 实时摄入头 | `x-langfuse-ingestion-version: 4`                      | **必须携带**，否则可能延迟 10 分钟 |
| 传输协议   | OTLP over HTTP（protobuf）                             | **Langfuse 不支持 gRPC**           |

> 端点拼接的坑：`opentelemetry-otlp` 对显式设置的 endpoint **原样使用**，不追加路径；
> 而 `OTEL_EXPORTER_OTLP_ENDPOINT` 才会被自动追加 `/v1/traces`。
> 所以显式设置时必须写**完整**的 traces 端点。

#### 跨 async 的父子关系

OTel 的 span 父子关系默认走**线程局部**的当前上下文，但本项目的 agent 循环是 `async` 的：
一个 tokio 任务里，线程可能在 await 点被调度到别的任务上，"当前 span"就不再可靠。

因此 `ExecutionContext` 显式携带 `otel_context`：

```text
  invoke_agent（根 span）
    ├── chat（推理 span）
    ├── execute_tool（工具 span）
    └── invoke_agent（转移给子 agent 时，仍是子节点）
```

#### 根 span 的内容必须回填

根 span 建立时，本次运行**还没有发生**——用户输入已经在会话里，
但最终输出要等整个循环跑完才知道。

而 Langfuse 的 trace 列表、trace 详情页展示的 input/output，
取的正是**根 span** 的 `gen_ai.input.messages` / `gen_ai.output.messages`。
子 span（`chat` / `execute_tool`）带了内容也不能替代它：
那些是"单次调用的输入"，而 trace 级别要的是"这次运行的输入与产出"。

因此根 span 的内容在回合结束后**回填**：

```text
  回合结束
      │
      ├─▶ 从会话事件流重建 Transcript（与 JSONL 轨迹同源）
      │
      └─▶ span.set_attributes(gen_ai.input.messages / gen_ai.output.messages)
```

内容来源特意选了**事件流**而不是"从子 span 里拼"：
事件流是唯一的事实来源，用它重建出来的 Transcript 与 JSONL 轨迹完全一致——
这样 OTLP 与 JSONL 两个投影不会出现"说法不一"。

失败时也要回填：失败 trace 是 Badcase 回流的入口，
如果只记录一个错误消息，就**没有任何可供归因的证据**。

#### 关闭必须幂等

`Telemetry` 既提供显式的 `shutdown()`，又在 `Drop` 里兜底调一次；
调用方 `Evaluator` 也会在 `Drop` 里显式关闭——关闭动作可能发生**两次**。

而 `SdkTracerProvider::shutdown` 是**不可重入**的：

```text
  WARN OTel force_flush failed: ... oneshot canceled
  WARN OTel shutdown failed: Shutdown already invoked
```

这两条告警是**假故障**——数据其实已经正常送达（第一次关闭时就 flush 成功了），
但噪声会掩盖真实的导出失败。所以用一个原子标志把关闭变成幂等操作。

#### JSONL 轨迹契约

每行一个 JSON 对象，字段与 DeepEval 的 `LLMTestCase` 一一对应：

| Rust JSONL 字段    | DeepEval 概念                | 用途                             |
| ------------------ | ---------------------------- | -------------------------------- |
| `input`            | `LLMTestCase.input`          | 语义 Judge 的输入                |
| `actual_output`    | `LLMTestCase.actual_output`  | 语义 Judge 的输出                |
| `tools_called`     | `LLMTestCase.tools_called`   | 工具正确性指标（名 + 参 + 顺序） |
| `expected_tools`   | `LLMTestCase.expected_tools` | 工具正确性指标                   |
| `outcome_snapshot` | （无对应）                   | 终态断言的输入                   |
| `success_criteria` | （无对应）                   | 终态验收条件                     |
| `transcript`       | （无对应）                   | 完整轨迹（Badcase 调试）         |

> **为什么回归用例携带 `success_criteria` 而不是 `expected_trajectory`**：
> 修复的是 **agent 的实现或 prompt**，而**终态验收条件保持不变**。
> 如果用例记的是"必须先调 A 再调 B"，那么每次重构实现都会让用例失效——
> 用例会变成负担而不是保护网。这也是"评产出多于死板工具顺序"的直接推论。

### 第 2 层：线上评估 —— Langfuse 承接 trace 评分与 Badcase 固化

Rust 采集的 span 通过 OTLP 进入 Langfuse 后，线上评估的核心能力由 Langfuse 侧承担，
**而不是在 Rust 进程内实现**。

#### Trace-level Judge 与采样

Langfuse 支持在 trace 上运行 LLM-as-a-Judge evaluator，对完整轨迹的语义质量评分。

> **独立模型原则**：不能使用与被测 Agent 相同的模型作为裁判，
> 否则会引入系统性的自评分偏差。
> Judge 的评分应在固定采样集上与人工标注做定期一致性校验，监控评分漂移。

采样策略分阶段：

| 阶段     | 采样率   | 理由                               |
| -------- | -------- | ---------------------------------- |
| 预发环境 | 全量     | Judge 稳定性尚未验证，需要足够样本 |
| 生产环境 | 5% – 10% | 控制成本；验证稳定后再调整         |

#### Badcase 固化：从失败 trace 到回归测试用例

当 Judge 或人工标注判定某条 trace 失败时，该 trace 的 `trace_id` 成为回流入口：

```text
  Langfuse 失败 trace
      │  （trace_id 是入口）
      ▼
    读取 Transcript + Outcome
      │
      ▼
    构造回归用例（eval/cases/*.jsonl）
      │  必须携带 success_criteria（终态断言）
      ▼
    CI 回归集 ──▶ pass^k 门禁的固定成员
```

> **Transcript 完整性是前提**：如果 Rust 侧没有录制
> `gen_ai.input.messages` / `gen_ai.output.messages`，
> 这条失败 trace 就无法被固化为可复现的评估用例——**Badcase 闭环会在源头断裂**。

### 第 3 层：CI 门禁 —— 确定性指标优先，Judge 后置

CI 门禁的执行顺序必须是**先用确定性指标拦截硬失败，再让语义 Judge 处理软质量**：

```text
  1. 确定性指标   ── 零 LLM 调用，毫秒级，拦硬失败
     ├─ ToolCorrectnessMetric（threshold=0.8, INPUT_PARAMETERS）
     ├─ Outcome 断言（环境终态）
     └─ Schema 校验（结构化输出）
  2. pass^k 门禁  ── Wilson 置信下界，拦"时好时坏"
  3. LLM-as-Judge ── 语义指标，只在确定性指标全过后运行
```

三个理由：**可靠**（断言工具名和入参不会误判，Judge 会）、
**快**（毫秒级 vs 秒级）、**便宜**（不烧 token）。
一条"模型选错了工具"的失败，不该花一次 LLM 调用和几十秒才能发现。

> **为什么 Outcome 断言不能被 Judge 替代**：
> `outcome_snapshot` 断言的是**环境终态**——"数据库里是否真的多了一条记录"。
> 这是**事实**，不是语义问题。Judge 可以判断"回答得好不好"，
> 但它不能可靠地判断"数据库状态对不对"。因此 Outcome 断言必须在 Judge 之前，且是硬门禁。

#### pass^k 稳定性门禁

Agent 是非确定性系统，单次 CI 通过不足以证明可发布。Anthropic 的框架明确区分：

| 指标     | 定义                   | 含义                 |
| -------- | ---------------------- | -------------------- |
| `pass@k` | k 次中**至少**成功一次 | 能力**上限**         |
| `pass^k` | k 次**全部**成功       | 面向用户的**一致性** |

> **报告口径（2026-12 修正）**：`eval/pass_k.py` 的 `pass_k(c, n)` 因历史命名返回的是
> 单次通过率 `c / n`，即 **pass@1**，并不是真正的 pass^k。真正的 pass^k 用无偏估计量
> `pass_k_unbiased(c, n, k) = C(c,k) / C(n,k)`；当 `k == n` 时它退化为「全对 = 1，
> 否则 = 0」，与门禁实际使用的 `all(runs)` 判定完全一致。
> `eval/promotion_gate.py` 现在**同时报告** `*_pass_k` 与 `*_pass_at_1`——前者是可靠性，
> 后者是能力，两者不可混用。判定逻辑未改，只修正了报告的数字与命名。

生产门禁应约束 `pass^k`——用户不会接受"重试几次总有一次对"。

但直接比较点估计容易受抽样噪声影响：k=3 时 3/3 到 2/3 的变化可能只是随机波动。
这种"假回归"会让门禁失去意义——CI 频繁误报，团队就会习惯性地忽略它。

更稳健的做法是引入 **Wilson 置信区间**：只有当 `pass^k` 的置信**下界**低于阈值时才阻断。

> **一个容易踩的坑**：Wilson 下界在样本量小时**永远达不到 1.0**——
> k=3 时 3/3 的下界只有 0.44，k=5 时 5/5 也只有 0.57。
> 这是统计学事实，不是 bug：3 次全对不足以让人 95% 确信"成功率 100%"。
> 所以阈值不能拍脑袋写成 1.0，否则**每一次运行都会被拦**，门禁会立刻失去意义。
>
> 本项目采用**自校准**：阈值取"当前 k 下 k/k 全成功时的 Wilson 下界"，
> 语义始终是"**k 次必须全对**"，同时不会误报。

```text
  k=3 → 阈值 0.4385
    3/3 → 下界 0.4385  ≥ 阈值  → 通过
    2/3 → 下界 0.2077  < 阈值  → 阻断

  k=5 → 阈值 0.5655
    5/5 → 下界 0.5655  ≥ 阈值  → 通过
    4/5 → 下界 0.3755  < 阈值  → 阻断
```

需要更严格的路径时可以对同一 case 的多次 trial 做配对统计检验
（如 McNemar 检验），只有当候选版本显著劣于基线时才阻断。

### 第 4 层：Badcase 闭环 —— 用 Transcript 调试，用 Outcome 评分

这是整条链路中"Rust 采集"价值最集中的环节：

> A grader scores outcomes based on criteria in the task,
> but you debug by reading transcripts.

**评分看终态，调试读轨迹。**

Rust 采集的完整 Transcript 在 Badcase 归因时的用途是定位失败发生在**哪一步**——
是模型意图理解错了、工具选错了、参数构造错了，还是工具返回后 Agent 没有正确吸收。

```text
  失败 trace
      │
      ├─ 读 Transcript ──▶ 定位失败步骤（意图 / 选工具 / 构造参数 / 吸收结果）
      │                          │
      │                          ▼
      │                    修复 Agent 实现或 prompt
      │                          │
      ▼                          ▼
  读 Outcome ──────▶ success_criteria（终态验收条件，**保持不变**）
                                 │
                                 ▼
                        回流到 CI 回归集，成为 pass^k 门禁的固定成员
```

**工程意义**：评估集随真实失败持续生长，而不是停留在初始的静态集合。
规范建议"早做：20–50 条真实失败即可，不必等数百条"。

### 采集层开关

采集层**默认开启**——它是"装了就能用"的能力，不该要求使用者记得加
环境变量才开始记录。下面的变量都是用来**关闭**它的：

| 环境变量                     | 默认 | 说明                                              |
| ---------------------------- | ---- | ------------------------------------------------- |
| `ZEPHYR_OTEL_ENABLED`        | `1`  | 设为 `0` 关闭 OTLP 导出到 Langfuse                |
| `ZEPHYR_OTEL_RECORD_CONTENT` | `1`  | 设为 `0` 关闭 `gen_ai.input/output.messages` 录制 |
| `ZEPHYR_EVAL_TRACE_ENABLED`  | `1`  | 设为 `0` 关闭 JSONL 轨迹落盘到 `.zephyr/traces/`  |

Langfuse 凭据：

| 环境变量                                      | 说明                                          |
| --------------------------------------------- | --------------------------------------------- |
| `LANGFUSE_HOST`                               | 实例地址（默认 `https://cloud.langfuse.com`） |
| `LANGFUSE_PUBLIC_KEY` / `LANGFUSE_SECRET_KEY` | Basic Auth 凭据                               |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`          | 显式 traces 端点（优先于 `LANGFUSE_HOST`）    |

**凭据缺失时静默降级**：采集层依赖外部环境（Langfuse 是否在跑、目录是否可写）。
这类外部依赖不该让主进程起不来——那会把"没配采集层"放大成"整个 agent 不可用"。

因此缺凭据时只会打一条 warning，采集层退化成"什么都不记"，对话照常：

```text
WARN OTel export skipped: missing LANGFUSE_PUBLIC_KEY/LANGFUSE_SECRET_KEY
     (set them, or ZEPHYR_OTEL_ENABLED=0 to silence this)
```

**本地部署的凭据会自动回退读取**：项目自带一套可直接运行的 Langfuse
（见下节），密钥在 `docker/langfuse/.env` 里。进程环境变量优先，
没有就回退读这个文件——所以 `cargo run` 裸跑也能把 span 送到本地 Langfuse。

```bash
# 关闭完整采集
ZEPHYR_OTEL_ENABLED=0 ZEPHYR_EVAL_TRACE_ENABLED=0 cargo run
```

### 本地部署 Langfuse（第 2 层的落地面）

第 2 层（线上 Judge、Badcase 固化）需要**有状态的 Web 应用**：
数据库、队列、对象存储。Jaeger 那种"一个容器塞下所有"的形态提供不了
这些能力——它只是 trace 存储与查询后端。

本项目在 `docker/langfuse/` 提供一套可直接运行的本地部署：

```bash
cd docker/langfuse

# 1. 生成 .env（含随机密钥，不入库）
./generate-env.sh

# 2. 启动
docker compose up -d

# 3. 等待就绪（web + worker 都要 healthy）
docker compose ps

# 4. 打开 UI
open http://localhost:3100
```

```text
  langfuse-web    ──┬──> postgres    （业务数据：项目、密钥、评估集）
                    ├──> clickhouse   （trace/observation 列存）
                    ├──> minio        （对象存储）
                    └──> redis        （BullMQ 摄入队列）
  langfuse-worker ──┴── 同上（消费队列，异步写 ClickHouse）
```

> **worker 不能省**：span 的写入路径是 `web → redis 队列 → worker → clickhouse`。
> worker 不起来，span 会堆在队列里，UI 上看不到任何 trace。

#### 端口规划

宿主机端口全部避开本机常用段（3000 / 5432 / 6379 等已被其他项目占用）：

| 服务                  | 宿主机端口 | 绑定                      |
| --------------------- | ---------- | ------------------------- |
| `langfuse-web`        | 3100       | `0.0.0.0`（对外唯一入口） |
| `clickhouse` (http)   | 58123      | `127.0.0.1`               |
| `clickhouse` (native) | 59000      | `127.0.0.1`               |
| `minio` (api)         | 59090      | `127.0.0.1`               |
| `minio` (console)     | 59091      | `127.0.0.1`               |
| `redis`               | 56379      | `127.0.0.1`               |
| `postgres`            | 55432      | `127.0.0.1`               |

> **healthcheck 的坑**：web 进程的 3000 端口绑定在容器 eth0 的 IP 上，
> 不是 `127.0.0.1`。所以探针必须用容器网络里的 DNS 名
> （`http://langfuse-web:3000/api/public/health`），
> 用 `localhost` 会直接失败（`wget` exit=4）。

#### 与 Zephyr 对接

本地部署起来后，**不需要任何环境变量**——Zephyr 会自动回退读取
`docker/langfuse/.env` 里的凭据与地址：

```bash
cargo run
```

显式指定（用云端实例或别的实例时）：

```bash
export LANGFUSE_HOST=http://localhost:3100
export LANGFUSE_PUBLIC_KEY=<项目 Public Key>      # 见 .env
export LANGFUSE_SECRET_KEY=<项目 Secret Key>
cargo run
```

OTLP 端点由 Rust 侧自动拼成 `http://localhost:3100/api/public/otel/v1/traces`，
认证走 Basic Auth，且自动带上 `x-langfuse-ingestion-version: 4`。

> **Langfuse v4 是 events-only 模式**：旧的 `/api/public/traces` 查询端点
> 已被移除（会返回 "This endpoint is not available on deployments running in
> Langfuse v4 events_only mode"）。数据统一落在 ClickHouse 的 `events_core` 表，
> 观测脚本直接查那里。

### 指标观测

`eval/observe.py` 从 ClickHouse 拉取聚合指标——Langfuse 的 UI 适合**逐条**看 trace，
但"p95 延迟""工具失败率""token 趋势"这类问题必须在数据层算。

```bash
# 凭据自动从 docker/langfuse/.env 读取
python3 eval/observe.py

# 看最近 7 天
python3 eval/observe.py --days 7
```

```text
  Langfuse 观测报告  |  project=zephyr-project  |  最近 1 天

  ── 运行概况 ────────────────────────────────────────────────────────
    运行次数     : 10
    失败次数     : 0  (成功率 100.0%)
    端到端延迟   : p50 2.36s  p95 14.15s  p99 17.69s

  ── span 结构（按操作类型） ──────────────────────────────────────────
    操作                   类型                 次数         p50         p95
    chat                 GENERATION         17       1.30s       5.46s
    invoke_agent         AGENT              13       2.43s      17.53s
    calculator           TOOL                3         0µs         0µs
    web_search           TOOL                1       9.97s       9.97s

  ── 工具调用 ────────────────────────────────────────────────────────
    工具                             次数       失败       失败率
    calculator                      3        0      0.0%
    web_search                      1        0      0.0%

    无任何工具调用的运行: 7  ← 这些运行缺少行为证据
```

> **"无任何工具调用的运行"这一项值得单独盯**：这类运行看起来成功，
> 但行为证据不完整——agent 可能在"心算"而不是真正调用工具。
> 对需要可复现证据的场景（比如算数），这是潜在的 Badcase 源头。

### 本地跑门禁

```bash
# 只跑确定性门禁（零 LLM 调用，零第三方依赖）
python3 eval/test_deepeval_gate.py

# 打印轨迹摘要，人工确认采集层是否工作
python3 eval/test_deepeval_gate.py --dry-run

# pass^k 稳定性门禁（需先跑 k 次产生 k 份轨迹）
python3 eval/test_deepeval_gate.py --pass-k 3

# JSON 输出，便于 CI 解析
python3 eval/test_deepeval_gate.py --json
```

### 用例分层与课程排序

回归集不是"一堆用例"，而是有**优先级**的数据系统：

| tier          | 含义                   | 门禁行为               |
| ------------- | ---------------------- | ---------------------- |
| `regression`  | 曾经坏过，必须永远修好 | 两种模式都阻塞         |
| `capability`  | 新能力，处在收敛期     | 收敛期阻塞，探索期豁免 |
| `exploratory` | 只观测，不阻塞         | 从不阻塞               |

- **缺省 tier 是 `regression`（最严）**：漏写字段的用例宁可多挡一次 CI，
  也不能因缺省而变成"允许失败"。
- 门禁模式：`--gate-mode converging`（默认，全部 tier 必须通过）/
  `--gate-mode exploring`（只要求 regression 档）。
- **不阻塞 ≠ 不判定**：被豁免的失败显示为 `[WAIVED]`，必须可见；
  否则探索期会静悄悄坏掉。
- `--curriculum` 的排序键是「**tier 优先** → 失败率高优先 → `case_id` 兜底」。
  tier 是定性的重要性，失败率是定量的易挂程度——**定量不该压过定性**。
- 改进循环默认只用 `regression` + `capability` 的证据；`exploratory` 的失败
  不驱动提示词改动（那是噪音）。

### Badcase 回流

```bash
# 从本地 JSONL 轨迹里挑出失败的，生成回归用例
python3 eval/badcase_to_regression.py --from-traces .zephyr/traces

# 从 Langfuse 拉取指定 trace（需要 LANGFUSE_PUBLIC_KEY / LANGFUSE_SECRET_KEY）
python3 eval/badcase_to_regression.py --from-langfuse <trace_id>
```

生成后**必须补上 `success_criteria`**（终态验收条件），
否则 CI 门禁只能验工具调用，验不了终态。

回流脚本**只增不减**：追加并按 `case_id` 去重，不会覆盖手写夹具。
CI 的 `badcase-refill` job 把候选用例写到 `eval/cases/candidates.jsonl` 并开 PR
让人复核；该文件**默认不进门禁**——候选缺验收条件，断言会被跳过、显示成永远 PASS。

### CI 集成

`.github/workflows/eval-gate.yml` 定义了几道关卡：

| Job               | 触发             | 内容                                                  |
| ----------------- | ---------------- | ----------------------------------------------------- |
| `rust-checks`     | PR / push        | `cargo fmt --check` + `clippy -D warnings` + 全量测试 |
| `regression-gate` | PR / push        | 回归用例 + 确定性断言，**零第三方依赖**               |
| `pass-k-gate`     | 手动触发         | 跑 k 次真实运行，用 Wilson 下界判定                   |
| `observability`   | PR / push        | 启动本地 Langfuse 栈并打印观测报告                    |
| `badcase-refill`  | 每 6 小时 / 手动 | 追加候选用例并**开 PR 让人复核**（不自动合并）        |

> 确定性门禁刻意**不装 deepeval**：它是 CI 的地基，必须在任何环境下都能跑；
> 装了 deepeval 反而引入一堆传递依赖的失败面。
> DeepEval 原生断言见 `eval/test_deepeval_native.py`（需 `pip install -r eval/requirements.txt`）。

> `observability` 用 `continue-on-error: true`：观测报告是**给人看的现状快照**，
> 它的价值在于让人主动发现退化，而不是在 PR 上硬拦。

### 目录结构

```text
src/eval/                    Rust 采集层
├── mod.rs                   模块入口
├── genai.rs                 GenAI 语义约定的属性构造器
├── transcript.rs            Transcript / TranscriptMessage / TranscriptPart
├── outcome.rs               OutcomeSnapshot / OutcomeSource
├── jsonl.rs                 TraceRecord / JsonlTraceWriter
└── telemetry.rs             Telemetry / TelemetryConfig（OTLP HTTP 导出器装配）

eval/                        外部评估层（Python）
├── trace_case.py            TraceCase 数据契约 + JSONL 加载
├── deterministic_metrics.py 工具正确性 / 终态断言 / schema 断言
├── case_tiers.py            用例分层（regression / capability / exploratory）+ 课程排序
├── pass_k.py                Wilson 置信区间 + pass^k 无偏估计 + McNemar 检验
├── promotion_gate.py        改进提升门槛（accept / needs_more_evidence / reject）
├── feedback_gate.py         改进 Feedback 判定（复用 deterministic_metrics）
├── test_deepeval_gate.py    CI 门禁 CLI
├── test_deepeval_native.py  DeepEval 原生 assert_test
├── badcase_to_regression.py Badcase 回流脚本
├── observe.py               指标观测报告（从 ClickHouse 聚合）
├── show_trace.py            按 trace id 渲染 Langfuse 里的 span 树
├── test_contracts.py        采集层 ↔ 评判层的数据契约测试
├── requirements.txt         Python 依赖（可选）
└── cases/                   回归用例
    ├── regression.jsonl     CI 回归集（全绿）
    └── examples/            示例（含已知坏例，不参与门禁）

docker/langfuse/             Langfuse 本地部署（第 2 层落地面）
├── docker-compose.yml       6 个服务：web/worker/clickhouse/minio/redis/postgres
├── generate-env.sh          生成随机密钥的 .env（不入库）
└── .env                     实际凭据（.gitignore 已排除）

docs/design/                 设计决策（先说清取舍，再实施代码）
├── rsi-self-improvement.md  早期 RSI 设计（已被 src/evolution 取代）
├── rsi-gap-vs-2026-consensus.md  对照 2026 年 RSI 共识的逐条差距分析
├── evolution-token-budget.md      单轮 token 预算的设计取舍
├── evolution-forgetting.md        进化层遗忘机制的设计取舍
├── evolution-holdout.md          隐藏测试集的设计取舍
├── eval-decoupling.md       采集层与评判层解耦
├── core-refactor.md         核心封装重构
└── web3-agent-tauri.md      Tauri 2.0 控制台（设计草案，未实施）
```

---

## 控制台与平台化（设计草案）

> 状态：**设计已定稿，代码未实施**。完整设计、取舍与一手资料见
> [`docs/design/web3-agent-tauri.md`](docs/design/web3-agent-tauri.md)。

终端 REPL 已经能驱动完整的 agent 树，但它只解决「能跑」。当需要回答
「这次为什么慢了」「提示词改完到底有没有用」「哪个工具该关掉」时，
终端只能给出滚动日志。控制台的目标，是把库层已经完备的能力接成
**可观察 / 可编辑 / 可度量 / 可自我迭代**的产品。

### 已有资产与真正的缺口

提示词版本化、RAG 全链路、RSI 三阶段循环、回放评估、promotion 门槛
都已经在库层实现，缺的只是「控制面」与「度量面」的贯通：

| 缺口       | 现状                                                              | 控制台要补的                                |
| ---------- | ----------------------------------------------------------------- | ------------------------------------------- |
| 提示词编辑 | 只能改 `.zephyr/prompts/<agent>.md` 或跑 CLI                      | 编辑 / diff / 版本历史 / 回滚 / 试跑        |
| 工具启用   | `src/app/builder.rs` 硬编码，进程启动后不可改                     | 工具注册表 + JSON 策略 + 重启生效           |
| RAG 语料   | 只能靠 agent 调 `add_knowledge`                                   | 上传 / 切片预览 / 向量重建 / 检索试跑       |
| 调用流程   | Langfuse 有 span 树但需离开本地；本地只有 JSONL 文本              | 本地内嵌 trace 树（agent → LLM → 工具结果） |
| 准确率口径 | `evaluations` 表只有 `metric_value` / `baseline_value` 两个裸数字 | 多维指标 + 分项对比 + 统计显著性            |
| 进化循环   | `/evolve` 与自动调度；无独立 GUI                                  | GUI 跑循环 / 审阅证据 / 人工确认 / 回滚     |

> `TraceRecord` 的 `transfer_history` / `steps` / token / 成本字段已在阶段 ㉕ 落地，
> 阶段 A 只需补**本地 trace 索引**、**逐步事件步号**与**实时推送**。

### 目标架构

```text
┌──────────────────────────────────────────────────────────────┐
│ Tauri 2.0 前端（Vue 3 + TS）                                  │
│  Chat │ Prompts │ Tools │ RAG │ Traces │ Evolve               │
└──────────────────────────────┬───────────────────────────────┘
                               │ invoke_command / event
┌──────────────────────────────▼───────────────────────────────┐
│ src-tauri：命令路由 + 事件广播 + 状态快照（不碰业务逻辑）      │
└──────────────────────────────┬───────────────────────────────┘
                               │ 复用现有库层
┌──────────────────────────────▼───────────────────────────────┐
│ agent │ tool │ knowledge │ memory │ evolution │ eval │ a2a     │
└──────────────────────────────────────────────────────────────┘
```

### 分期实施

按「先让已有的东西可见，再让它可编辑，最后让它自我迭代」推进：

| 阶段         | 目标         | 关键任务                                                                    |
| ------------ | ------------ | --------------------------------------------------------------------------- |
| A 可见       | 不改业务逻辑 | `LocalTraceStore`、`step_markers` 步号、`LiveObserver` 实时推送、Tauri 骨架 |
| B 可编辑     | 装配变成配置 | `PromptSource`、`ToolRegistry` + `ToolPolicy`、RAG 配置与语料管理           |
| C 自我迭代   | 指标与闭环   | `metric_snapshots` 落库、分项对比、改进面板、成本视图                       |
| D 综合 Agent | 能力与拓扑   | 能力矩阵、自定义 agent、拓扑编辑                                            |

### 不可妥协的约束

- **判定逻辑只有一份**：GUI 只调用 `eval/*.py` 并解析 JSON，**不重写任何判定**——否则会出现「GUI 说通过、CI 说失败」。
- **提升是人的决定**：`auto_promote` 默认 `false`，元改进 `allows_auto_promote()` 全为 `false`；GUI 不提供一键自动提升。
- **改配置一律「重启生效」**：与提示词提升的既有语义一致，不给 `Agent` 加可变接口——那会破坏 `derive_tree` 的变量隔离。
- **手改提示词写磁盘层**（`.zephyr/prompts/`），不直写 `active_versions`。后者是「评估通过后生效」的，带证据链；直写会绕过评估。
- **指标不混量纲**：工具正确性 / 终态达成 / `pass^k` / 成本 / Judge 分组呈现；成本不进门禁，Judge 标注为参考，禁止把不同量纲求平均。
- **RAG 阈值如实呈现**：Hybrid 模式**不套用** `min_similarity`，只有 VectorOnly 套用；GUI 必须显示当前模式下阈值是否生效。

---

## 重构记录：简洁代码之道

这一轮重构不新增功能，只做一件事：**让代码说出它真正在做什么**。
判据只有一条——读者读一段代码时，会不会怀疑"作者是不是想表达别的意思"。

### 一、修复真实缺陷

#### 1. `Agent::model` 被硬编码绕过

`Agent` 结构体存了 `model: String`，但 `think()` 里写死了 `GPT_6_LUNA_PRO_MODEL`：

```rust
// 重构前
let request = CreateChatCompletionRequestArgs::default()
    .model(GPT_6_LUNA_PRO_MODEL)   // ← 无论 Agent::new 传了什么都用这个
```

后果：任何 `Agent::new("gpt-4o", ...)` 实际都跑在 `qwen-plus` 上，
而 span 里的 `gen_ai.request.model` 也记的是错的。字段形同虚设。

```rust
// 重构后
let request = CreateChatCompletionRequestArgs::default()
    .model(self.model.clone())
```

#### 2. 知识库 `hybrid_search` 多发一次 SQL

为了补 `source` 字段，原来在 JOIN 查询之后又发了一条 `SELECT c.id, d.source ...`，
而 `source` 就在同一张 `LEFT JOIN` 上。两次查询之间没有写入，不会读到不一致的数据。

重构后合成一条 SQL，并用一个具名结构 `ChunkDetail` 承载元数据——
原来的六元组 `(String, String, String, usize, Vec<f32>)` 里没人说得清哪个是哪个。

#### 3. `SessionManager` 加锁用 `unwrap()`

`knowledge/store.rs` 里锁中毒返回 `Err`，`session_manager.rs` 里却 `unwrap()` 直接 panic。
锁中毒意味着某个持有者 panic 了，此时再 panic 会把一次偶发故障放大成进程崩溃，
而且栈信息指向加锁处，真正的肇因被淹没。已统一为返回错误。

### 二、删除死代码

| 删除项                             | 原因                                                                                                |
| ---------------------------------- | --------------------------------------------------------------------------------------------------- |
| `BeforeToolCallback` 扩展点        | 从未挂载过任何回调（`before_tool_callbacks` 永远是空 `Vec`），且职责与 `requires_confirmation` 重叠 |
| `ApprovalCallback`                 | 同上——它实现的"危险工具白名单"已被 `Tool::requires_confirmation()` 更直接地承担                     |
| `ExecutionContext::final_result`   | 定义了但从未被读写                                                                                  |
| `AgentTool::requires_confirmation` | 字段永远是 `false`，且没有任何 setter 能改它——纯装饰性字段                                          |
| `src/tool/file/read/image.rs`      | 0 字节空文件                                                                                        |

**为什么 `ApprovalCallback` 应该消失**：审批是**工具自身的属性**，
不是"每个工具都要经过的横切加工"。写成 trait 方法（`requires_confirmation`）
比再引入一个回调点更直接，也少一层间接。而 `BeforeLlmCallback` /
`AfterToolCallback` 服务的正是横切加工（改写请求、压缩结果），它们是对的。

### 三、消除重复

#### 1. `env_flag` 的两份实现

`eval/telemetry.rs` 和 `app/evaluation.rs` 各写了一份布尔环境变量解析，
但"哪些字面量算 true"的定义一旦漂移，同一个变量在两个模块里的行为就会不一致。

统一到新建的 `src/env.rs`：

```rust
pub fn env_flag(name: &str, default: bool) -> bool {
    match std::env::var(name) {
        Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => true,
            "0" | "false" | "no" | "off" => false,
            _ => default,
        },
        Err(_) => default,
    }
}
```

#### 2. 工具执行逻辑的两份实现

"找工具 → 执行 → 把错误翻成可读文本"在 `act.rs`（直接执行）和
`model.rs::process_confirmations`（审批后执行）各写了一份，
错误措辞却不一致——用户看到的提示语会随路径变化。

抽出 `Agent::execute_tool(name, args_json, ctx) -> (ToolResultStatus, String)`，
两条路径共用。**工具不存在**也是一种"可预期的失败"：模型可能凭空发明工具名，
这时把错误**作为结果返回**（而不是 `Err`），模型才能看到并纠正。

#### 3. 顺序执行的逻辑两份实现

`SequentialWorkflow` 与 `LoopWorkflow` 的内层逻辑完全一样
（顺序跑一串 agent、只有第一个拿用户输入、遇错停下），只是外层不同
（跑一轮 vs 跑多轮）。两份实现各自演化下去，迟早出现
"顺序工作流遇错继续、循环工作流遇错停下"这种诡异的不一致。

抽出 `workflow::run_chain(agents, user_input, context)`，两个工作流只描述自己的外层语义。

#### 4. 发言人推导的两份实现

`app/turn.rs` 里"当前是谁在说话"的推导逻辑写了两遍。抽成 `current_speaker()`。

#### 5. `requires_confirmation` 的 15 份 `false` 覆写

绝大多数工具是只读或无副作用的，让用户为每次调用点确认会把终端变成点不完的弹窗。

`Tool` trait 改为**默认 `false`**，只有会改变外部状态的工具覆写为 `true`：

```rust
fn requires_confirmation(&self) -> bool {
    false   // 默认值
}
```

需要确认的只剩 4 个：`delete_file`、`execute_python`、`bash_tool`、`upload_file`。

### 四、清理噪音

| 项                             | 处理                                                                                                                                 |
| ------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------ |
| `use anyhow::Ok`               | 遮蔽标准库的 `Ok`，在两个文件里删掉                                                                                                  |
| `count_token(_model, request)` | 模型参数从未被使用（统一用 `o200k_base`），删掉参数并补注释说明为什么                                                                |
| `enbale_summarization`         | 拼写错误，改为 `enable_summarization`                                                                                                |
| `act()` 的返回值               | 返回构造好的 `ChatCompletionRequestMessage`，但调用方直接丢弃——结果本来就通过会话事件回写。改为返回 `()`，并注释说明"为什么走事件流" |
| `src/tool/file/read/image.rs`  | 0 字节空文件，删除                                                                                                                   |

### 五、验证

| 项目                         | 结果                                                |
| ---------------------------- | --------------------------------------------------- |
| `cargo build`                | 通过，无警告                                        |
| `cargo clippy --all-targets` | **零警告**                                          |
| `cargo test`                 | **280 passed / 0 failed / 3 ignored**（重构前 277） |

新增测试 3 个，覆盖新抽出的公共逻辑：`env::env_flag` 默认值、
`SessionManager::get_or_create` 的复用语义、`create` 的重复 id 拒绝。

### 六、重构后的架构影响

```mermaid
flowchart LR
    subgraph BEFORE["重构前"]
        B1["ApprovalCallback<br/>（从未挂载）"]
        B2["before_tool_callbacks<br/>（永远为空）"]
        B3["requires_confirmation<br/>（15 份 false 覆写）"]
        B1 -.功能重复.- B3
        B2 -.功能重复.- B3
    end

    subgraph AFTER["重构后"]
        A1["Tool::requires_confirmation<br/>（默认 false）"]
        A2["Agent::execute_tool<br/>（两条路径共用）"]
        A3["workflow::run_chain<br/>（两种工作流共用）"]
    end

    BEFORE ==>|"删除 + 收敛"| AFTER
```

---

## 配置项

### `src/constant.rs`

所有易漂移配置集中在常量模块，业务代码不硬编码字符串：

| 常量                           | 当前值              | 说明                                                          |
| ------------------------------ | ------------------- | ------------------------------------------------------------- |
| `GPT_6_LUNA_PRO_MODEL`         | `qwen-plus`         | 主对话模型                                                    |
| `TEXT_EMBEDDING_3_SMALL_MODEL` | `text-embedding-v3` | embedding 模型                                                |
| `AGENT_NAME`                   | `zephyr`            | Agent 名称                                                    |
| `FINAL_ANSWER_TOOL_NAME`       | `final_answer`      | 终局工具名（**需显式插入**，不在基础工具箱）                  |
| `TRANSFER_TOOL_NAME`           | `transfer_to_agent` | 转移工具名                                                    |
| `OPENAI_BASE_URL`              | `OPENAI_BASE_URL`   | 网关地址的环境变量名                                          |
| `OPENAI_API_KEY`               | `OPENAI_API_KEY`    | 网关密钥的环境变量名                                          |
| `HUGGING_FACE_TOKEN_NAME`      | `HF_TOKEN`          | GAIA 数据集下载用的环境变量名                                 |
| `TAVILY_API_KEY_NAME`          | `TAVILY_API_KEY`    | `web_search` 用的环境变量名                                   |
| `SYSTEM_INSTRUCTION`           | 长文本              | 面向儿童的学习助手系统提示词（11 节教学原则）；**仅示例在用** |

> **`SYSTEM_INSTRUCTION` 实际是"半死常量"**：项目运行路径里没有任何模块引用它——
> 终端助手的提示词来自 `src/app/prompts.rs` 的
> `ROOT_INSTRUCTIONS` / `RESEARCHER_INSTRUCTIONS` / `MATH_INSTRUCTIONS` /
> `CODER_INSTRUCTIONS`。唯一的引用点是示例 `examples/memory_demo.rs`，
> 用它演示"记忆闭环"时给 agent 一份像样的系统提示词。
>
> 这份儿童教学提示词来自项目更早的定位（"面向中国儿童的学习助手"），
> 与现在的"通用终端助手"不一致。要么接入（作为某个 agent 的提示词），
> 要么把它降级到示例内部——留在 `constant.rs` 最危险：
> 它看起来像生效了，实际生产路径不用它。

A2A 相关的配置常量（环境变量名、默认端口、发现路径）同样集中在这里：

| 常量               | 当前值                         | 说明                                   |
| ------------------ | ------------------------------ | -------------------------------------- |
| `A2A_DEFAULT_HOST` | `127.0.0.1`                    | 服务端默认监听地址（仅本机）           |
| `A2A_DEFAULT_PORT` | `8899`                         | 服务端默认监听端口                     |
| `A2A_ENV_HOST`     | `ZEPHYR_A2A_HOST`              | 监听地址的环境变量名                   |
| `A2A_ENV_PORT`     | `ZEPHYR_A2A_PORT`              | 监听端口的环境变量名                   |
| `A2A_ENV_PEERS`    | `ZEPHYR_A2A_PEERS`             | 远端 peer 地址列表（逗号分隔）的变量名 |
| `A2A_ENV_TOKEN`    | `ZEPHYR_A2A_TOKEN`             | Bearer Token 的环境变量名              |
| `A2A_CARD_PATH`    | `/.well-known/agent-card.json` | Agent Card 发现路径                    |

可观测性 / 评估采集层的常量同样集中在这里：

| 常量                                       | 当前值                         | 说明                                  |
| ------------------------------------------ | ------------------------------ | ------------------------------------- |
| `GEN_AI_OPERATION_INVOKE_AGENT`            | `invoke_agent`                 | agent 根 span 的操作名                |
| `GEN_AI_OPERATION_CHAT`                    | `chat`                         | 模型推理 span 的操作名                |
| `GEN_AI_OPERATION_EXECUTE_TOOL`            | `execute_tool`                 | 工具执行 span 的操作名                |
| `GEN_AI_CONVERSATION_ID`                   | `gen_ai.conversation.id`       | 会话标识（Langfuse 聚合 run 的依据）  |
| `GEN_AI_INPUT_MESSAGES` / `..._OUTPUT_...` | `gen_ai.input.messages` 等     | 内容录制（Judge 评分的前提）          |
| `GEN_AI_TOOL_CALL_ID`                      | `gen_ai.tool.call.id`          | 工具调用-响应对账标识                 |
| `ERROR_TYPE`                               | `error.type`                   | 失败 span 的错误类型                  |
| `LANGFUSE_INGESTION_VERSION_HEADER`        | `x-langfuse-ingestion-version` | Langfuse 实时摄入头（**必须携带**）   |
| `LANGFUSE_INGESTION_VERSION`               | `4`                            | 实时摄入版本值                        |
| `EVAL_TRACE_DIR`                           | `.zephyr/traces`               | JSONL 轨迹输出目录                    |
| `ZEPHYR_OTEL_ENABLED_ENV`                  | `ZEPHYR_OTEL_ENABLED`          | OTLP 导出开关（默认开，设 `0` 关闭）  |
| `ZEPHYR_EVAL_TRACE_ENABLED_ENV`            | `ZEPHYR_EVAL_TRACE_ENABLED`    | JSONL 落盘开关（默认开，设 `0` 关闭） |
| `ZEPHYR_OTEL_RECORD_CONTENT_ENV`           | `ZEPHYR_OTEL_RECORD_CONTENT`   | 内容录制开关（默认开）                |
| `LANGFUSE_LOCAL_ENV_FILE`                  | `docker/langfuse/.env`         | 本地 Langfuse 凭据回退来源            |

阶段 ㉕ 新增的运行配置：

| 环境变量                                                      | 默认值                   | 说明                                                               |
| ------------------------------------------------------------- | ------------------------ | ------------------------------------------------------------------ |
| `ZEPHYR_WORKSPACE_ROOT`                                       | `.`                      | 文件工具允许访问的工作区根；拒绝根外绝对路径、`..` 与 symlink 逃逸 |
| `ZEPHYR_STREAMING`                                            | `1`                      | 终端流式输出；设 `0` 退回完整 Markdown 渲染                        |
| `ZEPHYR_LLM_REQUEST_TIMEOUT_SECS`                             | `120`                    | 单次 LLM 请求超时                                                  |
| `ZEPHYR_LLM_MAX_ATTEMPTS`                                     | `3`                      | 最大尝试次数（仅网络错误、429、5xx 重试）                          |
| `ZEPHYR_LLM_MAX_TOKENS`                                       | `2048`                   | 单次回复 max_tokens（运行时夹到 1 ~ 32768）                        |
| `ZEPHYR_MODEL_ASSISTANT` / `_RESEARCHER` / `_MATH` / `_CODER` | `qwen-plus`              | 按 agent 覆盖模型，实现简单成本路由                                |
| `ZEPHYR_PRICE_INPUT_PER_MTOK` / `_OUTPUT_`                    | 未设置                   | 每百万 token 单价（美元）；两者都设置才写 `estimated_cost_usd`     |
| `ZEPHYR_EVOLUTION_AUTO`                                       | `1`                      | 自动进化开关；设 `0` 只保留手动 `/evolve run`                      |
| `ZEPHYR_EVOLUTION_EVERY_TURNS`                                | `10`                     | 每 N 个用户回合后台评估一次                                        |
| `ZEPHYR_EVOLUTION_TRIALS`                                     | `2`                      | 每条用例回放次数；`pass^k` 需要 k 次全对                           |
| `ZEPHYR_EVOLUTION_MAX_CASES`                                  | `6`                      | 每轮参与评估的用例上限                                             |
| `ZEPHYR_EVOLUTION_MAX_CANDIDATES`                             | `4`                      | 每轮最多评估的候选数                                               |
| `ZEPHYR_EVOLUTION_GENERATIONS`                                | `1`                      | 多代搜索上限；每代以上一代接受的基因为起点                         |
| `ZEPHYR_EVOLUTION_AUTO_ROLLBACK`                              | `1`                      | 生效版本相对父版本显著退化时自动回滚                               |
| `ZEPHYR_EVOLUTION_LLM_PROPOSALS`                              | `1`                      | 每代用失败证据生成一个额外提示词候选                               |
| `ZEPHYR_EVOLUTION_TEMPERATURE`                                | `0.0`                    | 评估温度；会写入被提升的 genome，保证线上一致                      |
| `ZEPHYR_MODEL_REGISTRY`                                       | 未设置                   | 模型注册表 JSON（含单价）；未配置时成本为 `null`                   |
| `ZEPHYR_EVOLUTION_MODELS`                                     | 内置 Qwen 备选           | 逗号分隔的候选模型名                                               |
| `ZEPHYR_OTEL_TRACE_ID`                                        | 未设置                   | 32 位十六进制；把本次运行的 span 挂到**已存在**的上游 trace 上     |
| `OTEL_EXPORTER_OTLP_HEADERS`                                  | 未设置                   | OTLP 请求头（如 `Authorization=...`）；与 traces 端点配合使用      |
| `ZEPHYR_CLICKHOUSE_HOST`                                      | `http://localhost:58123` | `eval/observe.py` 从 ClickHouse 聚合指标时使用的地址（Python 侧）  |

持久化文件：

| 文件                                                                                          | 说明                                                                 |
| --------------------------------------------------------------------------------------------- | -------------------------------------------------------------------- |
| `.zephyr/sessions.db`                                                                         | `SqliteSessionManager` 会话历史；打开失败回退内存                    |
| `.zephyr/a2a_tasks.db`                                                                        | `SqliteTaskStore` A2A 任务；重启后仍可按 `taskId` / `contextId` 查询 |
| `.zephyr/memory.db` / `.zephyr/strategy.db` / `.zephyr/knowledge.db` / `.zephyr/evolution.db` | 记忆、策略规则、知识库、进化状态                                     |
| `.zephyr/prompts/<agent>.md`                                                                  | 手工提示词（磁盘层，优先级低于被接受的改进版本）                     |
| `.zephyr/traces/*.jsonl`                                                                      | JSONL 轨迹（每行一个 `TraceRecord`）                                 |

> **命名说明**：常量名沿用了"角色代号"风格（`GPT_6_LUNA_PRO` 等），但实际值是百炼网关的 Qwen 系列。修改时注意 `TaskMemoryManager` 的 embedding 模型也引用了 `TEXT_EMBEDDING_3_SMALL_MODEL`，改动需同步调用点。

### `SYSTEM_INSTRUCTION` 覆盖的教学原则

`SYSTEM_INSTRUCTION` 是一份完整的儿童教学系统提示词，包含 11 节：教学原则、互动方式、回答问题、使用学习材料、练习与提问、记忆与复习、尊重自主性、语言、儿童安全、面向家长的信息、核心原则。

例如「理解 > 机械记忆」「推理 > 猜测」「主动回忆 > 被动重复阅读」「小步骤 > 信息过载」。

---

## 目录结构

```
Zephyr/
├── Cargo.toml
├── README.md
├── AGENTS.md
├── .env                                # 密钥配置（不入库）
├── examples/
│   ├── web_rag.rs                      # 端到端 RAG 示例
│   ├── knowledge_demo.rs               # 文档知识库（RAG）演示
│   ├── memory_demo.rs                  # 记忆闭环演示
│   ├── knowledge_tool_demo.rs          # 知识库工具端到端演示
│   ├── hybrid_search_demo.rs          # 三种检索方式对比
│   ├── planning.rs                     # 规划式研究助手
│   ├── multi_agent.rs                  # 多智能体四种模式演示
│   ├── sandbox.rs                      # 沙箱代码执行示例
│   ├── a2a_demo.rs                     # A2A 协议端到端演示
│   ├── a2a_serve.rs                    # A2A 服务端（复用完整 agent 树）
│   ├── a2a_client.rs                   # A2A 外部客户端
│   └── a2a_auth.rs                     # A2A 鉴权端到端测试
├── sandbox/
│   ├── Containerfile                   # 沙箱镜像定义
│   └── runner.py                       # 沙箱内常驻进程（stdio JSON 协议）
├── src/
│   ├── lib.rs                          # 模块导出 + 分层规则
│   ├── main.rs                         # 默认二进制：只管进程生命周期
│   ├── constant.rs                     # 模型名 / 工具名 / 系统提示词 / A2A 配置
│   ├── env.rs                          # 环境变量读取（env_flag / env_u64 / Langfuse 回退）
│   ├── conversation.rs                 # 共享事件模型（AgentEvent / ContentItem）
│   ├── execution.rs                    # ExecutionContext / AgentStatus / Cancellation / ObserverContext
│   ├── observation.rs                  # AgentObserver 契约与 RAII scope
│   ├── skill.rs                        # SKILL.md 扫描与提示词生成
│   │
│   ├── app/                            # ── 终端组装层 ──
│   │   ├── mod.rs                      # App / Features + 模块入口
│   │   ├── builder.rs                  # 按 profile 组装工具箱 / agent 树 / 可选能力
│   │   ├── profiles.rs                 # AgentProfile：工具归属 / 步数 / 模型
│   │   ├── prompts.rs                  # 各 agent 的系统提示词
│   │   ├── a2a.rs                      # A2A 配置 / 服务端启动 / peer 发现
│   │   ├── input.rs                    # 终端输入读取（REPL 的一行输入）
│   │   ├── turn.rs                     # 执行一个用户回合（含工具审批）
│   │   ├── commands.rs                 # 斜杠命令处理
│   │   ├── evaluation.rs               # 采集层组装 + 回合收尾（Transcript/Outcome）
│   │   ├── render.rs                   # 终端渲染（颜色 / Markdown / 横幅）
│   │   └── help.rs                     # 帮助文本
│   │
│   ├── agent/                          # ── Agent 编排 ──
│   │   ├── model.rs                    # Agent 结构体 + 回调注册 + 请求准备
│   │   ├── tree.rs                     # Agent 树组装校验 + 转移目标计算
│   │   ├── runtime.rs                  # 主循环 + 转移交接
│   │   ├── runtime/step.rs             # 单步编排
│   │   ├── runtime/think.rs            # LLM 调用
│   │   ├── runtime/act.rs              # 工具执行 + 转移拦截
│   │   ├── context.rs                  # 兼容 re-export（定义在 src/execution.rs）
│   │   ├── event.rs                    # 兼容 re-export（定义在 src/conversation.rs）
│   │   ├── observer.rs                 # 兼容 re-export（定义在 src/observation.rs）
│   │   ├── tool_confirmation.rs        # 兼容 re-export（定义在 src/session/）
│   │   └── callback/                   # ── 回调扩展点 ──
│   │       ├── before_llm_callback.rs
│   │       ├── before_llm_callback/
│   │       │   ├── memory_injection.rs        # 记忆自动注入
│   │       │   ├── strategy_injection.rs      # 策略规则注入 instructions
│   │       │   └── context_optimizer.rs       # 上下文优化器
│   │       │       └── context_optimizer/
│   │       │           ├── compaction.rs       # 结果压缩
│   │       │           └── summarization.rs    # 增量摘要
│   │       ├── after_tool_callback.rs
│   │       └── after_tool_callback/
│   │           └── search_compressor.rs       # 搜索结果压缩
│   │
│   ├── tool.rs                         # Tool trait + build_toolbox() / build_basic_toolbox()
│   ├── tool/                           # ── 工具实现 ──
│   │   ├── calculator.rs
│   │   ├── web_search.rs
│   │   ├── github_stars.rs             # GitHub Star 精确查询
│   │   ├── final_answer.rs
│   │   ├── memory_tool.rs               # recall_memory
│   │   ├── knowledge_tool.rs            # search_knowledge / add_knowledge
│   │   ├── planning.rs                  # create_tasks
│   │   ├── reflection.rs                # reflection
│   │   ├── failing_tools.rs             # 故意失败的工具（演示错误恢复）
│   │   ├── transfer.rs                  # transfer_to_agent（动态生成）
│   │   ├── agent_tool.rs                # Agent-as-Tool 包装器
│   │   ├── code/                        # 沙箱工具
│   │   │   ├── execute_python.rs  bash.rs  upload.rs
│   │   │   └── wikipedia.rs             # 沙箱内可调用的宿主工具
│   │   ├── file/
│   │   │   ├── policy.rs                    # 工作区边界（canonicalize / zip-slip）
│   │   ├── read.rs  list.rs  delete.rs  unzip.rs
│   │   │   ├── read/                    # txt / csv / spreadsheet / image
│   │   │   └── read_media/              # pdf / image / audio
│   │   └── mcp/
│   │       ├── client.rs                # 子进程 MCP 客户端
│   │       └── mcp_tool.rs              # MCP 工具适配
│   │
│   ├── llm.rs
│   ├── llm/                            # ── LLM 接入 ──
│   │   ├── ask.rs                       # 泛型结构化调用 + 重试
│   │   ├── retry.rs                     # 超时 / 429/5xx 退避 / 最大尝试次数
│   │   ├── llm_request.rs               # LlmRequest / build_message
│   │   ├── llm_answer.rs                # TextAnswer
│   │   └── semaphore.rs                 # 全局并发信号量
│   │
│   ├── memory.rs
│   ├── memory/                          # ── 长期记忆 ──
│   │   ├── memory_manager.rs            # save / search / 查重（任务事实）
│   │   ├── task_memory.rs               # TaskMemory 数据结构
│   │   ├── store.rs                     # 任务记忆 SQLite 存储
│   │   ├── prompt.rs                    # 抽取 / 查重 / 策略提示词
│   │   ├── strategy.rs                  # StrategyRule / Add-Skip-Update-Delete
│   │   ├── strategy_store.rs            # 策略规则 SQLite 存储 + TTL/上限淘汰
│   │   └── strategy_manager.rs          # 规则提取 / 冲突判优 / 注入文本
│   │
│   ├── search.rs
│   ├── search/                          # ── 检索 ──
│   │   ├── embedding.rs  chunking.rs
│   │   ├── similarity.rs  vector_search.rs
│   │
│   ├── knowledge.rs
│   ├── knowledge/                       # ── 文档知识库 ──
│   │   ├── knowledge_base.rs            # 入库 / 混合检索编排
│   │   ├── store.rs                     # SQLite 存储
│   │   ├── index.rs                     # vec0 向量索引 + FTS5 关键词索引
│   │   ├── tokenizer.rs                 # 中英混合分词（中文 bigram）
│   │   ├── hybrid.rs                    # RRF 融合
│   │   ├── rerank.rs                    # 词覆盖重排 + recall@k / MRR
│   │   ├── model.rs                     # Document / Chunk / SearchHit
│   │   └── embedder.rs                  # Embedder trait + 假实现
│   │
│   ├── a2a/                             # ── A2A 协议 ──
│   │   ├── types.rs                     # Task / Message / Part / Artifact
│   │   ├── types/                       # 数据模型按概念拆分
│   │   │   ├── message.rs               # Message / Part / Role
│   │   │   ├── task.rs                  # Task / TaskStatus / TaskState
│   │   │   └── stream.rs                # 流式事件类型
│   │   ├── error.rs                     # A2A 错误 → JSON-RPC 错误码映射
│   │   ├── jsonrpc.rs                   # JSON-RPC 2.0 信封 + 方法名常量 + 请求校验
│   │   ├── card.rs                      # Agent Card（自描述清单）
│   │   ├── card/                        # 卡片周边类型
│   │   │   ├── interface.rs             # AgentInterface / Capabilities / Provider
│   │   │   ├── skill.rs                 # AgentSkill + 鉴权方案声明
│   │   │   └── build.rs                 # 从项目 Agent 生成 skill 的映射
│   │   ├── task_store/                  # 任务存储与状态机
│   │   │   ├── mod.rs                   # TaskStore trait + 公开导出
│   │   │   ├── memory.rs                # InMemoryTaskStore（进程内 HashMap）
│   │   │   ├── sqlite.rs                # SqliteTaskStore（持久化）
│   │   │   ├── session.rs               # SessionTaskStore（任务状态存进 Session.state）
│   │   │   └── lifecycle.rs             # 状态机 + 历史裁剪 + 产物拼接（纯函数）
│   │   ├── server/                      # 服务端
│   │   │   ├── mod.rs                   # A2AServer / A2AServerState + 路由
│   │   │   ├── handlers.rs              # HTTP 端点与鉴权
│   │   │   ├── task.rs                  # 任务校验 / 定位 / 合并
│   │   │   ├── dispatch.rs              # 方法分派
│   │   │   ├── executor.rs              # 协议 ↔ runtime 桥
│   │   │   └── streaming.rs             # SSE 响应
│   │   ├── client/                      # 客户端
│   │   │   ├── mod.rs                   # A2AClient + 调用原语
│   │   │   ├── discovery.rs             # Agent Card 发现
│   │   │   ├── messaging.rs             # 发消息（阻塞 / 流式）
│   │   │   └── tasks.rs                 # 查询 / 列表 / 取消 / 扩展卡片
│   │   ├── client_tool.rs               # 远端 A2A agent → 本地 Tool
│   │   ├── auth.rs                      # HTTP Bearer Token 鉴权
│   │   └── sse.rs                       # SSE 解析（服务端/客户端共用）
│   │
│   ├── session.rs
│   ├── session/                         # ── 会话 ──
│   │   ├── model.rs                     # Session / State / PendingToolCall
│   │   ├── cost.rs                      # CostConfig（上下文/记忆/工具结果压缩）
│   │   ├── session_manager.rs           # SessionManager trait + 内存实现
│   │   ├── sqlite_manager.rs            # SqliteSessionManager（JSON 落库）
│   │   └── tool_confirmation.rs         # 审批协议与存取
│   │
│   ├── sandbox.rs
│   ├── sandbox/                         # ── 代码沙箱 ──
│   │   ├── config.rs                    # 环境变量开关
│   │   ├── podman.rs                    # Podman 容器执行器
│   │   ├── runner.rs                    # runner.py 内嵌（include_str!）
│   │   ├── runner.py                   # 沙箱内常驻进程（stdio JSON 协议）
│   │   ├── bridge.rs                    # 宿主工具 ↔ 沙箱回调协议
│   │   └── workspace.rs                 # 工作区路径校验
│   │
│   ├── multi_agent.rs
│   ├── multi_agent/                     # ── 多智能体 ──
│   │   ├── node.rs                      # AgentNode trait
│   │   └── workflow/
│   │       ├── sequential.rs  parallel.rs  loop.rs
│   │
│   ├── planning.rs
│   ├── planning/task.rs                 # Task / TaskStatus
│   │
│   ├── gaia.rs
│   ├── gaia/                            # ── 基准评测 ──
│   │   ├── dataset.rs  evaluator.rs  model.rs  solver.rs
│   │
│   ├── eval.rs
│   ├── eval/                            # ── 可观测性 / 评估采集层 ──
│   │   ├── mod.rs                       # 模块入口
│   │   ├── genai.rs                     # GenAI 语义约定属性构造器
│   │   ├── transcript.rs                # Transcript / TranscriptMessage / TranscriptPart
│   │   ├── outcome.rs                   # OutcomeSnapshot / OutcomeSource
│   │   ├── jsonl.rs                     # TraceRecord / JsonlTraceWriter
│   │   ├── cost.rs                      # token → 成本估算（需显式配置单价）
│   │   ├── redact.rs                    # 遥测内容脱敏
│   │   ├── telemetry.rs                 # Telemetry / TelemetryConfig（OTLP HTTP 导出）
│   │   └── observer/                    # ── AgentObserver 的后端实现 ──
│   │       ├── mod.rs                   # OTel 观测器的公开导出
│   │       └── otel.rs                  # 唯一认识 opentelemetry 的地方
│   │
│   ├── evolution/                       # ── RSI 进化引擎（eval 的消费者）──
│   │   ├── mod.rs                       # 模块入口与六维总览
│   │   ├── genome.rs                    # 六维基因组 + 全维度整树派生
│   │   ├── case.rs                      # capability / regression 用例加载
│   │   ├── metrics.rs                   # 工具/链路/回答/延迟/token/成本
│   │   ├── judge.rs                     # 回答准确率 LLM Judge
│   │   ├── candidate.rs                 # 六维候选生成（工具归属感知）
│   │   ├── experiment.rs                # 回放实验与评估温度固定
│   │   ├── gate.rs                      # 多目标门槛 + 目标用例守卫
│   │   ├── live.rs                      # LiveTree 热替换 / 回滚
│   │   ├── registry.rs                  # 模型注册表
│   │   ├── cycle.rs                     # 证据→候选→回放→判定→生效
│   │   └── store.rs                     # .zephyr/evolution.db
│   │
│   └── bin/
│       ├── gaia.rs                      # GAIA 评测入口
│       └── wikipedia_mcp_server.rs      # 本地 MCP Server
```

评估体系的 Python 侧独立在 `eval/` 目录：

```text
eval/                                    # ── 外部评估层（Python）──
├── trace_case.py                        # TraceCase 数据契约 + JSONL 加载
├── deterministic_metrics.py             # 工具正确性 / 终态断言 / schema 断言
├── pass_k.py                            # Wilson 置信区间 + pass^k + McNemar
├── test_deepeval_gate.py                # CI 门禁 CLI
├── test_deepeval_native.py              # DeepEval 原生 assert_test
├── observe.py                           # 指标观测报告（从 ClickHouse 聚合）
├── show_trace.py                        # 按 trace id 渲染 Langfuse 里的 span 树
├── badcase_to_regression.py             # Badcase 回流脚本
├── requirements.txt                     # Python 依赖（可选）
└── cases/                               # 回归用例
    ├── regression.jsonl                 # CI 回归集（全绿）
    └── examples/known_bad.jsonl         # 已知坏例（不参与门禁）

docker/                                 # ── 本地中间件 ──
└── langfuse/
    ├── docker-compose.yml               # Langfuse v4 栈（web / worker / ClickHouse / …）
    ├── generate-env.sh                  # 生成随机密钥与初始 API key（.env 不入库）
    └── .env                             # 本地密钥（gitignore）
```

CI 门禁定义在 `.github/workflows/eval-gate.yml`，主要 job：
`rust-checks`（fmt + clippy + test）、`regression-gate`（确定性回归）、`pass-k-gate`（稳定性）、`observability`（Langfuse 可用性探测），以及定时运行的 `badcase-refill`。

---

## 开发约定

- **配置集中**：模型名、端点、工具名一律放 `src/constant.rs`，业务代码不写魔法字符串
- **注释与文档**：中文注释 + 模块职责说明 + ASCII 流程图
- **注释类改动保持纯增量**：不改动既有代码逻辑
- **分层习惯**：共享内核（`src/conversation.rs` / `execution.rs` / `observation.rs` / `session/`）→ 能力层（`tool` / `llm` / `eval` / `knowledge` / `memory`）→ 编排层（`agent` / `evolution` / `a2a` / `multi_agent`）→ 应用层（`app`）。下层不得 `use` 上层；`tests/layer_boundaries.rs` 会在 CI 中检查
- **大文件拆子模块**：过大的单文件按概念拆成子目录（如 `src/a2a/card/`、`src/a2a/task_store/`、`src/app/`），import 集中在文件顶部
- **上游对齐**：与 `solenovex/rust-ai-agent` 上游保持文件树一致，上游以 `epNN` 形式打 tag
- **里程碑 tag**：本仓库的 `ep04`~`ep19`、`interactive-terminal`、`refactor-after-ep10` 等 tag **指向本项目自己的提交**（而非上游同名 tag 的提交），由代码比对（tree 哈希 / diff 行数 / 特征文件）确定对应关系，见「技术演进流程」的阶段总览表
- **安全边界**：文件路径必须过 `Workspace` 策略；外部工具输出必须包 `<tool_output>`；遥测内容导出前脱敏；新增危险工具必须覆写 `requires_confirmation()`
- **测试**：模块内 `#[cfg(test)]` 单元测试，内存库（`:memory:`）跑存储层测试，不依赖外部服务；分层边界与关键安全不变量有专门测试

### 常用命令

```bash
cargo build                        # 编译
cargo test                         # 单元测试
cargo test --all-targets -- --skip search::embedding --skip search::vector_search  # CI 同款（跳过网络用例）
cargo fmt                          # 格式化
cargo clippy --all-targets -- -D warnings  # lint（CI 门禁）
cargo run                          # 终端交互式 Agent（默认流式输出）
ZEPHYR_STREAMING=0 cargo run       # 关闭流式，使用完整 Markdown 渲染
cargo run -- 你的问题               # 单次问答
cargo run --example multi_agent -- parallel   # 多智能体演示
cargo run --example memory_demo                # 记忆闭环演示
cargo run --example knowledge_demo             # 文档知识库（RAG）演示
cargo run --example a2a_demo                   # A2A 协议端到端演示
cargo run --bin gaia               # GAIA 评测
```

---

## 已知限制与改进方向

| 现状                                                                               | 改进方向                                                                                                    |
| ---------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------- |
| `ContextOptimizer.compaction` 中 `enable_compaction` 默认关闭                      | 按场景开启                                                                                                  |
| 危险工具确认是阻塞式终端 `stdin` 读取                                              | 抽象为异步确认接口，适配 GUI / Web                                                                          |
| 控制面只有终端：提示词 / 工具 / RAG 只能改文件并重启                               | Tauri 控制台（设计见 `docs/design/web3-agent-tauri.md`）                                                    |
| 工具启用写死在 `src/app/builder.rs`，运行时不可决策                                | `ToolRegistry` + `ToolPolicy`（JSON 持久化，重启生效）                                                      |
| 本地只有 JSONL 文本，没有 trace 索引与逐步事件步号                                 | `LocalTraceStore` + `LiveObserver` + `step_markers`                                                         |
| 准确率只有 `evaluations` 表的两个裸数字，缺少逐轮逐用例的指标快照                  | `metric_snapshots` 表 + 分项对比（只落库，不重算判定）                                                      |
| capability 仍有偶发波动：temperature=0 也不完全消除模型随机性                      | 增加 trials / 更强规则，或引入可复现的模型采样参数                                                          |
| 自动进化每轮会消耗真实 token，没有单轮预算硬上限                                   | ✅ 已解决——`ZEPHYR_EVOLUTION_MAX_TOKENS`，超限跳过候选并可见（`src/evolution/budget.rs`）                   |
| 自动提升会直接热替换生效版本，用户看不见、也无法否决                               | ✅ 已解决——`activation_audit` 审计账 + `/evolve-log` 命令（`src/evolution/store.rs`）                       |
| 进化层**没有遗忘机制**：版本/提案只增不减，提示词越叠越长                          | ✅ 已解决——淘汰被明确证伪的进化规则，`evolved_hints` 记账 + 跨轮待淘汰清单（`src/evolution/forgetting.rs`） |
| 提案可见的用例与判分用的用例**同源**，过拟合与真变好不可区分                       | ✅ 已解决——`src/evolution/holdout.rs`，holdout 只对提案者隐藏，仍参与判分；holdout 劣化即硬否决             |
| 进化评估**没有沙箱**，评估期 `bash_tool` / `execute_python` / `delete_file` 全可用 | 进化期工具白名单 / 容器内评估（安全边界）                                                                   |
| 模型注册表未内置价格，成本参与门槛需要手工配置单价                                 | 提供默认价格表或从网关账单拉取；或用 token 预算替代（已部分解决）                                           |
| 热替换只覆盖 genome 中的维度；新增工具/agent 拓扑仍需重启                          | 把工具注册表与拓扑也纳入可版本化配置                                                                        |
| 目标守卫目前只要求 capability 用例改善，exploratory 失败不驱动进化                 | 按 tier/权重配置目标集合                                                                                    |
| 自动回滚只在样本口径一致且退化超过保守阈值时触发                                   | 引入更稳定的监控样本与在线漂移检测                                                                          |
| 当前用例的上下文约 3.4k token，其中工具 schema 占 70.8%                            | 按需工具披露 / 精简工具描述 / 把低频工具移出 assistant                                                      |
| LLM 提案可能通过证据校验但实际无效                                                 | 由回放与目标守卫拒绝；可增加提案规则的真实性/可执行性约束                                                   |
| 元改进只比较“被接受的候选”；底层用例太难时两个模板都可能没有候选                   | 提供可解的元评估用例，或对提案做更细的可执行性验证                                                          |
| 当前用例的上下文低于压缩/摘要阈值，压缩类成本杠杆难以触发                          | 增加长上下文用例，或按实际请求大小动态设定阈值                                                              |
| 沙箱仅支持 Podman，`--timeout` 等 flag 是 Podman 专属                              | 抽象容器运行时接口（`docker` 已可用，缺的是 flag 差异的完整抽象）                                           |
| `MAX_TRANSFERS = 8` 为固定常量                                                     | 改为可配置项                                                                                                |
| 沙箱 `lifetime` 到期后需重建会话，状态不跨容器                                     | 引入可持久化工作区卷                                                                                        |
| 取消 future 不保证终止已 spawn 的沙箱子进程                                        | 把 `Cancellation` 继续传入沙箱执行器                                                                        |
| 终端启动仍生成新的 `chat-<uuid>`，未按历史 session id 恢复                         | 增加 `--resume` / 最近会话恢复                                                                              |
| 只统计 token/成本，没有每回合/每任务的强制预算上限                                 | 在 `ExecutionContext` 上增加 budget 并在超限时中止                                                          |
| 流式输出直接打印增量，不做 Markdown 后处理                                         | 引入增量渲染器；当前可设 `ZEPHYR_STREAMING=0` 退回 termimad                                                 |
| RAG 重排是基于词覆盖的确定性重排，不是语义 reranker                                | 接入 cross-encoder 或 LLM reranker，并复用 `recall@k` / `MRR` 评估                                          |
| A2A SSE 只发状态/产物事件，没有 token 级增量                                       | 协议层无 token delta 定义；如需实时文本可另加扩展事件                                                       |
| A2A 服务端路径不调用 `Evaluator::finish_turn()`，不产生 JSONL Outcome 投影         | 在 `src/a2a/server/executor.rs` 收尾处补一次 `finish_turn()`                                                |
| 跨进程 A2A 没有 W3C `traceparent` 传播，远端会另起一棵独立 trace 树                | 在 A2A 客户端/服务端注入与提取 trace 上下文                                                                 |
| A2A 服务端默认绑定 `127.0.0.1`，无 TLS                                             | 对外暴露时加反向代理终结 TLS                                                                                |
| A2A 鉴权仅支持 Bearer Token 一种方案                                               | 扩展 `Authenticator` 支持 OAuth2 / mTLS                                                                     |
| A2A 推送通知（`PushNotificationConfig`）未实现                                     | 按规范补齐 webhook 回调                                                                                     |
| 采集层不内置评分，Judge 与门禁均需外部中间件在线                                   | 提供轻量本地降级（规则评分）供离线开发                                                                      |
| JSONL 轨迹只落本地文件，无跨进程汇聚                                               | 增加可选的 HTTP 上报端点                                                                                    |
| OTLP 导出失败仅告警，不阻断主流程                                                  | 增加采样率与失败率指标上报                                                                                  |
| `src/constant.rs` 的 `SYSTEM_INSTRUCTION` 只被示例使用，生产路径不用它             | 让终端提示词也走 `src/app/prompts.rs`，或把该常量降级到示例内                                               |

> **已解决的历史限制**（此前版本的 README 曾列为待办，现已落地）：
>
> | 历史限制                                 | 现状                                                     |
> | ---------------------------------------- | -------------------------------------------------------- |
> | `think()` 硬编码模型常量                 | 已改为 `self.model()`，并支持 `ZEPHYR_MODEL_*` 覆盖      |
> | 向量检索全表扫描 + 内存算余弦            | 知识库走 sqlite-vec `vec0` 近似最近邻（O(log N)）        |
> | 知识库只有向量召回，无关键词召回         | 已补 FTS5 + BM25，两路 RRF 融合排序                      |
> | 同 id 重复入库旧切片残留                 | `replace_chunks()` 先删旧切片再写新切片，入库幂等        |
> | `ToolBox` 为裸 `HashMap`，规则散落调用点 | 升为具名 `struct`，规则收进类型                          |
> | 会话与 A2A 任务只在内存，重启即丢        | 默认 `SqliteSessionManager` / `SqliteTaskStore`          |
> | A2A 异步模式不执行、取消只改状态         | `returnImmediately` 后台执行；`CancelTask` 取消 LLM/工具 |
> | 文件工具可访问任意路径                   | `ZEPHYR_WORKSPACE_ROOT` + canonicalize + zip-slip 防护   |
> | 工具输出可被当作指令执行                 | 统一 `<tool_output>` 包装 + 固定安全指令                 |
> | 主 LLM 路径无超时/重试、无真流式         | `llm::retry` + SSE 流式 + 未吐字失败回退                 |
> | 轨迹没有 token/成本/步数/转移路径        | `TraceRecord` 新增对应字段与可选成本估算                 |
> | 三个模块环（agent ↔ llm/session/tool）   | 共享内核下沉 + `tests/layer_boundaries.rs` 守护          |

---

## 致谢与参考

- 上游仓库：https://github.com/solenovex/rust-ai-agent
- A2A 协议：https://a2a-protocol.org
- LLM 网关：阿里云百炼（DashScope）OpenAI 兼容模式
- 关键依赖：`async-openai`、`rmcp`（MCP）、`axum`（A2A 服务端）、`async-stream`（A2A SSE）、`subtle`（常量时间比较）、`rusqlite`（bundled + vtab + functions）、`sqlite-vec`（向量索引）、`schemars`、`tiktoken-rs`、`backon`、`termimad`、`opentelemetry` + `opentelemetry-otlp`（GenAI 可观测性）
  - `rusqlite` 的 `vtab` feature 是 `vec0` 虚表的前提；`functions` feature 用于注册自定义分词函数
  - `sqlite-vec` 是进程级 auto extension，**必须在建立连接前注册**，否则连接看不到 `vec0` 模块
  - `opentelemetry-otlp` 只走 OTLP over HTTP（Langfuse 不支持 gRPC）；显式设置 endpoint 时它**原样使用**，需写完整 traces 路径
- 可观测性规范：[OpenTelemetry GenAI Semantic Conventions](https://opentelemetry.io/docs/specs/semconv/gen-ai/)
