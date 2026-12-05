# Zephyr

AI Agent framework in Rust.

基于 Rust 从零实现的 AI Agent 框架：自带 ReAct 式运行时、工具系统、会话管理、长期记忆、文档知识库（RAG）、上下文优化器、MCP 客户端、代码沙箱、技能（Skill）加载、多智能体编排与 **A2A 协议**（Agent 间跨进程调用），并附带 GAIA 基准评测入口与 RSI 进化引擎。

- crate 名：`zephyr`（edition 2024）
- LLM 网关：百炼 DashScope 的 OpenAI 兼容接口（`async-openai`）
- 技术演进路线：[技术演进流程](docs/guides/evolution/README.md)（ep04 → ep19 及交互/重构里程碑，共 23 个 tag，全部指向本项目自己的提交；2026-12 在 PR #1 中完成生产级加固；另有 4 个 `rsi-*` tag 记录早期改进主线（已被 evolution 引擎替换））
- 当前生产级能力：分层共享内核、LLM 超时/重试、SSE 流式输出、SQLite 会话与 A2A 任务持久化、文件工作区边界、工具输出不可信标记、观测契约与 OTel GenAI 采集、OTel 脱敏、RAG 重排与 `recall@k` / `MRR` 评估、轨迹 token/成本记录、CI Rust 门禁
- 自我进化主线：`src/evolution/` 多维基因组（提示词 / 模型 / 预算 / 工具策略 / 工具链路 / temperature / 成本）——证据 → 候选 → 回放 → 多目标门槛 + 目标用例守卫 + holdout → `LiveTree` 热替换；评估期工具白名单、单轮 token 预算、课程排序与可核实默认单价；状态落在 `.zephyr/evolution.db`
- 下一步（RFC 提案）：Tauri 2.0 综合 Agent 控制台——把已有的库层能力接成「可观察 / 可编辑 / 可度量 / 可自我迭代」的产品，见 [RFC 0003](docs/rfcs/0003-tauri-agent-console.md)

---

## 文档导航

> 状态约定：`architecture` / `modules` / `guides` 描述**当前实现**；
> `design` 与 `evolution` 是**已完成事项的历史记录**，用于理解项目为什么是现在这样；
> `rfcs` 是**未实施**的提案。

### 演进与阅读

| 主题 | 文档 |
| ---- | ---- |
| 技术演进历史（已完成：ep04 → ep19 + 重构 + RSI） | [docs/guides/evolution/README.md](docs/guides/evolution/README.md) |
| 代码阅读路线 | [docs/guides/reading-guide.md](docs/guides/reading-guide.md) |

### 架构与流程

| 主题 | 文档 |
| ---- | ---- |
| 架构总览（图集 / 项目全景脑图 / 分层架构） | [docs/architecture/overview.md](docs/architecture/overview.md) |
| 系统集成总览（启动装配 / 回合时序 / 集成点） | [docs/architecture/integration.md](docs/architecture/integration.md) |
| Agent 运行主流程 | [docs/architecture/runtime-flow.md](docs/architecture/runtime-flow.md) |
| 模块详解（`src/agent/`、`src/llm/`、`src/search/` …） | [docs/architecture/modules.md](docs/architecture/modules.md) |

### 能力模块

| 主题 | 文档 |
| ---- | ---- |
| 回调机制（Callback） | [docs/modules/callback.md](docs/modules/callback.md) |
| 工具系统 | [docs/modules/tools.md](docs/modules/tools.md) |
| A2A 协议（Agent2Agent） | [docs/modules/a2a.md](docs/modules/a2a.md) |
| 终端应用组装层 | [docs/modules/terminal-app.md](docs/modules/terminal-app.md) |
| 长期记忆系统 | [docs/modules/memory.md](docs/modules/memory.md) |
| 文档知识库（RAG） | [docs/modules/knowledge.md](docs/modules/knowledge.md) |
| 检索专题（向量 / FTS5 / RRF） | [docs/knowledge/zephyr-retrieval.md](docs/knowledge/zephyr-retrieval.md) |
| 上下文优化器 | [docs/modules/context-optimizer.md](docs/modules/context-optimizer.md) |
| 会话与事件模型 | [docs/modules/session.md](docs/modules/session.md) |
| GAIA 基准评测 | [docs/modules/gaia.md](docs/modules/gaia.md) |
| 评估与可观测性架构 | [docs/modules/evaluation.md](docs/modules/evaluation.md) |
| 控制台与平台化（RFC 0003） | [docs/modules/console-platform.md](docs/modules/console-platform.md) |

### 开发与配置

