# RFC 0003: Zephyr Control Deck —— Tauri 2.0 综合 Agent 控制台设计

> RFC：0003
> 状态：**Draft**（设计草案，未实施）
> 类型：产品 / 架构提案
> 目标版本：Tauri 2.0
> 相关文档：RFC 0001（RSI 主线）、本文件（控制台与综合 Agent）

---

## 0. 一句话概括

把 Zephyr 从「终端里的一个 agent」升级为「**一个可被观察、被编辑、被度量、被自我改进的 agent 平台**」：

- **可编辑**：提示词（prompt）、工具启用集合（toolset）、RAG 语料与检索策略，都能在 GUI 里改；
- **可观察**：整棵调用流程（agent 树 → LLM 往返 → 工具调用 → 工具结果）以**树形**呈现，不是日志文本；
- **可度量**：RSI 改进的「准确率提升了多少」用**一组明确口径的指标**回答，并给出**分项对比**（哪里提升了 / 哪里退化了）；
- **可自我迭代**：改进循环从 CLI 收进 GUI，但**判定逻辑与 CLI 完全同源**（同一个 `eval/*.py`），不允许出现第二套口径。

---

## 1. 现状盘点：已有什么，缺什么

先说清楚**什么已经有了**。重构不是从零开始，仓库里已经有相当完整的骨架，缺的只是「控制面」与「度量面」的贯通。

### 1.1 已有资产（可直接复用）

| 能力                                                               | 现有位置                                                                       | 状态                                               |
| ------------------------------------------------------------------ | ------------------------------------------------------------------------------ | -------------------------------------------------- |
| 提示词三级优先级（内置 < 磁盘 < 生效改进版本）                     | `src/app/prompts.rs` + `src/improve/prompt_store.rs` + `src/improve/store.rs`  | ✅ 完整                                            |
| 提示词**版本化 / 可追溯 / 可回滚**                                 | `src/improve/store.rs`（`proposals` / `evaluations` / `active_versions` 三表） | ✅ 完整                                            |
| 工具箱抽象（键取自 `tool.name()`，稳定排序，插入策略明确）         | `src/tool.rs` 的 `ToolBox`                                                     | ✅ 完整                                            |
| 工具启用与否的**装配期**决定                                       | `src/app/builder.rs`（搬运式分配：calculator→math、web_search→researcher）     | ⚠️ 逻辑正确但**写死在代码里**，无法在运行时/界面改 |
| RAG 全链路（切片→embedding→sqlite-vec ANN + FTS5 BM25 → RRF 融合） | `src/knowledge/*`                                                              | ✅ 完整                                            |
| RAG **检索工具**（`search_knowledge` / `add_knowledge`）           | `src/tool/knowledge_tool.rs`                                                   | ✅ 完整                                            |
| 调用流程的事实来源（事件流）                                       | `src/agent/event.rs` → `src/eval/transcript.rs`                                | ✅ 完整                                            |
| 工具调用与结果的**配对**记录                                       | `src/eval/transcript.rs`（`tool_call.id` ↔ `tool_call_response.id`）           | ✅ 完整                                            |
| 双投影落盘（OTLP→Langfuse / JSONL→DeepEval）                       | `src/eval/observer/otel.rs` + `src/eval/jsonl.rs`                              | ✅ 完整                                            |
| RSI 三阶段循环（Proposal→Feedback→Optimization）                   | `src/improve/cycle.rs`                                                         | ✅ 完整                                            |
| **回放**评估（用候选提示词真跑一遍再判定）                         | `src/improve/replay.rs`                                                        | ✅ 完整（这是第二期修掉的致命缺陷）                |
| promotion 门槛三档（accept / needs_more_evidence / reject）        | `src/improve/gate.rs` + `eval/promotion_gate.py`                               | ✅ 完整                                            |
| 确定性指标（工具正确性 / 终态断言 / schema）                       | `eval/deterministic_metrics.py`                                                | ✅ 完整                                            |
| pass^k + McNemar 配对检验                                          | `eval/pass_k.py`                                                               | ✅ 完整                                            |
| 用例分层（regression / capability / exploratory）与课程排序        | `eval/case_tiers.py`                                                           | ✅ 完整                                            |

### 1.2 真正的缺口

| 缺口                               | 现状                                                                   | 本方案要补的                                       |
| ---------------------------------- | ---------------------------------------------------------------------- | -------------------------------------------------- |
| **提示词编辑界面**                 | 只能改 `.zephyr/prompts/<agent>.md` 文件，或跑 CLI                     | Tauri 前端：编辑 / diff / 版本历史 / 回滚 / 试跑   |
| **工具启用的运行时可决策**         | `builder.rs` 里硬编码，**进程启动后不可改**                            | 工具注册表 + 运行时启停 + 按 agent 分配策略        |
| **RAG 语料管理界面**               | 只能靠 agent 调 `add_knowledge`，或写脚本                              | 上传 / 切片预览 / 向量重建 / 检索试跑 / 启用开关   |
| **调用流程可视化**                 | Langfuse 有 span 树，但要**离开本地**；本地只有 JSONL 文本             | 本地内嵌 span 树（agent 树 + 工具调用 + 结果）     |
| **「准确率提升了多少」的统一口径** | 散在 `evaluations` 表的 `metric_value` / `baseline_value` 两个裸数字里 | 统一「指标面板」：多维指标 + 分项对比 + 统计显著性 |
| **改进循环的 GUI 入口**            | 只能 `zephyr-improve` CLI                                              | GUI 跑循环 / 看证据 / 审阅候选 / 提升 / 回滚       |

---

## 2. 目标架构

### 2.1 分层

```text
┌──────────────────────────────────────────────────────────────────┐
│  Tauri 2.0 前端（Web）                                              │
│  ┌────────────┬─────────────┬────────────┬─────────────────────┐ │
│  │ Chat       │ Prompts     │ Tools      │ RAG                 │ │
│  │ 对话       │ 提示词编辑  │ 工具开关   │ 语料上传/检索试跑   │ │
│  ├────────────┴─────────────┴────────────┴─────────────────────┤ │
│  │ Traces（调用流程树）      │ Improve（改进与对比）              │ │
│  └──────────────────────────┴───────────────────────────────────┘ │
└───────────────────────────────┬──────────────────────────────────┘
                                │ invoke_command / event
┌───────────────────────────────▼──────────────────────────────────┐
│  src-tauri（Rust 壳层）—— 只做「命令路由 + 事件广播 + 状态快照」    │
└───────────────────────────────┬──────────────────────────────────┘
                                │
┌───────────────────────────────▼──────────────────────────────────┐
│  库层（复用现有，不重写）                                          │
│  agent/ │ tool/ │ knowledge/ │ memory/ │ improve/ │ eval/ │ a2a/   │
└──────────────────────────────────────────────────────────────────┘
```

**关键约束**：`src-tauri` **不碰业务逻辑**。它只做三件事：

1. `#[tauri::command]` 转发到库层已有的函数；
2. 把库层事件（agent 事件流、改进循环进度）广播成 Tauri event；
3. 维护一份**只读状态快照**给前端渲染。

这样做的理由与仓库既有约定一致 —— `src/agent/` 是库、**不打印任何东西**，终端回显属于应用层。Tauri 应用同样是「应用层」。

### 2.2 依赖方向（不变）

```text
   src-tauri/commands  ──▶  src/app/  ──▶  src/agent/ ──▶  src/tool/
                                   │
                                   └──▶ src/improve/ ──▶ src/eval/
```

**不新增反向依赖**。特别地：

- `src/agent/` 对 `opentelemetry` **零编译期依赖**（既有约定，不能破）；
- `src/improve/` 对 `opentelemetry` **零依赖**且**不自己埋点**（既有约定，不能破）。

---

## 3. 核心设计

### 3.1 提示词编辑：把「三级优先级」暴露到界面

现状优先级（`src/app/builder.rs::resolve_prompts`）：

```text
内置常量  <  磁盘提示词 (.zephyr/prompts/<agent>.md)  <  被接受的改进版本
```

**问题**：这三层里，磁盘层**优先级高于内置、低于改进版**，但目前**没有任何界面告诉你当前跑的是哪一层**。`/status` 只显示「哪些 agent 用了非默认值」，不显示**来源**。

**方案**：引入 `PromptSource` 枚举，把「来源」变成一等公民：

```rust
// src/app/prompts.rs
pub enum PromptSource {
    Builtin,        // 内置常量
    Disk { path },  // .zephyr/prompts/<agent>.md
    Improved {      // 被接受的改进版本
        version: i64,
        proposal_id: String,
    },
}
```

`resolve_prompts` 的返回值需要携带「来源」。**但不要改它的签名**（那是破坏性改动）—— 另加一个新函数，旧函数降级为薄壳：

```rust
// src/app/prompts.rs

/// 提示词的来源。把它变成一等公民，
/// 这样「改了提示词却不生效」这件事才不会被误判为 bug。
#[derive(Debug, Clone, PartialEq)]
pub enum PromptSource {
    Builtin,        // 内置常量
    Disk { path: PathBuf },  // .zephyr/prompts/<agent>.md
    Improved {      // 被接受的改进版本
        version: i64,
        proposal_id: String,
    },
}

pub struct ResolvedPrompt {
    pub content: String,
    pub source: PromptSource,
}

pub struct ResolvedPrompts {
    pub contents: BTreeMap<String, ResolvedPrompt>,
    pub customized: Vec<String>,
}

/// 新版：带来源。
pub fn resolve_prompts_with_source(...) -> ResolvedPrompts;

/// 旧版：保留为薄壳，只返回内容。
/// 库层其它地方（如 `src/app/runner.rs`）继续用它，零改动。
pub fn resolve_prompts(...) -> BTreeMap<String, String> {
    resolve_prompts_with_source(...).contents
        .into_iter()
        .map(|(k, v)| (k, v.content))
        .collect()
}
```

这样 `resolve_prompts` 的**既有调用点一个都不用改**，只有 GUI 需要新函数。

**前端展示矩阵**（每个 agent 一行）：

| 列         | 内容                                                  |
| ---------- | ----------------------------------------------------- |
| agent      | `assistant` / `researcher` / `math` / `coder`         |
| 当前来源   | `内置` / `磁盘` / `改进版 v3 (proposal-math-2026...)` |
| 是否被改动 | 是/否                                                 |
| 操作       | 编辑 / 保存 / 试跑 / 查看历史 / 回滚                  |

**编辑的写入路径**：GUI 编辑保存到**磁盘层**（`.zephyr/prompts/<agent>.md`），**不是**直接改 `active_versions`。

> **为什么 GUI 编辑不直接写改进版本？**
>
> 因为改进版本是**评估通过后才生效**的，有证据链（`proposals.evidence_refs` + `evaluations.verdict`）。
> GUI 手改直接写 `active_versions` 会**绕过评估** —— 那正是 RSI 里最不该有的短路。
>
> 所以 GUI 编辑 = 磁盘层。它**不覆盖**有证据的改进版本（既有约定：生效版本最高优先级）。

**版本历史与回滚**：走已有的 `proposals` 表（列出 → 看 diff → `rollback_to`）。既有 `rollback_to` 实现是把生效版本指回旧候选、版本号继续递增，历史里能看出「曾经回滚过」——语义正确，直接复用。

