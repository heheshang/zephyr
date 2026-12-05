# 设计文档：把评测/可观测性代码从运行时抽离

> 状态：**已实现**（本文是设计记录，不是新需求提案）
> 关联里程碑：`ep17`（评估采集层）之后的重构，不单独占 tag
> 实现位置：`src/eval/`、`src/observation.rs`、`src/execution.rs`

---

## 1. 为什么要做这次重构

`ep17` 落地后，评测/可观测性能力被直接写进了 agent 运行时。三处耦合：

| 耦合点 | 现状 | 后果 |
|--------|------|------|
| `runtime.rs` 里 57 行纯评测逻辑 | `root_span_content_attributes()`（46 行）、`local_trace_id()`（11 行） | 事件流→Transcript→属性 的翻译规则长在编排层，语义外泄 |
| `ExecutionContext` 直接持有 `opentelemetry::Context` | `pub otel_context: OtelContext` | `agent` 模块对 `opentelemetry` 有编译期依赖，无法独立演进 |
| span 生命周期散落 3 文件 5 处 | `start_with_context` → `set_attributes` → `set_status` → `end` | 早退路径容易漏 `end()`；`set_status(ERROR)` 与 `after_tool_callbacks` 是两套并行逻辑 |

**目标**：`agent` 编排层**只负责"发生了什么"**，不负责"怎么记录"。记录策略全部外置。

---

## 2. 为什么不用现有的 callback 机制

项目已有三个扩展点，形态上最接近"切面"：

```rust
// src/agent/callback/after_tool_callback.rs
#[async_trait::async_trait]
pub trait AfterToolCallback: Send + Sync {
    async fn call(
        &self,
        context: &ExecutionContext,
        tool_call: &ChatCompletionMessageToolCall,
        tool_result: &str,
    ) -> Option<String>;
}
```

但它们无法承载 span 语义，三个硬限制：

1. **单时刻**：callback 签名是「事件发生后的一个点」。span 需要「开始」与「结束」两个时刻配对。
2. **无法包裹**：`Option<String>` 的返回值契约不能表达"包住这段调用"（RAII / future wrapper）。要测耗时、要保证异常路径也结束 span，必须能包住调用。
3. **无状态**：`&self` 拿不到调用开始时的快照（如 chat 的入参快照）。

> **结论**：span 需要的是**作用域（scope）**语义，不是**拦截点（hook）**语义。这是两种不同的抽象，不能靠改 callback 签名硬凑。

---

## 3. 目标架构

```text
┌─────────────────────────────────────────────────────────┐
│ agent 编排层（src/agent/）                                │
│   runtime.rs / think.rs / act.rs / context.rs             │
│   observer.rs ── trait + ObserverContext + scope + Null   │
│   ── 只认识 AgentObserver trait，不认识 opentelemetry ──    │
└──────────────┬──────────────────────────────────────────┘
               │ 实现 trait
┌──────────────▼──────────────────────────────────────────┐
│ src/eval/observer/                                       │
│   otel.rs       ── OtelObserver：真实现                 │
└─────────────────────────────────────────────────────────┘
```

### 3.1 依赖方向

| 模块 | 允许依赖 | 禁止依赖 |
|------|---------|---------|
| `src/agent/*` | `observer.rs`（trait、scope 类型、`NullObserver`） | `opentelemetry`、`src/eval/*`、任何具体后端 |
| `src/eval/observer/otel.rs` | `opentelemetry`、`src/eval/genai.rs`、`src/agent/observer.rs` | — |

**关键点**：`observer.rs` 定义在 `src/agent/` 下还是 `src/eval/` 下？

- 放 `src/agent/observer.rs`：`agent` 模块自带契约，不依赖 `eval`；`eval` 反过来依赖 `agent`（实现 trait）。依赖方向干净。
- 放 `src/eval/observer.rs`：`agent` 依赖 `eval`，与现状一致但方向不理想。

**决定**：trait 放 `src/agent/observer.rs`，实现放 `src/eval/observer/`。