| 主题 | 文档 |
| ---- | ---- |
| 配置项（常量 / 环境变量 / 持久化文件） | [docs/guides/configuration.md](docs/guides/configuration.md) |
| 目录结构 | [docs/guides/project-structure.md](docs/guides/project-structure.md) |
| 开发约定与常用命令 | [docs/guides/development.md](docs/guides/development.md) |
| 已知限制与改进方向 | [docs/guides/limitations.md](docs/guides/limitations.md) |
| 重构记录：简洁代码之道 | [docs/guides/refactoring.md](docs/guides/refactoring.md) |
| 已结束的设计记录（历史） | [docs/design/](docs/design/) |
| 新需求 / 设计提案（RFC） | [docs/rfcs/](docs/rfcs/) |

---

## 系统架构

```mermaid
flowchart TB
    subgraph ENTRY["入口"]
        REPL["终端 REPL"]
        A2A["A2A Server / Client"]
    end
    subgraph APP["应用层 src/app"]
        BUILD["build_app 装配"]
        TURN["run_turn 回合"]
    end
    subgraph ORCH["编排层"]
        AGENT["agent runtime / tree"]
        EVOL["evolution 进化引擎"]
    end
    subgraph CAP["能力层"]
        LLM["llm"]
        TOOL["tool / MCP / sandbox"]
        MEM["memory / knowledge"]
        EVAL["eval 采集层"]
    end
    subgraph CORE["共享内核"]
        SESS["session"]
        EXEC["execution"]
        OBS["observation 契约"]
    end
    REPL --> TURN
    A2A --> AGENT
    BUILD --> TURN
    TURN --> AGENT
    TURN --> EVOL
    TURN --> EVAL
    AGENT --> LLM
    AGENT --> TOOL
    AGENT --> MEM
    AGENT --> SESS
    AGENT --> EXEC
    AGENT --> OBS
    EVOL --> AGENT
    EVOL --> EVAL
    EVAL --> OBS
    EVAL --> EXT["Langfuse / JSONL 门禁"]
```

