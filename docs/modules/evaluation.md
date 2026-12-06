# 评估与可观测性架构

## 总览

### 核心分工：采集层只做一件事，评判层承担全部智能

这条路线成立的前提是一个清晰的分工判断：

- **Rust 采集层**：忠实地产出 **Transcript**（完整轨迹）和 **Outcome**（环境终态），
  **不内置任何评分逻辑**。
- **外部评估框架**：负责打分、门禁、数据集管理、Badcase 回流。

Grader 的职责是对 Transcript 或 Outcome 打分，而不是让采集层去判断"好不好"。
因此 Rust 侧保持薄而稳定，评分、门禁、数据集管理和 Badcase 回流全部交给外部框架。

```text
┌────────────────────────────────────────────────────────────────────┐
│  第 1 层：Rust 采集（src/eval/）                                  │
│                                                                    │
│  Transcript ──┬── OTLP HTTP ──▶ Langfuse：线上 Judge / Badcase    │
│               └── JSONL ──────▶ DeepEval：CI 门禁 / pass^k        │
└────────────────────────────────────────────────────────────────────┘
```

两个下游消费的是**同一份事实的两种投影**：

| 投影         | 面向谁          | 适合回答的问题                 |
| ------------ | --------------- | ------------------------------ |
| OTLP span 树 | 人 / Langfuse   | "哪里慢？""哪一步错了？"       |
| JSONL 行     | 机器 / DeepEval | "工具调对了吗？""终态对了吗？" |

整体数据流：

```mermaid
flowchart TB
    subgraph RUST["Rust 采集层 src/eval/"]
        RT["Agent runtime"] --> OBS["AgentObserver 契约"]
        OBS --> TR["Transcript<br/>完整轨迹"]
        OBS --> OUT["Outcome<br/>环境终态"]
        TR --> OTLP["OTLP HTTP exporter"]
        OUT --> JSONL[".zephyr/traces/*.jsonl"]
    end
    OTLP --> LF["Langfuse<br/>Judge / Badcase"]
    JSONL --> PY["eval/*.py<br/>确定性指标 / pass^k"]
    PY --> CI["CI 门禁 / 回归"]
    LF -. 失败 trace 固化 .-> PY
```

### 一次回合的采集时序

```mermaid
sequenceDiagram
    autonumber
    participant T as app/turn.rs
    participant A as Agent runtime
    participant O as OTelObserver
    participant E as Evaluator
    participant W as JsonlTraceWriter
    participant X as OTLP exporter

    T->>A: run_in_context(context)
    A->>O: start_agent / start_chat / start_tool
    Note over O: scope Drop 时结束 span（RAII）
    A-->>T: AgentResult

    T->>E: finish_turn(context, speaker, success)
    E->>E: Transcript::from_events + OutcomeSnapshot
    E-->>W: TraceRecord → JSONL
    O-->>X: 已结束的 span 批量导出
    Note over E: 失败轨迹同样落盘；<br/>A2A 服务端路径目前不经过 finish_turn
```

### 第 1 层：Rust 采集 —— 严格遵循 OpenTelemetry GenAI 语义约定

采集层能否被外部框架**零适配**消费，取决于埋点是否遵循行业标准。
OpenTelemetry GenAI 语义约定是 Langfuse 等平台原生接受的规范，
Rust 侧的 span 只要符合这套约定，就可以直接通过 OTLP 导出，**不需要任何中间转换代码**。

#### span 硬约束

| 规则             | 具体要求                                                                           | 依据                                           |
| ---------------- | ---------------------------------------------------------------------------------- | ---------------------------------------------- |
| 根 span 类型     | `gen_ai.operation.name` 必须为 `invoke_agent` 或 `invoke_workflow`                 | GenAI 语义约定                                 |
| 会话标识         | 根 span 必须设置 `gen_ai.conversation.id`                                          | 否则 Langfuse 无法把分散的 span 聚合成一次 run |
| 推理 span 的内容 | 必须包含 `gen_ai.input.messages` 和 `gen_ai.output.messages`                       | Judge 能够评分的前提                           |
| 工具执行 span    | 必须设置 `gen_ai.tool.call.id`，且与对应的 `tool_call` / `tool_call_response` 匹配 | 调用-响应对账                                  |
| 失败 span        | 必须设置 `status = ERROR` 和 `error.type`                                          | 外部框架区分"正常完成"与"异常终止"             |

