# A2A 协议（Agent2Agent）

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

对应的代码调用时序：

```mermaid
sequenceDiagram
    autonumber
    participant C as A2AClient
    participant H as handlers
    participant D as dispatch
    participant E as executor
    participant R as Agent runtime
    participant S as TaskStore

    C->>H: GET /.well-known/agent-card.json
    H-->>C: AgentCard
    C->>H: POST /rpc SendMessage
    H->>H: Bearer 鉴权 + JSON-RPC 校验
    H->>D: 方法分派
    D->>S: merge_or_create_task
    D->>E: run_agent(task)
    E->>S: 置 Working
    E->>R: run_in_context
    R-->>E: AgentResult
    alt 成功
        E->>S: finalize Completed
    else 失败 / 取消
        E->>S: finalize Failed / Canceled
    end
    E-->>C: Task(status, artifacts)

    Note over C,S: 流式请求走 SendStreamingMessage，<br/>同一套 dispatch/executor，结果改为 SSE 事件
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

### 任务状态机

`task_store/lifecycle.rs` 只用纯函数收拢状态转移，避免各处手写 `TaskState`
漏掉时间戳或历史：

```mermaid
stateDiagram-v2
    [*] --> Submitted
    Submitted --> Working
    Working --> Completed
    Working --> Failed
    Working --> Canceled
    Working --> InputRequired
    InputRequired --> Working
    Completed --> [*]
    Failed --> [*]
    Canceled --> [*]
```

- `Completed` / `Failed` / `Canceled` 是终态，不可再取消（`ensure_cancelable`）；
- `Canceled` 表示**调用方意图**，`Failed` 表示系统异常，两者不混用；
- `Rejected` / `AuthRequired` / `Unspecified` 是规范保留状态，当前实现不主动产生。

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

跨进程委派时的调用链：

```mermaid
sequenceDiagram
    autonumber
    participant A as 本地 Agent
    participant T as A2ATool
    participant C as A2AClient
    participant S as 远端 A2AServer
    participant R as 远端 Agent runtime

    A->>T: execute(args_json, ctx)
    T->>C: send_text / send_streaming
    C->>S: POST /rpc SendMessage
    S->>R: run_in_context
    R-->>S: AgentResult
    S-->>C: Task(status, artifacts)
    C-->>T: Task
    T-->>A: 文本结果（外层仍包 tool_output）
```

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
