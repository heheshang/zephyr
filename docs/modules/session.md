# 会话与事件模型

### 核心类型关系图

```mermaid
classDiagram
    class Agent {
        -String name
        -String description
        -String model
        -Vec~String~ instructions
        -Arc~ToolBox~ toolbox
        -usize max_steps
        -Vec~AfterToolCallback~ after_tool_callbacks
        -Vec~BeforeLlmCallback~ before_llm_callbacks
        -Arc~SessionManager~ session_manager
        -SharedObserver observer
        -bool disallow_transfer_to_peers
        +name&#40;&#41; &str
        +description&#40;&#41; &str
        +model&#40;&#41; &str
        +instructions&#40;&#41; &amp;\[String\]
        +toolbox&#40;&#41; &amp;ToolBox
        +max_steps&#40;&#41; usize
        +before_llm_callbacks&#40;&#41; &amp;\[Arc~BeforeLlmCallback~\]
        +after_tool_callbacks&#40;&#41; &amp;\[Arc~AfterToolCallback~\]
        +session_manager&#40;&#41; &amp;Arc~SessionManager~
        +observer&#40;&#41; &amp;SharedObserver
        +run&#40;T&#41;&#40;prompt, session_id, confirmations&#41; AgentResult~T~
        +run_in_context&#40;ctx&#41; AgentResult~Value~
        +prepare_llm_request&#40;ctx&#41; LlmRequest
        +execute_tool&#40;name, args, ctx&#41; &#40;status, content&#41;
        +tool_definitions&#40;&#41; Vec~ChatCompletionTools~
        +transfer_tool_definition&#40;&#41; Option~ChatCompletionTools~
        +transfer_targets&#40;&#41; Vec~Arc~Agent~~
        +find_transfer_target&#40;name&#41; Option~Arc~Agent~~
        +set_sub_agents&#40;subs&#41; Result
        +has_final_answer_tool&#40;&#41; bool
    }
```

> **字段私有化**（阶段 ㉔）：`Agent` 的字段全部私有，只提供只读访问器。
> builder（`with_name` / `with_observer` / …）承载着若干不变量，
> 公开字段会让这些不变量可以被一句话无声打破——
> 例如 `agent.observer = Arc::new(NullObserver::new())` 会让整棵 agent 树的
> span 全部消失，且**编译与测试都不会报错**。

    class ExecutionContext {
        +String execution_id
        +usize current_step
        +usize total_steps
        +Session session
        +Option~String~ transfer_to
        +usize transfer_count
        +Vec~String~ transfer_history
        +bool replan_requested
        +usize replan_count
        +ObserverContext observer
        +String trace_id
        +u64 input_tokens
        +u64 output_tokens
        +String model
        +Option~Cancellation~ cancellation
        +Option~SharedTokenSink~ token_sink
        +new&#40;session&#41; ExecutionContext
        +begin_turn&#40;&#41;
        +turn_events&#40;&#41; Vec~&AgentEvent~
        +record_transfer&#40;from, to&#41; usize
        +last_transfer_target&#40;&#41; Option~str~
        +record_usage&#40;input, output&#41;
        +total_tokens&#40;&#41; u64
        +increment_step&#40;&#41;
        +request_replan&#40;&#41; bool
        +replan&#40;&#41; usize
        +set_trace_id&#40;id&#41;
        +is_streaming&#40;&#41; bool
    }

    class Session {
        +String session_id
        +Option~String~ user_id
        +Vec~AgentEvent~ events
        +State state
        +DateTime created_at
        +DateTime updated_at
        +Vec~PendingToolCall~ pending_tool_calls
        +add_event&#40;event&#41;
        +add_pending_tool_call&#40;call&#41;
    }

    class AgentEvent {
        +String id
        +String execution_id
        +DateTime timestamp
        +String author
        +Vec~ContentItem~ content
    }

    class ContentItem {
        <<enumeration>>
        Message
        ToolCall
        ToolResult
    }

    class Message {
        +String role
        +String content
    }

    class ToolCall {
        +String tool_call_id
        +String name
        +Value arguments
    }

    class ToolResult {
        +String tool_call_id
        +String name
        +ToolResultStatus status
        +String content
    }

    class ToolResultStatus {
        <<enumeration>>
        Success
        Error
    }

    class PendingToolCall {
        +ChatCompletionMessageToolCall tool_call
        +String confirmation_message
    }

    class ToolConfirmation {
        +String tool_call_id
        +Option~String~ reason
        +bool approved
        +Option~ToolArguments~ modified_arguments
    }

    class AgentResult~T~ {
        +Option~T~ output
        +ExecutionContext context
        +AgentStatus status
    }

    class AgentStatus {
        <<enumeration>>
        Complete
        PendingConfirmation
        Error
    }

    class LlmRequest {
        +Vec~String~ instructions
        +Vec~ContentItem~ contents
        +Option~Vec~Box~Tool~~ tools
        +ToolChoice tool_choice
        +append_instruction&#40;String&#41;
        +build_message&#40;&#41; Vec~ChatCompletionRequestMessage~
    }

    class ToolChoice {
        <<enumeration>>
        Auto
        Required
    }

    Agent --> ExecutionContext : 持有
    ExecutionContext --> Session : 持有
    Session --> AgentEvent : 聚合
    Session --> PendingToolCall : 聚合
    AgentEvent --> ContentItem : 聚合
    ContentItem --> Message
    ContentItem --> ToolCall
    ContentItem --> ToolResult
    ToolResult --> ToolResultStatus
    AgentResult~T~ --> ExecutionContext
    AgentResult~T~ --> AgentStatus
    PendingToolCall ..> ToolConfirmation : 由其解除
    Agent --> LlmRequest : 构造
    LlmRequest --> ToolChoice
    Agent --> Tool : 通过 ToolBox
    Agent --> "Arc~Agent~" : sub_agents 强引用 / parent 弱引用
    Agent --> AgentNode : 可作为节点执行