> **默认实现也必须在 `src/agent/`**：`Agent::new()` 的默认值要能被 agent 层
> 自己满足，否则 `agent` → `eval` → `agent` 形成依赖环。
> 因此提供 `NullObserver`（完全空实现），而不是引用 `src/eval/` 里的 `NoopObserver`。

> Rust orphan rule：trait 与实现分处不同 crate 才受限，同 crate 内任意位置均可实现。

---

## 4. 核心契约设计

### 4.1 `AgentObserver` trait

```rust
// src/agent/observer.rs

/// 观测器：运行时只报告"发生了什么"，不决定"怎么记录"。
pub trait AgentObserver: Send + Sync {
    /// 开始一次 agent 调用作用域。
    ///
    /// `ctx` 是**可变**的：新 span 的父上下文要写回它，
    /// 后续的 chat / tool 作用域才能挂在正确的父节点下。
    fn start_agent(&self, ctx: &mut ObserverContext, agent_name: &str) -> AgentScope;

    /// 开始一次推理作用域。
    fn start_chat(&self, ctx: &mut ObserverContext, model: &str, input: &str) -> ChatScope;

    /// 开始一次工具作用域。
    fn start_tool(
        &self,
        ctx: &mut ObserverContext,
        call_id: &str,
        name: &str,
        arguments: &serde_json::Value,
    ) -> ToolScope;
}
```

> **`&mut ObserverContext` 的理由**：span 树是**有方向**的——子 span 必须知道父 span 是谁。
> 现有代码靠 `context.otel_context = parent.with_span(span)`（写回）实现，
> 抽离后这个写回动作由 scope 在创建时完成，语义不变，只是载体换了名字。

### 4.2 作用域对象（RAII）

三个 scope 类型统一形态：**持有 span 所有权，`Drop` 时自动 `end()`**。

```rust
pub struct AgentScope { inner: Option<Box<dyn AgentScopeSink>> }

impl AgentScope {
    /// 正常结束：设置状态 + 回填内容。
    pub fn finish(&mut self, result: &AgentOutcome<'_>);
    /// 提前结束（例如审批挂起），不带内容回填。
    pub fn end_early(&mut self);
}
```

`Drop` 实现保证：无论走哪条路径（包括 `?` 提前返回、panic），span 一定被结束。

> 这直接消灭了 `think.rs` 里那个 `Err` 分支的显式 `span.end()`，也消灭了 `act.rs` 里 before-callback 短路分支的 `span.end()`。

### 4.2.1 `AgentOutcome`：scope 结束时的输入

`finish()` 需要知道"这次运行成功还是失败、输出是什么"。这些信息 agent 层有，
但**格式是 agent 语义**（`AgentResult<serde_json::Value>` + `ExecutionContext`），
后端不认。

```rust
// src/agent/observer.rs

/// 一次 agent 调用的结果摘要（agent 层语义）。
pub struct AgentOutcome<'a> {
    /// 执行上下文（提供会话事件，用于重建 Transcript）。
    pub context: &'a ExecutionContext,
    /// 最终输出。`None` 表示没有产出（失败或未完成）。
    pub output: Option<&'a serde_json::Value>,
    /// 失败原因。`Some` 表示异常终止。
    pub error: Option<&'a anyhow::Error>,
}
```

`OtelObserver` 从中提取：
- `error` → `status = ERROR` + `error.type`
- `context.session.events` → Transcript → `gen_ai.input.messages` / `gen_ai.output.messages`

> **注意**：`output` 的类型是 `serde_json::Value`（agent 层的泛型结果被擦成
> `Value`）。`AgentResult<serde_json::Value>` 已经在 `run_in_context` 的签名里
> 固定为 `Value`，所以这里不需要泛型。

### 4.2.2 `local_trace_id` 的去向

`local_trace_id()`（FNV-1a 派生）在未启用 OTel 时提供一个**本地** trace id，
让 JSONL 轨迹里的 `trace_id` 字段不为空。