启动装配顺序、一次回合的模块协作时序与集成点清单见
[系统集成总览](docs/architecture/integration.md)。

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
| 进化基因组     | 提示词 / 模型 / 步数 / max_tokens / temperature / 工具集 / 工具链路 / 成本配置              | `src/evolution/genome.rs`                                            |
| 回放实验       | 同批用例、k 次、独立会话；回答用 Judge，工具/链路/延迟/token/成本为确定性指标               | `src/evolution/experiment.rs`、`metrics/`                            |
| 多目标门槛     | 回归 pass^k、工具/链路、延迟/token/成本预算 + McNemar                                       | `src/evolution/gate/`                                                |
| 提升审计       | 每次提升记账（维度/理由/判定原文/质量前后/自动或人工）；`/evolve-log` 查看                  | `src/evolution/store.rs`、`src/app/commands.rs`                      |
| 遗忘机制       | 淘汰被**明确证伪**的进化规则；原始提示词一条不少；提示词长度有界                            | `src/evolution/forgetting.rs`                                        |
| 隐藏测试集     | 提案者看不到 holdout 的失败证据；holdout 仍参与判分；劣化即硬否决                           | `src/evolution/holdout.rs`                                           |
| 评估隔离       | 评估期工具**白名单**；危险工具（删文件/跑代码/传文件）不在工具箱里；`/evolve` 可见          | `src/evolution/isolation.rs`                                         |
| 成本并列报告   | 内置**可核实**默认单价（带来源与生效月份）；三级覆盖；未命中则不编数字                      | `src/evolution/pricing.rs`                                           |
| 进化课程排序   | 按 tier → 失败率 → `case_id` 排学习数据；与 CI 侧规则**逐项一致**                           | `src/evolution/curriculum.rs`                                        |
| 目标口径统一   | 「必须修的」= 提案证据 = `pass_k < 1.0`（全部 tier）；门槛用 `pass_k` 判定                  | `src/evolution/gate/`                                                |
| 单轮预算       | `ZEPHYR_EVOLUTION_MAX_TOKENS` 硬上限；超限跳过候选且**可见**                                | `src/evolution/budget.rs`                                            |
| 目标用例守卫   | 本轮失败证据（全部 tier）必须提升 `pass_k`，否则拒绝“假进化”                                | `src/evolution/gate/`、`cycle.rs`                                    |
| 热替换 / 回滚  | `LiveTree` 回合边界原子替换；回滚生成新代数；REPL 与 A2A 共用                               | `src/evolution/live.rs`                                              |
| 进化持久化     | `.zephyr/evolution.db`：基因组 / 逐次指标 / 激活历史 / 诊断字段                             | `src/evolution/store.rs`                                             |
| 成本维度       | 上下文阈值 / 压缩开关 / 记忆 top_k / 工具结果压缩与硬截断                                   | `src/session/cost.rs`、`src/evolution/genome.rs`                     |
| token 明细     | 指令 / 记忆 / 策略 / 历史 / 工具调用 / 工具结果 / 工具 schema                               | `src/execution.rs`、`src/eval/jsonl.rs`                              |
| LLM 提案       | 用失败证据（真实回答 + Judge 理由）生成带引用的候选规则；拒绝幻觉引用                       | `src/evolution/proposal.rs`                                          |
| 元改进         | 提案模板可版本化；用两轮普通进化探针的结果对比，而非模板文本                                | `src/evolution/meta.rs`                                              |
| 文档知识库     | 文档 → 切片 → embedding → SQLite 落库 → **混合检索（向量 + BM25 + RRF）→ 词覆盖重排**       | `src/knowledge/`                                                     |
| 检索评估       | `recall@k` / `MRR` 指标，可用小语料验证重排是否真的有用                                     | `src/knowledge/rerank.rs`                                            |
| 知识库工具     | `search_knowledge` / `add_knowledge`，Agent 主动检索与入库                                  | `src/tool/knowledge_tool.rs`                                         |
| GitHub 数据    | `github_stars` 精确查询仓库 Star 数（可用 `GITHUB_TOKEN` 提升限额）                         | `src/tool/github_stars.rs`                                           |
| 上下文优化     | token 计数、结果压缩、滑动窗口、增量摘要                                                    | `src/agent/callback/before_llm_callback/context_optimizer/`          |
| 结构化输出     | `ask::<T>()` 强制 JSON Schema 严格模式 + 指数退避重试                                       | `src/llm/ask.rs`                                                     |
| LLM 可靠性     | 统一超时 + 429/5xx 指数退避；流式失败且未吐字时自动回退到一次性请求                         | `src/llm/retry.rs`、`src/agent/runtime/think.rs`                     |
| 流式输出       | SSE content delta 实时输出；工具参数内部聚合；`ZEPHYR_STREAMING=0` 可退回完整 Markdown 渲染 | `src/agent/runtime/think.rs`、`src/app/turn.rs`                      |
| MCP 客户端     | 通过子进程 stdio 接入外部 MCP Server，动态注册工具                                          | `src/tool/mcp/`                                                      |
| 文件工具边界   | 读/列/删/解压受 `ZEPHYR_WORKSPACE_ROOT` 约束，拒绝 `..`、绝对路径与 symlink 逃逸            | `src/tool/file/policy.rs`                                            |
| 工具输出安全   | 外部工具结果包进 `<tool_output>` 并声明为不可信数据，防止 prompt injection                  | `src/conversation.rs`、`src/agent/model.rs`                          |
| 遥测脱敏       | OTel 内容属性导出前脱敏 `sk-*` / Bearer / JSON/env 里的 key、token                          | `src/eval/redact.rs`                                                 |
| 观测契约       | `AgentObserver` + RAII scope；OTel 只是可插拔后端之一                                       | `src/observation.rs`、`src/eval/observer/otel.rs`                    |
| 采集双投影     | Transcript → OTLP/Langfuse；Outcome → JSONL，采集与判定解耦                                 | `src/eval/transcript.rs`、`outcome.rs`、`jsonl.rs`                   |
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
| 代码沙箱       | Podman / Docker 容器内跑 Python / Bash，宿主工具经 bridge 回调                              | `src/sandbox/`、`src/tool/code/`                                     |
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
| `GITHUB_TOKEN`                                      | GitHub Token      | 可选，提高 `github_stars` 的 API 速率限制                                                                                                 |
| `PDFIUM_LIB_PATH`                                   | PDFium 库路径     | 可选，读取 PDF 附件时指定动态库位置                                                                                                       |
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
| `ZEPHYR_EVOLUTION_MAX_TOKENS`                       | 单轮进化预算      | 单轮 token 硬上限；`0` 或未设置表示不限                                                                                                   |
| `ZEPHYR_EVOLUTION_HOLDOUT_RATIO`                    | 隐藏测试集比例    | 默认 `0.2`；设 `0` 关闭切分                                                                                                               |
| `ZEPHYR_CNY_USD_RATE`                               | 人民币→美元汇率   | 默认 `0.14`，用于内置模型价格换算                                                                                                         |
| `ZEPHYR_EVOLUTION_AUTO`                             | 自动进化开关      | 默认 `1`；设 `0` 只保留手动 `/evolve run`                                                                                                 |
| `ZEPHYR_EVOLUTION_EVERY_TURNS`                      | 自动进化间隔      | 默认 `10` 个用户回合                                                                                                                      |
| `ZEPHYR_EVOLUTION_TRIALS`                           | 每条用例试验次数  | 默认 `2`；越大越稳，成本越高                                                                                                              |
| `ZEPHYR_EVOLUTION_MAX_CASES`                        | 每轮用例上限      | 默认 `6`                                                                                                                                  |
| `ZEPHYR_EVOLUTION_MAX_CANDIDATES`                   | 每轮候选上限      | 默认 `4`                                                                                                                                  |
| `ZEPHYR_EVOLUTION_GENERATIONS`                      | 多代搜索上限      | 默认 `1`；设为 `2+` 时逐代继续改进                                                                                                        |
| `ZEPHYR_EVOLUTION_AUTO_ROLLBACK`                    | 自动回滚          | 默认 `1`；生效版本显著退化时回到父版本                                                                                                    |
| `ZEPHYR_EVOLUTION_LLM_PROPOSALS`                    | LLM 提案          | 默认 `1`；每代用失败证据生成一个额外提示词候选                                                                                            |
| `ZEPHYR_EVOLUTION_TEMPERATURE`                      | 评估温度          | 默认 `0.0`，并写入被提升的 genome                                                                                                         |
| `ZEPHYR_MODEL_REGISTRY` / `ZEPHYR_EVOLUTION_MODELS` | 模型注册表        | 前者是 JSON 文件路径（含单价）；后者是逗号分隔的候选模型名                                                                                |
| `ZEPHYR_OTEL_ENABLED` / `ZEPHYR_EVAL_TRACE_ENABLED` | 采集层开关        | 默认都开；设 `0` 关闭 OTLP 导出 / JSONL 轨迹落盘                                                                                          |
| `ZEPHYR_OTEL_RECORD_CONTENT`                        | 内容录制开关      | 默认开；设 `0` 不记录输入/输出内容                                                                                                        |
| `ZEPHYR_OTEL_TRACE_ID`                              | 上游 trace id     | 可选，32 位十六进制；把本次 span 挂到已存在的 trace 上                                                                                    |
| `LANGFUSE_HOST` / `_PUBLIC_KEY` / `_SECRET_KEY`     | Langfuse 接入     | 未设置时回退读取 `docker/langfuse/.env`                                                                                                   |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` / `_HEADERS`   | OTLP 端点/请求头  | 可选，显式指定 traces 端点与鉴权头                                                                                                        |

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

# 写入示例知识库（供知识库演示复用）
cargo run --example seed_knowledge

# 查看隐藏测试集（holdout）切分预览
cargo run --example holdout_preview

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

> 采集、评测与门禁的一键流程见 `make help`（或 `make pipeline-local` 在无 Docker 环境跑完整闭环）。

### 4. 交互式主程序演示了什么

`src/main.rs` 驱动一个行式 REPL：保留终端滚动与复制粘贴，助手回答用 Markdown 渲染（`termimad`）。真正的装配与回合逻辑在 `src/app/`，主程序启动后是一棵 Agent 树：

```text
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