````

### Agent 树的引用关系

`Agent` 之间用 `Arc` 强引用持有子节点、用 `Weak` 弱引用指回父节点，避免引用环导致内存泄漏：

```mermaid
flowchart TD
    ROOT["router (Arc)"] -->|"sub_agents: OnceLock&lt;Vec&lt;Arc&lt;Agent&gt;&gt;&gt;"| A["math (Arc)"]
    ROOT -->|"sub_agents"| B["search (Arc)"]
    A -.->|"parent: OnceLock&lt;Weak&lt;Agent&gt;&gt;"| ROOT
    B -.->|"parent: Weak"| ROOT
    A -.->|"parent: Weak"| B2["sibling 可见"]
````

因为 Rust 必须先有 `Arc<Self>` 才能创建 `Weak<Self>`，树的组装被拆成两步：

```rust
let math = Arc::new(Agent::new(...).with_name("math".into()));
let router = Arc::new(Agent::new(...).with_name("router".into()));
router.set_sub_agents(vec![math])?;
```

`set_sub_agents` 内置的校验：同级重名、已有父节点、整棵树重名、环形引用。任何一项不通过都会整体拒绝，避免留下"挂了一半"的树。

### 事件信封

```rust
pub struct AgentEvent {
    pub id: String,                     // uuid v4
    pub execution_id: String,           // 回合边界标记：每回合一个
    pub timestamp: DateTime<Utc>,
    pub author: String,                 // "user" | "assistant" | "agent" | "tool"
    pub content: Vec<ContentItem>,
}
```

> **`execution_id` = 回合边界**
>
> 会话事件是**跨回合累积**的（`Session::events` 一直追加）。
> `begin_turn()` 每回合换新的 `execution_id`，事件按它归属回合，
> 因此「本回合的事件」= `turn_events()`。
>
> 少了这个边界，两处会静默出错：
>
> - `final_answer_output` 命中上一回合的 `final_answer`——
>   模型还没回答就吐出上一题的答案；
> - JSONL 轨迹把整个会话当成一次运行——
>   `input` 是第一轮的问题，`tools_called` 累积了所有轮次。
>
> ⚠️ 顺序要求：**先 `begin_turn()` 再 `push_user_message()`**。
> 反过来这条用户消息会落在上一回合的 `execution_id` 上，
> 本回合的 transcript 就会丢掉用户输入。

`ContentItem` 是三分联合：

```mermaid
flowchart LR
    CI["ContentItem"] --> M["Message<br/>&#40;role, content&#41;<br/>纯对话"]
    CI --> TC["ToolCall<br/>&#40;tool_call_id, name, arguments&#41;<br/>模型发起调用"]
    CI --> TR["ToolResult<br/>&#40;tool_call_id, name,<br/>status, content&#41;<br/>工具返回<br/>status: Success | Error"]
```

事件流示例：

```
[user]      Message("圆的直径是 10 厘米,面积?")
[assistant] ToolCall{ calculator, {"expr":"3.14*5*5"} }
[agent]     ToolResult{ calculator, Success, "78.5" }
[assistant] ToolCall{ final_answer, {"text":"78.5 平方厘米"} }
[agent]     ToolResult{ final_answer, Success, "{\"text\":\"78.5 平方厘米\"}" }
```

`session.events` 摊平成 `contents` 后由 `LlmRequest::build_message()` 还原成 OpenAI 的 `messages` 数组，**事件模型与 LLM 协议解耦**。

```mermaid
flowchart LR
    E["session.events<br/>Vec&lt;AgentEvent&gt;"] --> F["flat_map content"]
    F --> C["Vec&lt;ContentItem&gt;"]
    C --> BM["LlmRequest::build_message&#40;&#41;"]
    BM --> M1["system message<br/>&#40;每条 instruction 一条&#41;"]
    BM --> M2["user / assistant message"]
    BM --> M3["assistant message<br/>+ tool_calls 数组"]
    BM --> M4["tool message<br/>+ tool_call_id"]

    style E fill:#fff4e6
    style M1 fill:#e8f4ff
    style M4 fill:#e8f8f0
```

### 状态字典

`Session.state` 是一个 `HashMap<String, serde_json::Value>`，框架内部占用这些键：

| 键                   | 写入方             | 含义                  |
| -------------------- | ------------------ | --------------------- |
| `tool_confirmations` | `Agent::run` 入参  | 待处理的审批结果 JSON |
| `context_summary`    | `ContextOptimizer` | 累积摘要全文          |
| `last_summary_idx`   | `ContextOptimizer` | 上次摘要覆盖到的下标  |
