# 配置项

### `src/constant/`

所有易漂移配置集中在常量模块，业务代码不硬编码字符串。
门面 `src/constant.rs` 做全量 re-export，所以 `constant::XXX` 的调用点
不受文件拆分影响；常量本身按概念分文件：

| 子模块          | 内容                                    |
| --------------- | --------------------------------------- |
| `llm.rs`        | 凭据环境变量 / 模型名 / 超时 / 重试 / 成本 |
| `tools.rs`      | 内置工具名与控制流工具名                |
| `a2a.rs`        | A2A 端口 / peer / 发现路径              |
| `otel.rs`       | GenAI 语义约定与 Langfuse 摄入契约      |
| `storage.rs`    | `.zephyr/` 下的库与轨迹路径             |
| `evolution.rs`  | RSI 进化层开关与用例文件                |
| `prompts.rs`    | 内置系统提示词（只被示例使用）          |

| 常量                           | 当前值              | 说明                                                          |
| ------------------------------ | ------------------- | ------------------------------------------------------------- |
| `GPT_6_LUNA_PRO_MODEL`         | `qwen-plus`         | 主对话模型                                                    |
| `TEXT_EMBEDDING_3_SMALL_MODEL` | `text-embedding-v3` | embedding 模型                                                |
| `AGENT_NAME`                   | `zephyr`            | Agent 名称                                                    |
| `FINAL_ANSWER_TOOL_NAME`       | `final_answer`      | 终局工具名（**需显式插入**，不在基础工具箱）                  |
| `TRANSFER_TOOL_NAME`           | `transfer_to_agent` | 转移工具名                                                    |
| `OPENAI_BASE_URL`              | `OPENAI_BASE_URL`   | 网关地址的环境变量名                                          |
| `OPENAI_API_KEY`               | `OPENAI_API_KEY`    | 网关密钥的环境变量名                                          |
| `HUGGING_FACE_TOKEN_NAME`      | `HF_TOKEN`          | GAIA 数据集下载用的环境变量名                                 |
| `TAVILY_API_KEY_NAME`          | `TAVILY_API_KEY`    | `web_search` 用的环境变量名                                   |
| `SYSTEM_INSTRUCTION`           | 长文本              | 面向儿童的学习助手系统提示词（11 节教学原则）；**仅示例在用** |

> **`SYSTEM_INSTRUCTION` 实际是"半死常量"**：项目运行路径里没有任何模块引用它——
> 终端助手的提示词来自 `src/app/prompts.rs` 的
> `ROOT_INSTRUCTIONS` / `RESEARCHER_INSTRUCTIONS` / `MATH_INSTRUCTIONS` /
> `CODER_INSTRUCTIONS`。唯一的引用点是示例 `examples/memory_demo.rs`，
> 用它演示"记忆闭环"时给 agent 一份像样的系统提示词。
>
> 这份儿童教学提示词来自项目更早的定位（"面向中国儿童的学习助手"），
> 与现在的"通用终端助手"不一致。要么接入（作为某个 agent 的提示词），
> 要么把它降级到示例内部——留在 `constant/` 最危险：
> 它看起来像生效了，实际生产路径不用它。

A2A 相关的配置常量（环境变量名、默认端口、发现路径）同样集中在这里：

| 常量               | 当前值                         | 说明                                   |
| ------------------ | ------------------------------ | -------------------------------------- |
| `A2A_DEFAULT_HOST` | `127.0.0.1`                    | 服务端默认监听地址（仅本机）           |
| `A2A_DEFAULT_PORT` | `8899`                         | 服务端默认监听端口                     |
| `A2A_ENV_HOST`     | `ZEPHYR_A2A_HOST`              | 监听地址的环境变量名                   |
| `A2A_ENV_PORT`     | `ZEPHYR_A2A_PORT`              | 监听端口的环境变量名                   |
| `A2A_ENV_PEERS`    | `ZEPHYR_A2A_PEERS`             | 远端 peer 地址列表（逗号分隔）的变量名 |
| `A2A_ENV_TOKEN`    | `ZEPHYR_A2A_TOKEN`             | Bearer Token 的环境变量名              |
| `A2A_CARD_PATH`    | `/.well-known/agent-card.json` | Agent Card 发现路径                    |

可观测性 / 评估采集层的常量同样集中在这里：