> **最容易忽略但至关重要的一点**：内容录制必须显式开启。
> 如果推理 span 只记录 Token 数和延迟而不记录 `gen_ai.input.messages` /
> `gen_ai.output.messages`，外部 Judge 将没有输入可供评判，在线评估环节会**直接失效**。
> 本项目默认 `ZEPHYR_OTEL_RECORD_CONTENT=1`。

#### 导出实现要点

Rust 侧不手写 OTLP 序列化逻辑，用 `opentelemetry-otlp` 的 HTTP exporter 装配：

| 配置项     | 值                                                     | 说明                               |
| ---------- | ------------------------------------------------------ | ---------------------------------- |
| 端点       | `https://cloud.langfuse.com/api/public/otel/v1/traces` | 自托管时改 `LANGFUSE_HOST`         |
| 认证       | `Authorization: Basic base64(public_key:secret_key)`   | Langfuse 用 Basic Auth             |
| 实时摄入头 | `x-langfuse-ingestion-version: 4`                      | **必须携带**，否则可能延迟 10 分钟 |
| 传输协议   | OTLP over HTTP（protobuf）                             | **Langfuse 不支持 gRPC**           |

> 端点拼接的坑：`opentelemetry-otlp` 对显式设置的 endpoint **原样使用**，不追加路径；
> 而 `OTEL_EXPORTER_OTLP_ENDPOINT` 才会被自动追加 `/v1/traces`。
> 所以显式设置时必须写**完整**的 traces 端点。

#### 跨 async 的父子关系

OTel 的 span 父子关系默认走**线程局部**的当前上下文，但本项目的 agent 循环是 `async` 的：
一个 tokio 任务里，线程可能在 await 点被调度到别的任务上，"当前 span"就不再可靠。

因此 `ExecutionContext` 显式携带 `otel_context`：

```text
  invoke_agent（根 span）
    ├── chat（推理 span）
    ├── execute_tool（工具 span）
    └── invoke_agent（转移给子 agent 时，仍是子节点）
```

#### 根 span 的内容必须回填

根 span 建立时，本次运行**还没有发生**——用户输入已经在会话里，
但最终输出要等整个循环跑完才知道。

而 Langfuse 的 trace 列表、trace 详情页展示的 input/output，
取的正是**根 span** 的 `gen_ai.input.messages` / `gen_ai.output.messages`。
子 span（`chat` / `execute_tool`）带了内容也不能替代它：
那些是"单次调用的输入"，而 trace 级别要的是"这次运行的输入与产出"。

因此根 span 的内容在回合结束后**回填**：

```text
  回合结束
      │
      ├─▶ 从会话事件流重建 Transcript（与 JSONL 轨迹同源）
      │
      └─▶ span.set_attributes(gen_ai.input.messages / gen_ai.output.messages)
```

内容来源特意选了**事件流**而不是"从子 span 里拼"：
事件流是唯一的事实来源，用它重建出来的 Transcript 与 JSONL 轨迹完全一致——
这样 OTLP 与 JSONL 两个投影不会出现"说法不一"。

#### 一条轨迹 = 一个回合

会话事件是**跨回合累积**的（`Session::events` 一直追加）。
重建 Transcript 时只取**本回合**的事件——按 `execution_id` 过滤
（`begin_turn()` 每回合换新的 id）。

若取整个会话，第 2 轮的轨迹会：

- `input` = 第 1 轮的问题，而不是当前这轮的；
- `tools_called` = 两轮的工具调用之和；
- `transcript` = 整个会话。

这会直接污染门禁判定——第 2 轮会声称自己调用了第 1 轮的工具。

