# 代码拆分规范：模块根 + 子目录

> 对应 [RFC 0004](../../rfcs/0004-split-code-per-agents-spec.md)
> 实施提交：`d222101` → `1ad3062`（分支 `refactor/code-standards`）

## 1. 这份文档解决什么

《AGENTS.md》的「目录与模块划分」要求：

> 一个概念一个文件；大文件拆子目录；模块根 `xxx.rs` + `xxx/`；import 置顶。

这条规范在**分层**上是清晰的（共享内核 → 能力层 → 编排层 → 应用层，
`tests/layer_boundaries.rs` 有编译期守卫），但**模块内部怎么切**没有细则。
本文档给出细则，让「拆到哪、拆成什么样」不再每次重新讨论。

## 2. 两种模块形态

### 2.1 形态 A：模块根 + 子目录（主形态）

```text
src/knowledge.rs           ← 模块门面：文档 + 全量 pub use re-export
src/knowledge/
├── model.rs
├── store.rs              ← 也是门面（自身有子目录）
├── store/
│   ├── schema.rs
│   ├── documents.rs
│   └── ...
├── tokenizer.rs
└── index.rs
```

**门面的职责**只有三件：

1. 写模块文档（`//!`），说明职责、边界、依赖方向；
2. `pub use` 子模块的公开类型，让外部调用点只认**一个**路径；
3. 声明子模块（`pub mod x;`）。

门面**不装逻辑**。一个门面文件超过 ~80 行，说明子模块切得不够细。

### 2.2 形态 B：只有门面（`xxx.rs` + `xxx/` 的最小形态）

```text
src/constant.rs           ← 门面
src/constant/
├── llm.rs
├── tools.rs
└── ...
```

与形态 A 相同，只是没有嵌套的第二层。

### 2.3 ⚠️ `xxx.rs` 与 `xxx/mod.rs` 不能同时存在

Rust 编译期会报 `E0761`（"file for module `x` found at both ..."）。

所以「补模块根文件」的正确做法是：

```text
git mv src/foo/mod.rs src/foo.rs     ← 保留文件历史
```

**不是**新建 `src/foo.rs` 再删 `src/foo/mod.rs`（那样 git 看不到重命名）。

## 3. 什么算「一个概念」

拆分的判据不是行数，是**变化原因**：

> 一个文件里的内容，如果它们会**同时**被改，那它们属于一个概念。

| 混装（错） | 拆分（对） |
| --- | --- |
| `store.rs` 里既有建表 SQL，又有向量检索，又有字节编解码 | `schema.rs` / `vector.rs` / `codec.rs` |
| `commands.rs` 里既有会话命令，又有进化命令 | `session.rs` / `evolution.rs` |
| `run()` 里既有预算记账，又有门槛判定，又有审计落库 | `stages.rs` 里六个阶段函数 |

**行数只是信号，不是判据**。500 行的单一概念（一个状态机）可以留着；
80 行里混了三个概念就该拆。

## 4. 拆分时必须守住的三条

### 4.1 门面做全量 re-export，调用点零改动

```rust
// src/constant.rs
pub mod llm;
pub mod tools;

pub use llm::*;
pub use tools::*;
```

这样 `constant::CALCULATOR_TOOL_NAME` 在拆分前后**完全一样**。
搬文件不该逼调用点改代码——改了就是「搬文件」变成了「改接口」。

### 4.2 子模块只认「语义输入」，不认「环境」

一个好的切法是让子模块的签名只包含它真正需要的东西：

```rust
// ✅ 子模块只认连接，不认锁
pub fn add_document(conn: &Connection, document: &Document) -> anyhow::Result<()>

// ❌ 子模块被迫知道 Mutex 的存在
pub fn add_document(store: &KnowledgeStore, document: &Document) -> anyhow::Result<()>
```

第二种看起来更省事，但会让「锁的粒度」这件事散到每个子模块的调用点，
无法统一控制。

**推论**：门面负责获取资源（锁、连接），子模块负责用资源。

### 4.3 拆分是纯结构变化

拆分**不改**：

- 判定逻辑（门槛判定、指标口径）
- 公开 API 的**语义**（路径可以变，但通过 re-export 保持原路径可用）
- 错误处理方式

拆分**不改**任何一行断言值。验证方式：

```bash
# 测试总数不变（拆分不是新功能）
cargo test
# 关键语句逐条还在（脚本比对 git show HEAD:<file>）
```

## 5. 超长函数怎么拆

`EvolutionCycle::run()` 原来约 450 行，里面有九件事。拆法是**按阶段**：

