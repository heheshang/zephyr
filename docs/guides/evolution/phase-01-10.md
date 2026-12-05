# 阶段 ①–⑩：LLM 接入 → 分层重构（ep04 → ep11-refactored）

> 返回 [技术演进流程总览](README.md)。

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
> "远端工具名不覆盖本地工具"三条规则。详见[阶段 ㉔](phase-19-26.md#阶段-㉔-核心封装重构把已经写好的意图落到代码里)。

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

**沉淀**：评测方法论。这套"同一批题目、有无工具两组、准确率对照"的框架一直沿用到今天的 `src/gaia/`，实测结果见 [GAIA 基准评测](../../modules/gaia.md)：无工具 12.73%，有工具 24.85%。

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
> 理由见「[工具审批：requires_confirmation](../../modules/callback.md#工具审批requires_confirmation--终端交互)」。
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
