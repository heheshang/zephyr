# Agent 运行主流程

### 1. 入口与上下文准备

```mermaid
flowchart TD
    START(["agent.run::&lt;T&gt;()"]) --> GET["session_manager.get_or_create(session_id)"]
    GET --> CTX["ExecutionContext::new&#40;session&#41;<br/>execution_id = uuid v4<br/>current_step = 0"]
    CTX --> EVT{"user_prompt 非空?"}
    EVT -->|yes| ADDEVT["追加 AgentEvent&#40;author=user, Message&#41;"]
    EVT -->|no| CONF
    ADDEVT --> CONF{"tool_confirmations 非空?"}
    CONF -->|yes| SETSTATE["session.state&#91;'tool_confirmations'&#93; = JSON"]
    CONF -->|no| LOOP
    SETSTATE --> LOOP["进入主循环"]

    style START fill:#e8f4ff
    style LOOP fill:#fff4e6
```

`Session` 承载三类数据：

| 字段                                       | 用途                                                                  |
| ------------------------------------------ | --------------------------------------------------------------------- |
| `events: Vec<AgentEvent>`                  | 完整对话/工具历史，是 LLM 请求的唯一来源                              |
| `state: HashMap<String, Value>`            | 扩展状态：`tool_confirmations`、`context_summary`、`last_summary_idx` |
| `pending_tool_calls: Vec<PendingToolCall>` | 等待人工确认的工具调用                                                |

### 2. 主循环

```mermaid
flowchart TD
    LOOP{{"loop"}} --> CANCEL{"context.cancelled?"}
    CANCEL -->|yes| BAIL3["bail! 'agent run cancelled'"]
    CANCEL -->|no| GUARD{"current_step >= max_steps?"}
    GUARD -->|yes| BAIL["bail! 'exceeded max steps'"]
    GUARD -->|no| STEP["step&#40;&client, &mut context&#41;<br/>select! 取消信号"]

    STEP --> RES{"StepResult"}
    RES -->|"Final(s)"| PARSE{"has_final_answer_tool?"}
    PARSE -->|yes| JSON["s 作为 JSON 解析"]
    PARSE -->|no| TEXT["s 作为 String"]
    JSON --> SAVE1["session_manager.save&#40;session&#41;"]
    TEXT --> SAVE1
    SAVE1 --> RETC["return AgentResult&#40;output, Complete&#41;"]

    RES -->|"Continue"| INC["current_step += 1"]
    INC --> REPLAN{"replan_requested?"}
    REPLAN -->|yes| DROP["清空 assistant/tool 轨迹<br/>保留 user 消息<br/>current_step = 0"]
    DROP --> LOOP
    REPLAN -->|no| PEND{"pending_tool_calls 非空?"}
    PEND -->|yes| SAVE2["session_manager.save&#40;session&#41;"]
    SAVE2 --> RETP["return AgentResult&#40;None, PendingConfirmation&#41;"]
    PEND -->|no| TRF{"transfer_to 有值?"}
    TRF -->|yes| TRFC{"transfer_count >= MAX_TRANSFERS?"}
    TRFC -->|yes| BAIL2["bail! 'transfer exceeded max'"]
    TRFC -->|no| TRFH["找目标 agent<br/>current_step = 0<br/>save&#40;session&#41;<br/>递归 run_in_context"]
    TRF -->|no| LOOP

    style BAIL fill:#ffe8ec
    style BAIL2 fill:#ffe8ec
    style BAIL3 fill:#ffe8ec
    style RETC fill:#e8f8f0
    style RETP fill:#fff4e6
    style TRFH fill:#f0e8ff
    style DROP fill:#f0e8ff
```

> **重规划优先于审批，审批优先于转移**：`replan_requested` 先清空错误思路；同一步里既请求了危险工具又请求了 transfer 时，先处理审批，否则 pending 会留在错误的 agent 上。取消检查在循环顶部与 `step` 的 `select!` 中各做一次，确保 LLM/工具等待也能被中止。

```mermaid
stateDiagram-v2
    [*] --> Idle: run&#40;&#41; 进入
    Idle --> Running: step&#40;&#41;
    Running --> Idle: StepResult 继续
    Running --> Completed: StepResult 终局
    Running --> AwaitingApproval: 产生 pending_tool_calls
    AwaitingApproval --> Running: 下次 run&#40;&#41; 携带 ToolConfirmation
    Idle --> Failed: 超过 max_steps / LLM 错误
    Running --> Failed: LLM 错误 / 空响应
    Running --> Canceled: Cancellation
    Completed --> [*]
    Failed --> [*]
    Canceled --> [*]

    note right of AwaitingApproval
        AgentStatus 为 PendingConfirmation
        output = None
        session 已 save
    end note
```

### 3. 单步决策树

