# 模块详解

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
> 阶段 ㉕ 把共享类型下沉到中立层：事件模型在 `src/conversation.rs`，执行上下文/终态/观测载体在 `src/execution/`，观测契约在 `src/observation/`，工具审批在 `src/session/tool_confirmation.rs`。`agent/` 下的同名模块只保留 re-export，既有路径继续可用。

#### 观测器契约（`observation/`）

运行时**只说"发生了什么"**，不决定"怎么记录"。记录策略全部由实现 `AgentObserver` 的后端负责：

```rust
pub trait AgentObserver: Send + Sync {
    fn start_agent(&self, ctx: &mut ObserverContext, session_id: &str, agent_name: &str) -> AgentScope;
    fn start_chat(&self, ctx: &ObserverContext, model: &str, input: &str) -> ChatScope;
    fn start_tool(&self, ctx: &ObserverContext, call_id: &str, name: &str, arguments: &Value) -> ToolScope;
}
```

模块构成（门面 `src/observation.rs` 做全量 re-export）：

| 文件            | 职责                                                     |
| --------------- | -------------------------------------------------------- |
| `contract.rs`  | `AgentObserver`（运行时只报告发生了什么）+ `ScopeSink`   |
| `scope.rs`     | `AgentScope` / `ChatScope` / `ToolScope`（RAII，`Drop` 自动结束） |
| `outcome.rs`   | `AgentOutcome`：`finish()` 的输入摘要                    |
| `null.rs`      | `NullObserver`：默认空实现（只给本地 trace id）          |
| `trace_id.rs`  | `local_trace_id`：未启用遥测时的本地 trace id            |

三个要点：

1. **作用域而非回调**。span 需要"开始"与"结束"两个时刻配对，而 callback 是"事件发生后的一个点"——承载不了。三个 scope 类型都是 RAII：`Drop` 时自动结束 span，早退路径（`?` 提前返回、before-callback 短路）**不会漏掉 `end()`**。
2. **显式传递父子关系**。OTel 的父子关系默认走线程局部的"当前 span"，而 agent 循环是 `async` 的——线程在 await 点被调度走后，"当前 span"就不再可靠（症状是 trace 树碎成平铺的一堆 span，且**没有任何报错**）。所以 `ExecutionContext` 显式携带 `ObserverContext`，每次建 span 时从它取父上下文。
3. **`agent` 模块对 `opentelemetry` 零编译期依赖**。后端私有的上下文（OTel 的 `opentelemetry::Context`）经 `Arc<dyn Any>` 做类型擦除装进 `ObserverContext`（定义在 `src/execution/`，因为它是执行上下文的一个字段）——`src/agent/` 只认识 `src/observation/` 里的 `AgentObserver` 契约，`src/eval/observer/otel.rs` 是唯一知道 OTel 细节的地方。

依赖方向是「后端 → observation 契约」：

```text
  src/observation/            ← 契约（trait + scope + AgentOutcome + NullObserver）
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

进化引擎回答：Agent 能不能在**多个维度**上基于证据改进自己，并自动热替换生效？
它站在采集层 `src/eval/` 的**上层**，只消费轨迹、用例与指标，不自己埋点。

| 文件                 | 职责                                                                                                                                 |
| -------------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| `genome.rs`          | 进化基因组：instructions / model / max_steps / max_tokens / temperature / enabled_tools / tool_chain + cost；捕获 / 校验 / 整树派生  |
| `case.rs`            | 从 `eval/cases/capability.jsonl` 与 `regression.jsonl` 加载用例；capability 优先                                                     |
| `metrics/`           | 指标：`evaluate`（单次打分）、`aggregate`（逐用例/基因组聚合）、`tools` / `chain` / `answer`、`paired`（McNemar）                    |
| `judge.rs`           | LLM Judge 评 `success_criteria`；明确“Tools called 是工具调用要求的权威事实”                                                         |
| `candidate/`         | 7 类候选生成：`prompt` / `tools`（策略+链路）/ `model` / `budget` / `temperature` / `no_failure`；工具归属感知                       |
| `budget.rs`          | 单轮进化的 token 硬上限；超限时跳过候选并显式报告                                                                                    |
| `holdout.rs`         | 隐藏测试集切分：提案者看不到 holdout 失败证据，但 holdout 仍参与判分                                                                 |
| `isolation.rs`       | 评估期工具白名单：从用例的 `expected_tools` ∪ 控制流工具推导，危险工具物理不可用                                                     |
| `curriculum.rs`      | 课程排序：tier → 失败率 → `case_id`，与 CI 侧 `order_curriculum` 逐项一致                                                            |
| `forgetting.rs`      | 淘汰被明确证伪的进化规则；`evolved_hints` 记账，原始提示词不受影响                                                                   |
| `pricing.rs`         | 内置可核实默认单价（带来源/生效月份）+ 环境变量/模型注册表三级覆盖 + 人民币汇率                                                      |
| `experiment.rs`      | 同批用例、k 次、独立会话回放；评估温度固定并落库                                                                                     |
| `gate/`              | 多目标门槛：`targets` / `guards` / `verdict` / `holdout` / `rollback` / `stats`；McNemar + 延迟/token/成本预算                       |
| `live.rs`            | `LiveTree`：不可变 baseline + 快照原子替换；回滚生成新代数                                                                           |
| `store/`             | `.zephyr/evolution.db`：`genomes` / `runs` / `activation` / `hints` / `meta`；schema 与迁移在 `schema.rs`                            |
| `cycle.rs`           | 证据 → 候选 → 回放 → 判定 → 自动生效的编排                                                                                           |
| `registry.rs`        | 模型注册表（`ZEPHYR_MODEL_REGISTRY` / `ZEPHYR_EVOLUTION_MODELS`）                                                                    |
| `proposal.rs`        | LLM 基于失败证据提出带引用的规则；校验幻觉引用/长度/理由提及                                                                         |
| `meta.rs`            | 元改进：默认/严格提案模板各跑一轮探针，按被接受候选质量决定是否激活                                                                  |
| `../session/cost.rs` | `CostConfig`：上下文阈值 / 压缩 / 记忆 top_k / 工具结果压缩与硬截断，随 genome 注入 `Session.state`                                  |
| `../execution/`      | `TokenBreakdown`：每次请求的 token 结构，随轨迹落库                                                                                  |

```mermaid
flowchart TD
    E["失败用例<br/>capability + regression"] --> C["候选生成<br/>7 类维度；提示词拆分"]
    C --> R["回放<br/>同批用例 × k 次 × 独立会话"]
    R --> G["多目标门槛<br/>目标守卫 + 回归/工具/链路/延迟/token"]
    G -->|accept| L["LiveTree 热替换<br/>下一回合/任务生效"]
    G -->|reject| X["归档为负面证据"]
    G -->|needs_more_evidence| W["继续攒证据"]
    L --> D[".zephyr/evolution.db<br/>genome / metrics / activation"]