它属于**观测域**而非编排逻辑：判断"当前有没有真实后端"是后端的事，
编排层不应该知道 `TraceId::INVALID` 这个 OTel 概念。

**决定**：trace id 由**作用域对象**携带，不由 observer 共享状态提供。

```rust
impl AgentScope {
    /// 本次作用域所属的 trace id。
    ///
    /// 作用域对象是**每次运行独有**的，所以 trace id 天然无并发串号问题
    /// （A2A 服务端可以并发处理多个请求，observer 是共享的）。
    pub fn trace_id(&self) -> &str;
}
```

- `OtelObserver` 创建 scope 时，scope 记下真实 OTel trace id。
- `NullObserver` 创建 scope 时，scope 记下 `local-` 前缀的 FNV-1a 派生 id
  （`local_trace_id` 移到 `src/agent/observer.rs`，与 `NullObserver` 同住——
  它是默认实现的一部分，不属于 `eval`）。

`runtime.rs` 里那段 `TraceId::INVALID` 判断也就不需要了——
**判断"是否有效"是后端的事，不是编排层的事**。

> **为什么不用 `observer.trace_id(session_id)` 这种共享方法**：
> 那样 `OtelObserver` 需要缓存"最近一次的 trace id"，而 A2A 服务端并发
> 处理请求时会串号。作用域对象天然规避这个问题。

### 4.3 `ObserverContext`：agent 层与 OTel 解耦的关键

`ExecutionContext` 现在有两个字段直接引用 OTel：

```rust
pub otel_context: OtelContext,   // ← 必须去掉
pub trace_id: String,            // ← 保留，它是纯字符串
```

**方案**：引入 agent 层的透明载体：

```rust
// src/agent/observer.rs

/// 观测上下文：agent 层的中立载体，不依赖任何具体遥测后端。
#[derive(Clone)]
pub struct ObserverContext {
    /// 后端私有的父子上下文（OTel 的 `Context`、Datadog 的 payload……）。
    /// 用 `Arc<dyn Any + Send + Sync>` 承载，后端自己 downcast。
    ///
    /// 默认是空的 `OtelContext`——`downcast_ref` 总是成功，
    /// 后端拿到的就是"没有父 span"，即把新 span 当作 trace 的根。
    inner: Arc<dyn Any + Send + Sync>,
}

impl Default for ObserverContext {
    fn default() -> Self {
        // ⚠️ `Arc<dyn Any + Send + Sync>` **没有** `Default` 实现
        // （`dyn Any` 不是 `Sized`，无法构造"空值"）。
        // 所以要手写 Default，并塞一个空的 `OtelContext` 进去。
        //
        // 这个"塞具体类型进去"的写法有点别扭：agent 层因此知道了
        // `opentelemetry::Context` 的存在。
        // **修正**：默认值改成 agent 层自己的空载体类型，
        // downcast 失败即代表"没有父 span"。见下方 `EmptyCarrier`。
        Self {
            inner: Arc::new(EmptyCarrier),
        }
    }
}

/// 空载体：表示"没有后端上下文"。
///
/// 放在 agent 层是为了让 `Default` 不依赖任何具体后端类型。
struct EmptyCarrier;
```

`OtelObserver` 内部做 downcast：

```rust
let otel_cx = ctx
    .inner
    .downcast_ref::<OtelContext>()
    .cloned()
    .unwrap_or_default();
```

> **已验证**（`cargo run --example` 实测）：
>
> | 假设 | 结果 |
> |------|------|
> | `Arc<dyn Any>` 能存 `OtelContext` 并 downcast 回来 | ✅ |
> | downcast 回来的 `Context` 与原对象 span 上下文一致 | ✅ |
> | 未配置 provider 时 global tracer 的 `trace_id` 是 `TraceId::INVALID` | ✅ |
> | `opentelemetry::Context` 是 `Send + Sync`（可放进 `Arc<dyn Any>`） | ✅ |
> | `Arc<dyn Any + Send + Sync>` 实现 `Default` | ❌ **必须手写** |

