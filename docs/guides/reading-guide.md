# 代码阅读路线

第一次读这个项目，按下面的顺序最容易建立整体认知。每个阶段都对应一组"必须读懂的文件"。

```mermaid
flowchart LR
    S1["① 骨架<br/>5 个文件"]
    S2["② 数据模型<br/>3 个文件"]
    S3["③ 单步流程<br/>4 个文件"]
    S4["④ 扩展点<br/>2 个文件"]
    S5["⑤ 能力模块<br/>按需"]
    S6["⑥ 采集层<br/>5 个文件"]
    S7["⑦ 进化引擎<br/>9 个文件"]
    S1 --> S2 --> S3 --> S4 --> S5
    S5 --> S6 --> S7

    style S1 fill:#e8f4ff
    style S2 fill:#e8f8f0
    style S3 fill:#fff4e6
    style S4 fill:#f0e8ff
    style S5 fill:#f5f5f5
    style S6 fill:#eef7ee
    style S7 fill:#fdf0e6
```

### 阶段 ① 骨架：先看清"一次 run 做了什么"

| 顺序 | 文件                                 | 读它是为了知道                                 |
| ---- | ------------------------------------ | ---------------------------------------------- |
| 1    | `src/main.rs` + `src/app/builder.rs` | 进程生命周期、依赖怎么装配、Agent 怎么被配置   |
| 2    | `src/agent/runtime.rs`               | 主循环长什么样、取消/重规划/转移的优先级       |
| 3    | `src/agent/runtime/step.rs`          | 一步 = 准备请求 → 调 LLM → 执行工具 → 判定终局 |
| 4    | `src/agent/model.rs`                 | `Agent` 有哪些字段、回调怎么注册、请求怎么准备 |
| 5    | `src/agent/runtime/think.rs`         | 请求长什么样、超时/重试、流式聚合与失败回退    |

> 读完这 5 个文件，就应该能画出"一次 `run()` 的完整流程图"。

### 阶段 ② 数据模型：把概念对应到类型

| 顺序 | 文件                   | 读它是为了知道                                                   |
| ---- | ---------------------- | ---------------------------------------------------------------- |
| 6    | `src/conversation.rs`  | `AgentEvent` / `ContentItem` 三种内容如何组织历史                |
| 7    | `src/session/model.rs` | `Session` 三块数据（events / state / pending_tool_calls）        |
| 8    | `src/execution.rs`     | `ExecutionContext` 与 `Session` 的区别（前者是单次执行的临时态） |

### 阶段 ③ 单步流程：把工具与确认机制吃透

| 顺序 | 文件                               | 读它是为了知道                                |
| ---- | ---------------------------------- | --------------------------------------------- |
| 9    | `src/agent/runtime/act.rs`         | 工具怎么执行、回调怎么短路、确认怎么挂起      |
| 10   | `src/tool.rs`                      | `Tool` trait 契约、`build_toolbox()` 装配逻辑 |
| 11   | `src/session/tool_confirmation.rs` | 审批数据结构和两阶段恢复协议                  |
| 12   | `src/llm/llm_request.rs`           | 事件如何翻译成 OpenAI 的 `messages`           |

### 阶段 ④ 扩展点：理解框架的"可插拔"设计

| 顺序 | 文件                                        | 读它是为了知道          |
| ---- | ------------------------------------------- | ----------------------- |
| 13   | `src/agent/callback/before_llm_callback.rs` | 回调 trait 的签名与语义 |
| 14   | `src/agent/callback/after_tool_callback.rs` | 同上                    |

### 阶段 ⑤ 能力模块：按兴趣深入

| 方向     | 文件                                                          | 亮点                                     |
| -------- | ------------------------------------------------------------- | ---------------------------------------- |
| 记忆     | `src/memory/memory_manager.rs`                                | 提取 → embedding → 查重 → 存储的完整链路 |
| 上下文   | `src/agent/callback/before_llm_callback/context_optimizer.rs` | token 预算管理三种手段                   |
| 检索     | `src/knowledge/knowledge_base.rs`                             | 向量 + BM25 混合检索与 RRF 融合          |
| 评测     | `src/gaia/`                                                   | 有/无工具对照实验                        |
| MCP      | `src/tool/mcp/client.rs`                                      | 子进程 stdio 协议                        |
| 沙箱     | `src/sandbox/podman.rs` + `bridge.rs`                         | 容器隔离 + 宿主工具回调                  |
| 多智能体 | `src/multi_agent/workflow/`                                   | 串行 / 并行 / 循环三种编排               |
| 技能     | `src/skill.rs`                                                | 只注入 name/description 的渐进式披露     |
| A2A      | `src/a2a/{types,card,jsonrpc}.rs`                             | 协议数据模型 + 自描述清单 + RPC 信封     |
| 终端组装 | `src/app/builder.rs` + `src/agent/tree.rs`                    | 依赖装配顺序 + Agent 树的组树校验        |
| 可观测   | `src/eval/{genai,transcript,telemetry}.rs`                    | span 树构造 + 事件流重建 + 幂等关闭      |

