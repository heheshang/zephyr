# 核心类型封装与重复实现消除

> 状态：**已实现**（本文是设计记录，不是新需求提案）

## 背景

本仓库经过 ep04～ep19 多轮迭代，已经形成清晰的模块边界与依赖方向：

```text
  src/agent/     ← 只认识 AgentObserver 契约，对 opentelemetry 零编译期依赖
  src/eval/      ← 采集层：忠实产出 Transcript / Outcome，不打分
  src/app/       ← 终端组装层：main.rs 只管进程生命周期
  src/a2a/       ← A2A 协议绑定：MCP 调工具，A2A 调另一个 agent
```

问题不在结构，而在**结构内部的封装强度**与**同一事实的多份副本**。

本轮重构是一次「减法」式改造：不新增抽象层，只把已经写好的意图**真正落到代码里**。

---

## 一、诊断：七处真实缺陷

### 1. `Agent` 的字段全是 `pub`，builder 模式被绕过

`src/agent/model.rs` 提供了完整的 builder 接口：

```rust
agent.with_name(..).with_description(..).with_max_steps(..).with_observer(..)
```

但字段同时也是 `pub`：

```rust
pub struct Agent {
    pub name: String,
    pub model: String,
    pub instructions: Vec<String>,
    pub toolbox: Arc<ToolBox>,
    pub max_steps: usize,
    pub observer: SharedObserver,
    pub session_manager: Arc<dyn SessionManager>,
    // ...
}
```

后果是 builder 的所有不变量都可以被一句话绕过：

```rust
agent.observer = Arc::new(NullObserver::new());  // span 全部消失，无报错
agent.max_steps = 0;                              // 下一轮立即 bail
agent.toolbox = Arc::new(ToolBox::new());          // 工具凭空消失
```

这类改动**编译通过、测试通过、运行时静默失效**——正是最难排查的一类问题。
尤其 `observer`：模块文档反复强调"必须在构造 agent 树之前注入"，
但字段公开就意味着这条约定随时可以被无声打破。

### 2. `ToolBox` 是裸 `HashMap`，工具名是散落的裸字符串

```rust
pub type ToolBox = HashMap<String, Box<dyn Tool>>;
```

调用点因此充满噪音：

```rust
toolbox.insert(tool.name().to_owned(), Box::new(tool));
toolbox.insert("recall_memory".to_owned(), Box::new(RecallMemoryTool::new(manager.clone())));
toolbox.get(&tool_call.function.name)
agent.toolbox[tool_name]
toolbox.keys().cloned().collect::<Vec<_>>()
```

三个具体问题：

- `Box<dyn Tool>` 的双重包装在每个调用点重复；
- `get()` 返回 `Option<&Box<dyn Tool>>`，调用方还要再解一层引用；
- "工具名从哪来"没有统一出口，`insert` 时手写字符串字面量与
  `tool.name()` 混用，容易写错。

### 3. `Features` 与 `App` 的其它字段保存同一事实

```rust
pub struct App {
    pub memory: Option<Arc<TaskMemoryManager>>,   // ← 事实
    pub knowledge: Option<Arc<KnowledgeBaseManager>>, // ← 事实
    pub a2a_addr: Option<String>,                 // ← 事实
    pub a2a_peer_names: Vec<String>,              // ← 事实
    pub features: Features,                       // ← 副本
}

pub struct Features {
    pub memory: bool,        // == app.memory.is_some()
    pub knowledge: bool,     // == app.knowledge.is_some()
    pub a2a_server: bool,    // == app.a2a_addr.is_some()
    pub a2a_peers: usize,    // == app.a2a_peer_names.len()
}
```

四组冗余。`builder.rs` 里必须手工保持同步：

```rust
let memory_enabled = memory.is_some();
let knowledge_enabled = knowledge.is_some();
// ...
features: Features { memory: memory_enabled, knowledge: knowledge_enabled, ... }
```

改一处忘一处 → `/status` 与 `/banner` 说法不一，而且**没有任何测试会发现**。

### 4. `"tool_confirmations"` 魔法字符串散落四处