失败时也要回填：失败 trace 是 Badcase 回流的入口，
如果只记录一个错误消息，就**没有任何可供归因的证据**。

#### 关闭必须幂等

`Telemetry` 既提供显式的 `shutdown()`，又在 `Drop` 里兜底调一次；
调用方 `Evaluator` 也会在 `Drop` 里显式关闭——关闭动作可能发生**两次**。

而 `SdkTracerProvider::shutdown` 是**不可重入**的：

```text
  WARN OTel force_flush failed: ... oneshot canceled
  WARN OTel shutdown failed: Shutdown already invoked
```

这两条告警是**假故障**——数据其实已经正常送达（第一次关闭时就 flush 成功了），
但噪声会掩盖真实的导出失败。所以用一个原子标志把关闭变成幂等操作。

#### JSONL 轨迹契约

每行一个 JSON 对象，字段与 DeepEval 的 `LLMTestCase` 一一对应：

| Rust JSONL 字段    | DeepEval 概念                | 用途                             |
| ------------------ | ---------------------------- | -------------------------------- |
| `input`            | `LLMTestCase.input`          | 语义 Judge 的输入                |
| `actual_output`    | `LLMTestCase.actual_output`  | 语义 Judge 的输出                |
| `tools_called`     | `LLMTestCase.tools_called`   | 工具正确性指标（名 + 参 + 顺序） |
| `expected_tools`   | `LLMTestCase.expected_tools` | 工具正确性指标                   |
| `outcome_snapshot` | （无对应）                   | 终态断言的输入                   |
| `success_criteria` | （无对应）                   | 终态验收条件                     |
| `transcript`       | （无对应）                   | 完整轨迹（Badcase 调试）         |

> **为什么回归用例携带 `success_criteria` 而不是 `expected_trajectory`**：
> 修复的是 **agent 的实现或 prompt**，而**终态验收条件保持不变**。
> 如果用例记的是"必须先调 A 再调 B"，那么每次重构实现都会让用例失效——
> 用例会变成负担而不是保护网。这也是"评产出多于死板工具顺序"的直接推论。

### 第 2 层：线上评估 —— Langfuse 承接 trace 评分与 Badcase 固化

Rust 采集的 span 通过 OTLP 进入 Langfuse 后，线上评估的核心能力由 Langfuse 侧承担，
**而不是在 Rust 进程内实现**。

#### Trace-level Judge 与采样

Langfuse 支持在 trace 上运行 LLM-as-a-Judge evaluator，对完整轨迹的语义质量评分。

> **独立模型原则**：不能使用与被测 Agent 相同的模型作为裁判，
> 否则会引入系统性的自评分偏差。
> Judge 的评分应在固定采样集上与人工标注做定期一致性校验，监控评分漂移。

采样策略分阶段：

| 阶段     | 采样率   | 理由                               |
| -------- | -------- | ---------------------------------- |
| 预发环境 | 全量     | Judge 稳定性尚未验证，需要足够样本 |
| 生产环境 | 5% – 10% | 控制成本；验证稳定后再调整         |

#### Badcase 固化：从失败 trace 到回归测试用例

当 Judge 或人工标注判定某条 trace 失败时，该 trace 的 `trace_id` 成为回流入口：

```text
  Langfuse 失败 trace
      │  （trace_id 是入口）
      ▼
    读取 Transcript + Outcome
      │
      ▼
    构造回归用例（eval/cases/*.jsonl）
      │  必须携带 success_criteria（终态断言）
      ▼
    CI 回归集 ──▶ pass^k 门禁的固定成员
```

> **Transcript 完整性是前提**：如果 Rust 侧没有录制
> `gen_ai.input.messages` / `gen_ai.output.messages`，
> 这条失败 trace 就无法被固化为可复现的评估用例——**Badcase 闭环会在源头断裂**。

### 第 3 层：CI 门禁 —— 确定性指标优先，Judge 后置

