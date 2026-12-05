# 终端应用组装层

`src/app/` 是终端应用的**组装层**。`src/main.rs` 只负责**进程的生命周期**：

```text
  解析参数 ──▶ 组装应用 ──▶ REPL 循环 ──▶ 退出
```

对应的装配依赖：

```mermaid
flowchart TD
    MAIN["main.rs"] --> BUILD["build_app"]
    BUILD --> TOOL["build_toolbox<br/>MCP 失败 → 基础工具箱"]
    TOOL --> OPT["记忆 / 策略 / 知识库<br/>失败只 warning"]
    OPT --> PROFILE["profiles 工具搬运 + github_stars"]
    PROFILE --> CODE["register_code_tools<br/>沙箱工具与技能"]
    CODE --> PEER["discover_peers / attach_peers"]
    PEER --> EVAL["Evaluator::init → observer"]
    EVAL --> AGENTS["专家 agent + 根 agent + callbacks"]
    AGENTS --> LIVE["EvolutionStore + LiveTree"]
    LIVE --> SRV["A2A Server<br/>一次性模式跳过"]
    SRV --> APP["App"]
    APP --> REPL["run_turn / commands"]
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

```mermaid
stateDiagram-v2
    [*] --> Running: 用户输入
    Running --> Complete: 成功 Complete
    Running --> Pending: PendingConfirmation
    Pending --> Running: 写回 confirmations 后续跑
    Running --> Error: 错误 Error
    Complete --> [*]
    Error --> [*]
    note right of Pending: MAX_APPROVAL_ROUNDS = 5
```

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