```
src/agent/model.rs:137   context.session.state.contains_key("tool_confirmations")
src/agent/model.rs:150   context.session.state.remove("tool_confirmations")
src/agent/model.rs:191   .get("tool_confirmations")
src/app/turn.rs:109      .insert("tool_confirmations".to_owned(), ..)
src/tool/agent_tool.rs:147 .insert("tool_confirmations".to_owned(), ..)
```

同一个协议常量散在三个模块，且 `model.rs:191` 用 `.unwrap()`——
它前面确实有 `contains_key` 检查，但那段检查在**另一个函数**里，
两者之间的任何改动都可能让 `unwrap()` panic。

### 5. 生产工具箱里混着"故意失败"的演示工具

`src/tool.rs`：

```rust
pub fn build_basic_toolbox() -> ToolBox {
    let tools: Vec<Box<dyn Tool>> = vec![
        /* ... */
        Box::new(AlwaysFailingWikipediaTool),   // ← 演示用，生产不该有
    ];
```

然后在组装层把它删掉：

```rust
// src/app/builder.rs
available_tools.remove("get_wikipedia_page");
```

`examples/a2a_serve.rs` 里还有一份同样的 `remove`。
这是"先放进生产路径再删掉"的典型坏味道：**任何新的组装入口
忘了这行 `remove`，演示工具就会泄漏到线上**。

`AlwaysFailingWikipediaTool` 的真实用途只有 `examples/planning.rs`
（演示"工具失败后如何反思"），它应该只出现在示例里。

### 6. 记忆注入与上下文压缩的顺序与设计文档相反

`src/app/builder.rs`：

```rust
fn decorate(&self, agent: Agent) -> Agent {
    let mut agent = agent.with_before_llm_callbacks(self.optimizer.clone());  // 先
    if let Some(callback) = &self.memory_injection {
        agent = agent.with_before_llm_callbacks(callback.clone());            // 后
    }
    agent.with_after_tool_callbacks(self.search_compressor.clone())
}
```

`before_llm_callbacks` 按 push 顺序执行，因此实际顺序是
**ContextOptimizer → MemoryInjectionCallback**。

而设计文档（`AGENTS.md`、README）明确写的是
「记忆注入顺序为先 `MemoryInjectionCallback` 再 `ContextOptimizer`
（后者按 token 阈值触发上下文压缩）」。

代码与文档相反，且**没有任何测试锁定这个顺序**。语义上，
记忆先注入才意味着注入的内容计入 token 统计、进而正确地触发压缩阈值；
顺序反了则刚注入的记忆绕过了阈值计算。

### 7. `Agent::run` 在库层直接 `println!`

```rust
// src/agent/runtime.rs
pub async fn run<T: DeserializeOwned>(...) -> anyhow::Result<AgentResult<T>> {
    // ...
    println!("You> {user_prompt}");
```

`src/agent/` 是库层，终端输出是应用层职责。同时
`src/app/turn.rs` 又调了一次 `push_user_message`——两条路径
对"怎么把用户消息送进去"各写一份。

---

## 二、重构决策

### 决策 1：字段私有化 + 只读访问器

**做法**：`Agent` 的字段全部改为私有，提供 `&str` / `&[String]` /
`&Arc<ToolBox>` 形式的只读访问器。

**理由**：

- builder 模式的全部不变量由此真正成立；
- `observer` 这类"必须在构造时确定"的字段不再能被事后替换；
- 只读访问器不是"退化成 getter 样板"——它同时把**返回类型**固定下来
  （`instructions()` 返回 `&[String]` 而不是 `&Vec<String>`），
  避免调用方依赖具体容器类型。

**代价**：跨模块访问从字段读取变成方法调用。`src/agent/` 内部
（`tree.rs` / `runtime/`）也会跟着改，但 `model.rs` 内部的 impl 块
可以直接访问字段，不受影响。

**边界**：`sub_agents` / `parent` 保持 `pub(crate)`——它们是**树拓扑**，
由 `tree.rs` 组装与读取，属于 agent 模块内部事务。

### 决策 2：`ToolBox` 从类型别名升为具名类型

**做法**：

```rust
pub struct ToolBox { tools: HashMap<String, Box<dyn Tool>> }
```

提供 `insert` / `insert_if_absent` / `get` / `contains` / `names` / `len` /
`iter`，以及 `FromIterator` / `Default`。