```mermaid
flowchart TD
    A["prepare_llm_request&#40;&#41;"] --> B{"pending_tool_calls 非空<br/>且 state 有 tool_confirmations?"}
    B -->|yes| PC["process_confirmations&#40;&#41;"]
    PC --> PC1["approved → 按（可被修改的）参数执行工具"]
    PC --> PC2["rejected → ToolResult&#40;Error, reason&#41;"]
    PC --> PC3["无对应确认 → ToolResult&#40;Error&#41;"]
    PC1 --> PCE["写入 tool 事件<br/>清空 pending_tool_calls 与 state"]
    PC2 --> PCE
    PC3 --> PCE
    B -->|no| D

    D["tool_choice = has_final_answer ? Required : Auto"] --> E["contents = session.events 摊平"]
    E --> F["LlmRequest::new&#40;instructions, contents&#41;"]
    F --> G["before_llm_callbacks 顺序执行"]
    G --> G1["① MemoryInjectionCallback<br/>注入历史经验"]
    G1 --> G2["② ContextOptimizer<br/>压缩 / 摘要上下文"]
    G2 --> H["think&#40;&#41; → LLM 请求"]

    H --> I{"响应类型"}
    I -->|"有 tool_calls"| J["act_all&#40;&#41;"]
    I -->|"仅 content"| K["记 assistant 事件"]
    I -->|"空响应"| L["bail! 'Empty response from model'"]

    K --> K1{"has_final_answer_tool?"}
    K1 -->|yes| M["StepResult::Continue"]
    K1 -->|no| N["StepResult::Final&#40;content&#41;"]

    J --> J1{"每个 tool_call"}
    J1 --> J2["工具不存在?"]
    J2 -->|yes| J3["ToolResult&#40;Error, unknown tool&#41;"]
    J2 -->|no| J4{"requires_confirmation&#40;&#41;?"}
    J4 -->|yes| J5["记 ToolCall 事件<br/>add_pending_tool_call<br/>→ 挂起"]
    J4 -->|no| J9["tool.execute&#40;args, ctx&#41;"]
    J9 --> J10["after_tool_callbacks"]
    J10 --> J11["SearchCompressor<br/>web_search 结果 ≥2000 字符 → top3"]
    J11 --> J3E["记 ToolResult 事件"]
    J3 --> J3E
    J5 --> O
    J3E --> O

    O{"final_answer_output&#40;&#41;<br/>在本回合事件里倒序找<br/>final_answer 的成功结果"} -->|yes| P["StepResult::Final&#40;json&#41;"]
    O -->|no| Q["StepResult::Continue"]

    style L fill:#ffe8ec
    style P fill:#e8f8f0
    style J5 fill:#fff4e6
```

### 4. 工具执行细节（`act.rs`）

```mermaid
flowchart TD
    T0["act_all&#40;&tool_calls&#41;"] --> T1{"ChatCompletionMessageToolCalls"}
    T1 -->|"Function"| T2{"tool.requires_confirmation&#40;&#41;"}
    T1 -->|"Custom"| TC["记 ToolResult&#40;Error,<br/>'Custom tool call not implemented'&#41;"]

    T2 -->|true| TP["记 AgentEvent&#40;assistant, ToolCall&#41;<br/>+ add_pending_tool_call&#40;确认文案&#41;<br/>continue 下一个"]
    T2 -->|false| TA["act&#40;tool_call, ctx&#41;"]

    TA --> TA1["记 AgentEvent&#40;assistant, ToolCall&#41;"]
    TA1 --> TA5["execute_tool&#40;name, args_json, ctx&#41;<br/>找不到工具 → Error 文案"]
    TA5 --> TA6["按 Ok/Err 映射为 Success/Error"]
    TA6 --> TA7["after_tool_callbacks 逐个调用<br/>任一返回 Some 即短路"]
    TA7 --> TA8{"短路?"}
    TA8 -->|yes| TA9["用回调结果替换原结果"]
    TA8 -->|no| TA10["保留原结果"]
    TA9 --> TA11["记 AgentEvent&#40;agent, ToolResult&#41;"]
    TA10 --> TA11
    TC --> TA11

    style TP fill:#fff4e6
    style TA7 fill:#f0e8ff
```

### 5. 工具确认的两阶段协议

这是 Agent 支持"人工介入"的核心机制，跨越两次 `run()` 调用：

