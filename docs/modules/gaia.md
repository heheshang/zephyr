# GAIA 基准评测

`src/bin/gaia.rs` 提供 GAIA（General AI Assistant Assessment）基准的**有工具 / 无工具对照评测**。

### 评测流程

```mermaid
flowchart TD
    START(["gaia_experiment&#40;&#41;"]) --> LOAD["load_gaia_dataset&#40;&#41;<br/>HuggingFace 拉取&#40;需 HF_TOKEN&#41;"]
    LOAD --> DL["download_gaia_dataset_attachments&#40;&#41;<br/>下载附件到本地缓存目录"]
    DL --> STAT["统计: 总题数 / 带附件数 / 带 zip 数"]

    STAT --> G1{{"group 1: 无工具"}}
    G1 --> G1A["JoinSet 并发 spawn 每题"]
    G1A --> G1B["get_semaphore&#40;&#41;.acquire&#40;&#41;<br/>全局并发上限 3"]
    G1B --> G1C["evaluate_gaia_single&#40;problem, model&#41;"]
    G1C --> G1D["evaluate_gaia_single&#40;problem, model&#41;"]
    G1D --> G1E["solve_gaia_problem_with_retry<br/>纯 LLM&#40;JSON Schema 严格模式&#41;<br/>统一重试策略: 只重试可重试错误"]
    G1E --> G1F["summarize&#40;&#41; → GaiaSummary<br/>准确率口径: 失败也留在分母里"]

    STAT --> G2{{"group 2: 带工具"}}
    G2 --> G2A["build_toolbox&#40;&#41; + final_answer"]
    G2A --> G2B["JoinSet 并发 spawn 每题"]
    G2B --> G2C["evaluate_gaia_single_with_tools"]
    G2C --> G2D["solve_problem_with_tools<br/>Agent::run::&lt;GaiaOutput&gt;<br/>完整 ReAct 循环"]
    G2D --> G2E["summarize&#40;&#41; → GaiaSummary<br/>同一套准确率口径"]

    G1F --> OUT
    G2E --> OUT(["对比输出两组准确率"])

    style G1 fill:#f5f5f5
    style G2 fill:#e8f8f0
    style OUT fill:#e8f4ff
```

```mermaid
flowchart LR
    subgraph NOG["无工具组"]
        N1["题目文本"] --> N2["LLM 单次调用<br/>response_format = JsonSchema"]
        N2 --> N3["GaiaOutput&#40;is_solvable,<br/>unsolvable_reason, final_answer&#41;"]
        N3 --> N4["is_correct&#40;prediction, answer&#41;"]
    end

    subgraph WITH["带工具组"]
        W1["题目文本 + 附件路径"] --> W2["Agent::run::&lt;GaiaOutput&gt;"]
        W2 --> W3["ReAct 循环<br/>可用 calculator / web_search /<br/>read_file / unzip_file / MCP"]
        W3 --> W4["final_answer 工具<br/>产出 GaiaOutput"]
        W4 --> W5["is_correct&#40;prediction, answer&#41;"]
    end

    style WITH fill:#e8f8f0
```

两种模式对比输出：

```
Without tools done: 165 evaluated, 3 failed, accuracy = 12.73%
With tools done:    165 evaluated, 1 failed, accuracy = 24.85%
```

### 判分逻辑

```rust
fn is_correct(prediction: &str, answer: &str) -> bool {
    let prediction = prediction.trim();
    !prediction.is_empty() && prediction.to_lowercase() == answer.trim().to_lowercase()
}
```

即去除首尾空白后忽略大小写做全等比较 —— 因此提示词要求模型输出"数字或尽量少的词"。

**空白预测永不算答对**：`trim` 之后为空说明模型根本没答出来，
若先判 `is_empty()` 再比较，`"   "` 会与空答案相等而被算成答对。

### 准确率口径

汇总逻辑在 `src/gaia/report.rs`（纯函数，因此可被测试），由 `bin/gaia.rs` 调用。

**分母是全部被评测的题目，包含执行失败的。**

失败的题目同样消耗了题目预算，也同样没答对 —— 把它们排除在分母之外会让准确率虚高：
10 道题答对 1 道、另有 9 道全部执行失败，按"只算成功的"口径是 100%，按真实口径是 10%。

```rust
pub struct GaiaSummary {
    pub total: usize,    // 被评测的题目总数（含执行失败的）
    pub correct: usize,  // 判定为正确的题目数
    pub errored: usize,  // 执行失败、没拿到判定的题目数
}
```

### 重试策略

GAIA 的求解重试与 LLM 网关**共用** `src/llm/retry.rs` 的策略：
超时、尝试次数（`ZEPHYR_LLM_MAX_ATTEMPTS`）、退避节奏、可重试判定都只有一处。

判定「可重试」时注意两点：

- **5xx 按状态码判断**，不按 body 里的 `type`。async-openai 解析 5xx 时不读
  `type` 字段（它认为服务端错误不保证是 JSON），`api_error.type` 恒为 `None`。
  只看 `type` 的话真实的 5xx 永远判成"不可重试"，网关一次抖动就终结整个回合。
- **解析失败不重试**。模型返回的内容不是合法 JSON 时，重发同一个 prompt
  大概率拿到同一份坏内容，只是白白多花 token 与退避延迟。

### GAIA 输出结构

```mermaid
classDiagram
    class GaiaOutput {
        +bool is_solvable
        +String unsolvable_reason
        +String final_answer
    }

    class GaiaRow {
        +String task_id
        +String question
        +String level
        +String final_answer
        +Option~String~ file_name
        +Option~String~ file_path
    }

    class GaiaEvalResult {
        +String task_id
        +String model
        +bool correct
        +Option~bool~ is_solvable
        +Option~String~ prediction
        +String answer
        +Option~String~ unsolvable_reason
        +Option~String~ error
    }

    GaiaRow --> GaiaOutput : 题目 → 求解结果
    GaiaOutput --> GaiaEvalResult : 转换并判分
```

```rust
#[schemars(deny_unknown_fields)]
pub struct GaiaOutput {
    pub is_solvable: bool,
    pub unsolvable_reason: String,
    pub final_answer: String,
}
```

模型先自评"能否解决"，不可解则给出原因，避免为不可解题强行编造答案。