### 3.2 工具启用：从「硬编码装配」到「注册表 + 运行时策略」

**现状问题**（`src/app/builder.rs`）：

```rust
let mut math_tools = ToolBox::new();
if let Some(calculator) = available_tools.remove("calculator") {
    math_tools.insert(calculator);
}
```

这段逻辑是**一次性、不可逆、不可见**的：

- 「哪些工具可用」写死在代码里，改一次要改一次代码、编译一次；
- 工具箱在 agent 构造时**就固定了**（`Agent::toolbox()` 返回 `Arc<ToolBox>`，但内部 `HashMap` 无 `Arc` 分片写锁）；
- 界面无法展示「当前每个 agent 有哪些工具」，更无法在运行中禁用某个工具。

**方案**：两层改造。

#### 3.2.1 工具注册表（ToolRegistry）

```rust
// src/tool/registry.rs（新增）
pub struct ToolDescriptor {
    pub name: String,           // 工具自身名字
    pub description: String,
    pub parameters: serde_json::Value,
    pub source: ToolSource,     // Builtin | Mcp | A2aPeer | Knowledge | Memory | Code
    pub requires_confirmation: bool,
    pub danger: DangerLevel,    // None | Mutating | Destructive
}

pub struct ToolRegistry {
    descriptors: BTreeMap<String, ToolDescriptor>,  // 全部可用工具（名字 → 描述）
    instances: HashMap<String, Arc<dyn Tool>>,       // 实际实例（构造一次，共享）
}
```

`instances` 用 `Arc<dyn Tool>` 共享，与既有 `Agent::toolbox()` 返回 `Arc<ToolBox>` 的方向一致 —— **不改变既有所有权模型**，只是把「构造」与「分配」解耦。

#### 3.2.2 启用策略（ToolPolicy）

```rust
// src/app/tool_policy.rs（新增）
pub struct ToolPolicy {
    /// agent 名 → 该 agent 启用的工具名集合
    pub enabled: BTreeMap<String, BTreeSet<String>>,
    /// 全局禁用的工具（安全闸）
    pub global_disabled: BTreeSet<String>,
}
```

**持久化**：`.zephyr/tool_policy.json`（人类可读、可手改、可 diff）。

**生效方式**：策略在**装配期**读取一次，决定各 agent 的工具箱；**改变策略需要重启**。

> **为什么不在运行时热改？**
>
> 因为 `Agent` 的工具箱是构造时固定的（`Arc<ToolBox>`），热改要么加锁改 `HashMap`（破坏既有「共享同一份工具箱」的语义，`derive_tree` 的变量隔离依赖它），要么重建整棵 agent 树（丢掉会话状态）。
>
> **诚实的取舍**：GUI 改策略 → 提示「需重启生效」。这与既有约定完全一致 —— 改进层也是「提升改的是生效提示词，但已构造的 agent 不会变，必须重启才生效」（见 `src/app/improve_cli.rs` 注释）。

**分配策略要能被界面编辑**：现在的分配是「搬运式」（一个工具独占一个 agent）。改成策略驱动后，界面能表达：

- `calculator` → `math`（独占）**或** → `assistant, math`（共享）；
- 全局禁用 `bash_tool`（安全）。

**既有约束不能破**：`ToolBox::insert` 是**后写覆盖**语义，远端 A2A 工具名**不可覆盖**本地工具（用 `insert_if_absent`）。策略层必须沿用这个规则 —— 否则远端 agent 的工具会把本地工具挤掉，表现为「某个能力莫名失联」。

#### 3.2.3 危险等级 → 与审批联动

既有 `Tool::requires_confirmation()` 只有 4 个工具覆写为 `true`（`delete_file` / `bash_tool` / `execute_python` / `upload_file`）。GUI 需要**按危险等级分组展示**，因此：

```rust
pub enum DangerLevel { None, Mutating, Destructive }
```

映射规则：`requires_confirmation() == true` → 至少 `Mutating`；`delete_file` 这类不可逆的 → `Destructive`。**不新增**要求确认的工具（既有约定：只有改变外部状态的才要）。

### 3.3 RAG 管理：语料 + 检索策略 + 启用开关

**现状**：`KnowledgeBaseManager` 能力完整（`add_document` / `search` / `search_vector_only` / `search_keyword_only` / `list_documents` / `delete_document`），但：

- **没有上传界面** —— 只能靠 agent 调 `add_knowledge` 塞一段文本，或写脚本；
- **没有检索策略配置** —— `chunk_size` / `chunk_overlap` / `top_k` / `min_similarity` 都是 `with_*` 链式方法，写死；
- **没有「RAG 工具是否启用」的开关** —— 装配时 `add_knowledge_tools` 无条件执行（知识库可用就挂上）。

**方案**：

#### 3.3.1 语料管理

| 能力                     | 界面                              | 库层调用                                   |
| ------------------------ | --------------------------------- | ------------------------------------------ |
| 上传文件（txt/md/pdf/…） | 拖拽 → 解析 → 预览 → 入库         | `add_document(title, source, content)`     |
| 批量上传                 | 多选                              | 循环 + 逐份报告结果                        |
| 文档列表 / 删除          | 表格（id / 标题 / 来源 / 字符数） | `list_documents()` / `delete_document(id)` |
| 切片预览                 | 选中文档 → 展开切片               | 需新增 `list_chunks(document_id)`          |

**切片预览需要新增**：`KnowledgeStore` 目前只有 `total_chunks()` 与 `replace_chunks`，没有「按文档列切片」。需在 `src/knowledge/store.rs` 加一个 `list_chunks(document_id) -> Vec<ChunkMeta>`（只回元信息 + 文本，**不回向量**）。

**⚠️ 一个必须暴露的约束**：`vec0` 虚表的向量维度在建表时**固定**。换 embedding 模型必须**重建知识库**。GUI 必须显式提示这一点，否则用户换了模型会得到「写入被拒绝」这种难以理解的错误。

#### 3.3.2 检索策略配置

```rust
// src/app/knowledge_config.rs（新增）
pub struct KnowledgeConfig {
    pub chunk_size: usize,        // 默认 500
    pub chunk_overlap: usize,     // 默认 50
    pub top_k: usize,             // 默认 5
    pub min_similarity: f32,      // 默认 0.3（仅作用于向量路）
    pub retrieval: RetrievalMode, // Hybrid | VectorOnly | KeywordOnly
}
```

持久化到 `.zephyr/knowledge_config.json`，装配期读入并调用既有的 `with_chunking` / `with_top_k` / `with_min_similarity`。

**检索模式与阈值的语义必须如实呈现**（既有设计的关键点）：

- `Hybrid`（默认）：向量 ANN + FTS5 BM25，RRF 融合，**不套用 `min_similarity`**（字面命中的余弦相似度可能只有 0.2，套阈值会误杀最精准的命中）；
- `VectorOnly`：**套用** `min_similarity`（此时相似度是唯一相关性信号）；
- `KeywordOnly`：BM25，**不套用**阈值。

GUI 里若让用户填一个 `min_similarity`，必须**同时显示**它在当前模式下是否生效。否则用户会以为「阈值设了 0.8 能过滤噪声」，实际在 Hybrid 下根本没生效 —— 这是**误导性 UI**，是真实 bug 的温床。

#### 3.3.3 RAG 启用开关

```rust
// 复用 ToolPolicy 的全局禁用集合，或独立开关
pub struct RagSettings {
    pub enabled: bool,           // 知识库整体开关
    pub search_tool_enabled: bool,   // search_knowledge 工具是否挂载
    pub add_tool_enabled: bool,      // add_knowledge 工具是否挂载
}
```

「禁用 RAG」= 不挂 `search_knowledge` / `add_knowledge` 工具，且不注入相关 prompt 段。**注意**：`recall_memory`（记忆库）与 `search_knowledge`（文档库）是**两套东西**，关 RAG 不应关记忆。

### 3.4 调用流程可视化：本地 span 树

**现状**：本地只有 JSONL（`src/eval/jsonl.rs`），OTLP 走网络到 Langfuse。要看「整棵调用流程」必须离开本地。

**方案**：**不新建采集路径**，直接复用既有的 `Transcript` + `ToolCallRecord`。

关键洞察：`src/eval/jsonl.rs` 的 `TraceRecord` 已经包含了**前端需要的全部信息**：

| 前端要显示          | 现有字段                                                               |
| ------------------- | ---------------------------------------------------------------------- |
| agent 树 / 转移路径 | `transfer_history`（在 `ExecutionContext`）+ `agent_name`              |
| LLM 往返            | `transcript.messages`（role=assistant 的文本部分）                     |
| 工具调用 + 参数     | `tools_called[].name` / `.arguments`                                   |
| 工具结果            | `tools_called[].success` + transcript 里的 `tool_call_response.result` |
| 终态                | `outcome_snapshot.facts`                                               |
| 失败原因            | `error`                                                                |

**因此：新增一个「本地 trace 索引 + 查询」层**，而不是新增采集。

```rust
// src/eval/local_store.rs（新增）
pub struct LocalTraceStore {
    root: PathBuf,   // .zephyr/traces/
}

impl LocalTraceStore {
    pub fn list(&self, limit: usize) -> Vec<TraceSummary>;
    pub fn get(&self, trace_id: &str) -> Option<TraceDetail>;
}
```

#### 需要补进 `TraceRecord` 的三个字段（已核实为真实缺口）

**缺口 1：转移路径缺失。**

`ExecutionContext.transfer_history` 存在（`src/agent/context.rs:40`），记录形如 `"assistant -> researcher"`。但 `Evaluator::finish_turn`（`src/app/evaluation.rs`）构造 `TraceRecord` 时**没有把它写进去** —— 而 `finish_turn` 手里**明明拿得到** `context.transfer_history`。

后果：JSONL 轨迹里**只有最终发言的 agent 名**，没有「谁把活儿交给了谁」的路径。前端画不出 agent 调用树，只能画成一条平铺的序列。

**缺口 2：token 缺失。**

token usage 在 `src/agent/runtime/think.rs:99-104` 被捕获（`usage.prompt_tokens` / `usage.completion_tokens`），但只交给了 `ChatScope::finish(...)` → **只流向 OTel exporter**。`TraceRecord` 里没有任何 token 字段。

`AgentEvent` 里也没有 token —— 事件模型只记 `Message` / `ToolCall` / `ToolResult` 三种 `ContentItem`（`src/agent/event.rs`），没有 usage。

后果：成本面板（步数 / token / 耗时）在 JSONL 侧**完全无数据源**。

**缺口 3：逐步明细缺失。**

`TraceRecord.transcript` 是**扁平的**消息序列，没有「第 N 步」的概念。`AgentEvent` 有 `execution_id` 但每轮都一样 —— 同一个 `execution_id` 下的多个事件**无法区分属于哪一步**。

后果：前端能显示「有哪些消息」，但显示不了「第 3 步：模型决定调用 web_search → 结果是什么」这种**逐步**结构。

**因此需要补**（都只**加字段**，不改已有字段语义，旧 JSONL 文件仍可读）：