CI 门禁的执行顺序必须是**先用确定性指标拦截硬失败，再让语义 Judge 处理软质量**：

```text
  1. 确定性指标   ── 零 LLM 调用，毫秒级，拦硬失败
     ├─ ToolCorrectnessMetric（threshold=0.8, INPUT_PARAMETERS）
     ├─ Outcome 断言（环境终态）
     └─ Schema 校验（结构化输出）
  2. pass^k 门禁  ── Wilson 置信下界，拦"时好时坏"
  3. LLM-as-Judge ── 语义指标，只在确定性指标全过后运行
```

三个理由：**可靠**（断言工具名和入参不会误判，Judge 会）、
**快**（毫秒级 vs 秒级）、**便宜**（不烧 token）。
一条"模型选错了工具"的失败，不该花一次 LLM 调用和几十秒才能发现。

```mermaid
flowchart LR
    TRACE[".zephyr/traces/*.jsonl"] --> LOAD["trace_case.py<br/>加载 TraceCase"]
    LOAD --> DET["deterministic_metrics.py<br/>工具 / 终态 / schema"]
    DET -->|失败| FAIL["门禁失败"]
    DET -->|通过| PK["pass_k.py<br/>Wilson 下界"]
    PK --> GATE{"--gate-mode"}
    GATE -->|converging| ALL["全部 tier 必须通过"]
    GATE -->|exploring| REG["只要求 regression"]
    ALL --> REPORT["退出码 / JSON 报告"]
    REG --> REPORT
```

> **为什么 Outcome 断言不能被 Judge 替代**：
> `outcome_snapshot` 断言的是**环境终态**——"数据库里是否真的多了一条记录"。
> 这是**事实**，不是语义问题。Judge 可以判断"回答得好不好"，
> 但它不能可靠地判断"数据库状态对不对"。因此 Outcome 断言必须在 Judge 之前，且是硬门禁。

#### pass^k 稳定性门禁

Agent 是非确定性系统，单次 CI 通过不足以证明可发布。Anthropic 的框架明确区分：

| 指标     | 定义                   | 含义                 |
| -------- | ---------------------- | -------------------- |
| `pass@k` | k 次中**至少**成功一次 | 能力**上限**         |
| `pass^k` | k 次**全部**成功       | 面向用户的**一致性** |

> **报告口径（2026-12 修正）**：`eval/pass_k.py` 的 `pass_k(c, n)` 因历史命名返回的是
> 单次通过率 `c / n`，即 **pass@1**，并不是真正的 pass^k。真正的 pass^k 用无偏估计量
> `pass_k_unbiased(c, n, k) = C(c,k) / C(n,k)`；当 `k == n` 时它退化为「全对 = 1，
> 否则 = 0」，与门禁实际使用的 `all(runs)` 判定完全一致。
> `eval/promotion_gate.py` 现在**同时报告** `*_pass_k` 与 `*_pass_at_1`——前者是可靠性，
> 后者是能力，两者不可混用。判定逻辑未改，只修正了报告的数字与命名。

生产门禁应约束 `pass^k`——用户不会接受"重试几次总有一次对"。

但直接比较点估计容易受抽样噪声影响：k=3 时 3/3 到 2/3 的变化可能只是随机波动。
这种"假回归"会让门禁失去意义——CI 频繁误报，团队就会习惯性地忽略它。

更稳健的做法是引入 **Wilson 置信区间**：只有当 `pass^k` 的置信**下界**低于阈值时才阻断。

> **一个容易踩的坑**：Wilson 下界在样本量小时**永远达不到 1.0**——
> k=3 时 3/3 的下界只有 0.44，k=5 时 5/5 也只有 0.57。
> 这是统计学事实，不是 bug：3 次全对不足以让人 95% 确信"成功率 100%"。
> 所以阈值不能拍脑袋写成 1.0，否则**每一次运行都会被拦**，门禁会立刻失去意义。
>
> 本项目采用**自校准**：阈值取"当前 k 下 k/k 全成功时的 Wilson 下界"，
> 语义始终是"**k 次必须全对**"，同时不会误报。

