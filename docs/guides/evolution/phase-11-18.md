# 阶段 ⑪–⑱：规划与反思 → A2A 协议（ep12 → ep16）

> 返回 [技术演进流程总览](README.md)。

---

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

在推进 ep04 → ep15 各阶段的同时，本项目还叠加了一批额外能力：

| 提交                              | 内容                                                            |
| --------------------------------- | --------------------------------------------------------------- |
| `e098a0f` / `adb6cf0` / `024582e` | 新增 LLM 前后与任务结束回调、交互式审批回调                     |
| `7c27d67`                         | 上下文优化器重构 + `test_context_optimizer` 示例                |
| `edff725` / `ff12606`             | Agent 执行流程增强、工具执行的**用户反馈机制**                  |
| `32e99b4`                         | 覆盖为 `ep11-refactored` 代码结构（tree 逐字节一致）            |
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
