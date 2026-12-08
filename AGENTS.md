# AGENTS.md

## 工作方式

- 简体中文交流与回复；需求常简短口语化，按现有分层自行补全。
- 先通读再「减法」重构：删死代码与重复、修被绕过的字段；不堆新抽象。
- 分阶段推进，每轮给可验证结论（测试数 / clippy 零警告 / 实际运行）。
- 新功能前先提交当前代码，再单独开分支。
- 阶段性进度用 `epNN` / `NN-主题` tag；结构性大改须有参照来源与验证。
- 新需求先写 RFC（`docs/rfcs/`），实现后沉淀到 `docs/design/`。
- 文档持续补架构 / 流程 / 时序 / 节点流转图；演进章节给可核对提交。

## 编码规范

### 七大设计原则（落到本项目）

- **单一职责**：一个模块 / 结构体 / 函数只有一个变化原因；文件过长按概念拆子目录（如 `src/a2a/card/`）。
- **开闭**：新增能力通过 trait / callback / 新模块扩展，不改运行时主循环；只有修 bug 才动核心。
- **里氏替换**：trait 实现必须可互换（`AgentObserver` / `Embedder` / `Reranker` / `SessionManager`），调用方不得感知具体实现。
- **依赖倒置**：策略依赖抽象（`Tool` / `SessionManager` / `observation.rs` 契约），基础设施反过来实现契约；禁止下层 `use` 上层。
- **接口隔离**：trait 小而专；不要给无关实现塞空方法。
- **迪米特法则**：只通过公开 API / 访问器访问对象；`Agent` 字段私有，禁止绕过去。
- **合成复用**：优先组合（`Arc<ToolBox>`、回调、共享快照），避免深继承和无谓包装；不加只做 `is_some()` 转发的别名层。

### 整洁代码

- 命名说人话；函数短小、只做一件事；优先早返回，减少嵌套。
- 先删后加：无死代码、无重复实现、无未使用字段；不为一两个调用点造抽象。
- 错误显式传播；非测试路径避免 `unwrap` / `expect`，确需 panic 时写明不变量。
- 无魔法值：模型名 / 工具名 / env 名 / 路径集中 `src/constant/`（门面 `src/constant.rs` 全量 re-export）；控制流工具名必须引用常量。
- 类型优于字符串：能用枚举 / struct / newtype 就不传裸 `String`。
- 确定性：需要稳定顺序用 `BTreeMap` / `BTreeSet`；纯逻辑可单测，IO 在边界隔离。
- 提交前：`cargo fmt`、`cargo clippy --all-targets -- -D warnings`、`cargo test --all-targets -- --skip search::embedding --skip search::vector_search`。

### 注释规范

- 模块用 `//!` 写职责、边界、关键流程（必要时 ASCII / Mermaid）；公共 API 用 `///` 写参数、错误与不变量。
- 注释解释「为什么」、失败模式、安全边界；不要复述代码。
- 中文注释；标识符 / 术语保留原文；改代码时同步改注释。
- 注释类任务保持纯增量，不改既有逻辑。

### 目录与模块划分

- 严格分层：共享内核 → 能力层 → 编排层 → 应用层；跨层共享类型放内核，不放能力层。
- 一个概念一个文件；大文件拆子目录；模块根 `xxx.rs` + `xxx/`；import 置顶。
- 单元测试放模块内 `#[cfg(test)]`；跨模块 / 安全不变量放 `tests/`。
- 新文件放对层；新增外部依赖前先确认是否真的必要。

### 数据库设计

- SQLite + `rusqlite`；连接前注册 `sqlite3_auto_extension`（`vec0` 必需）。
- 表用 `CREATE TABLE IF NOT EXISTS`；改表必须写迁移（先查列再 `ALTER`），禁止无迁移的破坏性变更。
- 主键 / 唯一约束 / 索引显式声明；查询参数绑定，不拼 SQL；多写操作放在事务里。
- 时间戳统一 UTC：对外 / 序列化用 RFC3339；需要排序与淘汰的字段用毫秒，禁止秒 / 毫秒混用。
- `NULL` 只表示未知，不表示空串 / 0；JSON 字段只存稳定结构，损坏数据返回错误而不是静默当空。
- FTS5 / vec0 等外部索引用触发器或幂等写入同步；重复入库先删旧切片。
- 测试用 `:memory:`；可选能力打开失败只 warning 并回退内存，数据目录启动时 `create_dir_all` 且不清空。

## 项目速览

- Rust 2024，crate `zephyr`；入口 `src/main.rs`，另有 `gaia` / `wikipedia_mcp_server` bin。
- LLM 走百炼 OpenAI 兼容网关；模型名不带厂商前缀；embedding `text-embedding-v3`，单批 ≤ 10。
- 分层：共享内核（`conversation` / `execution` / `observation` / `session`）→ 能力层（`tool` / `llm` / `eval` / `search` / `memory` / `knowledge` / `planning` / `sandbox`）→ 编排层（`agent` / `evolution` / `a2a` / `multi_agent` / `gaia`）→ 应用层（`app`，`main.rs` 只管生命周期）。下层不得 `use` 上层，`tests/layer_boundaries.rs` 守护。
- 持久化 `.zephyr/*.db` 与 `traces/*.jsonl`；启动 `create_dir_all`，不清空；打开失败 warning 回退内存。
- 文档：`docs/architecture` / `docs/modules` / `docs/guides` 描述当前实现；
  `docs/design` 与 `docs/guides/evolution/` 是已完成事项的历史记录；
  `docs/rfcs` 是未实施提案。`Makefile` 是任务入口。

