# 系统集成总览

本文回答两个问题：

1. **启动时**各模块按什么顺序装配？
2. **一次请求**如何穿过各层，哪些模块在什么时机被调用？

> 模块内部的实现细节见 [模块详解](modules.md) 与 [模块文档](../modules/)；
> 这里只画「连接关系」与「调用时序」。

## 1. 分层与集成总图

依赖方向是单向的：应用层 → 编排层 → 能力层 → 共享内核。
观测相关的依赖是反向的：后端（`src/eval/observer/otel.rs`）实现
`src/observation.rs` 的契约，而不是内核依赖 OTel。

```mermaid
flowchart TB
    subgraph APP["应用层 src/app · src/main.rs"]
        MAIN["main.rs<br/>进程生命周期"]
        BUILD["build_app<br/>装配"]
        TURN["run_turn<br/>一个用户回合"]
        CMDS["commands<br/>斜杠命令"]
        A2ASRV["A2A Server<br/>/rpc + SSE"]
    end

    subgraph ORCH["编排层"]
        AGENT["agent/<br/>runtime + tree + callbacks"]
        EVOL["evolution/<br/>cycle + live + gate"]
        MULTI["multi_agent/"]
        IMPL["eval/<br/>采集层"]
    end

    subgraph CAP["能力层"]
        LLM["llm/"]
        TOOL["tool/"]
        MEM["memory/ + strategies"]
        KB["knowledge/"]
        SBOX["sandbox/"]
        PLANNING["planning/"]
        GAIA["gaia/"]
    end

    subgraph CORE["共享内核"]
        CONV["conversation.rs<br/>事件模型"]
        EXEC["execution.rs<br/>执行上下文"]
        OBS["observation.rs<br/>观测契约"]
        SESS["session/<br/>会话与审批"]
    end

    MAIN --> BUILD
    BUILD --> TURN
    BUILD --> A2ASRV
    TURN --> AGENT
    TURN --> EVOL
    TURN --> IMPL
    CMDS --> EVOL
    A2ASRV --> AGENT
    A2ASRV --> EVOL

    AGENT --> LLM
    AGENT --> TOOL
    AGENT --> SESS
    AGENT --> OBS
    AGENT --> CONV
    AGENT --> EXEC
    AGENT --> MULTI

    EVOL --> AGENT
    EVOL --> IMPL
    EVOL --> SESS

    TOOL --> SBOX
    TOOL --> KB
    TOOL --> MEM
    TOOL --> LLM

    MEM --> SESS
    KB --> LLM
    PLANNING --> CONV
    GAIA --> AGENT
    GAIA --> TOOL

    IMPL --> OBS
    IMPL --> CONV
    IMPL --> EXEC
```

## 2. 启动装配时序

`build_app` 的顺序不是随意的：**工具箱、观测器、A2A peer 都必须在
agent 树构造之前确定**，因为它们是 `Agent` 构造时固定的字段。

```mermaid
sequenceDiagram
    autonumber
    participant M as main.rs
    participant B as app::builder
    participant T as build_toolbox
    participant C as 可选能力
    participant P as A2A peers
    participant E as Evaluator
    participant A as Agent 树
    participant L as LiveTree
    participant S as A2A Server

    M->>B: build_app(args)
    B->>B: model + SqliteSessionManager<br/>（失败回退内存）
    B->>T: build_toolbox()
    T-->>B: MCP 工具 + 基础工具<br/>失败则 build_basic_toolbox()
    B->>C: init_memory / init_knowledge / register_code_tools
    C-->>B: 各自 Option，失败只 warning
    B->>P: discover_peers + attach_peers
    P-->>B: 远端 A2ATool 挂进工具箱
    B->>E: Evaluator::init(...) → observer
    E-->>B: OTel / JSONL 后端（失败降级 NullObserver）
    B->>A: PROFILES.take_tools → 专家 + 根助手
    A-->>B: 完整 Agent 树
    B->>L: EvolutionStore::open + LiveTree::new(root)
    L-->>B: 基线快照
    B->>S: start_server(root, live)
    S-->>B: 监听地址（一次性模式跳过）
    B-->>M: App { live, evaluator, evolution_store, ... }
```

**顺序约束**（代码注释里也反复强调）：

| 步骤 | 为什么必须在这个位置 |
| --- | --- |
| MCP / 工具搬运 | 工具箱建好后是 `Arc`，agent 构造后无法再增删 |
| A2A peer 发现 | 远端工具必须挂进**根助手构造前**的工具箱 |
| Evaluator → observer | 观测器是 `Agent` 字段，晚注入会静默退化成 `NullObserver` |
| LiveTree | 必须持有完整基线树，才能做整树派生与热替换 |
| A2A Server | 需要 `root` 与 `live` 才能对外提供真实 agent |

## 3. 一次用户回合的模块协作

```mermaid
sequenceDiagram
    autonumber
    participant U as 用户
    participant T as app::run_turn
    participant L as LiveTree
    participant A as Agent runtime
    participant CB as callbacks
    participant S as SessionManager
    participant LLM as LLM
    participant TOOL as Tool
    participant O as AgentObserver
    participant EV as Evaluator
    participant EC as EvolutionCycle

    U->>T: 输入
    T->>L: refresh() + current()
    L-->>T: snapshot(root, agents, genome)
    T->>T: 复位 context / 注入 cost 配置
    T->>A: run_in_context(context)

    A->>S: get_or_create + save
    A->>CB: before_llm_callbacks<br/>策略 → 记忆 → 上下文优化
    CB-->>A: 改写后的 LlmRequest
    A->>O: start_agent / start_chat
    A->>LLM: think(request)
    LLM-->>A: 文本 / tool_calls / usage

    alt 有工具调用
        A->>TOOL: act_all(tool_calls)
        TOOL-->>A: 工具结果（外部内容包 <tool_output>）
        A->>O: start_tool / finish
    else 危险工具
        A->>S: add_pending_tool_call
        A-->>T: PendingConfirmation
        T->>U: 询问 y/n
        U-->>T: confirmations
        T->>A: 带确认结果继续 run_in_context
    end

    A-->>T: Complete(output, context)
    T->>S: save(context.session)
    T->>EV: finish_turn(context, speaker, success)
    EV->>O: 结束根 span
    EV-->>EV: Transcript / Outcome → JSONL / OTLP
    T->>EC: schedule_evolution_if_due()
    EC-->>EC: 后台 证据 → 候选 → 回放 → 门槛
```