```text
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
/evolve-log  查看提升审计账（谁改的、为什么改、质量变化）
/clear       清屏
/quit        退出
```

> MCP、沙箱、长期记忆、文档知识库、A2A 都是**可选能力**：启动失败时程序会打印 warning 并回退到基础工具集，不影响对话。

---

## 致谢与参考

- A2A 协议：[a2a-protocol.org](https://a2a-protocol.org)
- LLM 网关：阿里云百炼（DashScope）OpenAI 兼容模式
- 关键依赖：`async-openai`、`rmcp`（MCP）、`axum`（A2A 服务端）、`async-stream`（A2A SSE）、`subtle`（常量时间比较）、`rusqlite`（bundled + vtab + functions）、`sqlite-vec`（向量索引）、`schemars`、`tiktoken-rs`、`backon`、`termimad`、`opentelemetry` + `opentelemetry-otlp`（GenAI 可观测性）
  - `rusqlite` 的 `vtab` feature 是 `vec0` 虚表的前提；`functions` feature 用于注册自定义分词函数
  - `sqlite-vec` 是进程级 auto extension，**必须在建立连接前注册**，否则连接看不到 `vec0` 模块
  - `opentelemetry-otlp` 只走 OTLP over HTTP（Langfuse 不支持 gRPC）；显式设置 endpoint 时它**原样使用**，需写完整 traces 路径
- 可观测性规范：[OpenTelemetry GenAI Semantic Conventions](https://opentelemetry.io/docs/specs/semconv/gen-ai/)
