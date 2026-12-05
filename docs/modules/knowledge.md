# 文档知识库（RAG）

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

**入库流程**：

```mermaid
flowchart TD
    DOC["document(title, source, content)"] --> CHUNK["chunking_with_offsets<br/>切片 + 原文偏移"]
    CHUNK --> EMB["Embedder::embed<br/>分批调用（每批 ≤ 10）"]
    EMB --> STORE[("SQLite<br/>documents / chunks")]
    STORE -->|触发器| VEC[("vec0 向量索引")]
    STORE -->|触发器| FTS[("FTS5 关键词索引")]
    ID["add_document_with_id<br/>同 id 重新入库"] --> DEL["replace_chunks<br/>先删旧切片"]
    DEL --> STORE
```

**检索流程**（向量 + BM25 → RRF → 重排）：

```mermaid
sequenceDiagram
    autonumber
    participant T as search_knowledge 工具
    participant KB as KnowledgeBaseManager
    participant E as Embedder
    participant V as vec0
    participant F as FTS5
    participant R as Reranker

    T->>KB: search(query, top_k)
    KB->>E: embed(query)
    par 向量召回
        KB->>V: 近似最近邻
    and 关键词召回
        KB->>F: bigram OR 查询 + BM25
    end
    V-->>KB: 排名列表
    F-->>KB: 排名列表
    KB->>KB: RRF 融合 → top_k × 2 候选
    KB->>R: 词覆盖 70% + 相似度 30%
    R-->>KB: 截断到 top_k
    KB-->>T: SearchHit(title / source / score)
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

它在系统中的挂载关系：

```mermaid
flowchart LR
    ROOT["assistant"] --> SK["search_knowledge"]
    ROOT --> AK["add_knowledge"]
    RS["researcher"] --> SK
    SK --> KB[("knowledge.db<br/>vec0 + FTS5")]
    AK --> KB
    SEED["examples/seed_knowledge.rs"] --> KB
```

交互模式里知识库是**可选能力**：初始化失败只打印 warning 并跳过工具注册，不影响对话。`/knowledge` 命令可以查看库里有哪些文档。

演示：

- `cargo run --example knowledge_demo` —— 纯 API 层的入库与检索
- `cargo run --example knowledge_tool_demo` —— Agent 通过工具检索的完整链路
- `cargo run --example hybrid_search_demo` —— 三种检索方式的效果对比