### 回调在回合中的位置

三个 `before_llm_callbacks` 按注册顺序执行，顺序本身就是语义：

```mermaid
flowchart LR
    REQ["session.events<br/>→ LlmRequest"] --> STR["StrategyInjection<br/>注入该 agent 的规则"]
    STR --> MEM["MemoryInjection<br/>检索相关长期记忆"]
    MEM --> OPT["ContextOptimizer<br/>按 token 阈值压缩"]
    OPT --> LLM["LLM 请求"]
```

「指令先于参考」：策略规则是模型**该怎么做**，记忆片段是**过去怎么做过**。
两者都必须在 `ContextOptimizer` 之前注入，否则注入内容不计入压缩阈值。

## 4. 数据与状态流转

```mermaid
flowchart LR
    subgraph SESSION["会话"]
        EVENTS["Session.events<br/>AgentEvent[]"]
        PENDING["pending_tool_calls<br/>+ state"]
    end

    subgraph OBS["采集"]
        TRANS["Transcript<br/>完整轨迹"]
        OUT["Outcome<br/>环境终态"]
        JSONL[(".zephyr/traces/*.jsonl")]
        OTLP["OTLP HTTP"]
        LANGFUSE["Langfuse<br/>Judge / 观测"]
    end

    subgraph LEARN["学习与改进"]
        MEMDB[(".zephyr/memory.db<br/>strategy.db")]
        KBDB[(".zephyr/knowledge.db")]
        EVODB[(".zephyr/evolution.db")]
        LIVE["LiveTree<br/>生效基因组"]
    end

    EVENTS --> TRANS
    EVENTS --> OUT
    TRANS --> OTLP
    OUT --> JSONL
    OTLP --> LANGFUSE
    JSONL --> GATE["eval/*.py<br/>确定性门禁"]

    MEMDB --> MEM["MemoryInjection<br/>StrategyInjection"]
    KBDB --> TOOL["search_knowledge /<br/>add_knowledge"]
    MEM --> EVENTS
    TOOL --> EVENTS

    EVENTS --> EVAL["Evaluator::finish_turn"]
    EVAL --> EVODB
    EVODB --> LIVE
    LIVE --> EVENTS
    LIVE --> A2A["A2A Server<br/>每任务快照"]
```

## 5. 集成点清单

| 集成点 | 调用方 | 被调用方 | 代码位置 | 失败时的行为 |
| --- | --- | --- | --- | --- |
| 工具箱装配 | `build_app` | `build_toolbox` / MCP | `src/app/builder.rs` | warning + `build_basic_toolbox()` |
| 可选能力 | `build_app` | 记忆 / 知识库 / 沙箱 / 技能 | `src/app/builder.rs` | warning + 关闭对应工具 |
| A2A peer | `build_app` | `A2AClient` → `A2ATool` | `src/app/a2a.rs` | 跳过可达失败的 peer |
| 观测器 | `build_app` | `Evaluator::init` → `AgentObserver` | `src/app/evaluation.rs` | 降级 `NullObserver` |
| 回调 | `build_app` | `Callbacks::decorate` | `src/app/builder.rs` | 可选回调缺席即不挂载 |
| 回合执行 | `run_turn` | `Agent::run_in_context` | `src/app/turn.rs` | 返回 `Error`，仍写失败轨迹 |
| 热替换 | `run_turn` / A2A executor | `LiveTree::current` | `src/app/turn.rs`、`src/a2a/server/executor.rs` | warning，继续用当前快照 |
| 回合采集 | `run_turn` | `Evaluator::finish_turn` | `src/app/evaluation.rs` | warning，不影响回答 |
| 后台进化 | `run_turn` | `EvolutionCycle` | `src/app/mod.rs`、`src/evolution/cycle.rs` | 后台任务，失败只记录 |
| A2A 服务端 | `build_app` | `A2AServer::serve` | `src/app/a2a.rs` | warning，对话不受影响 |
| 跨进程委派 | 本地 `Tool` | `A2ATool` → 远端 `A2AServer` | `src/a2a/client_tool.rs` | 工具错误作为结果返回 |

## 6. 新增模块的接入检查表

1. **先定契约，再填实现**：跨层共享的类型放共享内核
   （`conversation.rs` / `execution.rs` / `observation.rs` / `session/`）。
2. **检查装配顺序**：工具箱、观测器、A2A peer 必须早于 agent 树构造。
3. **保持单向依赖**：下层不得 `use` 上层；`tests/layer_boundaries.rs` 会检查。
4. **失败偏向可用**：可选能力初始化失败只 warning，不阻断主对话。
5. **不要在库层打印**：`src/agent/` 与能力层只返回结果，终端回显在 `src/app/`。
6. **补集成文档**：新增外部依赖或跨层调用时，更新本文的集成点清单。

> 相关文档：[Agent 运行主流程](runtime-flow.md)、
> [分层架构](overview.md)、[模块详解](modules.md)。
