# 回调机制（Callback）

框架在两个时机提供回调扩展点，均为 `Arc<dyn Trait>`，注册顺序即执行顺序，且**一旦某个回调返回 `Some` 就短路**。

> 早期版本还有第三个扩展点 `BeforeToolCallback`，用于实现"危险工具白名单"。
> 该职责后来由 `Tool::requires_confirmation()` 承担（工具自己声明是否需要审批），
> 回调扩展点只剩下面两个——它们服务的都是"每个请求/每个工具都要经过的横切加工"。

### 两个扩展点

```mermaid
flowchart TD
    subgraph BL["before_llm_callbacks"]
        BL1["签名: &#40;session: &mut Session,<br/>llm_request: &mut LlmRequest&#41;<br/>无返回值，可自由改写 request"]
    end

    subgraph AT["after_tool_callbacks"]
        AT1["签名: &#40;ctx, tool_call,<br/>tool_result: &str&#41; → Option&lt;String&gt;"]
        AT2["Some&#40;str&#41; = 用该文案替换原工具结果"]
        AT3["None = 保留原工具结果"]
    end

    REQ["prepare_llm_request&#40;&#41;"] --> BL1
    BL1 --> LLM["think&#40;&#41; → LLM 请求"]

    LLM --> ACT["act&#40;tool_call&#41;"]
    ACT --> EXEC["tool.execute&#40;&#41;"]
    EXEC --> AT1
    AT1 --> AT2
    AT1 --> AT3

    style BL fill:#f0e8ff
    style AT fill:#e8f8f0
```

### 内置回调一览

| 回调                        | 类型       | 触发条件                                 | 行为                                                                     |
| --------------------------- | ---------- | ---------------------------------------- | ------------------------------------------------------------------------ |
| `StrategyInjectionCallback` | before_llm | 每轮 LLM 请求                            | 按 `agent_name` 注入策略规则到 instructions（不包标签，60 秒缓存）       |
| `MemoryInjectionCallback`   | before_llm | 每轮 LLM 请求                            | 以最近一条 user 消息为 query 检索历史记忆，命中则追加 system instruction |
| `ContextOptimizer`          | before_llm | 每轮 LLM 请求                            | 统计 token，超阈值时做压缩/摘要                                          |
| `SearchCompressor`          | after_tool | 工具名 == `web_search` 且结果长度 ≥ 2000 | 切片后向量检索，压缩为 top-3 相关片段                                    |

### 回调顺序的重要性

`src/app/builder.rs` 的 `Callbacks::decorate` 按固定顺序注册（注册顺序即执行顺序）：

```rust
// 先注册策略注入（指令）→ 它先跑；按当前 agent 名构造，规则落进正确的桶。
agent = agent.with_before_llm_callbacks(strategy_callback_for(agent.name()));
// 再注册记忆注入（参考）。
agent = agent.with_before_llm_callbacks(memory_injection.clone());
// 最后注册上下文压缩 → 它最后跑，统计到前两段注入。
agent
    .with_before_llm_callbacks(optimizer.clone())
    .with_after_tool_callbacks(search_compressor.clone())
```

```mermaid
flowchart LR
    subgraph WRONG["❌ 顺序错误"]
        W1["ContextOptimizer<br/>统计 token&#40;不含记忆&#41;"] --> W2["压缩 / 摘要"]
        W2 --> W3["MemoryInjectionCallback<br/>追加记忆文本"]
        W3 --> W4["最终 token 超出预期阈值"]
    end

    subgraph RIGHT["✅ 顺序正确"]
        R1["MemoryInjectionCallback<br/>追加记忆文本"] --> R2["ContextOptimizer<br/>统计 token&#40;含记忆&#41;"]
        R2 --> R3["压缩 / 摘要"]
        R3 --> R4["最终 token 受控"]
    end

    style WRONG fill:#ffe8ec
    style RIGHT fill:#e8f8f0
```

原因：策略规则与记忆都会往 `instructions` 里追加文本，若先做上下文优化再注入，注入的内容不会被计入优化时的 token 统计，可能导致真实请求体超出预期阈值。策略排在记忆之前，则是因为**指令应先于参考**出现——模型先看到"该怎么做"，再看到"别人怎么做过"。

### 工具审批：`requires_confirmation` + 终端交互

审批不再走 `before_tool` 回调，而是**由工具自己声明**是否需要确认：

```rust
fn requires_confirmation(&self) -> bool {
    true   // 只有会改变外部状态的工具才覆写为 true
}
```

`Tool` trait 的默认值是 `false`——只读工具（calculator、web_search、read_file…）
不需要用户点头，否则终端会变成点不完的弹窗。

会改变外部状态的工具覆写为 `true`：`delete_file`、`execute_python`、`bash_tool`、`upload_file`。

```mermaid
flowchart TD
    A["act_all: tool_call = delete_file"] --> B{"tool.requires_confirmation&#40;&#41;?"}
    B -->|no| Z["直接执行"]
    B -->|yes| C["记 ToolCall 事件<br/>add_pending_tool_call&#40;确认文案&#41;"]
    C --> D["回合挂起<br/>AgentStatus::PendingConfirmation"]
    D --> E["终端打印确认文案<br/>用户 y/n"]
    E --> F{"用户选择"}
    F -->|"y"| G["写入 state&#91;'tool_confirmations'&#93;<br/>重新进入 agent 循环"]
    F -->|"n"| H["ToolResult&#40;Error,<br/>'Tool execution was rejected by user.'&#93;"]

    style G fill:#e8f8f0
    style H fill:#ffe8ec
```

用户拒绝时，模型看到的是一条 `ToolResult` 错误文案，而不是崩溃——
它可以据此调整策略（比如改用别的工具或直接向用户解释）。

**为什么不用 `before_tool` 回调**：审批是**工具自身的属性**，不是横切能力。
回调机制适合"每个工具都要经过的加工"（如压缩结果），而"这个工具危不危险"
是工具自己的事，写成 trait 方法比再引入一个回调点更直接，也少一层间接。