| 常量                                       | 当前值                         | 说明                                  |
| ------------------------------------------ | ------------------------------ | ------------------------------------- |
| `GEN_AI_OPERATION_INVOKE_AGENT`            | `invoke_agent`                 | agent 根 span 的操作名                |
| `GEN_AI_OPERATION_CHAT`                    | `chat`                         | 模型推理 span 的操作名                |
| `GEN_AI_OPERATION_EXECUTE_TOOL`            | `execute_tool`                 | 工具执行 span 的操作名                |
| `GEN_AI_CONVERSATION_ID`                   | `gen_ai.conversation.id`       | 会话标识（Langfuse 聚合 run 的依据）  |
| `GEN_AI_INPUT_MESSAGES` / `..._OUTPUT_...` | `gen_ai.input.messages` 等     | 内容录制（Judge 评分的前提）          |
| `GEN_AI_TOOL_CALL_ID`                      | `gen_ai.tool.call.id`          | 工具调用-响应对账标识                 |
| `ERROR_TYPE`                               | `error.type`                   | 失败 span 的错误类型                  |
| `LANGFUSE_INGESTION_VERSION_HEADER`        | `x-langfuse-ingestion-version` | Langfuse 实时摄入头（**必须携带**）   |
| `LANGFUSE_INGESTION_VERSION`               | `4`                            | 实时摄入版本值                        |
| `EVAL_TRACE_DIR`                           | `.zephyr/traces`               | JSONL 轨迹输出目录                    |
| `ZEPHYR_OTEL_ENABLED_ENV`                  | `ZEPHYR_OTEL_ENABLED`          | OTLP 导出开关（默认开，设 `0` 关闭）  |
| `ZEPHYR_EVAL_TRACE_ENABLED_ENV`            | `ZEPHYR_EVAL_TRACE_ENABLED`    | JSONL 落盘开关（默认开，设 `0` 关闭） |
| `ZEPHYR_OTEL_RECORD_CONTENT_ENV`           | `ZEPHYR_OTEL_RECORD_CONTENT`   | 内容录制开关（默认开）                |
| `LANGFUSE_LOCAL_ENV_FILE`                  | `docker/langfuse/.env`         | 本地 Langfuse 凭据回退来源            |

运行配置（环境变量）：

| 环境变量                                                      | 默认值                   | 说明                                                               |
| ------------------------------------------------------------- | ------------------------ | ------------------------------------------------------------------ |
| `CODE_EXECUTION`                                              | `off`                    | `off` / `podman` / `docker`；启用沙箱 Python / Bash                |
| `SANDBOX_WORKSPACE`                                           | `./workspace`            | 宿主目录挂载为容器内 `/workspace`                                  |
| `UPLOAD_ROOT`                                                 | 未设置                   | 上传白名单根目录；不设则不注册 `upload_file`                       |
| `SKILLS_DIR`                                                  | 未设置                   | 技能目录，扫描其中的 `SKILL.md`                                    |
| `GITHUB_TOKEN`                                                | 未设置                   | 提高 `github_stars` 的 GitHub API 速率限制                         |
| `PDFIUM_LIB_PATH`                                             | 未设置                   | PDFium 动态库路径；读取 PDF 附件时使用                             |
| `ZEPHYR_WORKSPACE_ROOT`                                       | `.`                      | 文件工具允许访问的工作区根；拒绝根外绝对路径、`..` 与 symlink 逃逸 |
| `ZEPHYR_STREAMING`                                            | `1`                      | 终端流式输出；设 `0` 退回完整 Markdown 渲染                        |
| `ZEPHYR_LLM_REQUEST_TIMEOUT_SECS`                             | `120`                    | 单次 LLM 请求超时                                                  |
| `ZEPHYR_LLM_MAX_ATTEMPTS`                                     | `3`                      | 最大尝试次数（仅网络错误、429、5xx 重试）；`llm::client()` 已关闭 async-openai 内置重试，此值即真实请求次数上限 |
| `ZEPHYR_LLM_MAX_TOKENS`                                       | `2048`                   | 单次回复 max_tokens（运行时夹到 1 ~ 32768）                        |
| `ZEPHYR_EMBEDDING_MODEL`                                      | `text-embedding-v3`      | embedding 模型名；指向本地 Docker 服务（Ollama / TEI / vLLM）时改这里 |
| `ZEPHYR_EMBEDDING_DIM`                                        | `1024`                   | embedding 维度；必须与模型一致，换维度需删除并重建 `.zephyr/knowledge.db` |
| `ZEPHYR_MODEL_ASSISTANT` / `_RESEARCHER` / `_MATH` / `_CODER` | `qwen-plus`              | 按 agent 覆盖模型，实现简单成本路由                                |
| `ZEPHYR_PRICE_INPUT_PER_MTOK` / `_OUTPUT_`                    | 未设置                   | 每百万 token 单价（美元）；两者都设置才写 `estimated_cost_usd`     |
| `ZEPHYR_CNY_USD_RATE`                                         | `0.14`                   | 人民币→美元汇率，用于进化成本报告里的内置价格换算                  |
| `ZEPHYR_EVOLUTION_AUTO`                                       | `1`                      | 自动进化开关；设 `0` 只保留手动 `/evolve run`                      |
| `ZEPHYR_EVOLUTION_EVERY_TURNS`                                | `10`                     | 每 N 个用户回合后台评估一次                                        |
| `ZEPHYR_EVOLUTION_TRIALS`                                     | `2`                      | 每条用例回放次数；`pass^k` 需要 k 次全对                           |
| `ZEPHYR_EVOLUTION_MAX_CASES`                                  | `6`                      | 每轮参与评估的用例上限                                             |
| `ZEPHYR_EVOLUTION_MAX_CANDIDATES`                             | `4`                      | 每轮最多评估的候选数                                               |
| `ZEPHYR_EVOLUTION_GENERATIONS`                                | `1`                      | 多代搜索上限；每代以上一代接受的基因为起点                         |
| `ZEPHYR_EVOLUTION_AUTO_ROLLBACK`                              | `1`                      | 生效版本相对父版本显著退化时自动回滚                               |
| `ZEPHYR_EVOLUTION_LLM_PROPOSALS`                              | `1`                      | 每代用失败证据生成一个额外提示词候选                               |
| `ZEPHYR_EVOLUTION_TEMPERATURE`                                | `0.0`                    | 评估温度；会写入被提升的 genome，保证线上一致                      |
| `ZEPHYR_EVOLUTION_MAX_TOKENS`                                 | `0`（不限）              | 单轮进化 token 硬上限；超限跳过候选并显式报告                      |
| `ZEPHYR_EVOLUTION_HOLDOUT_RATIO`                              | `0.2`                    | 隐藏测试集比例；设 `0` 关闭切分                                    |
| `ZEPHYR_MODEL_REGISTRY`                                       | 未设置                   | 模型注册表 JSON **文件路径**（含单价）；未配置时成本走内置默认价   |
| `ZEPHYR_EVOLUTION_MODELS`                                     | 内置 Qwen 备选           | 逗号分隔的候选模型名                                               |
| `ZEPHYR_OTEL_ENABLED` / `ZEPHYR_EVAL_TRACE_ENABLED`           | `1`                      | 设 `0` 分别关闭 OTLP 导出 / JSONL 轨迹落盘                         |
| `ZEPHYR_OTEL_RECORD_CONTENT`                                  | `1`                      | 设 `0` 关闭输入/输出内容录制                                       |
| `ZEPHYR_OTEL_TRACE_ID`                                        | 未设置                   | 32 位十六进制；把本次运行的 span 挂到**已存在**的上游 trace 上     |
| `LANGFUSE_HOST` / `_PUBLIC_KEY` / `_SECRET_KEY`               | 回退本地 `.env`          | Langfuse 接入；缺省时读取 `docker/langfuse/.env`                   |
| `OTEL_EXPORTER_OTLP_*`                                        | 未设置                   | 显式指定 traces 端点（`TRACES_ENDPOINT`）与请求头（`HEADERS`）     |
| `ZEPHYR_CLICKHOUSE_HOST`                                      | `http://localhost:58123` | `eval/observe.py` 从 ClickHouse 聚合指标时使用的地址（Python 侧）  |