```text
  k=3 → 阈值 0.4385
    3/3 → 下界 0.4385  ≥ 阈值  → 通过
    2/3 → 下界 0.2077  < 阈值  → 阻断

  k=5 → 阈值 0.5655
    5/5 → 下界 0.5655  ≥ 阈值  → 通过
    4/5 → 下界 0.3755  < 阈值  → 阻断
```

需要更严格的路径时可以对同一 case 的多次 trial 做配对统计检验
（如 McNemar 检验），只有当候选版本显著劣于基线时才阻断。

### 第 4 层：Badcase 闭环 —— 用 Transcript 调试，用 Outcome 评分

这是整条链路中"Rust 采集"价值最集中的环节：

> A grader scores outcomes based on criteria in the task,
> but you debug by reading transcripts.

**评分看终态，调试读轨迹。**

Rust 采集的完整 Transcript 在 Badcase 归因时的用途是定位失败发生在**哪一步**——
是模型意图理解错了、工具选错了、参数构造错了，还是工具返回后 Agent 没有正确吸收。

```text
  失败 trace
      │
      ├─ 读 Transcript ──▶ 定位失败步骤（意图 / 选工具 / 构造参数 / 吸收结果）
      │                          │
      │                          ▼
      │                    修复 Agent 实现或 prompt
      │                          │
      ▼                          ▼
  读 Outcome ──────▶ success_criteria（终态验收条件，**保持不变**）
                                 │
                                 ▼
                        回流到 CI 回归集，成为 pass^k 门禁的固定成员
```

**工程意义**：评估集随真实失败持续生长，而不是停留在初始的静态集合。
规范建议"早做：20–50 条真实失败即可，不必等数百条"。

### 采集层开关

采集层**默认开启**——它是"装了就能用"的能力，不该要求使用者记得加
环境变量才开始记录。下面的变量都是用来**关闭**它的：

| 环境变量                     | 默认 | 说明                                              |
| ---------------------------- | ---- | ------------------------------------------------- |
| `ZEPHYR_OTEL_ENABLED`        | `1`  | 设为 `0` 关闭 OTLP 导出到 Langfuse                |
| `ZEPHYR_OTEL_RECORD_CONTENT` | `1`  | 设为 `0` 关闭 `gen_ai.input/output.messages` 录制 |
| `ZEPHYR_EVAL_TRACE_ENABLED`  | `1`  | 设为 `0` 关闭 JSONL 轨迹落盘到 `.zephyr/traces/`  |

Langfuse 凭据：

| 环境变量                                      | 说明                                          |
| --------------------------------------------- | --------------------------------------------- |
| `LANGFUSE_HOST`                               | 实例地址（默认 `https://cloud.langfuse.com`） |
| `LANGFUSE_PUBLIC_KEY` / `LANGFUSE_SECRET_KEY` | Basic Auth 凭据                               |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`          | 显式 traces 端点（优先于 `LANGFUSE_HOST`）    |

**凭据缺失时静默降级**：采集层依赖外部环境（Langfuse 是否在跑、目录是否可写）。
这类外部依赖不该让主进程起不来——那会把"没配采集层"放大成"整个 agent 不可用"。

因此缺凭据时只会打一条 warning，采集层退化成"什么都不记"，对话照常：

```text
WARN OTel export skipped: missing LANGFUSE_PUBLIC_KEY/LANGFUSE_SECRET_KEY
     (set them, or ZEPHYR_OTEL_ENABLED=0 to silence this)
```

**本地部署的凭据会自动回退读取**：项目自带一套可直接运行的 Langfuse
（见下节），密钥在 `docker/langfuse/.env` 里。进程环境变量优先，
没有就回退读这个文件——所以 `cargo run` 裸跑也能把 span 送到本地 Langfuse。

```bash
# 关闭完整采集
ZEPHYR_OTEL_ENABLED=0 ZEPHYR_EVAL_TRACE_ENABLED=0 cargo run
```

### 本地部署 Langfuse（第 2 层的落地面）

第 2 层（线上 Judge、Badcase 固化）需要**有状态的 Web 应用**：
数据库、队列、对象存储。Jaeger 那种"一个容器塞下所有"的形态提供不了
这些能力——它只是 trace 存储与查询后端。

本项目在 `docker/langfuse/` 提供一套可直接运行的本地部署：

```bash
cd docker/langfuse

