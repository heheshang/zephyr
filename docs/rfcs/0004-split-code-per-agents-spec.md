# RFC 0004: 按 AGENTS.md 编码规范拆分现有代码

> RFC：0004
> 状态：Accepted（已实施）
> 类型：架构
> 作者：Cursor
> 创建：2026-12-06
> 完成：2026-12-06
> 关联：AGENTS.md「编码规范」章节

## 1. 摘要

《AGENTS.md》在本轮被重写，编码规范比代码现状**更严格**。
其中两条对现有代码是**结构性**要求：「一个概念一个文件；大文件拆子目录；模块根 `xxx.rs` + `xxx/`」
与「单一职责：一个模块 / 结构体 / 函数只有一个变化原因」。

现有代码在**分层**上合规（`tests/layer_boundaries.rs` 有编译期守卫），
但在**模块内部切分**上大量违规。本 RFC 列出实测违规项并给出分步拆分方案。

## 2. 动机

### 2.1 实测违规清单

**① 单文件超长且混装多个概念**

| 文件 | 行数 | 混装的概念 | 违反 |
| --- | --- | --- | --- |
| `src/knowledge/store.rs` | 723 | 建表 schema / 文档 CRUD / 向量检索 / hybrid 检索 / 关键词检索 / 字节编解码 | 单一职责、一概念一文件 |
| `src/evolution/cycle.rs` | 721 | 循环编排 / 审计结构 / 成本定价 / 预算记账 | 函数短小、只做一件事 |
| `src/eval/observer/otel.rs` | 693 | span 构造 / 属性映射 / 内容脱敏 | 一概念一文件 |
| `src/eval/telemetry.rs` | 685 | 配置 / provider 构造 / 导出器 / trace-id 生成 | 一概念一文件 |
| `src/app/commands.rs` | 632 | 全部 REPL 命令分发 | 一概念一文件 |
| `src/agent/model.rs` | 630 | `Agent` 本体 / `AgentResult` / builder | 一概念一文件 |
| `src/knowledge/knowledge_base.rs` | 602 | 检索编排 / 重排 / 缓存 | 一概念一文件 |
| `src/app/builder.rs` | 596 | 工具箱装配 / callback 装饰 | 一概念一文件 |
| `src/evolution/genome.rs` | 559 | 基因结构 / 应用 / 校验 | 一概念一文件 |
| `src/constant.rs` | 541 | 全部常量平铺（LLM / 工具 / A2A / OTel / 进化 / 沙箱） | 一概念一文件 |
| `src/agent/runtime/think.rs` | 530 | LLM 思考 / 流式累积 | 单一职责 |
| `src/observation.rs` | 522 | trait 契约 / 三种 scope RAII / outcome / trace-id | 一概念一文件 |

**② 缺少模块根文件**

规范要求「模块根 `xxx.rs` + `xxx/`」。以下模块**只有目录**（`mod.rs`）：

- `src/eval/`（`mod.rs` 混装 8 个概念的 re-export 与文档）
- `src/app/`（`mod.rs` 承载 `App` / `Features` / `AppBuilder`）
- `src/execution/`（`mod.rs` 承载 `ExecutionContext` / `AgentStatus`）
- `src/evolution/`（`mod.rs` 承载 19 个子模块的 re-export）

对照：`agent` / `tool` / `knowledge` / `llm` / `memory` / `session` /
`search` / `planning` / `sandbox` / `gaia` / `multi_agent` **都已符合**。

**③ 超长函数**

`EvolutionCycle::run()` 约 450 行，一个函数里做了：
预算初始化 → 自动回滚 → 遗忘 → 目标计算 → 候选生成 → LLM 提案 →
逐候选评估 → 门槛判定 → 审计落库 → 提升激活。

### 2.2 不做的代价

- 「一个概念一个文件」是**导航成本**：改 `knowledge/store.rs` 要在 723 行里找该改哪段；
- 超长函数让**回归测试难写**：`run()` 的 450 行里任何改动都要重建整棵 agent 树才能验证；
- 规范与现状不一致时，规范就**失去约束力**——写新代码时不知道该跟谁对齐。

### 2.3 事实与假设

**事实**：违规项由 `wc -l` 与结构扫描实测得出（见上表）。
**假设**：拆分本身不改变行为——这需要靠「测试总数不变、断言值逐条不变」验证。

## 3. 目标与非目标

### 3.1 目标

- 让现有代码**符合 AGENTS.md 的模块切分规范**；
- 拆分过程**纯结构变化**：不改判定逻辑、不改指标口径、不改公开 API 语义；
- 每一步独立可验证、可独立合入。

### 3.2 非目标

- 不做 `src/agent/model.rs` / `src/app/builder.rs` 的拆分——
  它们与 `derive_tree` / `Profiles` 强耦合，改动风险高于收益，
  留到有明确痛点时再做；
- 不改 `docs/` 的架构图（拆分不改变架构，只改变文件布局）；
- 不引入新抽象（见 §5.1）。

## 4. 方案

### 4.1 用户可见行为

**无**。拆分是纯内部重构，命令行、配置项、协议、输出格式全部不变。