**理由**：

- 消除每个调用点的 `Box::new(...)` 噪音与 `to_owned()`；
- `get()` 直接返回 `Option<&dyn Tool>`，调用方少解一层引用；
- `insert_if_absent` 把"A2A peer 与本地工具重名时跳过"这条规则
  从 `app/a2a.rs` 的手写 if 变成工具箱自己的语义；
- `names()` 返回**已排序**的名字列表。工具箱是 `HashMap`，
  遍历顺序不确定，`/tools` 输出与 Agent Card 生成都依赖排序——
  把排序收进类型里，就不必每个调用点各写一遍 `sort()`。

**取舍**：`ToolBox::new()` 保留，且实现 `FromIterator`，因此
`examples/` 里 `ToolBox::new()` + `insert(...)` 的写法可以基本不变。

### 决策 3：`Features` 只保留"无法从别处推导"的探测结果

**做法**：删除 `memory` / `knowledge` / `a2a_server` / `a2a_peers` 四个字段，
改为从 `App` 的其它字段按需计算。

**保留**：`mcp`（MCP 连没连上，除 `App` 外无处可查）、
`code` / `skills`（沙箱内部探测结果）、`a2a_auth`（取决于
服务端是否真的启动——服务端没起时说"已启用鉴权"是误导，
所以它必须跟着 `a2a_addr` 一起判断）。

**推导**：`memory` / `knowledge` 来自 `App::memory.is_some()` /
`App::knowledge.is_some()`；`a2a_server` 来自 `App::a2a_addr.is_some()`；
`a2a_peers` 来自 `App::a2a_peer_names.len()`。

**鉴权组合**：`Features::a2a_auth_enabled(a2a_addr)` 把
"`a2a_auth` 为真"与"服务端确实在跑"合成一个判断——
这是唯一需要组合判断的能力，因此把它收进 `Features`，
而不是散在渲染层各写一遍。

> **实现说明**：最初想在 `App` 上加 `memory_enabled()` 等四个方法，
> 但那只是把 `Option::is_some()` / `Vec::len()` 换了个地方写，
> 并没有真正减少代码。**只有一个字段的方法就是裸 `is_some()` 的别名**，
> 徒增一层间接。最终只保留了真正需要组合判断的 `a2a_auth_enabled`。

**收益**：`builder.rs` 里那两行 `let memory_enabled = memory.is_some();`
以及手工同步的负担一并消失。**不可能再出现两处说法不一**——
因为只有一个事实来源。

### 决策 4：会话状态键集中到 `tool_confirmation` 模块

**做法**：定义 `TOOL_CONFIRMATIONS_KEY` 常量，并提供
`set_tool_confirmations` / `take_tool_confirmations` 两个 helper，
封装"写入 / 读取并清除"的完整语义。

**理由**：

- 消除五处裸字符串；
- `take` 的语义（读出并移除）与 `model.rs` 里
  `contains_key` → `get` → `remove` 的三步流程一一对应，
  收进一个函数后，`model.rs:191` 的 `.unwrap()` 变成
  `Option` 处理——**panic 路径消失**。

### 决策 5：演示工具移出生产工具箱

**做法**：从 `build_basic_toolbox()` 删除 `AlwaysFailingWikipediaTool`，
删除 `builder.rs` 与 `a2a_serve.rs` 里的 `remove("get_wikipedia_page")`。
`examples/planning.rs` 显式插入该工具。

**收益**：生产工具箱里不再有"故意失败"的工具。
新组装入口不会漏掉 `remove`——因为已经没有东西需要 remove。

### 决策 6：修正 callback 顺序，并加测试锁定

**做法**：`Callbacks::decorate` 改为先挂 `MemoryInjectionCallback`、
再挂 `ContextOptimizer`，与设计文档一致。

**加测试**：在 `src/app/builder.rs` 里加单元测试，断言
`agent.before_llm_callbacks()` 的顺序为
`[MemoryInjectionCallback, ContextOptimizer]`。

**为什么值得加测试**：这个顺序是**语义**而非**实现细节**——
它决定注入的记忆是否计入 token 阈值。没有测试时，
一次"整理 builder 代码"的无心改动就会悄悄把它翻转。