**权衡说明**：用 `Any` 做 type erasure 是妥协——它不如直接持有 `OtelContext` 类型安全。但换来的是 `agent` 模块对 `opentelemetry` **零编译期依赖**，这是本次重构的核心目标。若未来出现第二种后端（如 Datadog），再评估是否值得引入一个 trait object 化的父上下文抽象。

> **`Arc` 而非 `Box`**：`ObserverContext` 需要 `Clone`（`ExecutionContext` 是 `Clone`，
> 转移给子 agent 时要 `context.clone()`）。`Arc` 让克隆共享同一份父上下文，
> 符合"子 agent 继承父 span 树"的语义。

> **⚠️ `Default` 必须手写**：`Arc<dyn Any + Send + Sync>` 没有 `Default` 实现
> （`dyn Any` 非 `Sized`，无"空值"可言）。而且**不能**在 `Default` 里塞一个
> `OtelContext::new()`——那会让 agent 层再次引用 opentelemetry 类型。
> 解法是 agent 层自有的 `EmptyCarrier` 空标记类型，downcast 失败即代表
> "没有父 span"。

> **`trace_id` 放在 `ObserverContext` 还是 `ExecutionContext`？**
> 放在 `ObserverContext` 里更内聚——它是"观测域"的属性。但 `app/evaluation.rs`
> 写 JSONL 时需要它，而 JSONL 是 agent 无关的格式。**决定**：放在
> `ExecutionContext` 上（保持现有 `context.trace_id` 的用法不变），
> `ObserverContext` 只负责父子上下文。这样 JSONL 那条路径零改动。

### 4.4 `ExecutionContext` 的改动

```rust
pub struct ExecutionContext {
    // ... 既有字段不动 ...

    /// 观测上下文（agent 层中立载体，承载父子 span 关系）。
    pub observer: ObserverContext,

    /// 本次运行的 trace id（十六进制字符串）。
    ///
    /// 保留在 `ExecutionContext` 上：JSONL 轨迹格式与后端无关，
    /// `app/evaluation.rs` 直接读它，那条路径零改动。
    pub trace_id: String,
}
```

`trace_id` 的写入时机不变：`run_in_context` 建作用域时，若 `trace_id` 为空则填入。

---

## 5. 各文件的改动清单

### 5.1 新增

| 文件 | 职责 |
|------|------|
| `src/agent/observer.rs` | `AgentObserver` trait、`ObserverContext`、三个 scope 类型、**`NullObserver`** |
| `src/eval/observer/mod.rs` | 模块入口 |
| `src/eval/observer/otel.rs` | `OtelObserver`：真实实现（含从 `runtime.rs` 移来的内容回填逻辑） |

> **默认实现放在 `src/agent/observer.rs` 里，不放 `src/eval/`**。
> `Agent::new()` 的默认值必须是 agent 层自己就能满足的——否则
> `agent` 就要依赖 `eval`，而 `eval` 又要实现 `agent` 的 trait，形成环。
>
> `NullObserver` 是**完全空实现**：不建 span、不分配、不记录。
> 它的 `trace_id` 返回 `local-` 前缀的派生 id（FNV-1a，从 `runtime.rs` 移来）。
>
> 因此 `src/eval/observer/noop.rs` **不需要存在**——`NullObserver` 就是它的替代品。

### 5.2 修改