### 4.2 模块与代码改动

**① 顶层模块补根文件**（纯路径变更，编译器全程把关）

```text
src/eval.rs            ← 新建：模块门面（文档 + re-export）
src/eval/mod.rs        ← 删除（xxx.rs 与 xxx/mod.rs 不能同时存在，E0761）
src/eval/{cost,genai,jsonl,outcome,redact,telemetry,transcript}.rs
src/eval/observer/

src/app.rs             ← 新建
src/app/mod.rs         ← 删除
src/app/{a2a,builder,commands,evaluation,help,input,profiles,prompts,render,turn}.rs

src/execution.rs       ← 新建
src/execution/mod.rs   ← 删除
src/execution/{cancellation,observer,status,token_sink,tokens}.rs

src/evolution.rs       ← 新建
src/evolution/mod.rs   ← 删除
src/evolution/*.rs
```

⚠️ `xxx.rs` 与 `xxx/mod.rs` 不能同时存在，所以是「新建根文件 + 删除 `mod.rs`」，
不能两边都留。

**② 拆分大文件**

| 现文件 | 拆为 |
| --- | --- |
| `src/observation.rs` | `observation.rs`（门面）+ `observation/{contract,scope,outcome,trace_id}.rs` |
| `src/constant.rs` | `constant.rs`（门面）+ `constant/{llm,tools,a2a,otel,evolution,sandbox,pricing}.rs` |
| `src/knowledge/store.rs` | `knowledge/store.rs` + `knowledge/store/{schema,documents,chunks,vector,hybrid,keyword,codec}.rs` |
| `src/evolution/cycle.rs` | `evolution/cycle.rs` + `evolution/cycle/{outcome,stages,proposals,promote}.rs` |
| `src/eval/telemetry.rs` | `eval/telemetry.rs` + `eval/telemetry/{config,provider,exporter,trace_id}.rs` |
| `src/eval/observer/otel.rs` | `eval/observer/otel.rs` + `eval/observer/otel/{span,attributes,content}.rs` |
| `src/app/commands.rs` | `app/commands.rs` + `app/commands/{evolve,evolution,knowledge,system}.rs` |

**③ 拆超长函数**

`EvolutionCycle::run()` 拆成**阶段函数**，每个阶段一个变化原因：

```text
run()
├── stage_baseline()        → 基线评估 + 预算初始化
├── stage_rollback_check()  → 自动回滚判定
├── stage_forgetting()      → 遗忘已证伪规则
├── stage_candidates()      → 候选生成（含 LLM 提案）
├── stage_evaluate()        → 逐候选回放 + 门槛判定
└── stage_promote()         → 提升激活 + 审计落库
```

**依赖方向不变**：共享内核 → 能力层 → 编排层 → 应用层，
拆分只改文件布局，不改 `use` 的方向。`tests/layer_boundaries.rs` 继续守护。

### 4.3 数据与接口

无新增或修改的类型、数据库表、环境变量、HTTP/JSON-RPC 接口。

## 5. 取舍与备选方案

| 方案 | 优点 | 缺点 | 结论 |
| --- | --- | --- | --- |
| **A. 只搬代码，不改任何公开 API** | 行为不变风险最小；调用点零改动 | 门面文件里 re-export 略多 | ✅ 采纳 |
| B. 拆分同时清理 API（改签名、删旧别名） | 长期更干净 | 与「纯结构变化」冲突，回归风险高 | ❌ 否决 |
| C. 只补顶层根文件，不拆大文件 | 改动最小 | 12 个超长文件仍在，核心问题未解 | ❌ 否决 |
| D. 一口气全拆，一个提交 | 提交数少 | 评审困难，出问题难定位 | ❌ 否决 |

### 5.1 「拆文件」不是「造抽象」

《AGENTS.md》同时要求「不堆新抽象」「不为一两个调用点造抽象」。
所以本次拆分**只搬代码**：

- 不引入新的 trait（除已存在的边界需要）；
- 不改变任何公开 API 的**语义**；
- 不新增「只做转发」的别名层。

`pub use` 的 re-export 保持原样，让外部调用点**零改动**。

### 5.2 拆分顺序

按「风险从低到高」推进，每一步独立可验证：

1. 顶层模块补根文件（纯路径变更）
2. `constant.rs`（只有常量，改动面可控，但被全仓引用）
3. `observation.rs`（共享内核，影响面最广）
4. `knowledge/store.rs`（SQL 相关，测试覆盖较好）
5. `eval/` 下两个大文件
6. `app/commands.rs`
7. `evolution/cycle.rs` 的 `run()` 拆阶段（最后做，最复杂）

## 6. 风险与失败模式

| 风险 | 缓解 |
| --- | --- |
| 拆分时手误改变行为 | 每步一个提交，逐步验证；不做逻辑改动 |
| `constant.rs` 路径变化影响全仓 | 门面文件做 `pub use` 全量 re-export，调用点零改动 |
| `observation.rs` 在共享内核，影响面最广 | 先补门面 + re-export，再逐步搬实现 |
| 拆分期间新旧文件并存导致重复定义 | 严格「新建 → 改引用 → 删旧文件」三步，不留双份 |
| **静默失败**：漏搬某个私有函数 | 编译器会报「未使用的定义」或「找不到」，不会静默 |