```rust
// 在 TraceRecord 上新增（全部带 #[serde(default)]）
pub transfer_history: Vec<String>,      // ["assistant -> researcher", ...]
pub steps: Vec<StepRecord>,              // 逐步明细
pub usage_total: Option<UsageRecord>,    // 累计 token
```

`StepRecord` 的结构：

```rust
pub struct StepRecord {
    pub index: usize,
    pub role: String,                     // assistant / tool
    pub text: Option<String>,             // assistant 的文本输出
    pub tool_calls: Vec<ToolCallRecord>,  // 本步的工具调用（含参数）
    pub tool_results: Vec<ToolResultRecord>, // 本步的工具结果（含成功与否 + 内容）
}
```

**步数归属怎么定？** 关键线索是 `ExecutionContext.current_step` 与 `increment_step()`（`src/agent/context.rs:117`）。它在 `runtime.rs` 的 `StepResult::Continue` 分支里递增 —— 即**每完成一次「想 → 做 → 看结果」循环**加一。

但 `current_step` 是**运行时**状态，不在事件里。所以要么：

- **方案 A**：`ExecutionContext` 里加 `step_markers: Vec<usize>`，在事件 append 时记下当时的 `current_step`；
- **方案 B**：`AgentEvent` 加 `step: usize` 字段（更直接，但改的是既有事件模型）。

我倾向 **方案 A** —— `AgentEvent` 是既有的、跨模块共享的数据模型（`src/agent/event.rs`），加字段影响面大；而 `ExecutionContext` 已经是「运行时状态」的容器，加一个 `Vec` 成本最低。

> ⚠️ **但 `AgentEvent` 不带步数信息这件事，意味着前端画树时有先天局限**：
> 工具调用的**入参**和**结果**是配对的（`tool_call.id` ↔ `tool_call_response.id`），所以前端可以自己把「调用 + 结果」配成一对；但**「模型这一轮说了什么」与「这一步」**的对应关系，只能靠顺序推断。
>
> 这是**可接受的**：LLM 往返的顺序在 transcript 里是严格保序的（`TranscriptBuilder::from_events` 按事件顺序压平），前端按顺序分组即可。**不需要**为精确步数去改事件模型。

#### A2A 路径的独立缺口

这也顺带暴露一个既有缺口：**A2A 路径不产生 Outcome 投影**（`app/turn.rs` 是 `finish_turn()` 的唯一调用点，A2A 服务端路径完全绕开它）。GUI 若要覆盖 A2A 流量，需要在 `server/executor.rs` 也补一次 `finish_turn()`。这属于**独立议题**，本设计只标注，不顺手改。

#### 前端渲染：调用流程树

```text
▾ assistant                                   [12 steps]
  ├─ 💬 LLM 往返 #1        qwen-plus   tokens 1.2k→340
  ├─ 🔧 transfer_to_agent  {"target":"researcher"}
  │  ▾ researcher                          [6 steps]
  │    ├─ 💬 LLM 往返 #1
  │    ├─ 🔧 web_search    {"query":"rust tauri 2.0"}
  │    │   └─ 📄 结果       命中 3 条 (truncated)
  │    └─ 💬 LLM 往返 #2    → 最终答案
  └─ 💬 LLM 往返 #2        → 汇总回答
```

每个节点可展开看**完整**入参 / 返回（`TraceRecord.transcript` 里有全量）。

### 3.5 RSI 对比：「准确率提升了多少」的指标体系

这是用户问题的核心。**当前系统能回答一半，但回答得不完整。**

#### 3.5.1 现在能回答什么

`evaluations` 表里已经有 `metric_value`（候选值）与 `baseline_value`（基线值），`promotion_gate.py` 已经给出三档结论。但：

- `metric_value` 是**单个裸数字**，没有指标名体系 → 无法做分项对比；
- 只有一个 `metric_name` = `promotion_gate` → 无法回答「哪里提升了」；
- 基线值只在**单次**评估时有，多轮回放的逐轮结果**没落库** → 无法画趋势。

#### 3.5.2 指标体系设计

分**五组**，每组都必须是**可自动判定**的（不是人工打分）：

| 组                    | 指标                      | 口径来源                                   | 方向      |
| --------------------- | ------------------------- | ------------------------------------------ | --------- |
| **A. 工具使用正确性** | `tool_name_recall`        | 期望工具被调用比例                         | ↑         |
|                       | `tool_precision`          | 额外工具调用比例                           | ↓         |
|                       | `tool_argument_accuracy`  | 入参匹配度                                 | ↑         |
| **B. 终态达成**       | `outcome_assertion_pass`  | `outcome_assertion` 通过率                 | ↑         |
|                       | `outcome_fact_match_rate` | 终态 fact 匹配率                           | ↑         |
| **C. 可靠性**         | `pass^k`（k 次全对）      | `eval/pass_k.py`                           | ↑         |
|                       | `pass@k`（k 次对一次）    | 仅供参考                                   | ↑         |
| **D. 效率**           | `step_count`              | 平均步数                                   | ↓（成本） |
|                       | `tool_call_count`         | 平均工具调用次数                           | ↓（成本） |
|                       | `token_usage`             | 输入/输出 token                            | ↓（成本） |
|                       | `latency_p50/p95`         | 回合耗时                                   | ↓（成本） |
| **E. 语义质量**       | `judge_score`             | Langfuse 在线 Judge（**需人工/LLM 判定**） | ↑         |

> **⚠️ 关于 D 组（效率指标）的严肃提醒**
>
> D 组是**成本指标**，方向是「越低越好」。但 RSI 的 promotion 门槛（`promotion_gate.py`）**只看可靠率**（A/B/C 组的结果），D 组**不进门槛**。
>
> 原因：成本降低**不等于**能力提升。候选提示词如果让 agent「少调工具、直接瞎编答案」，D 组会大幅改善，A/B/C 组会退化 —— 门槛必须挡住这种情况。
>
> **所以 D 组在 GUI 里是「成本视图」，不是「效果视图」。** 混在一起会诱导用户「优化」出一个更便宜但更蠢的 agent。
>
> **⚠️ 关于 E 组（语义 Judge）的严肃提醒**
>
> E 组**依赖 Langfuse 在线 Judge**，需要凭据、耗时秒级、且是 LLM 判定（会误判）。因此：
>
> - E 组**不进门禁**（既有约定：确定性指标先行，Judge 兜底软质量）；
> - E 组在 GUI 里标注为「参考值」，且**必须显示它来自哪次采样**（采样数、模型、时间窗）；
> - **绝不能**把 E 组和 A/B/C 组放在同一张「综合得分」表里求平均 —— 不同量纲求平均是无意义的。

#### 3.5.3 对比面板设计

改进循环（`run_gated`）跑完一轮后，GUI 需要展示：

```text
候选: proposal-math-20261204T101500   判定: needs_more_evidence
理由: 候选修复了 3 条用例，但配对检验未达显著 (p=0.250 ≥ 0.05)

┌──────────────────┬────────┬────────┬────────┬────────┐
│ 指标              │ 基线   │ 候选   │ Δ      │ 显著性 │
├──────────────────┼────────┼────────┼────────┼────────┤
│ 可靠率 (pass^k)   │ 0.714  │ 0.857  │ +0.143 │ 显著*  │
│ tool_name_recall  │ 0.920  │ 0.920  │  0.000 │   —    │
│ tool_precision    │ 1.000  │ 0.938  │ -0.062 │ ⚠ 退化  │
│ outcome_assertion │ 0.786  │ 0.929  │ +0.143 │ 显著*  │
├──────────────────┼────────┼────────┼────────┼────────┤
│ 成本（不进门槛）  │        │        │        │        │
│ 平均步数          │  4.2   │  3.8   │ -0.4   │   —    │
│ 平均 token        │ 4.1k   │  5.6k  │ +1.5k  │   —    │
└──────────────────┴────────┴────────┴────────┴────────┘

逐用例:
  case-3  基线 不可靠 → 候选 可靠    ✅ 修复
  case-7  基线 可靠   → 候选 可靠    —  保持
  case-9  基线 可靠   → 候选 不可靠  ❌ 退化

逐轮明细: (基线 [T,T,F] / 候选 [T,T,T])
```

**数据来源必须单一**：`promotion_gate.py` 已经输出了 `baseline_score` / `candidate_score` / 逐用例 `baseline_passed` / `candidate_passed`。**GUI 不得自己算一遍** —— 复用 Python 脚本的 JSON 输出，Rust 侧只做解析与渲染。

#### 3.5.4 需要新增的落库

当前 `EvaluationRecord` 只有**一行**一个 `metric_name`/`metric_value`。分项对比需要**一组**指标。

**方案（不破坏既有 schema）**：新增一张表：

```sql
CREATE TABLE IF NOT EXISTS metric_snapshots (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    proposal_id     TEXT NOT NULL,
    run_id          TEXT NOT NULL,
    role            TEXT NOT NULL,     -- 'baseline' | 'candidate'
    round_index     INTEGER NOT NULL,
    case_id         TEXT NOT NULL,
    metric_name     TEXT NOT NULL,
    metric_value    REAL NOT NULL,
    recorded_at     TEXT NOT NULL
);
```

`run_gated` 的多轮回放**当前只保留每轮的 bool 数组**（`baseline_runs[i]` 是 `Vec<bool>`），轮次一过就丢了。要画趋势 / 算分项，必须**每轮每用例每个指标**都落一行。

> **关键取舍**：这会让 `run_gated` 的写库量从 O(用例数) 变成 O(用例数 × 轮数 × 指标数)。对 22 条用例 × 3 轮 × 5 个指标 = 330 行 —— 完全可接受。

**但要注意**：`metric_snapshots` 是**观测数据**，不是**判定数据**。判定仍然只在 `promotion_gate.py` 一份。落库只是把「已经算出来的数」保存下来，**不在 Rust 侧重算任何判定**。

#### 3.5.5 「准确率」这个词要小心

用户的原话是「准确率提升多少」。在 agent 语境下，「准确率」不是单一数字。至少要区分：

| 用户心里的「准确率」 | 对应指标                              | 说明                                   |
| -------------------- | ------------------------------------- | -------------------------------------- |
| 答对了多少           | `outcome_assertion_pass`              | 终态断言通过率 —— 最接近传统「准确率」 |
| 选对工具了吗         | `tool_name_recall` / `tool_precision` | 工具使用正确性                         |
| 稳定吗               | `pass^k`                              | k 次全对 —— 面向「用户体感」           |
| 答得好不好           | `judge_score`                         | 语义质量 —— 需 Judge，标注为参考       |

**GUI 首屏应该显示 `pass^k` 可靠率**（因为它同时反映正确性与稳定性），**并把其余指标展开**。只显示一个「准确率 71% → 86%」会掩盖「候选多调了 2 个无关工具」这类退化。

### 3.6 自我迭代：GUI 入口 + 严格同源

**核心原则（不可妥协）**：**判定逻辑只有一份**（`eval/*.py`），GUI 只是它的另一个前端。

既有约定已经确立了这条线：

> 判定口径只有一份：`eval/feedback_gate.py` 复用 `eval/deterministic_metrics.py`，Rust 侧通过 stdin/stdout JSON 调用，**不重写任何判定逻辑**。否则会出现「改进门禁说通过、CI 说失败」。

GUI 引入后，这条线**必须继续成立**。因此：

