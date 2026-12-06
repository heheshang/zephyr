# 工具系统

### `Tool` trait

```rust
#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn parameters(&self) -> serde_json::Value;
    async fn execute(&self, args_json: &str, context: &ExecutionContext) -> anyhow::Result<String>;
    fn requires_confirmation(&self) -> bool { false }   // 默认不需确认
    // 默认实现
    fn confirmation_message_template(&self) -> &str;
    fn get_confirmation_message(&self, arguments: &serde_json::Value) -> String;
    fn definition(&self) -> anyhow::Result<ChatCompletionTools>;
}
```

`requires_confirmation()` **默认返回 `false`**——只读工具（calculator、web_search、
read_file…）不需要用户点头，否则终端会变成点不完的弹窗。
只有会改变外部状态的工具才覆写为 `true`：`delete_file`、`execute_python`、
`bash_tool`、`upload_file`。

`definition()` 把 `name` / `description` / `parameters` 打包成 OpenAI 的 `tools` 数组元素；`parameters()` 通常由 `schemars::schema_for!(Args)` 自动生成，无需手写 JSON。

```mermaid
flowchart LR
    subgraph T["Tool 实现"]
        T1["name&#40;&#41;"]
        T2["description&#40;&#41;"]
        T3["parameters&#40;&#41;<br/>schema_for!&#40;Args&#41;"]
        T4["execute&#40;args_json, ctx&#41;"]
        T5["requires_confirmation&#40;&#41;"]
    end

    T1 --> D["definition&#40;&#41;"]
    T2 --> D
    T3 --> D
    D --> DEF["ChatCompletionTools::Function<br/>&#123;name, description, parameters&#125;"]
    DEF --> TOOLS["Agent::tool_definitions&#40;&#41;<br/>→ LLM 的 tools 数组"]

    style T fill:#e8f8f0
    style DEF fill:#f0e8ff
```

### 内置工具清单

| 工具名              | 类型   | 说明                                                                                                 |
| ------------------- | ------ | ---------------------------------------------------------------------------------------------------- |
| `calculator`        | 内置   | 表达式求值                                                                                           |
| `web_search`        | 内置   | Tavily 联网搜索，返回原始文本                                                                        |
| `read_file`         | 内置   | 读取文件，自动识别 txt / csv / spreadsheet / image                                                   |
| `list_files`        | 内置   | 列目录                                                                                               |
| `delete_file`       | 内置   | 删除文件（`requires_confirmation() == true`，走挂起-审批协议）                                       |
| `unzip_file`        | 内置   | 解压 zip                                                                                             |
| `read_media`        | 内置   | 读取 PDF / 图片 / 音频                                                                               |
| `create_tasks`      | 内置   | 维护任务清单（规划）                                                                                 |
| `reflection`        | 内置   | 写下问题分析并声明是否需要重新规划                                                                   |
| `recall_memory`     | 内置   | 工具式记忆检索（与自动注入互补）                                                                     |
| `search_knowledge`  | 可选   | 文档知识库语义检索，返回带来源的原文片段                                                             |
| `add_knowledge`     | 可选   | 把文档写入知识库（切片 + 向量 + 落库）                                                               |
| `final_answer`      | 需显式 | 输出结构化答案（`FinalAnswerTool<T>`）；存在时 `tool_choice` 强制 `Required`。**终端助手不装此工具** |
| `github_stars`      | 内置   | 精确查询 GitHub 仓库 Star 数                                                                         |
| `execute_python`    | 可选   | 沙箱内执行 Python（需 `CODE_EXECUTION=podman` 或 `docker`）                                          |
| `bash_tool`         | 可选   | 沙箱内执行 Shell 命令                                                                                |
| `upload_file`       | 可选   | 上传文件到沙箱（需 `UPLOAD_ROOT`）                                                                   |
| `transfer_to_agent` | 动态   | 请求把控制权交给其他 Agent（按 Agent 树每步生成）                                                    |
| `<MCP 工具>`        | 动态   | 由 MCP Server `list_tools()` 动态注册                                                                |

工具按来源分三类，**对 Agent 完全一致**——都只有 name / description / parameters / execute：

```mermaid
flowchart LR
    subgraph SRC["来源"]
        S1["内置工具<br/>src/tool/"]
        S2["沙箱工具<br/>src/tool/code/"]
        S3["MCP 工具<br/>src/tool/mcp/"]
        S4["Agent 工具<br/>src/tool/agent_tool.rs"]
    end
    SRC --> BOX["ToolBox<br/>具名类型（HashMap 内建）"]
    BOX --> LLM["tools 数组 → LLM"]
```

### `final_answer` 的特殊地位

`final_answer` 是框架的"终局信号"：

- 工具箱中存在它 → `tool_choice = Required`，模型**必须**调用某个工具（不能直接输出文本）
- 一旦 `final_answer` 工具执行成功 → `final_answer_output()` 在**本回合**的事件里倒序找到它 → `StepResult::Final`
- 有该工具时，最终输出按 JSON 解析为 `T`（如 `TextAnswer { text }` 或 `GaiaOutput`）；否则纯文本包装为 `String`

> **为什么只在本回合的事件里找**
>
> 会话事件是**跨回合累积**的（`Session::events` 一直追加）。
> 若在整个事件流里找，第 2 回合模型还没回答就会命中第 1 回合的旧结果——
> 表现为「刚提问就吐出上一题的答案」。
> 回合边界由 `execution_id` 标记：`begin_turn()` 换新的 id，
> 事件按 id 归属回合。