```

**在系统中的调用时序**：

```mermaid
sequenceDiagram
    autonumber
    participant T as turn / A2A executor
    participant L as LiveTree
    participant A as Agent runtime
    participant E as Evaluator
    participant C as EvolutionCycle
    participant S as EvolutionStore

    T->>L: refresh() / current()
    L-->>T: snapshot(root, agents, genome)
    T->>A: run_in_context
    A-->>T: AgentResult
    T->>E: finish_turn → JSONL
    T->>C: schedule_evolution_if_due()
    C->>S: 读取基线与历史失败率
    C->>C: 生成候选 → 回放 → 门槛
    alt accept
        C->>L: 激活新 genome（下一回合/任务生效）
    else reject / needs_more_evidence
        C->>S: 记录判定、审计与待淘汰规则
    end
```

**基因组字段**：提示词、模型、步数、max_tokens、temperature、工具集、工具链路，外加成本配置（`CostConfig`）。
候选生成按 `Dimension` 枚举的 7 类来源：`prompt` / `model` / `budget` / `tool-policy` / `tool-chain` / `temperature` / `cost`。
每次候选只允许改变目标维度，其余继承 baseline，保证指标可归因。

**三条硬规则**：回归集不得退化 → 本轮失败证据（全部 tier 的 `pass_k < 1.0`）通过率必须提升 →
提升必须是数据显著或成本改善，否则拒绝。

**目标用例守卫**：如果本轮由失败用例触发，候选必须让这些用例的 `pass_k`
高于基线；否则即使总体质量更高也拒绝。这防止“靠其他用例提升”的假进化。

**热替换**：`LiveTree` 保留启动时的 baseline，新树从 baseline 全维度派生；
REPL 每回合、A2A 每个任务取一次快照，任务中途不换版本；回滚生成新代数。

> **工具归属**：缺失工具属于当前 agent → 直接调用提示；属于其他 agent →
> 「先 transfer 给 owner，再由它调用」，并显式覆盖「能自己完成就不转移」的默认策略。

**使用**：

```text
/evolve            查看当前基因组与最近评估
/evolve run        立即跑一轮（会调用 LLM，消耗真实 token）
/evolve rollback   回滚到上一代内容（生成新代数）
/evolve-log        查看提升审计账（谁改的、为什么改、质量变化）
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
| `store.rs`          | 模块门面：`KnowledgeStore` + 存储层子模块的 re-export                     |
| `store/`            | 存储层：`schema`（建表）/ `documents`（CRUD）/ `chunks`（切片）/ `vector`（向量检索）/ `hybrid`（混合检索）/ `keyword`（BM25）/ `codec`（编解码） |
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

详细说明见 [A2A 协议（Agent2Agent）](../modules/a2a.md)，这里只列文件职责：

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
| `app.rs`            | 模块门面：`App`（运行时状态）、`Features`（能力探测结果）                                     |
| `builder.rs`        | 按 profile 组装工具箱、agent 树、四个回调、可选能力、A2A 两端                                |
| `profiles.rs`       | `AgentProfile`：名字/描述/步数/默认模型/工具归属；`take_tools` 从共享池搬运工具              |
| `prompts.rs`        | `ROOT_INSTRUCTIONS` / `RESEARCHER_INSTRUCTIONS` / `MATH_INSTRUCTIONS` / `CODER_INSTRUCTIONS` |
| `a2a.rs`            | `A2AConfig::from_env`、`start_server`、`discover_peers`、`attach_peers`                      |
| `input.rs`          | `read_input`：读一行终端输入（`\` 结尾可续行）                                               |
| `turn.rs`           | `run_turn`：回合状态机、工具审批询问与恢复、终端流式输出与答案渲染                           |
| `commands.rs`       | 斜杠命令分发（查询 / 变更 / 控制三类）                                                       |
| `commands/`         | 命令实现：`session`（会话类）/ `inspect`（查询类）/ `evolution`（进化类）                    |
| `evaluation.rs`     | `Evaluator`：组装采集层 + 回合收尾（Transcript / Outcome → JSONL）                           |
| `render.rs`         | `styled` 着色、`render_markdown`（termimad）、横幅、`status_text`                            |
| `help.rs`           | `HELP` 常量：`/help` 与 `--help` 的内容                                                      |