| 文件 | 改动 |
|------|------|
| `src/agent/model.rs` | `Agent` 新增 `observer: Arc<dyn AgentObserver>` 字段 + builder 方法 `with_observer()`；默认 `NullObserver` |
| `src/agent/context.rs` | 删 `otel_context`，加 `observer: ObserverContext`；`set_trace_id` 保留 |
| `src/agent/runtime.rs` | 删 `local_trace_id()`（移走）、删 `root_span_content_attributes()`（移走）、span 生命周期改为 scope 对象 |
| `src/agent/runtime/think.rs` | chat span 改为 `self.observer.start_chat(...)` |
| `src/agent/runtime/act.rs` | tool span 改为 `self.observer.start_tool(...)` |
| `src/eval/telemetry.rs` | `Telemetry` 改造为 `OtelObserver` 的支撑设施；修复 `record_content` / `trace_id` |
| `src/eval/genai.rs` | 删死代码 `to_attributes` / `bool_attribute` |
| `src/app/builder.rs` | 把 `Evaluator` 持有的 observer 注入到 agent 树 |
| `src/app/evaluation.rs` | `Evaluator` 改为持有 `Arc<dyn AgentObserver>` |
| `src/app/turn.rs` | 无需改动（`finish_turn` 签名不变） |

> **注入顺序约束**：`builder.rs` 里 observer 必须在**构造 agent 树之前**就绪，
> 否则创建的 agent 会带上默认的 `NullObserver`。这与现有"peer 发现必须早于
> agent 构造"是同一类顺序约束，写在 `builder.rs` 的模块注释里。

### 5.3 `runtime.rs` 改造后的样子

```rust
pub async fn run_in_context(
    &self,
    mut context: ExecutionContext,
) -> anyhow::Result<AgentResult<serde_json::Value>> {
    let mut scope = self.observer.start_agent(&mut context.observer, &self.name);

    // trace id 由作用域对象携带：OTel 启用时是真实 trace id，
    // 未启用时是本地派生 id。编排层不需要知道区别。
    if context.trace_id.is_empty() {
        context.set_trace_id(scope.trace_id().to_owned());
    }

    let result = self.run_loop(&mut context).await;

    // 内容回填 + 状态设置 + end，全在 scope 里。
    scope.finish(&AgentOutcome {
        context: &context,
        output: result.as_ref().ok().and_then(|r| r.output.as_ref()),
        error: result.as_ref().err(),
    });

    result
}
```

对比现在的 60 行（含 46 行纯逻辑），这里是 12 行。

> **顺序很关键**：先建 scope（此时 trace id 才存在），再取 trace id。
> 这与现有代码的顺序一致（现在也是先 `start_with_context` 再读
> `span_context.trace_id()`）。

### 5.4 `runtime.rs` 里转移场景的改造

现在转移给子 agent 时开子 span：

```rust
let mut span = tracer.start_with_context(..., &parent);
span.set_attributes(genai::build_agent_span(...));
let mut child_context = context.clone();
child_context.otel_context = parent.with_span(span);
```

改造后：

```rust
let mut scope = self.observer.start_agent(&mut context.observer, &next_agent.name);
let mut child_context = context.clone();
// scope 已把新 span 的父上下文写回 context.observer，克隆即可继承。
let result = Box::pin(next_agent.run_loop(&mut child_context)).await;
scope.finish(&AgentOutcome {
    context: &child_context,
    output: result.as_ref().ok().and_then(|r| r.output.as_ref()),
    error: result.as_ref().err(),
});
```

> **注意**：`child_context` 是在 `start_agent` **之后**克隆的，
> 这样它携带的 observer 上下文才是"子 span 已建立"的状态。

---

## 6. 三个缺陷的修复方案

抽离过程中发现的"设了但没用"的死配置，本轮一并修。

### 6.1 `record_content` 失效（**隐私开关形同虚设**）

**现状**：`Telemetry::record_content()` 定义了但**零调用点**。`ZEPHYR_OTEL_RECORD_CONTENT=0` 完全无效，内容照样全录。

**修复**：`OtelObserver` 持有 `record_content: bool`，在构造属性时决定是否传入 `input`/`output`：

```rust
// otel.rs
fn build_inference(&self, model: &str, input: &str) -> Vec<KeyValue> {
    genai::build_inference_span(
        model,
        self.record_content.then_some(input),
        None,
        None,
    )
}
```

根 span 的内容回填同样受此开关控制。

