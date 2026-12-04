# Zephyr 的检索方案

Zephyr 的文档知识库使用 **SQLite + sqlite-vec + FTS5** 实现混合检索，不依赖外部向量数据库。

## 向量库

- 向量存储使用 **sqlite-vec 的 `vec0` 虚表**，做近似最近邻检索，复杂度约 O(log N)。
- `sqlite3_auto_extension` 是进程级钩子，必须在 `Connection::open` **之前**注册，否则会报 `no such module: vec0`。
- `vec0` 建表时固定向量维度；更换 embedding 模型必须重建知识库。
- 默认 embedding 模型是 `text-embedding-v3`。

## 关键词召回

- 关键词路使用 **FTS5 + BM25** 做倒排召回。
- FTS5 自带分词器对中文不可用：`unicode61` 会把整段中文当成一个 token，`trigram` 要求至少 3 个字符。
- 项目自行实现 **中文 bigram 分词**（`src/knowledge/tokenizer.rs`），并且 bigram 查询必须使用 **OR**，不能用 AND。

## 融合排序

- 向量路与关键词路的结果通过 **RRF（Reciprocal Rank Fusion）** 融合排序。
- 被两路同时命中的切片排名最靠前。
- 混合检索**不套用** `min_similarity` 阈值：关键词路字面命中的片段余弦相似度可能很低，套阈值会误杀最精准的命中。
- `min_similarity` 只作用于 `search_vector_only()`。
- 融合后再经过可插拔 `Reranker`（默认 `TermOverlapReranker`）：查询词覆盖率 70% + 向量相似度 30%。

## 检索评估

- `src/knowledge/rerank.rs` 提供 `recall@k` 与 `MRR`，可以用小语料验证重排是否真的有效。
- 知识库工具为 `search_knowledge` 与 `add_knowledge`。