> `src/search/vector_search.rs` 是**无索引的暴力检索**（全量算余弦），
> 用于演示 RAG 管线；知识库走的是 `src/knowledge/` 的 sqlite-vec 近似最近邻。

### 阶段 ⑥ 评估采集层：理解"运行时只记录"的边界

| 顺序 | 文件                        | 读它是为了知道                             |
| ---- | --------------------------- | ------------------------------------------ |
| 16   | `src/eval/mod.rs`           | 采集层的对外接口：`Evaluator` 暴露了什么   |
| 17   | `src/eval/transcript.rs`    | Transcript 怎么从 `AgentEvent` 重建        |
| 18   | `src/eval/genai.rs`         | GenAI 语义约定的属性名与 span 层级约束     |
| 19   | `src/eval/telemetry.rs`     | OTLP exporter 怎么装配、为什么关闭必须幂等 |
| 20   | `src/eval/observer/otel.rs` | `AgentObserver` 契约怎么落到 OTel span 树  |

> 读完这 5 个文件，就应该能画出"一次运行如何变成 span 树与 JSONL 行"的流程图，
> 并说清楚为什么内容回填发生在回合结束之后。

### 阶段 ⑦ 进化引擎：理解「证据 → 候选 → 回放 → 判定」

| 顺序 | 文件                          | 读它是为了知道                               |
| ---- | ----------------------------- | -------------------------------------------- |
| 21   | `src/evolution/genome.rs`     | 基因组如何从基线树捕获、校验与全维度派生     |
| 22   | `src/evolution/metrics.rs`    | 工具/链路/回答/延迟/token/成本如何计算与聚合 |
| 23   | `src/evolution/candidate.rs`  | 候选从哪来；工具归属与“至少两条失败证据”规则 |
| 24   | `src/evolution/experiment.rs` | 回放为什么必须独立会话、固定温度、整树派生   |
| 25   | `src/evolution/gate.rs`       | 多目标门槛 + 目标用例守卫 + McNemar          |
| 26   | `src/evolution/holdout.rs`    | 隐藏测试集：提案者看不到失败证据仍参与判分   |
| 27   | `src/evolution/isolation.rs`  | 评估期工具白名单：危险工具物理不可用         |
| 28   | `src/evolution/budget.rs`     | 单轮 token 预算；超限跳过候选并显式报告      |
| 29   | `src/evolution/curriculum.rs` | 课程排序（tier → 失败率 → `case_id`）        |

> 判定逻辑只有两份**同源**实现：Rust 的 `gate.rs` 负责编排，Python 的
> `eval/promotion_gate.py` 负责三档判定；LLM Judge 只评回答语义，不决定是否提升。

### 容易踩坑的三个点

```mermaid
flowchart TD
    P1["① 压缩规则表的键<br/>必须等于真实 Tool.name&#40;&#41;<br/>写错则规则永不命中"]
    P2["② 审批结果跨调用传递<br/>run&#40;&#41; 需显式传 confirmations<br/>或直接写 session.state"]
    P3["③ transfer 走动态工具<br/>think&#40;&#41; 必须用 request.tools<br/>不能重新取 tool_definitions"]

    style P1 fill:#fff4e6
    style P2 fill:#fff4e6
    style P3 fill:#fff4e6
```

补充说明：

- **①** `ContextOptimizer` 的压缩规则表以**工具名**为键。历史上表里写的是 `tavily_search` / `search_web` / `create_file`——都不是真实工具名（真实的是 `web_search`），于是**压缩从未真正发生过**，而且没有任何报错。现在由 `compaction_rule_keys_match_real_tool_names` 测试锁住这条不变量。
- **②** `prepare_llm_request` 检测的是 `session.pending_tool_calls` + `session.state["tool_confirmations"]` 的组合。通过 `Agent::run(prompt, id, Some(confirmations))` 走标准入口，或像 `src/app/turn.rs` 那样用 `set_tool_confirmations()` 写入状态再调 `run_in_context` 都可以。**不要写裸字符串** `"tool_confirmations"`——键名与读写封装集中在 `src/session/tool_confirmation.rs`。
- **③** `think()` 必须用 `llm_request.tools` 而不是 `self.tool_definitions()`，否则动态生成的 `transfer_to_agent` 会被丢掉。