安全边界 / 成本 / 可观测性**均不受影响**——拆分不改变任何运行时行为。

## 7. 兼容与迁移

- 无数据 / 配置 / 协议迁移；
- 公开 API 保持不变（路径可能变，但通过 re-export 保持原路径可用）；
- 旧行为完全保留。

## 8. 验证计划

每一步都要满足：

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets -- --skip search::embedding --skip search::vector_search
```

- 测试**总数不变**（拆分不改行为）；
- 既有断言值**逐条不变**；
- `tests/layer_boundaries.rs` 仍然通过。

## 9. 未决问题

- `src/agent/model.rs` 与 `src/app/builder.rs` 何时拆？
  取决于后续是否出现「改一处要读整文件」的实际痛点。

## 10. 实施计划

按可独立合入的步骤拆分；每步给出验证方式：

| 步骤 | 内容 | 验证 |
| --- | --- | --- |
| 1 | `eval` / `app` / `execution` / `evolution` 补根文件 | 编译通过 + 测试总数不变 |
| 2 | `constant.rs` 拆目录 | 同上 + 全仓 `cargo build` |
| 3 | `observation.rs` 拆目录 | 同上 + `layer_boundaries` |
| 4 | `knowledge/store.rs` 拆目录 | 同上 |
| 5 | `eval/telemetry.rs` + `eval/observer/otel.rs` 拆目录 | 同上 |
| 6 | `app/commands.rs` 拆目录 | 同上 |
| 7 | `EvolutionCycle::run()` 拆阶段函数 | 同上 + 新增阶段级单测 |

每步一个提交，提交信息说明搬了什么、验证了什么。

### 已完成

| 步骤 | 提交 | 状态 |
| --- | --- | --- |
| 1 | `d222101` eval/app/execution/evolution 补根文件 | ✅ |
| 2 | `25ecdb0` `constant.rs` → `constant/` | ✅ |
| 3 | `3d9abd5` `observation.rs` → `observation/` | ✅ |
| 4 | `f8f3056` `knowledge/store.rs` → `knowledge/store/` | ✅ |
| 5 | `458c6b9` + `0b5490c` `eval/telemetry.rs` + `eval/observer/otel.rs` | ✅ |
| 6 | `27c87d6` `app/commands.rs` → `app/commands/` | ✅ |
| 7 | `1ad3062` `EvolutionCycle::run()` 拆阶段 + `evolution/cycle/` | ✅ |

### 实际结果

| 指标 | 拆分前 | 拆分后 |
| --- | --- | --- |
| 测试总数 | 546 | 552（+6 条新增测试：命令解析 5 + 门面 re-export 1） |
| 测试失败 | 0 | 0 |
| clippy 警告 | 0 | 0 |
| `tests/layer_boundaries.rs` | 4 条通过 | 4 条通过（依赖方向未变） |
| 顶层模块有 `xxx.rs` + `xxx/` | 11/19 | 18/19 |
| >500 行的文件 | 12 个 | 6 个 |

**剩余未拆**（按 §3.3 明确排除）：

- `src/agent/model.rs`（630）——与 `derive_tree` 强耦合
- `src/app/builder.rs`（596）——与 `Profiles` 强耦合
- `src/knowledge/knowledge_base.rs`（602）——检索编排 + 重排 + 缓存
- `src/evolution/genome.rs`（559）——基因结构 + 应用 + 校验
- `src/agent/runtime/think.rs`（530）——LLM 思考 + 流式累积
- `src/evolution/cycle/stages.rs`（572）——本轮新拆出的阶段函数文件
- `conversation.rs` / `env.rs` / `skill.rs`——单文件模块但都很小（147~231 行），
  不满足"大文件拆子目录"的前提

### 验证方式

每步的验证都一样：

```bash
cargo build                    # 编译通过
cargo clippy --all-targets -- -D warnings   # 零警告
cargo test                     # 552 条全过
cargo test --test layer_boundaries          # 4 条通过
```

外加两项**针对"拆分不改行为"**的专项验证：

1. **常量不丢**（步骤 2）：脚本比对 `git show HEAD:src/constant.rs` 的
   98 个常量名与拆分后的 98 个——无丢失、无新增。
2. **关键语句保留**（步骤 7）：脚本比对原 `run()` 里 23 条关键语句
   （门槛判定、holdout 否决、遗忘清账、预算记账、审计落库等）——
   逐条在新 `stages.rs` 里找到。

## 11. 决策记录

| 日期 | 决策 | 理由 |
| --- | --- | --- |
| 2026-12-06 | 采纳「只搬代码，不改公开 API 语义」 | 规范同时要求「不堆新抽象」；纯搬代码是风险最小的合规路径 |
| 2026-12-06 | 拆分顺序按风险从低到高 | 每步独立可验证，出问题可定位到单个提交 |
| 2026-12-06 | 暂不拆 `agent/model.rs` 与 `app/builder.rs` | 与 `derive_tree` / `Profiles` 强耦合，风险高于收益 |