# 1. 生成 .env（含随机密钥，不入库）
./generate-env.sh

# 2. 启动
docker compose up -d

# 3. 等待就绪（web + worker 都要 healthy）
docker compose ps

# 4. 打开 UI
open http://localhost:3100
```

```text
  langfuse-web    ──┬──> postgres    （业务数据：项目、密钥、评估集）
                    ├──> clickhouse   （trace/observation 列存）
                    ├──> minio        （对象存储）
                    └──> redis        （BullMQ 摄入队列）
  langfuse-worker ──┴── 同上（消费队列，异步写 ClickHouse）
```

> **worker 不能省**：span 的写入路径是 `web → redis 队列 → worker → clickhouse`。
> worker 不起来，span 会堆在队列里，UI 上看不到任何 trace。

#### 端口规划

宿主机端口全部避开本机常用段（3000 / 5432 / 6379 等已被其他项目占用）：

| 服务                  | 宿主机端口 | 绑定                      |
| --------------------- | ---------- | ------------------------- |
| `langfuse-web`        | 3100       | `0.0.0.0`（对外唯一入口） |
| `clickhouse` (http)   | 58123      | `127.0.0.1`               |
| `clickhouse` (native) | 59000      | `127.0.0.1`               |
| `minio` (api)         | 59090      | `127.0.0.1`               |
| `minio` (console)     | 59091      | `127.0.0.1`               |
| `redis`               | 56379      | `127.0.0.1`               |
| `postgres`            | 55432      | `127.0.0.1`               |

> **healthcheck 的坑**：web 进程的 3000 端口绑定在容器 eth0 的 IP 上，
> 不是 `127.0.0.1`。所以探针必须用容器网络里的 DNS 名
> （`http://langfuse-web:3000/api/public/health`），
> 用 `localhost` 会直接失败（`wget` exit=4）。

#### 与 Zephyr 对接

本地部署起来后，**不需要任何环境变量**——Zephyr 会自动回退读取
`docker/langfuse/.env` 里的凭据与地址：

```bash
cargo run
```

显式指定（用云端实例或别的实例时）：

```bash
export LANGFUSE_HOST=http://localhost:3100
export LANGFUSE_PUBLIC_KEY=<项目 Public Key>      # 见 .env
export LANGFUSE_SECRET_KEY=<项目 Secret Key>
cargo run
```

OTLP 端点由 Rust 侧自动拼成 `http://localhost:3100/api/public/otel/v1/traces`，
认证走 Basic Auth，且自动带上 `x-langfuse-ingestion-version: 4`。

> **Langfuse v4 是 events-only 模式**：旧的 `/api/public/traces` 查询端点
> 已被移除（会返回 "This endpoint is not available on deployments running in
> Langfuse v4 events_only mode"）。数据统一落在 ClickHouse 的 `events_core` 表，
> 观测脚本直接查那里。

### 指标观测

`eval/observe.py` 从 ClickHouse 拉取聚合指标——Langfuse 的 UI 适合**逐条**看 trace，
但"p95 延迟""工具失败率""token 趋势"这类问题必须在数据层算。

```bash
# 凭据自动从 docker/langfuse/.env 读取
python3 eval/observe.py

# 看最近 7 天
python3 eval/observe.py --days 7
```