> **影响面**：这是**行为变更**。开启该开关后 Langfuse 的 trace 将不再显示 input/output，LLM-as-Judge 会失效。README 中"设为 `0` 可关闭输入/输出内容录制"的描述此前是不成立的，本轮后才为真。

### 6.2 `trace_id` 配置项从未被读取

**现状**：`TelemetryConfig.trace_id: Option<String>` 定义了，但 `build_exporter()` / `build_provider()` 都没用它，`None` 硬编码。外部指定 trace id 的能力是假的。

**修复**：OTel SDK 的 trace id 由 `IdGenerator` 产生，`SpanBuilder` **没有**"指定 trace id"的字段。可行做法：

- 实现自定义 `IdGenerator`（`opentelemetry_sdk::trace::id_generator::IdGenerator`），
  在 `new_trace_id()` 时返回配置的 id；
- 因为 `IdGenerator` 是 provider 级配置、每次 `new_trace_id()` 都会被调用，需要一个"一次性"语义：内部用 `Mutex<Option<TraceId>>`，首次调用取出配置值，之后回退到随机。

**决定**：实现 `FixedTraceIdGenerator`，语义是"第一次生成时用指定值"。

> **已验证**：`opentelemetry_sdk` 0.33.1 的 `IdGenerator` trait 只有两个方法
> （`new_trace_id` / `new_span_id`），且 `SdkTracerProvider::builder()`
> 支持 `.with_id_generator()`。这条路径可行。

### 6.3 死代码

- `genai::to_attributes` —— 恒等函数，零调用点，删除。
- `genai::bool_attribute` —— 零调用点，删除。
- `telemetry::error_attributes` / `conversation_attributes` / `operation_invoke_agent` / `conversation_id_key` / `error_type_key` —— 仅供文档引用，零生产调用点。

  **决定**：保留 `operation_invoke_agent` / `conversation_id_key` / `error_type_key`（它们是 `genai.rs` 文档表格里引用的公开契约，删除会破坏 rustdoc 链接），删除 `error_attributes` / `conversation_attributes`（真正冗余）。

  > **后续修订（死代码清理轮）**：文档表格改为直接链接 `genai` 模块里真实存在的
  > 构造函数（`operation` / `conversation_id_attr` / `input_messages_attr` / … /
  > `build_error_span_attributes`），上述三个 `telemetry::*` 访问器随之删除。
  > 文档表格原本就指向错误模块（`genai::operation_invoke_agent`），顺带纠正。

---

## 7. 实施步骤

按"每步都能编译 + 测试通过"的粒度切分：

| 步骤 | 内容 | 验证 |
|------|------|------|
| 1 | 新增 `src/agent/observer.rs`（trait + ObserverContext + scope 类型 + AgentOutcome），不动调用方 | `cargo build` |
| 2 | `src/agent/observer.rs` 补 `NullObserver` + `local_trace_id`，`Agent` 加 `observer` 字段（默认 Null） | `cargo test` |
| 3 | 新增 `src/eval/observer/otel.rs`，实现三个 scope 的真实 span 行为 + 内容回填 | `cargo test`（含内存 exporter 层级测试） |
| 4 | `context.rs` 去 OTel 化：`otel_context` → `observer` | `cargo build` |
| 5 | `runtime.rs` 改造：移走 `local_trace_id` / `root_span_content_attributes`，改用 scope | `cargo test` |
| 6 | `think.rs` / `act.rs` 改造：改用 `start_chat` / `start_tool` | `cargo test` |
| 7 | 修三个缺陷（`record_content` / `trace_id` / 死代码） | `cargo test` + 手动验证内容开关生效 |
| 8 | `app/builder.rs` 注入 observer；`app/evaluation.rs` 改造 | `cargo test` |
| 9 | README 更新（架构图、层级表、目录结构、已知限制） | — |
| 10 | 端到端验证：Langfuse 栈里确认 span 树结构不变 | 手动 + `eval/observe.py` |

---

## 8. 验证标准

### 8.1 已验证的 API 假设

设计依赖几个 OTel API 行为，已用最小示例实测确认：

