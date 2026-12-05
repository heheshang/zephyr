# 技术演进流程

> 定位：本目录是**已完成的演进历史**，用于理解项目如何走到今天；**不是路线图**。
> 未完成事项见 `docs/guides/limitations.md` 与 `docs/rfcs/`；
> 当前行为以 `src/` 与 `docs/architecture/` 为准。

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
        进化基因组 : prompt / model / budget / tools / chain / temperature / cost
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
| ⑯ 本项目增强       | （持续叠加）                  | 多提交                                        | —          | —          | 项目独有能力怎么持续叠加                                     | 技能加载、github_stars、上下文优化增强等                                                                |
| ⑰ 文档知识库       | `ep15`                        | `022c7cc`                                     | 2026-11-28 | 20 文件    | 怎么让外部文档变成可检索的向量知识库                         | `src/knowledge/`、混合检索、知识库工具                                                                  |
| ⑱ A2A 协议         | `ep16`                        | `dc4d564`                                     | 2026-11-28 | 21 文件    | 怎么让 Agent 跨进程互相调用                                  | `src/a2a/`、Agent Card、JSON-RPC、SSE                                                                   |
| ⑲ 终端分层重构     | （同 `ep16`）                 | `041cf33`                                     | 2026-11-28 | 9 文件     | 怎么让 `main.rs` 只管进程生命周期                            | `src/app/`、`src/agent/tree.rs`                                                                         |
| ⑳ 评估采集层       | `ep17`                        | `4398bd7`                                     | 2026-11-29 | 38 文件    | 怎么让 Agent 的每一步可被外部框架评判                        | `src/eval/`、`eval/`、`docker/langfuse/`                                                                |
| ㉑ 评测解耦        | `ep18`                        | `ccb358b`                                     | 2026-11-29 | —          | 怎么让评测代码与 agent 运行时彻底解耦                        | `src/eval/` 只采集，`eval/` 只评判                                                                      |
| ㉒ A2A 模块化      | `ep19`                        | `254f1bc`                                     | 2026-11-29 | —          | 怎么让 A2A 层按职责拆分、统一阻塞/流式处理                   | `src/a2a/{card,client,server,task_store}/`                                                              |
| ㉓ 简洁化重构      | `refactor-simplify-core`      | `120efee`                                     | 2026-11-30 | —          | 怎么修复被绕过的字段、删死代码、消重复                       | `Agent::model` 修复、锁中毒不 panic                                                                     |
| ㉔ 核心封装重构    | `refactor-core-encapsulation` | `8401bac`                                     | 2026-12-02 | 38 文件    | 怎么让"已经写好的意图"真正落到代码里                         | `ToolBox` 具名类型、`Agent` 字段私有化、`src/app/input.rs`                                              |
| ㉕ 生产级加固      | PR #1（无新 tag）             | `6f75892` / `58ad50f` / `93e8221` / `98a72a8` | 2026-12-04 | 约 80 文件 | 怎么从"能跑"走到"可生产"：分层、取消、持久化、成本、安全边界 | `conversation` / `execution` / `observation` 内核、SQLite 会话/任务、`AgentProfile`、RAG 重排、轨迹成本 |
| ㉖ RSI 进化引擎 v2 | 无新 tag                      | `a95159c` / `8f695d4` / `a525a11` 等          | 2026-12-04 | 约 30 文件 | 怎么让 Agent 在多个维度上用证据改进自己，并热替换生效        | `src/evolution/`、进化基因组、目标守卫、`LiveTree`、诊断落库                                            |

> **tag 与提交的对应关系说明**：
>
> - 里程碑 tag（`ep04`~`ep19`）**指向本项目自己的提交**；
> - 部分 tag 指向的是该阶段的**最后一个提交**（因此含 docs 回填），
>   而阶段总览表里给出的 `041cf33` / `0174e3b` 是该阶段的**特性提交**——
>   两者都在历史里，只是角色不同；
> - `refactor-*` 两个 tag 是重构里程碑。

---

## 分册

- [阶段 ①–⑩：LLM 接入 → 分层重构（ep04 → ep11-refactored）](phase-01-10.md)
- [阶段 ⑪–⑱：规划与反思 → A2A 协议（ep12 → ep16）](phase-11-18.md)
- [阶段 ⑲–㉖：终端分层 → RSI 进化引擎（ep16 → ep26）](phase-19-26.md)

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
