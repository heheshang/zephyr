# 重构记录：简洁代码之道

这一轮重构不新增功能，只做一件事：**让代码说出它真正在做什么**。
判据只有一条——读者读一段代码时，会不会怀疑"作者是不是想表达别的意思"。

### 一、修复真实缺陷

#### 1. `Agent::model` 被硬编码绕过

`Agent` 结构体存了 `model: String`，但 `think()` 里写死了 `GPT_6_LUNA_PRO_MODEL`：

```rust
// 重构前
let request = CreateChatCompletionRequestArgs::default()
    .model(GPT_6_LUNA_PRO_MODEL)   // ← 无论 Agent::new 传了什么都用这个
```

后果：任何 `Agent::new("gpt-4o", ...)` 实际都跑在 `qwen-plus` 上，
而 span 里的 `gen_ai.request.model` 也记的是错的。字段形同虚设。

```rust
// 重构后
let request = CreateChatCompletionRequestArgs::default()
    .model(self.model.clone())
```

#### 2. 知识库 `hybrid_search` 多发一次 SQL

为了补 `source` 字段，原来在 JOIN 查询之后又发了一条 `SELECT c.id, d.source ...`，
而 `source` 就在同一张 `LEFT JOIN` 上。两次查询之间没有写入，不会读到不一致的数据。

重构后合成一条 SQL，并用一个具名结构 `ChunkDetail` 承载元数据——
原来的六元组 `(String, String, String, usize, Vec<f32>)` 里没人说得清哪个是哪个。

#### 3. `SessionManager` 加锁用 `unwrap()`

`knowledge/store.rs` 里锁中毒返回 `Err`，`session_manager.rs` 里却 `unwrap()` 直接 panic。
锁中毒意味着某个持有者 panic 了，此时再 panic 会把一次偶发故障放大成进程崩溃，
而且栈信息指向加锁处，真正的肇因被淹没。已统一为返回错误。

### 二、删除死代码

| 删除项                             | 原因                                                                                                |
| ---------------------------------- | --------------------------------------------------------------------------------------------------- |
| `BeforeToolCallback` 扩展点        | 从未挂载过任何回调（`before_tool_callbacks` 永远是空 `Vec`），且职责与 `requires_confirmation` 重叠 |
| `ApprovalCallback`                 | 同上——它实现的"危险工具白名单"已被 `Tool::requires_confirmation()` 更直接地承担                     |
| `ExecutionContext::final_result`   | 定义了但从未被读写                                                                                  |
| `AgentTool::requires_confirmation` | 字段永远是 `false`，且没有任何 setter 能改它——纯装饰性字段                                          |
| `src/tool/file/read/image.rs`      | 0 字节空文件                                                                                        |

**为什么 `ApprovalCallback` 应该消失**：审批是**工具自身的属性**，
不是"每个工具都要经过的横切加工"。写成 trait 方法（`requires_confirmation`）
比再引入一个回调点更直接，也少一层间接。而 `BeforeLlmCallback` /
`AfterToolCallback` 服务的正是横切加工（改写请求、压缩结果），它们是对的。

### 三、消除重复

#### 1. `env_flag` 的两份实现

`eval/telemetry.rs` 和 `app/evaluation.rs` 各写了一份布尔环境变量解析，
但"哪些字面量算 true"的定义一旦漂移，同一个变量在两个模块里的行为就会不一致。

统一到新建的 `src/env.rs`：

```rust
pub fn env_flag(name: &str, default: bool) -> bool {
    match std::env::var(name) {
        Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => true,
            "0" | "false" | "no" | "off" => false,
            _ => default,
        },
        Err(_) => default,
    }
}
```

#### 2. 工具执行逻辑的两份实现

"找工具 → 执行 → 把错误翻成可读文本"在 `act.rs`（直接执行）和
`model.rs::process_confirmations`（审批后执行）各写了一份，
错误措辞却不一致——用户看到的提示语会随路径变化。

抽出 `Agent::execute_tool(name, args_json, ctx) -> (ToolResultStatus, String)`，
两条路径共用。**工具不存在**也是一种"可预期的失败"：模型可能凭空发明工具名，
这时把错误**作为结果返回**（而不是 `Err`），模型才能看到并纠正。

#### 3. 顺序执行的逻辑两份实现

`SequentialWorkflow` 与 `LoopWorkflow` 的内层逻辑完全一样
（顺序跑一串 agent、只有第一个拿用户输入、遇错停下），只是外层不同
（跑一轮 vs 跑多轮）。两份实现各自演化下去，迟早出现
"顺序工作流遇错继续、循环工作流遇错停下"这种诡异的不一致。

抽出 `workflow::run_chain(agents, user_input, context)`，两个工作流只描述自己的外层语义。

#### 4. 发言人推导的两份实现

`app/turn.rs` 里"当前是谁在说话"的推导逻辑写了两遍。抽成 `current_speaker()`。

#### 5. `requires_confirmation` 的 15 份 `false` 覆写

绝大多数工具是只读或无副作用的，让用户为每次调用点确认会把终端变成点不完的弹窗。

`Tool` trait 改为**默认 `false`**，只有会改变外部状态的工具覆写为 `true`：

```rust
fn requires_confirmation(&self) -> bool {
    false   // 默认值
}
```

需要确认的只剩 4 个：`delete_file`、`execute_python`、`bash_tool`、`upload_file`。

### 四、清理噪音

| 项                             | 处理                                                                                                                                 |
| ------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------ |
| `use anyhow::Ok`               | 遮蔽标准库的 `Ok`，在两个文件里删掉                                                                                                  |
| `count_token(_model, request)` | 模型参数从未被使用（统一用 `o200k_base`），删掉参数并补注释说明为什么                                                                |
| `enbale_summarization`         | 拼写错误，改为 `enable_summarization`                                                                                                |
| `act()` 的返回值               | 返回构造好的 `ChatCompletionRequestMessage`，但调用方直接丢弃——结果本来就通过会话事件回写。改为返回 `()`，并注释说明"为什么走事件流" |
| `src/tool/file/read/image.rs`  | 0 字节空文件，删除                                                                                                                   |

### 五、验证

| 项目                         | 结果                                                |
| ---------------------------- | --------------------------------------------------- |
| `cargo build`                | 通过，无警告                                        |
| `cargo clippy --all-targets` | **零警告**                                          |
| `cargo test`                 | **280 passed / 0 failed / 3 ignored**（重构前 277） |

新增测试 3 个，覆盖新抽出的公共逻辑：`env::env_flag` 默认值、
`SessionManager::get_or_create` 的复用语义、`create` 的重复 id 拒绝。

### 六、重构后的架构影响

```mermaid
flowchart LR
    subgraph BEFORE["重构前"]
        B1["ApprovalCallback<br/>（从未挂载）"]
        B2["before_tool_callbacks<br/>（永远为空）"]
        B3["requires_confirmation<br/>（15 份 false 覆写）"]
        B1 -.功能重复.- B3
        B2 -.功能重复.- B3
    end

    subgraph AFTER["重构后"]
        A1["Tool::requires_confirmation<br/>（默认 false）"]
        A2["Agent::execute_tool<br/>（两条路径共用）"]
        A3["workflow::run_chain<br/>（两种工作流共用）"]
    end

    BEFORE ==>|"删除 + 收敛"| AFTER
```