```text
  Langfuse 观测报告  |  project=zephyr-project  |  最近 1 天

  ── 运行概况 ────────────────────────────────────────────────────────
    运行次数     : 10
    失败次数     : 0  (成功率 100.0%)
    端到端延迟   : p50 2.36s  p95 14.15s  p99 17.69s

  ── span 结构（按操作类型） ──────────────────────────────────────────
    操作                   类型                 次数         p50         p95
    chat                 GENERATION         17       1.30s       5.46s
    invoke_agent         AGENT              13       2.43s      17.53s
    calculator           TOOL                3         0µs         0µs
    web_search           TOOL                1       9.97s       9.97s

  ── 工具调用 ────────────────────────────────────────────────────────
    工具                             次数       失败       失败率
    calculator                      3        0      0.0%
    web_search                      1        0      0.0%

    无任何工具调用的运行: 7  ← 这些运行缺少行为证据
```

> **"无任何工具调用的运行"这一项值得单独盯**：这类运行看起来成功，
> 但行为证据不完整——agent 可能在"心算"而不是真正调用工具。
> 对需要可复现证据的场景（比如算数），这是潜在的 Badcase 源头。

### 本地跑门禁

```bash
# 只跑确定性门禁（零 LLM 调用，零第三方依赖）
python3 eval/test_deepeval_gate.py

# 打印轨迹摘要，人工确认采集层是否工作
python3 eval/test_deepeval_gate.py --dry-run

# pass^k 稳定性门禁（需先跑 k 次产生 k 份轨迹）
python3 eval/test_deepeval_gate.py --pass-k 3

# JSON 输出，便于 CI 解析
python3 eval/test_deepeval_gate.py --json
```

### 用例分层与课程排序

回归集不是"一堆用例"，而是有**优先级**的数据系统：

| tier          | 含义                   | 门禁行为               |
| ------------- | ---------------------- | ---------------------- |
| `regression`  | 曾经坏过，必须永远修好 | 两种模式都阻塞         |
| `capability`  | 新能力，处在收敛期     | 收敛期阻塞，探索期豁免 |
| `exploratory` | 只观测，不阻塞         | 从不阻塞               |

- **缺省 tier 是 `regression`（最严）**：漏写字段的用例宁可多挡一次 CI，
  也不能因缺省而变成"允许失败"。
- 门禁模式：`--gate-mode converging`（默认，全部 tier 必须通过）/
  `--gate-mode exploring`（只要求 regression 档）。
- **不阻塞 ≠ 不判定**：被豁免的失败显示为 `[WAIVED]`，必须可见；
  否则探索期会静悄悄坏掉。
- `--curriculum` 的排序键是「**tier 优先** → 失败率高优先 → `case_id` 兜底」。
  tier 是定性的重要性，失败率是定量的易挂程度——**定量不该压过定性**。
- 改进循环默认只用 `regression` + `capability` 的证据；`exploratory` 的失败
  不驱动提示词改动（那是噪音）。

### Badcase 回流

```bash
# 从本地 JSONL 轨迹里挑出失败的，生成回归用例
python3 eval/badcase_to_regression.py --from-traces .zephyr/traces

# 从 Langfuse 拉取指定 trace（需要 LANGFUSE_PUBLIC_KEY / LANGFUSE_SECRET_KEY）
python3 eval/badcase_to_regression.py --from-langfuse <trace_id>
```

生成后**必须补上 `success_criteria`**（终态验收条件），
否则 CI 门禁只能验工具调用，验不了终态。

回流脚本**只增不减**：追加并按 `case_id` 去重，不会覆盖手写夹具。
CI 的 `badcase-refill` job 把候选用例写到 `eval/cases/candidates.jsonl` 并开 PR
让人复核；该文件**默认不进门禁**——候选缺验收条件，断言会被跳过、显示成永远 PASS。

### CI 集成

`.github/workflows/eval-gate.yml` 定义了几道关卡：

| Job               | 触发             | 内容                                                  |
| ----------------- | ---------------- | ----------------------------------------------------- |
| `rust-checks`     | PR / push        | `cargo fmt --check` + `clippy -D warnings` + 全量测试 |
| `regression-gate` | PR / push        | 回归用例 + 确定性断言，**零第三方依赖**               |
| `pass-k-gate`     | 手动触发         | 跑 k 次真实运行，用 Wilson 下界判定                   |
| `observability`   | PR / push        | 启动本地 Langfuse 栈并打印观测报告                    |
| `badcase-refill`  | 每 6 小时 / 手动 | 追加候选用例并**开 PR 让人复核**（不自动合并）        |