#### 3.6.1 GUI 的改进面板

| 操作        | 底层                                                                                      |
| ----------- | ----------------------------------------------------------------------------------------- |
| 查看证据    | `load_all_evidence(EVAL_REGRESSION_CASES, EVAL_KNOWN_BAD_CASES)` + `Evidence::tier`       |
| 跑一轮改进  | `ImprovementCycle::run_gated(evidence, current_instructions, rounds, auto_promote=false)` |
| 看候选 diff | `store.get_proposal(id)`                                                                  |
| 提升        | `store.promote(id)` —— **要求显式确认**                                                   |
| 回滚        | `store.rollback_to(id)`                                                                   |
| 看对比      | `metric_snapshots` + `promotion_gate.py` 输出                                             |

#### 3.6.2 两条绝不能破的线

**① `auto_promote` 默认 `false`，GUI 不提供「一键自动提升」。**

既有约定：

> `auto_promote` 默认 `false`：提升是人的决定。几条 badcase 不足以支撑自动提升。

GUI 上如果放一个「改进并自动应用」按钮，等于**把人的判断从流程里删掉** —— 这正是 RSI 里最危险的事。所以：跑完循环后，候选进入「待审阅」状态，人点「采纳」才写入 `active_versions`。

**② 元改进（改进机制自身）一律需人工确认。**

既有约定：`MetaTargetKind::allows_auto_promote()` 对所有种类返回 `false`；`MetaStore::promote` 必须显式传 `confirmed: true`。GUI 必须**保留**这个 `confirmed` 步骤，不能用一个「一键」抹掉。

#### 3.6.3 「自我迭代」的完整闭环

```text
① 用户/agent 产生 badcase
        ↓
② badcase_to_regression.py → eval/cases/candidates.jsonl（人工复核）
        ↓
③ 复核后进入 eval/cases/regression.jsonl（tier=regression）
        ↓
④ Evidence::tier 过滤 → 只用 regression + capability 驱动改进
        ↓
⑤ GUI 触发 run_gated：Proposal(LLM 生成候选) → Feedback(回放 + 判定) → Optimization(门槛)
        ↓
⑥ 对比面板展示分项指标 + 三档结论
        ↓
⑦ 人工审阅 → promote / rollback
        ↓
⑧ 新提示词生效（需重启）
        ↓
⑨ 新一轮轨迹成为下一轮的对比基线
```

**闭环的三个「必须」**（缺一环就不叫自我迭代，只叫自动改提示词）：

1. **必须有证据**（②③）—— 没有证据的提案直接被拒；
2. **必须回放评估**（⑤）—— 拿历史轨迹判定是与候选无关的（第二期修掉的致命缺陷）；
3. **必须人工采纳**（⑦）—— 门槛判定是「够不够格」，不是「替你决定」。

### 3.7 综合 Agent：能力编排

用户说的「综合 agent」= 一个能把**检索、工具、委派、自我改进**串起来的 agent。当前 agent 树已经接近了，但缺少**统一的调度视角**。

#### 3.7.1 当前 agent 树的缺口

现状（`src/app/builder.rs`）：

```text
assistant (root)
├── researcher   ← web_search, github_stars, search_knowledge, recall_memory
├── math         ← calculator, recall_memory
└── coder        ← execute_python, bash_tool, read_file, list_file, recall_memory
```

缺口：

| 缺口                           | 说明                                                                                                                                                                                                                                |
| ------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **根助手没有检索能力**         | `search_knowledge` 只给了 `assistant` 与 `researcher`，但根助手**实际上**拿到了它（`add_knowledge_tools(&mut available_tools, ...)`）。这里其实是**有**的，但「谁该先检索、谁该委派」的边界没有在**提示词**里说清 —— 全靠模型自觉。 |
| **没有「反思 → 改进」回路**    | `ReflectionTool` 能触发**重规划**（既有 `context.rs` + `runtime/act.rs`），但**不能触发提示词改进**。两者是不同层次的东西，不该混。                                                                                                 |
| **RAG 检索与委派的顺序未定义** | 「先查知识库再委派」vs「先委派再查」—— 现在是模型自由发挥。                                                                                                                                                                         |
| **没有 RAG 相关的 agent 角色** | 检索是**工具**不是**角色**。这其实是**对的** —— 检索本质是能力而非分工，不需要独立 agent。                                                                                                                                          |

#### 3.7.2 综合 agent 的能力矩阵（要能在 GUI 里看见）

```text
┌─────────────┬────────────────────────────────────────────────────┐
│             │ assistant │ researcher │ math │ coder │ (自定义)  │
├─────────────┼──────────┼────────────┼──────┼───────┼──────────┤
│ web_search  │    ·    │     ✓     │      │       │          │
│ github_stars│    ·    │     ✓     │      │       │          │
│ calculator  │    ·    │            │  ✓   │       │          │
│ execute_py  │    ·    │            │      │  ✓    │          │
│ bash_tool   │    ·    │            │      │  ✓    │          │
│ read_file   │    ·    │            │      │  ✓    │          │
│ search_know.│    ·    │     ✓     │      │       │          │
│ add_knowl.  │    ·    │            │      │       │          │
│ recall_mem. │    ·    │     ✓     │  ✓   │  ✓    │          │
│ transfer    │    ✓    │     ✓     │  ✓   │  ✓    │          │
│ reflect     │    ·    │            │      │       │          │
│ final_answer│    ✓    │     ✓     │  ✓   │  ✓    │          │
└─────────────┴──────────┴────────────┴──────┴───────┴──────────┘
  · = 通过 transfer 间接可用
```

这个矩阵**就是** `ToolPolicy` 的可视化 —— 前端不需要新数据源，直接渲染策略即可。

#### 3.7.3 自定义 agent（GUI 可增删）

用户要「综合的 agent」，大概率意味着要能**自定义 agent**。既有 `Agent` 树机制（`src/agent/tree.rs`）已支持任意拓扑，但：

- 节点的**提示词**由 `src/app/prompts.rs::defaults()` 静态提供 —— 新建 agent 时**没有默认提示词**；
- `EditableTarget::prompt(agent_name)` 是按名索引的，新增 agent **天然兼容**（名字就是 key）；
- 但 `defaults()` 返回的是 `BTreeMap`，**不含**新增 agent → 需要磁盘层提供兜底。

**方案**：新增 agent 时，提示词初始为**用户填写的模板**（落磁盘层 `.zephyr/prompts/<new-agent>.md`），并把该 agent 加入 `defaults()` 的**运行时补充**部分。

```rust
// src/app/prompts.rs
pub fn defaults_with_custom() -> BTreeMap<String, String> {
    let mut map = defaults();
    // 追加磁盘上存在但不在内置表里的 agent
    for (name, _) in prompt_store.list_prompt_files() {
        map.entry(name).or_default();
    }
    map
}
```

**拓扑编辑**：既有 `set_sub_agents` 做了严格校验（同名拒绝、环形拒绝、双父拒绝、树内唯一）。GUI 编辑拓扑时**必须**复用 `set_sub_agents`，**不能**自己拼 `Arc` —— 否则绕过了那套校验，会造出「转移静默失效」的树。

---

## 4. Tauri 2.0 实现要点

### 4.1 项目结构

```
Zephyr/
├── src/                        # 现有库层（不动）
├── src-tauri/
│   ├── Cargo.toml
│   ├── tauri.conf.json
│   ├── build.rs
│   ├── capabilities/default.json   # 权限最小化
│   ├── src/
│   │   ├── main.rs
│   │   ├── lib.rs
│   │   ├── state.rs           # AppState：库层对象的持有者
│   │   ├── commands/
│   │   │   ├── mod.rs
│   │   │   ├── chat.rs        # 发消息 / 流式事件
│   │   │   ├── prompts.rs     # 读 / 写 / 版本 / 回滚
│   │   │   ├── tools.rs       # 目录 / 策略读写
│   │   │   ├── knowledge.rs   # 上传 / 列表 / 检索试跑
│   │   │   ├── traces.rs      # 列表 / 详情
│   │   │   └── improve.rs     # 跑循环 / 审阅 / 提升
│   │   └── events.rs          # 事件名常量
│   └── icons/
└── ui/                         # 前端（Vue3 / React 均可）
    ├── src/
    │   ├── views/
    │   │   ├── ChatView.vue
    │   │   ├── PromptsView.vue
    │   │   ├── ToolsView.vue
    │   │   ├── RagView.vue
    │   │   ├── TracesView.vue
    │   │   └── ImproveView.vue
    │   └── components/
    │       ├── TraceTree.vue       # 调用流程树
    │       ├── MetricDiffTable.vue # 指标对比表
    │       └── ...
```

### 4.2 状态持有

```rust
// src-tauri/src/state.rs
pub struct AppState {
    pub app: tokio::sync::RwLock<zephyr::app::App>,
    pub tool_registry: zephyr::tool::registry::ToolRegistry,
    pub tool_policy: zephyr::app::tool_policy::ToolPolicy,
    pub knowledge_config: zephyr::app::knowledge_config::KnowledgeConfig,
    pub local_traces: zephyr::eval::local_store::LocalTraceStore,
    pub improve_store: Option<zephyr::improve::store::ImprovementStore>,
    pub meta_store: Option<zephyr::improve::meta_store::MetaStore>,
}
```

`App` 里有 `Agent`（`Arc`）+ `KnowledgeBaseManager` + `TaskMemoryManager` + `Evaluator`，全部是 `Send + Sync`（既有 `ToolBox` 已是 `Arc<dyn Tool>` 且 `Tool: Send + Sync`），所以 `RwLock` 包裹是安全的。

### 4.3 流式事件：用 `Channel` 传流式数据

**关键**：对话体验若是「等 30 秒突然出结果」，就没有「看到调用流程」的价值。因此 agent 的**增量**必须推给前端。

既有 `src/agent/event.rs` 有 `AgentEvent`，但 `Agent::run_in_context` 是**一次性**返回结果的 —— 事件流在 `context.session.events` 里**累积**，跑完才能拿全。

**传输层：Tauri `Channel`（不是 `Event`）**