> **成本的两套口径**：轨迹里的 `estimated_cost_usd` 只在显式设置 `ZEPHYR_PRICE_*` 时计算；
> 进化报告的成本维度走 `src/evolution/pricing.rs` 的三级优先级
> （环境变量 > 模型注册表 > 内置可核实默认价），内置表未命中时仍返回 `None`，不编数字。

持久化文件：

| 文件                                                                                          | 说明                                                                 |
| --------------------------------------------------------------------------------------------- | -------------------------------------------------------------------- |
| `.zephyr/sessions.db`                                                                         | `SqliteSessionManager` 会话历史；打开失败回退内存                    |
| `.zephyr/a2a_tasks.db`                                                                        | `SqliteTaskStore` A2A 任务；重启后仍可按 `taskId` / `contextId` 查询 |
| `.zephyr/memory.db` / `.zephyr/strategy.db` / `.zephyr/knowledge.db` / `.zephyr/evolution.db` | 记忆、策略规则、知识库、进化状态                                     |
| `.zephyr/traces/*.jsonl`                                                                      | JSONL 轨迹（每行一个 `TraceRecord`）                                 |

> **命名说明**：常量名沿用了"角色代号"风格（`GPT_6_LUNA_PRO` 等），但实际值是百炼网关的 Qwen 系列。修改时注意 `TaskMemoryManager` 的 embedding 模型也引用了 `TEXT_EMBEDDING_3_SMALL_MODEL`，改动需同步调用点。

### `SYSTEM_INSTRUCTION` 覆盖的教学原则

`SYSTEM_INSTRUCTION` 是一份完整的儿童教学系统提示词，包含 11 节：教学原则、互动方式、回答问题、使用学习材料、练习与提问、记忆与复习、尊重自主性、语言、儿童安全、面向家长的信息、核心原则。

例如「理解 > 机械记忆」「推理 > 猜测」「主动回忆 > 被动重复阅读」「小步骤 > 信息过载」。