| 假设 | 结果 |
|------|------|
| `Arc<dyn Any + Send + Sync>` 能存 `OtelContext` 并 downcast 回来 | ✅ |
| downcast 回来的 `Context` 与原对象 span 上下文一致 | ✅ |
| 未配置 provider 时 global tracer 的 `trace_id` 是 `TraceId::INVALID` | ✅ |
| `opentelemetry::Context` 是 `Send + Sync`（可放进 `Arc<dyn Any>`） | ✅ |
| `Arc<dyn Any + Send + Sync>` 实现 `Default` | ❌ **必须手写**（§4.3） |
| `Span::end()` 可重复调用（幂等） | ✅ SDK 侧忽略第二次 |
| `SdkTracerProvider` 支持自定义 `IdGenerator` | ✅（`opentelemetry_sdk::trace::id_generator::IdGenerator`） |
| SDK `SpanBuilder` 无"指定 trace id"字段 | ⚠️ 只能通过 `IdGenerator` 实现（§6.2） |

### 8.2 实施后的验收标准

| 项 | 标准 |
|----|------|
| `cargo test` | 全部通过，0 失败 |
| `cargo clippy --all-targets` | 0 警告 |
| `agent` 模块不再直接引用 `opentelemetry` | `grep -rn "opentelemetry" src/agent/` 只命中注释 |
| span 树结构 | 内存 exporter 测试断言「根 → chat → tool」层级不变（现有 `hierarchy_tests` 需迁移到 `src/eval/observer/otel.rs`） |
| `record_content=0` | 手动验证：span 上无 `gen_ai.input.messages` / `gen_ai.output.messages` |
| 端到端 | Langfuse UI 中 trace 树与重构前一致，input/output 仍正常显示 |
| JSONL 轨迹 | `eval/test_contracts.py` 29/29 通过，字段无变化 |
| 转移场景 | 子 agent 的 span 仍是根 span 的后代（现有层级测试覆盖） |

---

## 9. 风险与取舍

### 风险 1：`Any` type erasure 的可读性代价

`ObserverContext.inner: Arc<dyn Any + Send + Sync>` 需要 downcast 才能用，对阅读代码的人不友好。

**缓解**：只在 `otel.rs` 一处 downcast，agent 层完全不接触。后续若第二种后端出现，改为正式的 trait object 父上下文。

### 风险 2：`Agent` 结构体新增字段

`Agent` 已有 12 个字段，新增 `observer` 会让它更长。

**缓解**：默认值 `NullObserver`，现有所有 `Agent::new(...)` 调用点无需修改。

### 风险 3：scope 对象的 `Drop` 语义与显式 `finish` 的交互

`finish()` 之后 `Drop` 会再触发一次 `end()`。

**缓解**：scope 内部用 `Option<Box<...>>`，`finish()` 后 `take()` 掉，Drop 时无操作。OTel 的 `end()` 本身幂等（第二次调用被 SDK 忽略），但我们不依赖这一点。

### 风险 4：`&mut ObserverContext` 与 `ExecutionContext: Clone` 的交互

`ExecutionContext` 需要 `Clone`（转移给子 agent 时要克隆），而 `ObserverContext` 用 `Arc` 承载内部状态——克隆是共享引用，语义正确。

但 `start_agent(&mut context.observer, ...)` 需要**可变借用**，而 `run_in_context` 里 `context` 已经是 `mut`，不冲突。

**唯一的坑**：`run_loop` 里转移场景要 `context.clone()`，克隆发生在 `start_agent` 之后——克隆出的 `child_context.observer` 与 `context.observer` 共享同一个 `Arc`，两者后续的写回会互相影响。

**缓解**：写回动作只发生在 `start_agent`/`start_chat`/`start_tool` 创建 scope 的瞬间，
之后不再修改。`clone()` 得到的共享 `Arc` 因此始终指向同一个"当前 span"。

### 风险 5：`trace_id` 的并发串号