```mermaid
sequenceDiagram
    autonumber
    participant U as 用户/宿主应用
    participant A as Agent
    participant L as LLM
    participant T as Tool
    participant S as SessionManager

    Note over A,S: ——— 第 1 次 run() ———

    U->>A: run(prompt, session_id, None)
    A->>S: get_or_create(session_id)
    S-->>A: Session
    A->>L: think() → 请求 delete_file
    L-->>A: tool_calls[delete_file]
    A->>A: requires_confirmation&#40;&#41; == true
    A->>A: 记 Event&#40;assistant, ToolCall&#41;
    A->>A: session.add_pending_tool_call&#40;确认文案&#41;
    A->>S: save(session)
    A-->>U: AgentResult &#40;output=None,<br/>status=PendingConfirmation&#41;

    Note over U,S: ——— 宿主弹出确认框，收集决定 ———

    U->>A: run(prompt, session_id,<br/>Some&#40;vec&#91;ToolConfirmation&#93;&#41;&#41;)
    A->>S: get_or_create(session_id) → 同一 Session
    A->>A: state&#91;'tool_confirmations'&#93; = JSON
    A->>A: prepare_llm_request&#40;&#41;
    A->>A: 检测 pending_tool_calls + state
    A->>A: process_confirmations&#40;&#41;

    alt approved = true
        A->>T: execute&#40;可能已被 modified_arguments 改写的参数&#41;
        T-->>A: 执行结果
        A->>A: 记 ToolResult&#40;Success&#41;
    else approved = false
        A->>A: 记 ToolResult&#40;Error, reason&#41;
    end

    A->>A: 清空 pending_tool_calls 与 state
    A->>L: think() 继续下一步
    L-->>A: 后续响应
    A->>S: save(session)
    A-->>U: AgentResult &#40;output, Complete&#41;
```

`ToolConfirmation.modified_arguments` 允许审批者在批准的同时**修改工具参数**（如把 `delete_file` 的路径改掉）。

```mermaid
flowchart LR
    subgraph P1["第 1 次 run&#40;&#41;"]
        A1["LLM 请求 delete_file"] --> A2["requires_confirmation == true"]
        A2 --> A3["记 ToolCall 事件"]
        A3 --> A4["add_pending_tool_call"]
        A4 --> A5["step → Continue"]
        A5 --> A6["save&#40;session&#41;"]
        A6 --> A7["返回 PendingConfirmation"]
    end

    subgraph HOST["宿主应用"]
        H1["展示 confirmation_message"]
        H2["收集 approved / reason /<br/>modified_arguments"]
    end

    subgraph P2["第 2 次 run&#40;&#41;"]
        B1["run&#40;..., Some&#40;confirmations&#41;&#41;"]
        B1 --> B2["state&#91;'tool_confirmations'&#93;"]
        B2 --> B3["process_confirmations"]
        B3 --> B4{"approved?"}
        B4 -->|yes| B5["执行工具&#40;用改写后的参数&#41;"]
        B4 -->|no| B6["ToolResult&#40;Error, reason&#41;"]
        B5 --> B7["继续 think"]
        B6 --> B7
    end

    A7 --> H1 --> H2 --> B1

    style A7 fill:#fff4e6
    style B4 fill:#f0e8ff
```

### 6. Agent 节点流转（转移 / 重规划 / 取消）

Agent 树是启动时固定的静态结构；运行时的「当前执行节点」由三类信号切换：
`reflection` 触发的重规划、`transfer_to_agent` 触发的交接、以及取消信号。

```mermaid
stateDiagram-v2
    [*] --> Running
    Running --> Running: think → act
    Running --> Replan: reflection.need_replan
    Replan --> Running: 清空 assistant/tool 轨迹，保留 user 消息
    Running --> AwaitingApproval: 危险工具 requires_confirmation
    AwaitingApproval --> Running: 审批结果写回 session.state
    Running --> Transfer: transfer_to_agent
    Transfer --> Running: 目标 agent 接手（同一会话）
    Running --> Complete: final_answer / 纯文本回答
    Running --> Canceled: Cancellation 信号
    Running --> Failed: 超过 max_steps 或 MAX_TRANSFERS
    Complete --> [*]
    Canceled --> [*]
    Failed --> [*]
```

**可转移目标**由树结构计算，不是任意 agent 名：

```mermaid
flowchart LR
    CUR["当前 agent"] --> CHILD["子 agent"]
    CUR --> PARENT["父 agent"]
    CUR --> SIB["兄弟 agent"]
    CUR --> SELF["自己（用于回退）"]
```

关键约束（对应 `runtime.rs` / `execution.rs`）：

| 行为 | 上限 / 语义 | 代码位置 |
| --- | --- | --- |
| 重规划 | `MAX_REPLANS = 2`；只清空 assistant/tool 轨迹，保留原始 user 请求；**步数预算复位**（被丢弃的步骤是白走的） | `ExecutionContext::replan` |
| 审批 | 优先于转移；待审批时先返回 `PendingConfirmation` | `runtime.rs` 主循环 |
| 转移 | `MAX_TRANSFERS = 8`；目标 = 子 + 父 + 兄弟；会话与事件共享，步数预算按 agent 复位 | `Agent::transfer_targets`、`record_transfer` |
| 取消 | 循环顶部与 `step` 的 `select!` 各检查一次；**取消优先于迟到的成功结果** | `Cancellation` |

> 顺序是「重规划 → 审批 → 转移」：先解决思路问题，再处理用户决策，
> 最后才换执行者。反过来会留下「pending 挂在错误 agent 上」或
> 「换了专家但思路还是错的」两类问题。