> 确定性门禁刻意**不装 deepeval**：它是 CI 的地基，必须在任何环境下都能跑；
> 装了 deepeval 反而引入一堆传递依赖的失败面。
> DeepEval 原生断言见 `eval/test_deepeval_native.py`（需 `pip install -r eval/requirements.txt`）。
>
> `observability` 用 `continue-on-error: true`：观测报告是**给人看的现状快照**，
> 它的价值在于让人主动发现退化，而不是在 PR 上硬拦。

### 目录结构

```text
src/eval/                    Rust 采集层
├── mod.rs                   模块入口
├── genai.rs                 GenAI 语义约定的属性构造器
├── transcript.rs            Transcript / TranscriptMessage / TranscriptPart
├── outcome.rs               OutcomeSnapshot / OutcomeSource
├── jsonl.rs                 TraceRecord / JsonlTraceWriter
├── cost.rs                  token → 成本估算（显式配置单价时）
├── redact.rs                遥测内容脱敏
├── telemetry.rs             Telemetry / TelemetryConfig（OTLP HTTP 导出器装配）
└── observer/otel.rs         唯一认识 opentelemetry 的观测后端

eval/                        外部评估层（Python）
├── trace_case.py            TraceCase 数据契约 + JSONL 加载
├── deterministic_metrics.py 工具正确性 / 终态断言 / schema 断言
├── case_tiers.py            用例分层（regression / capability / exploratory）+ 课程排序
├── pass_k.py                Wilson 置信区间 + pass^k 无偏估计 + McNemar 检验
├── promotion_gate.py        改进提升门槛（accept / needs_more_evidence / reject）
├── feedback_gate.py         改进 Feedback 判定（复用 deterministic_metrics）
├── test_deepeval_gate.py    CI 门禁 CLI
├── test_deepeval_native.py  DeepEval 原生 assert_test
├── badcase_to_regression.py Badcase 回流脚本
├── observe.py               指标观测报告（从 ClickHouse 聚合）
├── show_trace.py            按 trace id 渲染 Langfuse 里的 span 树
├── test_contracts.py        采集层 ↔ 评判层的数据契约测试
├── requirements.txt         Python 依赖（可选）
└── cases/                   回归用例
    ├── regression.jsonl     CI 回归集（全绿）
    ├── capability.jsonl     能力用例
    └── examples/            示例（含已知坏例，不参与门禁）

docker/langfuse/             Langfuse 本地部署（第 2 层落地面）
├── docker-compose.yml       6 个服务：web/worker/clickhouse/minio/redis/postgres
├── generate-env.sh          生成随机密钥的 .env（不入库）
└── .env                     实际凭据（.gitignore 已排除）

docs/design/                 已实现功能的设计记录（9 篇）
├── core-refactor.md         核心封装重构
├── eval-decoupling.md       采集层与评判层解耦
├── evolution-token-budget.md      单轮 token 预算
├── evolution-forgetting.md        进化层遗忘机制
├── evolution-holdout.md           隐藏测试集
├── evolution-isolation.md         评估期工具白名单
├── evolution-pricing.md           成本维度与内置单价
├── evolution-curriculum.md        课程排序
└── evolution-target-alignment.md 目标口径统一

docs/rfcs/                   未实现 / 历史提案（RFC 流程）
├── README.md                RFC 状态机、流程与索引
├── TEMPLATE.md              RFC 模板
├── 0001-rsi-improve-loop.md 早期 RSI 方案（Superseded）
├── 0002-rsi-gap-analysis.md 对照 2026 RSI 共识的差距分析（Informational）
└── 0003-tauri-agent-console.md Tauri 2.0 控制台（Draft）
```