A2A 服务端可以并发处理多个请求，`AgentObserver` 是**共享**的（挂在 `Agent` 上）。

**缓解**：trace id 由**作用域对象**携带（每次运行独有），而不是由 observer
缓存"最近一次的值"。作用域对象天然规避并发串号。

**已在 §4.2.2 决策中解决**，此处仅作为风险登记。

---

## 10. 未纳入本次范围

以下问题已记录但不在本次重构内：

| 项 | 原因 |
|----|------|
| `Evaluator` 合并进 `Observer` | 两者生命周期不同（`Evaluator` 进程级，`Observer` 每 agent 一个），强行合并会让 agent 持有全局对象 |
| JSONL 写入改为 HTTP 上报 | 需要设计上报端点与失败重试策略，属独立议题 |
| `AfterToolCallback` 的失败路径统一 | 属 callback 机制本身的改进，与本次抽离正交 |
| 采样率控制 | Langfuse 侧配置即可，Rust 侧暂不需要 |

---

## 11. 决策记录

重构过程中做出的、值得留痕的选择：

| # | 决策 | 备选 | 为什么选它 |
|---|------|------|-----------|
| 1 | 新建 `AgentObserver` trait，而非扩展现有 callback | 复用 `Before/AfterToolCallback` | callback 是「单时刻拦截点」，span 是「作用域」，语义不同（§2） |
| 2 | trait 放 `src/agent/observer.rs`，实现放 `src/eval/observer/` | 全部放 `src/eval/` | 让 `agent` 不依赖 `eval`，依赖方向从「agent → eval」翻转为「eval → agent」 |
| 3 | 默认实现叫 `NullObserver`，与 trait 同住 `src/agent/` | 叫 `NoopObserver` 放 `src/eval/` | 默认值必须能被 agent 层自己满足，否则形成依赖环（§3.1） |
| 4 | `ObserverContext` 用 `Arc<dyn Any>` 做 type erasure | 直接持有 `opentelemetry::Context` | 让 `agent` 模块对 `opentelemetry` 零编译期依赖（§4.3） |
| 5 | scope 用 RAII（`Drop` 自动 end） | 显式 `span.end()` 调用 | 消灭"早退路径漏 end"这类 bug 类别 |
| 6 | trace id 由 scope 携带 | observer 共享方法 + 缓存 | 规避 A2A 并发下的 trace id 串号（§4.2.2） |
| 7 | `AgentOutcome` 用具体类型而非泛型 | `AgentOutcome<T>` | `run_in_context` 签名已固定为 `serde_json::Value`，泛型没有收益 |
| 8 | 三个死配置缺陷本轮一并修 | 单独立项 | 抽离本来就要动这些文件，顺手修成本最低；且 `record_content` 失效是隐私问题 |

---

## 12. 与既有架构的关系

本设计**不推翻** `ep17` 的核心结论——"采集层只做记录，评判权外置"。
反而是它的自然延伸：

```text
ep17 结论：采集层（Rust）不评分，评分交给 Langfuse / DeepEval
              │
              ▼
本设计：采集层（Rust）连"怎么记录"都不决定，交给 AgentObserver 的实现
```

两者的边界一致，只是把边界又往外推了一层：**Rust 编排层只描述运行时发生了什么**，
记录格式、导出目标、开关策略全部在 `src/eval/` 里。

`src/eval/` 的模块职责因此扩展为：

```text
src/eval/
├── mod.rs         ── 模块入口
├── telemetry.rs   ── OTel Tracer 生命周期（OtelObserver 的支撑）
├── genai.rs       ── GenAI 语义约定的属性构造
├── transcript.rs  ── Transcript 模型
├── jsonl.rs       ── JSONL 落盘
├── outcome.rs     ── Outcome 快照
└── observer/      ── ── 观测器实现 ──
    ├── mod.rs
    └── otel.rs    ── OtelObserver（真实现）
```

`NullObserver`（默认实现）与 trait 同住 `src/agent/observer.rs`，
以保证 `agent` 模块不依赖 `eval`。