### 决策 7：库层不打印，终端输入归入应用层

**做法**：

- 删除 `Agent::run` 里的 `println!("You> {user_prompt}")`。
  该方法只被示例与 `gaia/solver.rs` 使用，终端提示由调用方负责。
  用户输入的回显改由 [`crate::app::turn::run_turn`] 负责——
  它才是终端路径上真正"跑一个回合"的地方。
- 把 `main.rs` 的 `read_input()` 移到 `src/app/input.rs`，
  与 `app/turn.rs`（回合执行）、`app/commands.rs`（命令处理）
  并列。`main.rs` 回到"只管进程生命周期"。

**理由**：`main.rs` 的模块文档已经声明「`main.rs` 只负责进程生命周期」，
但 `read_input` 是 40 行的终端交互逻辑，与该声明不符。

**注意**：回显从 `Agent::run` 挪到 `run_turn` 之后，
**一次性模式**（`cargo run -- "问题"`）也会打印 `you> ...`——
这与交互模式的观感一致，是有意为之。

---

## 三、明确不做的事

| 不做                                         | 原因                                                           |
| -------------------------------------------- | -------------------------------------------------------------- |
| 给 `Agent` 加 `Default`                      | `Agent::new` 需要模型名与工具箱，没有合理的默认值              |
| 引入 `ToolBox` 的 `remove` 之外的 `retain`   | 没有调用方，属于预留抽象                                       |
| 把 `Session.state` 整体类型化                | 涉及 A2A 任务存储，跨模块改动面过大，超出本轮范围              |
| 改 `AgentResult` / `execute_tool` 的元组返回 | 波及 runtime / a2a / multi_agent 三层，收益不足                |
| 重写 `TransferTool` 的 schema 生成           | 性能问题存在但非正确性问题，另开一轮                           |
| 动 `src/knowledge/` 的检索链路               | 该模块的混合检索与 bigram 分词有完整测试与明确设计，无缺陷证据 |

---

## 四、验证标准

| 项目                         | 标准                                                                       |
| ---------------------------- | -------------------------------------------------------------------------- |
| `cargo build --all-targets`  | 通过，无警告                                                               |
| `cargo clippy --all-targets` | **零警告**                                                                 |
| `cargo test`                 | **295 passed / 0 failed / 3 ignored**（重构前 284，新增 11 条断言）      |
| 行为等价                     | 除「移除演示工具」与「修正 callback 顺序」两项**有意变更**外，其余为纯结构调整 |
| 依赖方向                     | `src/agent/` 对 `opentelemetry` 仍为零编译期依赖                           |

### 实测结果

```text
$ cargo clippy --all-targets
（无输出 —— 零警告）

$ cargo test
test result: ok. 295 passed; 0 failed; 3 ignored; 0 measured
```

### 新增的 11 条断言

| 测试                                         | 锁定的不变量                                                   |
| -------------------------------------------- | -------------------------------------------------------------- |
| `tool::tests::insert_keys_tools_by_their_own_name` | 工具键来自 `tool.name()`，不是调用点手写的字符串            |
| `tool::tests::insert_overwrites_a_same_named_tool` | `insert` 遵循"后写覆盖"语义                               |
| `tool::tests::insert_if_absent_keeps_the_existing_tool` | 远端 agent 工具名不覆盖本地工具                    |
| `tool::tests::remove_takes_the_tool_out_of_the_box` | 工具能在工具箱之间"搬运"而非"复制"                    |
| `tool::tests::names_are_sorted_for_stable_output` | `/tools` 与 Agent Card 的输出顺序稳定                     |
| `tool::tests::basic_toolbox_excludes_the_demo_failure_tool` | 生产工具箱不含必然失败的演示工具                |
| `agent::tool_confirmation::tests::*`（3 条）  | 审批结果往返、取出即清除（一次性）、缺失不 panic              |
| `app::builder::tests::before_llm_callbacks_run_in_registration_order` | 回调按注册顺序执行                     |
| `app::builder::tests::callbacks_run_strategy_then_memory_then_optimizer` | 策略注入 → 记忆注入 → 上下文压缩 |
| `app::builder::tests::strategy_rules_are_bound_to_each_agent_by_name` | 策略规则按 agent 名分桶，不串桶          |