依据 [Tauri 官方 Calling the Frontend from Rust](https://v2.tauri.app/develop/calling-frontend/)：

> 「The event system... is **not** designed for low latency or high throughput situations.」
> 「**Channels** are designed to be fast and deliver **ordered** data.」
> 事件系统的限制：「no strong type support / event payloads are always JSON strings / **no support of the capabilities system**」

而且 `Channel` **自动保证顺序**（每条消息带 index，前端缓冲乱序直到缺失的到达）—— 这正好消除事件系统下「async listener 可能乱序」的隐患。

**分工**：

| 数据 | 机制 | 理由 |
|---|---|---|
| LLM 往返 / 工具调用 / 工具结果（**高频、有序**） | **`Channel`** | 官方定位就是「streamed responses」 |
| 「配置已改」「改进循环完成」（**低频**） | `Event` | 官方定位是「lifecycle/state notifications」 |

**数据来源：`LiveObserver`（零侵入 `src/agent/`）**

`AgentObserver` 已经是「后端 → agent」的反向依赖设计（见 `src/agent/observer.rs` 的模块说明）。加一个 `LiveObserver` 实现即可：

| `AgentObserver` 方法 | 拿到什么 | 推给前端什么 |
|---|---|---|
| `start_chat(ctx, model, input)` | 模型名 + 完整输入 | 「LLM 往返 #N 开始」 |
| `ChatScope::finish(output, usage, error)` | 输出 + **token usage** | 「LLM 往返 #N 结束」（带 token） |
| `start_tool(ctx, call_id, name, args)` | 工具名 + **入参** | 「工具调用开始」 |
| `ToolScope::finish(result, failed)` | **工具结果** + 成败 | 「工具调用结束」 |

这四样**正好**是用户要看的「用了哪些工具、工具结果是什么」。

> **为什么不直接改 `Agent`**：既有 `Agent` 是库层核心，**零打印**、事件累积在 session 里。加实时 sink 意味着在 `runtime/step.rs` / `think.rs` / `act.rs` 三处插入回调 —— 侵入面大，且 `src/agent/` 对外部依赖要保持零。
>
> **而且 `LiveObserver` 顺带解决了 token 问题**：`ChatScope::finish` 已经收到 `usage`，`LiveObserver` 可以在推流时把它带上 —— 成本指标的数据来源因此**不需要**改 `src/agent/` 的 `ExecutionContext`（见阶段 A2b 的取舍）。

**实现要点**（来自官方与生产实践）：
1. `Channel` 由前端创建、作为命令参数传入（`Channel` 实现了 `CommandArg`）；
2. `Channel` 克隆廉价（每个克隆指向同一个 JS 回调），可以存进 `AppState` 或移到别的线程；
3. **在 `.setup()` 里启动后台 worker**，克隆 `AppHandle`；
4. **`emit` / `send` 前先释放锁** —— 持有锁跨越 emit 有死锁风险。

### 4.4 命令清单

| 命令                    | 参数                                     | 返回                   |
| ----------------------- | ---------------------------------------- | ---------------------- |
| `chat_send`             | `session_id`, `content`                  | `TurnResult`           |
| `chat_confirm_tool`     | `session_id`, `tool_call_id`, `approved` | `TurnResult`           |
| `prompts_list`          | —                                        | `Vec<AgentPromptInfo>` |
| `prompts_get`           | `agent`                                  | `ResolvedPrompt`       |
| `prompts_save_disk`     | `agent`, `content`                       | `ResolvedPrompt`       |
| `prompts_history`       | `agent`                                  | `Vec<ProposalRecord>`  |
| `prompts_rollback`      | `proposal_id`                            | `ActiveVersion`        |
| `tools_catalog`         | —                                        | `Vec<ToolDescriptor>`  |
| `tools_policy_get`      | —                                        | `ToolPolicy`           |
| `tools_policy_save`     | `policy`                                 | `ToolPolicy`           |
| `knowledge_documents`   | —                                        | `Vec<Document>`        |
| `knowledge_upload`      | `files`                                  | `UploadResult`         |
| `knowledge_delete`      | `doc_id`                                 | `usize`                |
| `knowledge_chunks`      | `doc_id`                                 | `Vec<ChunkMeta>`       |
| `knowledge_search_test` | `query`, `top_k`, `mode`                 | `SearchResult`         |
| `traces_list`           | `limit`                                  | `Vec<TraceSummary>`    |
| `traces_get`            | `trace_id`                               | `TraceDetail`          |
| `improve_evidence`      | —                                        | `Vec<Evidence>`        |
| `improve_run`           | `rounds`                                 | `GatedOutcome`         |
| `improve_proposals`     | `target`                                 | `Vec<ProposalRecord>`  |
| `improve_promote`       | `proposal_id`, `confirmed`               | `ActiveVersion`        |
| `improve_rollback`      | `proposal_id`, `confirmed`               | `ActiveVersion`        |
| `improve_metrics`       | `proposal_id`                            | `MetricComparison`     |

### 4.5 安全

| 面                      | 措施                                                                                                                                                |
| ----------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------- |
| Tauri 能力              | `capabilities/default.json` 只开必要的；**不开** `shell` / `fs` 任意路径                                                                            |
| 应用命令登记            | 自定义命令走 `AppManifest::commands` **逐个登记**，不靠「默认全开」（官方默认是所有窗口都能调所有命令）                                      |
| 文件上传                | **必须**在 Rust 侧做路径校验（不能只在前端）                                                                                                        |
| 提示词注入              | 提示词是**数据**，不是代码 —— 但它会进 LLM 上下文。GUI 编辑提示词 = 注入面。因此**提示词变更要留审计**（进 `proposals` 表或单独 `prompt_edits` 表） |
| 危险工具                | `DangerLevel::Destructive` 的工具在 GUI 里**默认禁用**，需显式开启                                                                                  |
| `requires_confirmation` | 保留。GUI 里危险工具调用必须弹确认，且**不能**提供「全部批准」的默认勾选                                                                            |

> **依据**：[Tauri 官方 Capabilities](https://v2.tauri.app/security/capabilities/) 与 [Capability Reference](https://v2.tauri.app/reference/acl/capability/)：
> - 「Windows and WebViews which are part of **more than one** capability effectively **merge** the security boundaries and permissions of all involved capabilities.」→ **不要**用 `windows: ["*"]` 宽匹配；
> - 「If a webview or its window is not matching any capability then it has **no access to the IPC layer at all**.」→ 能力文件是**默认拒绝**的，这是好事；
> - 「By default, all commands that you registered in your app... are allowed to be used by **all** the windows」→ **必须**用 `AppManifest::commands` 收窄，否则任何前端代码都能调所有命令；
> - 官方对 `remote` 配置的警告：「Please consider usage of this feature very carefully」→ **不配 `remote`**。

---

## 5. 分期实施

按「**先让已有的东西可见，再让它可编辑，最后让它自我迭代**」的顺序。

### 阶段 A：可见（不改业务逻辑）

| #   | 任务                                                                      | 产出                  | 验收                                          |
| --- | ------------------------------------------------------------------------- | --------------------- | --------------------------------------------- |
| A1  | `LocalTraceStore` + `TraceDetail`                                         | 本地 trace 索引       | 能列出 `.zephyr/traces/` 里的历史运行         |
| A2  | `TraceRecord` 补 `transfer_history` / `steps` / `usage_total`             | JSONL 补字段          | 轨迹里能看到转移路径、逐步明细、token         |
| A2b | `ExecutionContext` 加 `step_markers`；`ChatScope` 的 usage 回流到 context | 步数归属 + token 采集 | 逐步明细的步号正确；token 数与 OTel span 一致 |
| A3  | `src-tauri` 骨架 + `traces_list` / `traces_get`                           | Tauri 应用起得来      | 前端能画出调用流程树                          |
| A4  | `LiveObserver`                                                            | 实时事件推送          | 对话时工具调用**实时**出现                    |

> A2 / A2b 是**唯一**碰既有 schema 的改动 —— 只**加字段**，不改已有字段语义，旧 JSONL 文件仍可读（全部带 `#[serde(default)]`）。
>
> ⚠️ **A2b 的 token 回流曾是「唯一需要动 `src/agent/` 的改动」—— 但 §4.3 的 `LiveObserver` 方案让它变得可选。**
>
> 现状 token 只流向 OTel exporter（`think.rs` → `ChatScope::finish` → `otel.rs`）。JSONL 侧**零** token 数据。
> 要么把 usage 也写进 `ExecutionContext`（agent 层多一个字段），要么在 `src/eval/` 侧从别处反推（**做不到** —— 没有第二个数据源）。
>
> **但 `LiveObserver` 提供了第三条路**：`ChatScope::finish(output, usage, error)` **已经**收到 usage 了。
> `LiveObserver` 可以在 `finish` 时把 token 推给前端（`Channel`），**完全不动 `src/agent/`**。
>
> 两条路的取舍：
>
> | 方案 | 改 `src/agent/`？ | token 落在哪 | 适用 |
> |---|---|---|---|
> | **甲**：`ExecutionContext` 加 usage 字段 | 是（2 处小改） | **JSONL 轨迹里**（可离线分析、可回溯历史） | 需要历史轨迹做成本分析 |
> | **乙**：`LiveObserver` 推流时带上 token | **否** | **仅实时**（关掉 GUI 就没了） | 只需要「当前这次运行」的成本视图 |
>
> **建议：先乙后甲**。阶段 A 的成本面板用 `LiveObserver` 即可（零侵入）；若日后要做「历史轨迹的成本趋势」，再上甲。
>
> 若走甲，改动也很小且安全：
> - `ExecutionContext` 加一个 `usage: UsageAccumulator` 字段；
> - `think.rs` 里多写一行；
> - `UsageAccumulator` 是**纯数据**（agent 层自己的类型），不引入任何 OTel 依赖；
> - 不影响 `derive_tree` 的变量隔离。

### 阶段 B：可编辑

| #   | 任务                                           | 产出           | 验收                                        |
| --- | ---------------------------------------------- | -------------- | ------------------------------------------- |
| B1  | `PromptSource` + **新增** `resolve_prompts_with_source()`（旧函数留薄壳） | 提示词来源可见 | GUI 能显示每个 agent 的提示词来源           |
| B2  | 提示词编辑 / 磁盘保存 / diff / 历史 / 回滚     | 提示词面板     | 改提示词 → 重启生效 → 看到新提示词          |
| B3  | `ToolRegistry` + `ToolDescriptor`              | 工具目录       | 能列出全部工具、来源、危险等级              |
| B4  | `ToolPolicy` + JSON 持久化                     | 工具开关矩阵   | 关掉 `bash_tool` → 重启后确实没有           |
| B5  | `KnowledgeConfig` + `RagSettings`              | RAG 配置       | 改 chunk_size / top_k / 检索模式 → 重启生效 |
| B6  | 知识库上传 / 列表 / 删除 / 切片预览 / 检索试跑 | RAG 面板       | 上传 PDF → 能检索到并看到切片               |

### 阶段 C：自我迭代

| #   | 任务                                              | 产出             | 验收                                  |
| --- | ------------------------------------------------- | ---------------- | ------------------------------------- |
| **C0** | ⚠️ **修正 `pass_k` 报告语义**（§8.10）——**前置项** | 指标口径正确     | `case_pass_k` 报真正的 pass^k；补报 pass@1；判定逻辑不变；`test_contracts.py` 锁定 |
| C1  | `metric_snapshots` 表 + `run_gated` 落库          | 逐轮逐用例逐指标 | 跑一轮后能查到每个指标的历史          |
| C2  | 指标计算层（**只调 `eval/*.py`，不重写判定**）    | 多维指标         | 与 `test_deepeval_gate.py` 结果一致   |
| C3  | 对比面板（分项 + 显著性 + 逐用例）                | 指标对比表       | 能回答「哪里提升了 / 哪里退化了」     |
| C4  | 改进面板（证据 / 跑循环 / 审阅 / 提升 / 回滚）    | 改进闭环         | 跑一轮 → 看对比 → 人工采纳 → 重启生效 |
| C5  | 成本视图（步数 / token / 耗时），**标注不进门槛** | 成本面板         | 明确区分「效果」与「成本」            |
| C6  | RAG 检索指标（`recall@k` / `nDCG@k` + 分支消融）   | 检索质量视图     | 能回答「RRF 比单向量路好多少」        |

> ⚠️ **C0 必须在 C1/C3 之前**：GUI 一旦把这些数字显示出来，**语义不一致会直接暴露给用户**。
> 先修口径，再上界面 —— 否则界面会把一个统计上的误解固化下来。
>
> **C0 的边界**：只改「**报告的数字**」与「**命名/文档**」，**不动判定逻辑**。
> `case_is_reliable` 的 `all()` 语义是正确的，McNemar 配对检验也不受影响。

### 阶段 D：综合 Agent

| #   | 任务                                          | 产出       | 验收                                 |
| --- | --------------------------------------------- | ---------- | ------------------------------------ |
| D1  | 能力矩阵视图（由 `ToolPolicy` 渲染）          | 矩阵 UI    | 与实际工具箱一致                     |
| D2  | 自定义 agent 的增删改（提示词 + 工具 + 拓扑） | agent 管理 | 新 agent 能被 transfer 到            |
| D3  | 拓扑编辑（复用 `set_sub_agents` 校验）        | 树编辑     | 环形 / 双父 / 同名被拒               |
| D4  | 综合 agent 提示词模板（含 RAG 优先策略）      | 提示词模板 | 「先检索后委派」的顺序在提示词里说清 |

---

## 6. 遗漏与风险清单

这一节是**分析遗漏**的部分 —— 那些容易在重构中被忽略、但会真的出问题的地方。

### 6.1 架构性遗漏

| #      | 问题                                           | 影响                                                          | 对策                                                                                     |
| ------ | ---------------------------------------------- | ------------------------------------------------------------- | ---------------------------------------------------------------------------------------- |
| **L1** | **前端无法直接复用 Rust 的 SQLite 状态**       | 每个面板都要开一次 DB                                         | 库层状态由 `src-tauri` 持有，前端只读快照                                                |
| **L2** | **`App` 里的 `Agent` 构造后不可变**            | 改提示词/工具必须重启                                         | 明确「需重启」语义；**不要**为此给 `Agent` 加可变接口（会破坏 `derive_tree` 的变量隔离） |
| **L3** | **改进层与 GUI 的「同步」问题**                | GUI 改了磁盘提示词，但 DB 里有生效版本 → 用户以为改了却没生效 | **必须**在 GUI 显著位置显示当前来源与优先级（§3.1）                                      |
| **L4** | **`derive_tree` 的变量隔离是评估可比性的前提** | 候选与基线若工具箱不同，指标不可比                            | GUI 的「试跑」必须走 `derive_tree`，不能自己拼 `Agent`                                   |
| **L5** | **A2A 路径不产生 Outcome 投影**                | GUI 的 trace 树看不到 A2A 流量                                | 独立议题；本设计只标注（§3.4）                                                           |
| **L6** | **W3C `traceparent` 未传播**                   | 跨进程调用看不到远端内部                                      | 独立议题；GUI 只能显示到「调用了远端 agent」这一层                                       |

### 6.2 数据与口径遗漏

| #      | 问题                                   | 影响                     | 对策                                                                                                   |
| ------ | -------------------------------------- | ------------------------ | ------------------------------------------------------------------------------------------------------ |
| **D1** | **`metric_value` 是裸数字**            | 无法分项对比             | 新增 `metric_snapshots`（§3.5.4）                                                                      |
| **D2** | **多轮回放的逐轮结果丢失**             | 无法画趋势、无法事后复核 | 同上                                                                                                   |
| **D3** | **token / 步数 / 耗时没有稳定采集**    | 成本面板无数据源         | **已核实**：token 在 `think.rs:99-104` 被捕获但只流向 OTel；`AgentEvent` 无 usage 字段。方案见阶段 A2b |
| **D4** | **`case_id` 在不同用例文件间可能重复** | 对比时张冠李戴           | 对比面板的 case 维度用 `(source_file, case_id)` 复合键                                                 |
| **D5** | **Judge 分数与确定性指标量纲不同**     | 求平均 = 无意义          | 分开展示，**禁止**合并综合分（§3.5.2）                                                                 |
| **D6** | **回写层的 `waived` 指标混进通过率**   | 数字语义不明             | 既有约定已处理（`metric_name = "waived"` 单独记）；GUI 需区分「通过 / 失败 / 豁免」三态                |
| **D7** | ⚠️ **`pass_k()` 的语义与命名不符**（**已核实是真缺陷**） | GUI 一旦显示这些数字就会暴露给用户 | **阶段 C 的前置项**。判定逻辑（`case_is_reliable` 的 `all()`）**是对的**，不动；但**报告的数字**要改成真正的 pass^k，并补报 pass@1。见 §8.10 |
| **D8** | **pass^k 的置信区间不能用 Wilson 下界立方** | 会得到无效区间 | 已核实：项目**没有**踩这个坑（Wilson 下界比的是 `c/n`，没有立方）。但新增 `metric_snapshots` 时**不能**引入立方。见 [ICLR 2027 论文](https://acceptodds.com/papers/iclr2027-2786) |
| **D9** | **pass^k 的区间应在「任务级」而非「调用级」** | 任务内多次试验不独立，朴素区间过窄 | 同任务内的试验共享 `p_i`，朴素二项区间覆盖率不足（设计效应）。区间应通过**重采样整条任务**构造 |
| **D10** | **RRF 相比单路的收益无法量化** | 用户不知道 RRF 值不值得 | 加 `recall@k` / `nDCG@k` + 分支消融（§8.9）。已核实本项目 RRF 实现**符合标准**（`k=60`、同分按 id 排序），不需要改 |

### 6.3 UI / 交互遗漏

| #      | 问题                                    | 影响                                       | 对策                                                          |
| ------ | --------------------------------------- | ------------------------------------------ | ------------------------------------------------------------- |
| **U1** | **「准确率」单数字误导**                | 用户只看 71%→86%，看不到候选多调了无关工具 | 首屏显示 `pass^k`，其余指标默认展开                           |
| **U2** | **成本指标与效果指标混排**              | 诱导「优化」出更蠢的 agent                 | 成本单独一区，标注「不进门槛」（§3.5.2）                      |
| **U3** | **`min_similarity` 在 Hybrid 下不生效** | 用户设了阈值以为生效了                     | 配置项旁**实时显示该模式下是否生效**                          |
| **U4** | **vec0 维度固定**                       | 换 embedding 模型后写入被拒，错误难懂      | 换模型时弹「需重建知识库」确认                                |
| **U5** | **提示词来源不可见**                    | 改了不生效，误判为 bug                     | §3.1 的来源列是**必做项**，不是可选优化                       |
| **U6** | **危险工具默认关闭**                    | 用户不知道 `bash_tool` 被关了              | 工具面板显式区分「因策略禁用」与「不可用」                    |
| **U7** | **「需重启生效」提示不足**              | 用户改完等半天没变化                       | 所有写配置的操作都返回 `requires_restart: true`，前端统一提示 |
| **U8** | **审批弹窗不能有「默认全批准」**        | 危险操作被批量放行                         | §4.5 安全表                                                   |

### 6.4 流程与治理遗漏

| #      | 问题                                             | 影响                                                 | 对策                                                                              |
| ------ | ------------------------------------------------ | ---------------------------------------------------- | --------------------------------------------------------------------------------- |
| **G1** | **GUI 提供了「一键自动提升」**                   | 人被从决策环里删掉                                   | §3.6.2 两条线；候选默认进「待审阅」                                               |
| **G2** | **元改进在 GUI 里被简化**                        | 改门槛 = 改裁判 = 自己给自己发奖牌                   | `MetaTargetKind::allows_auto_promote()` 保持全 `false`；GUI 保留 `confirmed` 参数 |
| **G3** | **判定逻辑在 GUI 里被重写**                      | 「GUI 说通过、CI 说失败」                            | §3.6 核心原则；集成测试锁死 stdout 纯净性（既有约定）                             |
| **G4** | **候选用例（`candidates.jsonl`）被误当回归用例** | 掺「永远绿」的用例，门禁静悄悄变弱                   | GUI 明确分区显示「候选 / 已复核」；候选不进默认门禁                               |
| **G5** | **badcase 自动回流绕过人工复核**                 | 缺验收条件的用例进回归集                             | 沿用既有 CI 策略：只追加候选 + 开 PR 让人复核                                     |
| **G6** | **GUI 改了提示词但没进审计**                     | 不知道谁在什么时候改了什么                           | 提示词编辑落审计（`prompt_edits` 表或复用 `proposals`）                           |
| **G7** | **多轮改进之间无「基线快照」**                   | 第 3 轮的基线是第 2 轮**生效后**的版本，比较对象漂移 | 每轮记录基线的 `version` 与 `proposal_id`，面板上标出「对比的是哪一版」           |

### 6.5 技术性遗漏

| #      | 问题                                                        | 影响                       | 对策                                                                   |
| ------ | ----------------------------------------------------------- | -------------------------- | ---------------------------------------------------------------------- |
| **T1** | **Tauri 2.0 的前端构建链与 Rust 构建链耦合**                | 前端热更新时 Rust 也要重编 | 前端独立 `npm run dev` + `tauri dev`；CI 里分开跑                      |
| **T2** | **`App` 不是 `Clone`**，前端多标签页会共享同一 `RwLock`\*\* | 两个标签页同时跑会串会话   | 会话 id 作为 key，`ExecutionContext` 按 session 隔离；或明确单窗口使用 |
| **T3** | **embedding 批量上限 10**                                   | 大批量上传慢               | 复用 `embed_texts()` 的内部分批；上传时显示进度                        |
| **T4** | **`sqlcipher` / 敏感信息**                                  | 用户上传的文档明文落盘     | 至少在 UI 上明示「文档明文存于 `.zephyr/knowledge.db`」                |
| **T5** | **大文件上传阻塞 UI**                                       | 界面卡死                   | 上传走 Tauri 异步命令 + 进度事件；解析在 Rust 侧分块                   |

---

## 7. 与既有约定的兼容性核对

本方案**不破坏**以下既有约定（逐条核对）：

| 既有约定                                               | 本方案是否遵守  | 说明                                                                                                                      |
| ------------------------------------------------------ | --------------- | ------------------------------------------------------------------------------------------------------------------------- |
| `src/agent/` 不打印任何东西                            | ✅              | Tauri 事件走 `AgentObserver` 扩展点，不在库层打印                                                                         |
| `src/agent/` 对 `opentelemetry` 零编译期依赖           | ✅              | `LiveObserver` 放在 `src/eval/observer/`，依赖方向仍是「后端 → agent」                                                    |
| `src/improve/` 不自己埋点                              | ✅              | 改进层继续只落 SQLite，观测仍由 `src/eval/` 负责                                                                          |
| 提示词三级优先级                                       | ✅              | GUI 编辑写磁盘层，**不绕过**改进版本                                                                                      |
| `ToolBox::insert` 后写覆盖 / `insert_if_absent` 不覆盖 | ✅              | 策略层沿用同一规则                                                                                                        |
| `ToolBox` 键取自 `tool.name()`                         | ✅              | `ToolRegistry` 同源                                                                                                       |
| 远端 A2A 工具名不可覆盖本地                            | ✅              | §3.2.2                                                                                                                    |
| `auto_promote` 默认 `false`                            | ✅              | §3.6.2                                                                                                                    |
| 元改进 `allows_auto_promote()` 全 `false`              | ✅              | §3.6.2                                                                                                                    |
| 判定逻辑只有一份（`eval/*.py`）                        | ✅              | §3.6 核心原则                                                                                                             |
| 缺省 tier 是 `regression`（最严）                      | ✅              | GUI 分层展示，缺省按最严                                                                                                  |
| 课程排序 tier 在失败率之前                             | ✅              | 复用 `order_curriculum`                                                                                                   |
| badcase 回流只增不减 + 按 case_id 去重                 | ✅              | 不在 GUI 里重写                                                                                                           |
| 候选用例排除在默认门禁外                               | ✅              | §6.4 G4                                                                                                                   |
| `zephyr-improve` CLI 与 GUI 同源                       | ✅              | GUI 复用 `src/app/improve_cli.rs` 的实现路径                                                                              |
| `src/agent/` **尽量不改**                              | ✅ **可做到**   | 阶段 A 的成本面板用 `LiveObserver`（`ChatScope::finish` 已收到 usage），**零侵入**。若日后要做「历史轨迹成本趋势」再上 A2b 方案甲            |
| 判定逻辑只有一份                                       | ✅              | 阶段 C 的 `case_pass_k` 修正**只改报告值**，判定逻辑（`case_is_reliable` 的 `all()`）不动，McNemar 检验不受影响（§8.10）                |

**需要修改的既有代码路径汇总**：

| 文件                                      | 改动                                                                                     | 兼容性                                               |
| ----------------------------------------- | ---------------------------------------------------------------------------------------- | ---------------------------------------------------- |
| `src/eval/jsonl.rs` `TraceRecord`         | **加三个字段**（`transfer_history` / `steps` / `usage_total`），全部 `#[serde(default)]` | 旧 JSONL 文件仍可读（缺字段走默认值）                |
| `src/agent/context.rs` `ExecutionContext` | **加一个字段**（token 累加器），**可选**（阶段 A2b 方案甲）                             | 纯数据，不引入新依赖；方案乙可完全绕过              |
| `src/agent/runtime/think.rs`              | **加一行**（把 usage 写进 context），**可选**                                           | 只写 context，不碰其它逻辑                           |
| `src/improve/store.rs`                    | **加一张表**（`metric_snapshots`）                                                       | `CREATE TABLE IF NOT EXISTS`，不动既有三表           |
| `src/improve/cycle.rs` `run_gated`        | **加落库调用**（每轮每用例每指标写一行）                                                 | 判定逻辑不变，仍调 `PromotionGate`                   |
| `src/app/prompts.rs`                      | **新增** `resolve_prompts_with_source()`；**旧函数保留为薄壳**                           | **非破坏性**：既有调用点零改动                       |
| `src/knowledge/store.rs`                  | **加一个方法** `list_chunks(document_id)`                                                | 纯新增                                               |
| `eval/promotion_gate.py`                  | **改报告值**（`case_pass_k` 报真正的 pass^k + 补报 pass@1），**不动判定**                | 见 §8.10；`test_contracts.py` 需同步更新            |

> ✅ **无破坏性改动。** `resolve_prompts` 的签名**不动** —— 另加 `resolve_prompts_with_source()`，旧函数降级为薄壳（`resolve_prompts_with_source(...).contents` 取内容）。既有调用点（`src/app/builder.rs` 等）**零改动**，只有 GUI 用新函数。

---

## 8. 决策记录（基于权威文档，已定）

以下决策**已依据一手文档确定**，不再需要拍板。每条都附来源与理由。

### 8.1 前端框架：**Vue 3 + TypeScript + Vite**

**依据**：[Tauri 官方 Frontend Configuration](https://v2.tauri.app/start/frontend/) 明确「Tauri 与前端框架无关，对 React / Vue / Svelte / Solid 均推荐 Vite」；[create-tauri-app](https://github.com/tauri-apps/create-tauri-app/) 官方模板同时提供 `vue-ts` / `react-ts` / `svelte-ts`。

**理由**：
- 官方对三者**无偏好**，因此应按项目自身情况选，而不是「哪个更先进」；
- 本项目要画的是**树形调用流程 + 指标对比表** —— 这类视图的核心是「结构化数据 → 嵌套渲染」，Vue 的模板语法 + 响应式系统在这个场景下最直接（`v-for` 递归组件天然适合画树）；
- **Vite 8** 是官方当前推荐的构建工具（[Vite 指南](https://v2.tauri.app/start/frontend/vite/) 标注「accurate as of Vite 8」），`strictPort: true` 是**必须**的 —— Tauri 要求固定端口，端口被占用会静默失败。

**硬性配置要求**（来自官方 Vite 指南）：
- `tauri.conf.json`：`frontendDist: "../dist"`、`devUrl: "http://localhost:5173"`；
- `vite.config.ts`：`server.strictPort: true`、`port: 5173`、`host: host || false`；
- `protocol: 'ws'`。

> ⚠️ **一个容易踩的坑**：Vite 只打包**构建时可见**的静态资源。运行时拼出来的路径（如 `img.src = './assets/photo.png'`）**不会**进入 `dist`，开发时正常、打包后 404。需要动态资源时用 `?url` 或 `new URL(...)`。

### 8.2 配置持久化：**JSON（`ToolPolicy` / `KnowledgeConfig` / `RagSettings`）**

**依据**：无外部强制标准，但基于两条工程事实：

1. **这些配置是「策略」不是「数据」** —— 数量少（个位数）、结构扁平、需要人直接读懂并手改；
2. **Tauri 官方推荐用 scoped permissions 让配置「可被人在 Rust 侧强制执行」**（[Command Scopes](https://v2.tauri.app/security/scope/)：「the scope is passed to the command and handling or properly enforcing is implemented by the command itself」）。

**理由**：
- JSON 可直接 `git diff`、可手改、可作为「配置文件即文档」；
- SQLite 的优势在「大量记录 + 条件查询」，而这里两者都不需要；
- **但 RAG 的「文档列表 / 切片 / 检索结果」必须留在 SQLite**（那是数据，量级会涨）。

**分工**：**配置走 JSON，数据走 SQLite**。这个边界要明确，不能混。

### 8.3 提示词编辑：**纯 Markdown 文本框**

**依据**：[Langfuse Prompt Management](https://langfuse.com/docs/prompt-and-skill-management/overview) 把 prompt 定义为「text or chat templates」；[Langfuse Prompt Version Control](https://langfuse.com/docs/prompt-management/features/prompt-version-control) 的核心机制是 **version + label**（`production` / `staging`），全部围绕**文本版本**。

**理由**：
- Langfuse 的 prompt 版本模型就是**纯文本 + 版本号 + label**，没有富文本；
- 富文本编辑器会引入 markdown ↔ HTML 往返的**格式噪音**，让「diff 两个提示词版本」变得不精确 —— 而 diff 精度恰恰是 RSI 改进循环的命门（要能看出「候选比基线多了哪一条约束」）。

**采用 Langfuse 的版本模型**（与既有 `src/improve/store.rs` 的 `active_versions` 对齐）：

| Langfuse 概念 | 本项目对应 |
|---|---|
| version ID | `active_versions.version` |
| label (`production`) | 「当前生效」= `active_versions` 指向的提案 |
| `latest` label | 「最近创建」= `proposals` 表按 `created_at` 排序 |

> ⚠️ **Langfuse 有条重要规则值得借鉴**：label 找不到时**报 404，绝不静默回退**到 `production` 或 `latest`。
>
> 本项目的现状**恰好相反**：`active_version()` 指向的提案丢失时，只 `tracing::warn!` 然后返回 `None` → **静默回退到内置默认值**。这会让「提示词悄悄变回默认」被当成正常行为。
>
> **建议**：GUI 在读不到生效版本时**显式报错**（而不是显示「使用内置默认」），让不一致可见。**这是本方案采纳 Langfuse 的一条实质改进。**

### 8.4 保留 CLI：**保留，且 CLI 是「CI 权威」，GUI 是「另一个前端」**

**依据**：[Anthropic Demystifying evals for AI agents](https://www.anthropic.com/research/demystifying-evals-for-ai-agents) 反复强调 grader 必须**可信**、**可复现**、且需要**读 transcript 验证 grader 本身是否在正确工作**；这要求 grader 逻辑有单一权威实现。

**理由**：
- 判定逻辑只有一份（`eval/*.py`）—— 已在既有约定中确立；
- CLI 保留 → CI 门禁与 GUI **共用**同一份 Python 脚本 → 不会出现「GUI 说通过、CI 说失败」；
- GUI **不能**取代 CLI，因为 CI 门禁需要**非交互**执行。

### 8.5 Judge 分数：**默认折叠 + 强制标注采样来源**

**依据**：[Anthropic](https://www.anthropic.com/research/demystifying-evals-for-ai-agents) 明确列出 model-based grader 的缺陷：「Non-deterministic / More expensive than code / **Requires calibration with human graders for accuracy**」；[Building strong safety evaluations](https://www.anthropic.com/research/building-strong-safety-evaluations) 进一步要求「have humans label a sample of the transcripts **without seeing the grader's verdicts**」。

**理由**：未经校准的 Judge 分数**不能与确定性指标并列**，更不能求平均。因此：
- 默认折叠（不占据首屏）；
- 展示时**必须**带：采样数、Judge 模型、时间窗、是否经过人工校准；
- 若未经人工校准 → 标注「**未校准，仅供参考**」。

### 8.6 实时事件：**用 `Channel` 而不是 `Event`**

**依据**：[Tauri 官方 Calling the Frontend from Rust](https://v2.tauri.app/develop/calling-frontend/) 明确区分：

> 「The event system was designed for situations where **small amounts** of data need to be streamed... It is **not** designed for low latency or high throughput situations.」
> 「**Channels** are designed to be fast and deliver **ordered** data.」

且官方指出事件系统的两个硬限制：**无类型支持**、**payload 恒为 JSON 字符串**、**不支持 capabilities 细粒度控制**。

**决定**：
| 用途 | 机制 | 理由 |
|---|---|---|
| 工具调用 / 结果 / LLM 往返的**流式推送** | **`Channel`** | 需要**有序** + 高频 + 有类型 |
| 「配置已变更」「改进循环完成」等**低频通知** | `Event` | 官方定位就是「小量数据 + 生命周期通知」 |

**Channel 的额外好处**：官方文档明确它「automatically orders the messages」（每条消息带 index，前端会**缓冲乱序**直到缺的那条到达）—— 这正好解决「事件系统下 async listener 可能乱序」的问题。

> 这也修正了原设计（§4.3）里「用 event 推流」的表述。**`LiveObserver` 的实现不变**（它仍是 `AgentObserver` 的一个实现，零侵入 `src/agent/`），只是**传输层**从 `Event` 换成 `Channel`。

### 8.7 状态管理：**Rust 侧 `RwLock<AppState>` + 前端 store**

**依据**：[Tauri 官方 State Management](https://v2.tauri.app/develop/state-management/) 推荐 `app.manage(Mutex<AppState>)`，访问时 `State<'_, Mutex<AppState>>`；[Process Model](https://v2.tauri.app/concept/process-model/) 明确「The Core process should also be responsible for managing global state, such as settings or database connections」—— 目的是「protect your business-sensitive data from prying eyes in the Frontend」。

**决定**：
```rust
app.manage(RwLock::new(AppState { ... }));
```
- 用 `RwLock` 而非 `Mutex`（读写比高：大部分命令只读）；
- **业务权威状态在 Rust**，前端只有 UI 状态；
- 命令是**无状态函数**，状态是「数据库」。

### 8.8 能力（capabilities）：**按窗口最小授权 + 应用命令走 `AppManifest`**

**依据**：[Tauri 官方 Capabilities](https://v2.tauri.app/security/capabilities/) 与 [Capability Reference](https://v2.tauri.app/reference/acl/capability/)：

> 「Windows and WebViews which are part of more than one capability effectively **merge** the security boundaries and permissions of all involved capabilities.」
> 「If a webview or its window is not matching any capability then it has **no access to the IPC layer at all**.」
> 「By default, all commands that you registered in your app... are allowed to be used by **all** the windows... To change that, consider using `AppManifest::commands`.」

**决定**：
1. `capabilities/default.json` 只授予**必要**的核心权限（`core:event:default` / `core:path:default` / `core:window:default` 等），**不开** `shell` / `fs:allow-*` 的宽泛授权；
2. **应用自定义命令**（`chat_send` / `prompts_save_disk` / `knowledge_upload` 等）通过 `AppManifest::commands` **逐个登记**，而不是靠「默认全开」；
3. **不使用** `remote` 配置（官方警告：「Please consider usage of this feature very carefully」）；
4. 若将来开多窗口，**按窗口分 capability 文件**、避免 `windows: ["*"]` 宽匹配（合并语义会让边界失效）。

### 8.9 RAG 检索质量：**引入 `Recall@k` / `nDCG@k` 评估**

**依据**：[OpenSearch RRF 文档](https://docs.opensearch.org/latest/vector-search/ai-search/hybrid-search/rrf/) 给出 RRF 标准公式与 `k=60` 推荐值，并指出 RRF 的代价：「RRF averaged **3.86% lower NDCG@10** than the score-based hybrid」—— 即 RRF 是**稳健性换精度**的取舍。[QASkills RAG Testing](https://qaskills.sh/blog/rag-testing-hybrid-retrieval-tuning) 给出指标选择表与「**先量检索，再量生成**」的顺序。

**已核实**：本项目的 RRF 实现（`src/knowledge/hybrid.rs`）**完全符合标准** —— `score(d) = Σ 1/(k + rank_i(d))`、`k = 60`（`RRF_K`）、同分按 id 排序保证可复现。**无需修改**。

**但缺一块**：现在**无法回答「RRF 到底比纯向量路好多少」**。这正是用户在「RAG 管理」界面里会想知道的。

**决定**：RAG 面板加一组**检索层指标**（不是端到端指标）：

| 指标 | 口径 | 用途 |
|---|---|---|
| `recall@k` | 相关文档出现在前 k 个的比例 | 候选集覆盖率 |
| `nDCG@k` | 有梯级相关度时的排序质量 | 最终排序质量 |
| `precision@k` | 前 k 个里相关的比例 | 上下文噪音 |
| `MRR` | 首个相关结果的名次 | 「一次命中」型任务 |

**关键约束**（来自 [QASkills](https://qaskills.sh/blog/rag-testing-hybrid-retrieval-tuning) 与 [QABattle](https://qabattle.com/blog/testing-reciprocal-rank-fusion-hybrid-rag)）：
- **macro-average**（逐查询平均），不用 micro —— 一个查询的判断多不代表它更重要；
- **必须做分支消融**：lexical-only / vector-only / union / RRF 四路对比，且**候选深度要对齐**（否则「RRF 赢」可能只是因为它取了更多候选）；
- **检索指标与生成指标分开报** —— 「排序变好」不等于「答案变好」；
- **参数（`k`、权重、深度）只能在 dev 集上调**，在 test 集上调并报告最好结果是**多重比较泄漏**。

### 8.10 ⚠️ 发现一个真实缺陷：`pass_k()` 的语义与命名不符

**这是本次调研最重要的发现**，必须单独记录。

**核实过程**（已用 Python 实跑验证）：

| 实现 | `c=7, n=10, k=3` 的值 | 语义 |
|---|---|---|
| 论文的 plug-in `(c/n)^k` | 0.3430 | **上偏**（Jensen 不等式，`x^k` 在 [0,1] 上凸） |
| 论文的无偏估计量 `C(c,k)/C(n,k)` | 0.2917 | 无偏（UMVUE） |
| **本项目 `pass_k(7, 10)`** | **0.7000** | **既不是 pass^k 也不是 pass^k 的无偏估计 —— 这是单次通过率 `p̂`（即 pass@1）** |

**问题**：`eval/pass_k.py` 的 `pass_k(successes, trials)` 直接返回 `successes / trials`，函数名与文档都叫它「pass^k：k 次**全部**成功的比例」，但它算的**根本不是** `p^k`，而是 `p̂`。

**但判定逻辑是对的**：`eval/promotion_gate.py` 的 `case_is_reliable(runs)` 用 `all(runs)` —— 语义确实是 pass^k（全对才算可靠）。`eval/pass_k.py` 的门禁用 Wilson 下界比较，**也没有**把下界立方，所以**没有**踩「Wilson 下界立方」的坑（那是 [ICLR 2027 论文](https://acceptodds.com/papers/iclr2027-2786) 警告的错误做法）。

**真正的缺陷是「报告的数字与判定用的语义不一致」**：

```
runs = [True, True, False]
  case_pass_k(runs)     = 0.6667   ← 报告出去的数字（说是 pass^k）
  case_is_reliable(runs) = False   ← 实际判定用的（全对）
```

两者在 3/3 时都是 1.0（看不出差别），在 2/3 时一个是 0.667、一个是 0 —— **报告值会让人以为「这条用例有 67% 的可靠性」，实际判定是「0% 可靠」**。

**决定**：
1. **不立即改判定逻辑**（`case_is_reliable` 的 `all()` 语义是正确的，且 McNemar 配对检验不受影响）；
2. **但必须修正「报告的数字」**：`case_pass_k` 应改为报告**真正的 pass^k**（用无偏估计量 `C(c,k)/C(n,k)`，因为 n=k 时它退化为「全对=1，否则=0」，恰好与 `case_is_reliable` 一致）；
3. **同时补报 `pass@1`**（即 `c/n`）—— 它是「能力」，与「可靠性」是两个不同的产品需求（[Anthropic](https://www.anthropic.com/research/demystifying-evals-for-ai-agents)：「pass@k for tools where one success matters, pass^k for agents where consistency is essential」）；
4. **修正命名与文档** —— 函数名 `pass_k` 与实际语义不符是**文档债**，会持续误导后来者。

**这一条要进 §6 遗漏清单，并列为阶段 C 的前置项** —— 因为 GUI 一旦显示这些数字，语义不一致就会**直接暴露给用户**。

### 8.11 决策汇总

| # | 决策 | 结论 | 一手来源 |
|---|---|---|---|
| 8.1 | 前端框架 | Vue 3 + TS + Vite 8 | [Tauri Frontend Config](https://v2.tauri.app/start/frontend/) |
| 8.2 | 配置持久化 | JSON（配置）/ SQLite（数据） | [Tauri Command Scopes](https://v2.tauri.app/security/scope/) |
| 8.3 | 提示词编辑 | 纯 Markdown + version/label 模型 | [Langfuse Prompt Version Control](https://langfuse.com/docs/prompt-management/features/prompt-version-control) |
| 8.4 | CLI | 保留，判定逻辑单一权威 | [Anthropic Demystifying evals](https://www.anthropic.com/research/demystifying-evals-for-ai-agents) |
| 8.5 | Judge 分数 | 默认折叠 + 标注采样与校准状态 | [Anthropic](https://www.anthropic.com/research/building-strong-safety-evaluations) |
| 8.6 | 实时推送 | **`Channel`**（流式）/ `Event`（低频通知） | [Tauri Calling the Frontend](https://v2.tauri.app/develop/calling-frontend/) |
| 8.7 | 状态管理 | Rust `RwLock<AppState>` | [Tauri State Management](https://v2.tauri.app/develop/state-management/) |
| 8.8 | 安全边界 | 按窗口最小授权 + `AppManifest::commands` | [Tauri Capabilities](https://v2.tauri.app/security/capabilities/) |
| 8.9 | RAG 检索评估 | 加 `recall@k` / `nDCG@k` + 分支消融 | [OpenSearch RRF](https://docs.opensearch.org/latest/vector-search/ai-search/hybrid-search/rrf/) |
| 8.10 | **`pass_k` 语义** | **修正报告值与命名，判定逻辑不动** | [ICLR 2027 pass^k 统计](https://acceptodds.com/papers/iclr2027-2786) |

---

## 9. 附录：现有代码 → 新组件映射

| 现有                                 | 新组件                        | 动作                                                           |
| ------------------------------------ | ----------------------------- | -------------------------------------------------------------- |
| `src/app/prompts.rs`                 | `PromptsView`                 | 升级 `resolve_prompts` 返回类型                                |
| `src/improve/store.rs`               | `PromptsView` / `ImproveView` | 直接复用（加 `metric_snapshots` 表）                           |
| `src/improve/prompt_store.rs`        | `PromptsView`                 | 直接复用                                                       |
| `src/tool.rs` `ToolBox`              | `ToolRegistry`                | 保留 `ToolBox`，在其上抽注册表                                 |
| `src/app/builder.rs`                 | `ToolsView` / `AppState`      | 分配逻辑改为读 `ToolPolicy`                                    |
| `src/knowledge/knowledge_base.rs`    | `RagView`                     | 直接复用（配置项链式方法改为从配置读）                         |
| `src/knowledge/store.rs`             | `RagView`                     | **新增** `list_chunks(document_id)`                            |
| `src/tool/knowledge_tool.rs`         | `RagView` / `ToolsView`       | 直接复用（挂载与否由 `RagSettings` 决定）                      |
| `src/eval/jsonl.rs` `TraceRecord`    | `TracesView`                  | **加三个字段**（`transfer_history` / `steps` / `usage_total`） |
| `src/eval/transcript.rs`             | `TraceTree.vue`               | 直接复用（前端渲染 `TranscriptPart`）                          |
| `src/eval/observer/mod.rs`           | `LiveObserver`                | **新增**实现                                                   |
| `src/improve/cycle.rs` `run_gated`   | `ImproveView`                 | **加落库**（`metric_snapshots`）                               |
| `eval/promotion_gate.py`             | `ImproveView`                 | 直接复用（stdin/stdout JSON）                                  |
| `eval/deterministic_metrics.py`      | `ImproveView`                 | 直接复用                                                       |
| `eval/pass_k.py`                     | `ImproveView`                 | 直接复用                                                       |
| `src/improve/evidence.rs`            | `ImproveView`                 | 直接复用（含 `tier`）                                          |
| `src/agent/tree.rs` `set_sub_agents` | `AgentsView`                  | 直接复用（**不重写校验**）                                     |
| `src/agent/tree.rs` `derive_tree`    | `PromptsView`「试跑」         | 直接复用（保证变量隔离）                                       |