```text
run()                              ← 只做编排
├── stage_baseline()        → 基线评估 + 预算初始化
├── stage_rollback_check()  → 自动回滚判定
├── stage_forgetting()      → 遗忘已证伪规则
├── stage_candidates()      → 候选生成（含 LLM 提案）
├── stage_evaluate()        → 逐候选回放 + 门槛判定
└── stage_promote()         → 提升激活 + 审计落库
```

**跨阶段的可变状态**集中在一个私有结构里，而不是靠六个阶段的返回值层层搬运：

```rust
struct CycleState {
    base_genome: Genome,
    current_genome: Genome,
    current_metrics: AggregateMetrics,
    outcomes: Vec<CandidateOutcome>,
    promoted: Option<Genome>,
    /* ... */
}
```

### 5.1 ⚠️ 借用检查器会挡你，别绕过它

拆开阶段后 Rust 会报「同时可变借用与不可变借用」。**正确解法是让签名反映真实的数据流**：

```rust
// ❌ 把整个阶段产物塞进去，导致自借用冲突
fn stage_evaluate(&self, state: &mut CycleState, baseline: &BaselineStage)

// ✅ 只传真正需要的不可变部分
fn stage_evaluate(
    &self,
    state: &mut CycleState,
    budget: &mut TokenBudget,
    candidates: Vec<Candidate>,
    config: &ExperimentConfig,
    holdout_ids: &BTreeSet<String>,
)
```

参数变多了，但每个参数的借用性质都是**准确的**。
用 `RefCell` / `unsafe` / 克隆来消警告才是真的绕过检查器。

## 6. 单文件模块要不要拆

| 情况 | 判断 |
| --- | --- |
| 单文件 < 300 行且只有一个概念 | **不用拆**。`conversation.rs`（157）、`skill.rs`（147）、`env.rs`（231）保持现状 |
| 单文件 > 300 行且混装多概念 | 拆成 `xxx.rs` + `xxx/` |
| 单文件 > 300 行但只有一个概念 | 先想清楚能不能拆成「逻辑上真的分开」的几块；拆不出来就别硬拆 |

**目录不是目的**。为了「看起来整齐」而把一个内聚的 200 行文件拆成三个互相调用的
50 行文件，是**负收益**——读者要跳三个文件才能读完一件事。

## 7. 明确不拆的

以下三个文件**刻意不拆**，不是因为没时间，是因为**拆了收益低于风险**：

| 文件 | 行数 | 不拆的理由 |
| --- | --- | --- |
| `src/agent/model.rs` | 630 | 与 `derive_tree` 的变量隔离强耦合。拆错了会得到「编译与测试都过、运行时静默失效」的 bug |
| `src/app/builder.rs` | 596 | 与 `Profiles` / `take_tools` 的「搬运而非复制」语义强耦合 |
| `src/agent/runtime/think.rs` | 530 | 流式与非流式是同一个关注点的两种形态，硬拆会让流式逻辑无处安放 |

**判断标准**：拆分的收益是「导航成本降低」，成本是「引入静默失效的风险」。
当一个文件虽然长，但它的各部分**必须同时正确**时，拆开的成本更高——
放在一起反而更容易看出它们的关系。

## 8. 拆分后的验证清单

每一步都要满足：

```bash
cargo build                                       # 编译通过
cargo clippy --all-targets -- -D warnings       # 零警告
cargo test                                        # 测试全过（总数不变）
cargo test --test layer_boundaries               # 依赖方向未变
make fmt                                          # 格式化（注意：只格式化 .rs）
```

外加两项**针对"拆分不改行为"**的专项验证：

### 8.1 常量不丢（拆 `constant.rs` 时）

```bash
# 比对拆分前后的常量名集合
git show HEAD:src/constant.rs | grep -oP '^pub const \K[A-Z0-9_]+' | sort > /tmp/before
grep -hoP '^pub const \K[A-Z0-9_]+' src/constant/*.rs | sort > /tmp/after
diff /tmp/before /tmp/after   # 必须无差异
```

实测：98 → 98，无丢失、无新增。

### 8.2 关键语句保留（拆超长函数时）

列出原函数里的关键语句（判定、否决、记账、落库），
用脚本确认它们逐条出现在新文件里。

实测：23 条关键语句逐条保留。

## 9. 实施结果

| 指标 | 拆分前 | 拆分后 |
| --- | --- | --- |
| 测试总数 | 546 | 552（+6 条新增测试） |
| 测试失败 | 0 | 0 |
| clippy 警告 | 0 | 0 |
| `layer_boundaries` | 4 通过 | 4 通过 |
| 顶层模块有 `xxx.rs` + `xxx/` | 11/19 | 18/19 |
| >500 行的文件 | 12 个 | 6 个 |

拆分过程中**没有一处**改动判定逻辑或指标口径——
所有验证都指向「只有文件位置变了」。