## 不可违反的约束

- `Agent` 字段私有，只通过访问器读取；`ToolBox` 是 `struct`，键取 `tool.name()`；`insert` 后写覆盖，远端 A2A 工具用 `insert_if_absent`。
- Agent 装配在 `src/app/profiles.rs`；`take_tools` 是搬运而非复制；模型可用 `ZEPHYR_MODEL_*` 覆盖。
- callback 顺序：**策略注入 → 记忆注入 → `ContextOptimizer`**；按 `agent.name()` 分桶。
- 库层（`src/agent/`）不打印；终端回显在 `src/app/turn.rs`。
- 生产提示词在 `src/app/prompts.rs`；`constant::SYSTEM_INSTRUCTION` 只被示例使用。
- 审批是工具级声明：`requires_confirmation()` 默认 `false`；只有 `delete_file` / `bash_tool` / `execute_python` / `upload_file` 为 `true`；用 `set_tool_confirmations` / `take_tool_confirmations`，不写裸字符串；不要恢复已删除的 `BeforeToolCallback` / `ApprovalCallback`。
- 文件工具受 `ZEPHYR_WORKSPACE_ROOT` 约束：canonicalize、拒绝 `..` / 根外绝对路径 / symlink；解压防 zip-slip（`safe_join` 拒绝 `..` / 中间 `..` / 绝对路径 / 预置 symlink，失败即中止不续解压）。
- 工具结果包 `<tool_output>` 并声明不可信；遥测只脱敏 OTel 属性，不改本地 JSONL。
- `Features` 只留 `mcp` / `code` / `skills` / `a2a_auth`。
- `derive_tree` 递归整树派生；基线也派生；工具箱 / observer / callbacks 共享。
- 重规划 `MAX_REPLANS=2`，只清 assistant/tool、保留 user；优先级 **重规划 → 审批 → 转移**；`MAX_TRANSFERS=8`。
- **回合边界**：会话事件跨回合累积，`begin_turn()` 换新 `execution_id`；取本回合事件用 `turn_events()`，不要直接遍历 `session.events`。顺序必须 **先 `begin_turn()` 再 `push_user_message()`**。一条 JSONL 轨迹 = 一个回合。
- 重规划与转移都复位 `current_step`（被丢弃的步骤是白走的）；`total_steps` 不复位。

## 能力模块要点

- **记忆**：策略规则独立 `strategy.db`，TTL 90 天、上限 50 条、按 agent 分桶；`Add / Skip / Update / Delete`，被取代的规则不再注入。
- **知识库**：`sqlite3_auto_extension` 必须在 `Connection::open` 前；`vec0` 维度固定，换模型需重建库；中文 bigram + OR；Hybrid 不套 `min_similarity`。
- **A2A / LLM**：A2A 取消优先于迟到的成功结果，一次性模式不启动服务端；LLM 超时 / 429 / 5xx 重试，流式未吐字失败回退一次性请求。
- **重试判定**：`llm::retry::is_retryable` 按**状态码**判 5xx / 429（async-openai 解析 5xx 时不读 body 的 `type`）；解析失败**不重试**（重发同一 prompt 只会拿同一份坏内容）；退避 500ms 起步、封顶 8s。
- **GAIA**：汇总在 `gaia/report.rs`（纯函数可测），准确率分母**含执行失败**；求解重试与 LLM 网关共用 `llm::retry` 策略。

## 评测与进化

- `src/eval/` 只采集不打分：Transcript → OTLP/Langfuse，Outcome → JSONL/DeepEval；回归用例写 `success_criteria`。
- 观测契约：后端 → `observation.rs`；OTel 后端唯一；`ObserverContext` 显式传递；Langfuse OTLP HTTP + ingestion v4；默认开启、缺凭据静默降级；exporter async。
- 用例 tier 缺省 `regression`；`exploratory` 只观测并标 `WAIVED`；Badcase 只追加去重，候选用例默认不进门禁。
- A2A 无 Outcome 投影与 W3C `traceparent`。
- `evolution`：7 类候选；证据 = 全部 tier 的 `pass_k < 1.0`；门槛三档，样本不足单列，`pass^k`；holdout 隐藏但判分、劣化否决；评估白名单且 `/evolve` 可见；单轮 token 预算；课程 `tier → 失败率 → case_id`；遗忘机制；元改进不自动生效。
- 成本：轨迹需显式 `ZEPHYR_PRICE_*`；进化报告用内置价 + 模型注册表 + env 三级覆盖；成本不进门槛。
- `LiveTree` 在回合 / A2A 任务边界快照；回滚生成新代数。
- Tauri 控制台是 RFC 0003（Draft，未实施）：GUI 判定复用 `eval/*.py`，不重写判定；改配置重启生效。

## 细节文档

- 架构与集成：`docs/architecture/{overview,runtime-flow,integration,modules}.md`
- 模块：`docs/modules/`（回调 / 工具 / A2A / 记忆 / RAG / 会话 / 评估…）
- 配置、限制与 Makefile：`docs/guides/{configuration,limitations}.md`
- 代码拆分规范（模块根 `xxx.rs` + `xxx/`、门面全量 re-export、阶段函数拆法、明确不拆的文件）：`docs/design/code-splitting-conventions.md`
- 演进历史、已结束设计记录与 RFC 提案：`docs/guides/evolution/`、`docs/design/`、`docs/rfcs/`