> **它不在 `build_basic_toolbox()` 里**。`FinalAnswerTool<T>` 是**泛型**的：
> `T` 决定 schema 与解析目标，`T: Serialize + DeserializeOwned + JsonSchema`。
> 框架无法替调用方猜一个 `T`，因此由使用者显式插入——
> `src/bin/gaia.rs` 插 `FinalAnswerTool::<GaiaOutput>`，
> 示例插 `FinalAnswerTool::<TextAnswer>`。
>
> **终端助手刻意不插**：终端要的是自然语言 Markdown 回答，
> 而 `final_answer` 会强制模型把答案包成 `{"text": "..."}`。
> 不插它，`tool_choice` 就是 `Auto`，模型可以直接输出文本。

```mermaid
flowchart TD
    A["工具箱"] --> B{"contains_key&#40;'final_answer'&#41;?"}
    B -->|yes| C["tool_choice = Required<br/>模型必须调用工具"]
    B -->|no| D["tool_choice = Auto<br/>模型可直接输出文本"]

    C --> E["final_answer 执行成功"]
    E --> F["final_answer_output&#40;&#41;<br/>在本回合事件里倒序找成功结果"]
    F --> G["StepResult::Final&#40;json&#41;"]
    G --> H["serde_json::from_value::&lt;T&gt;&#40;&#41;<br/>→ AgentResult.output"]

    D --> I["模型输出纯 content"]
    I --> J["StepResult::Final&#40;content&#41;"]
    J --> H

    style C fill:#fff4e6
    style G fill:#e8f8f0
```

### `build_toolbox()` 组装流程

```mermaid
flowchart TD
    A(["build_toolbox&#40;&#41;"]) --> B["build_basic_toolbox&#40;&#41;"]
    B --> B1["calculator, web_search, unzip_file,<br/>list_files, delete_file, read_file,<br/>read_media, create_tasks, reflection"]
    B1 --> C["McpClient::connect&#40;&#41;"]
    C --> C1["cargo run --quiet --bin wikipedia_mcp_server<br/>&#40;stdin/stdout 子进程&#41;"]
    C1 --> C2["mcp_client.list_tools&#40;&#41;"]
    C2 --> C3["每个 Tool 包成 McpTool"]
    C3 --> D["按 name&#40;&#41; 收进 ToolBox<br/>（具名类型，键取自 tool.name&#40;&#41;）"]
    B1 --> D

    style C fill:#f0e8ff
    style D fill:#e8f8f0
```

`build_basic_toolbox()` 只装本地工具，**不依赖 MCP**——`src/app/builder.rs` 在 MCP 启动失败时回退到它，保证对话能力不受影响。

沙箱工具走另一条路：`register_code_tools(&mut toolbox)` 在 `CODE_EXECUTION=podman` 或 `docker` 时启动容器并插入 `execute_python` / `bash_tool` / `upload_file`，同时返回一段描述沙箱能力的系统提示文本。

`src/app/builder.rs` 在 `build_toolbox()` 之后按 Agent 角色挂载依赖外部状态的工具：

| 工具               | 挂载位置               | 依赖                        |
| ------------------ | ---------------------- | --------------------------- |
| `recall_memory`    | 全部 4 个 agent        | `Arc<TaskMemoryManager>`    |
| `search_knowledge` | assistant + researcher | `Arc<KnowledgeBaseManager>` |
| `add_knowledge`    | 仅 assistant           | `Arc<KnowledgeBaseManager>` |

> **`final_answer` 不在终端工具箱里**。它是**结构化输出**工具
> （`FinalAnswerTool<T>`，泛型参数是答案类型），主要用于 GAIA 评测
> （`GaiaOutput`）与示例（`TextAnswer`）。终端助手的答案直接取模型的
> `content` 文本，因此终端走的是 `tool_choice = Auto` 而非 `Required`——
> 这正是终端能自然输出 Markdown 回答、而不是被迫包一层 JSON 的原因。

知识库工具同理，依赖 `Arc<KnowledgeBaseManager>`，由 `add_knowledge_tools()` 按 Agent 角色分别挂载：

| Agent        | 挂载的知识库工具                     | 理由                                          |
| ------------ | ------------------------------------ | --------------------------------------------- |
| assistant    | `search_knowledge` + `add_knowledge` | 根助手负责统一管理资料，避免多 Agent 重复写入 |
| researcher   | `search_knowledge`                   | 负责查资料的专家，只读                        |
| math / coder | 无                                   | 与资料检索无关                                |

### MCP 动态工具

```mermaid
sequenceDiagram
    autonumber
    participant A as Agent
    participant L as LLM
    participant MT as McpTool
    participant MC as McpClient
    participant S as wikipedia_mcp_server

    A->>A: build_toolbox&#40;&#41; → McpClient::connect&#40;&#41;
    A->>MC: spawn 子进程
    MC->>S: rmcp 握手
    A->>MC: list_tools&#40;&#41;
    MC->>S: tools/list
    S-->>MC: Tool 列表
    MC-->>A: Vec of rmcp Tool
    A->>A: 每个包成 McpTool 放进 ToolBox

    Note over A,S: ——— 运行期 ———

    A->>L: think&#40;&#41;，tools 含 MCP 工具
    L-->>A: tool_calls&#40;get_wikipedia_page&#41;
    A->>MT: McpTool::execute&#40;args_json, ctx&#41;
    MT->>MC: call_tool&#40;name, arguments&#41;
    MC->>S: tools/call
    S-->>MC: content 内容块
    MC->>MC: 过滤 text 块并 join&#40;'\\n'&#41;
    MC-->>MT: String
    MT-->>A: 工具结果字符串
    A->>A: 记 ToolResult 事件
```
