# 目录结构

```
Zephyr/
├── Cargo.toml
├── README.md
├── AGENTS.md
├── Makefile                            # 任务编排单一入口（make help 列出全部目标）
├── .env / .env.example                 # 密钥配置（.env 不入库）
├── .github/
│   ├── PULL_REQUEST_TEMPLATE.md        # PR 模板（含 RFC 关联与验证项）
│   └── workflows/eval-gate.yml         # CI：Rust 门禁 + 回归 + pass^k + 观测
│
├── docs/                               # 文档
│   ├── architecture/                   # 图集 / 分层 / 运行时 / 模块详解
│   ├── modules/                        # 能力模块：回调 / 工具 / A2A / 记忆 / RAG …
│   ├── guides/                         # 演进、阅读路线、配置、目录、限制
│   ├── design/                         # 已结束设计记录（历史，用于理解项目）
│   ├── rfcs/                           # 新需求 / 设计提案（RFC 流程）
│   └── knowledge/                      # 检索子系统专题
│
├── examples/
│   ├── web_rag.rs                      # 端到端 RAG 示例
│   ├── knowledge_demo.rs               # 文档知识库（RAG）演示
│   ├── memory_demo.rs                  # 记忆闭环演示
│   ├── knowledge_tool_demo.rs          # 知识库工具端到端演示
│   ├── hybrid_search_demo.rs           # 三种检索方式对比
│   ├── seed_knowledge.rs               # 写入示例知识库
│   ├── holdout_preview.rs              # 隐藏测试集切分预览
│   ├── planning.rs                     # 规划式研究助手
│   ├── multi_agent.rs                  # 多智能体四种模式演示
│   ├── sandbox.rs                      # 沙箱代码执行示例
│   ├── a2a_demo.rs                     # A2A 协议端到端演示
│   ├── a2a_serve.rs                    # A2A 服务端（复用完整 agent 树）
│   ├── a2a_client.rs                   # A2A 外部客户端
│   └── a2a_auth.rs                     # A2A 鉴权端到端测试
│
├── sandbox/
│   ├── Containerfile                   # 沙箱镜像定义
│   └── runner.py                       # 沙箱内常驻进程（stdio JSON 协议）
│
├── src/
│   ├── lib.rs                          # 模块导出 + 分层规则
│   ├── main.rs                         # 默认二进制：只管进程生命周期
│   ├── constant.rs                     # 门面：模型名 / 工具名 / env 名 / 路径（全量 re-export）
│   ├── constant/                       # ── 常量按概念分文件 ──
│   │   ├── llm.rs                      # 凭据环境变量 / 模型名 / 超时 / 重试 / 成本
│   │   ├── tools.rs                    # 内置工具名与控制流工具名
│   │   ├── a2a.rs                      # A2A 端口 / peer / 发现路径
│   │   ├── otel.rs                     # GenAI 语义约定与 Langfuse 契约
│   │   ├── storage.rs                  # .zephyr/ 下的库与轨迹路径
│   │   ├── evolution.rs                # RSI 进化层开关与用例文件
│   │   └── prompts.rs                  # 内置系统提示词（只被示例使用）
│   ├── env.rs                          # 环境变量读取（env_flag / env_u64 / env_f64 …）
│   ├── conversation.rs                 # 共享事件模型（AgentEvent / ContentItem）
│   ├── execution.rs                   # 门面：ExecutionContext / MAX_REPLANS
│   ├── execution/                      # 执行上下文
│   │   ├── cancellation.rs             # Cancellation + CANCELLED_MESSAGE
│   │   ├── token_sink.rs               # TokenSink / SharedTokenSink
│   │   ├── status.rs                   # AgentStatus
│   │   ├── observer.rs                 # ObserverContext
│   │   ├── tokens.rs                   # TokenBreakdown
│   │   └── tests.rs
│   ├── observation.rs                   # 门面：AgentObserver 契约与 RAII scope
│   ├── observation/                     # ── 观测契约按概念分文件 ──
│   │   ├── contract.rs                  # AgentObserver / ScopeSink
│   │   ├── scope.rs                     # AgentScope / ChatScope / ToolScope（RAII）
│   │   ├── outcome.rs                   # AgentOutcome：finish() 的输入摘要
│   │   ├── null.rs                      # NullObserver：默认空实现
│   │   ├── trace_id.rs                  # local_trace_id（未启用遥测时）
│   │   └── tests.rs
│   ├── skill.rs                        # SKILL.md 扫描与提示词生成
│   │
│   ├── app.rs                          # 门面：App / Features + 进化配置读取
│   ├── app/                            # ── 终端组装层 ──
│   │   ├── builder.rs                  # 按 profile 组装工具箱 / agent 树 / 可选能力
│   │   ├── profiles.rs                 # AgentProfile：工具归属 / 步数 / 模型
│   │   ├── prompts.rs                  # 各 agent 的系统提示词（内置兜底）
│   │   ├── a2a.rs                      # A2A 配置 / 服务端启动 / peer 发现
│   │   ├── input.rs                    # 终端输入读取（REPL 的一行输入）
│   │   ├── turn.rs                     # 执行一个用户回合（含工具审批）
│   │   ├── commands.rs                 # 斜杠命令分发
│   │   ├── commands/                   # 命令实现
│   │   │   ├── session.rs              # 会话类（/new /history /clear /remember）
│   │   │   ├── inspect.rs              # 查询类（/knowledge /a2a /eval）
│   │   │   ├── evolution.rs            # 进化类（/evolve /evolve-log）
│   │   │   └── tests.rs
│   │   ├── evaluation.rs               # 采集层组装 + 回合收尾（Transcript/Outcome）
│   │   ├── render.rs                   # 终端渲染（颜色 / Markdown / 横幅）
│   │   └── help.rs                     # 帮助文本
│   │
│   ├── agent.rs                        # Agent 模块入口
│   ├── agent/                          # ── Agent 编排 ──
│   │   ├── model.rs                    # Agent 结构体 + 回调注册 + 请求准备
│   │   ├── tree.rs                     # Agent 树组装校验 + 转移目标计算 + 整树派生
│   │   ├── runtime.rs                  # 主循环 + 转移交接
│   │   ├── runtime/step.rs             # 单步编排
│   │   ├── runtime/think.rs            # LLM 调用（超时 / 重试 / 流式）
│   │   ├── runtime/act.rs              # 工具执行 + 转移拦截 + 重规划
│   │   ├── context.rs                  # 兼容 re-export（定义在 src/execution/）
│   │   ├── event.rs                    # 兼容 re-export（定义在 src/conversation.rs）
│   │   ├── observer.rs                 # 兼容 re-export（定义在 src/observation/）
│   │   ├── tool_confirmation.rs        # 兼容 re-export（定义在 src/session/）
│   │   ├── callback.rs                 # 回调模块入口
│   │   └── callback/
│   │       ├── before_llm_callback.rs
│   │       ├── before_llm_callback/
│   │       │   ├── memory_injection.rs        # 记忆自动注入
│   │       │   ├── strategy_injection.rs      # 策略规则注入 instructions
│   │       │   └── context_optimizer.rs       # 上下文优化器
│   │       │       └── context_optimizer/
│   │       │           ├── compaction.rs       # 结果压缩
│   │       │           └── summarization.rs    # 增量摘要
│   │       ├── after_tool_callback.rs
│   │       └── after_tool_callback/
│   │           └── search_compressor.rs       # 搜索结果压缩
│   │
│   ├── tool.rs                         # Tool trait + build_toolbox() / build_basic_toolbox()
│   ├── tool/                           # ── 工具实现 ──
│   │   ├── calculator.rs
│   │   ├── web_search.rs
│   │   ├── github_stars.rs             # GitHub Star 精确查询
│   │   ├── final_answer.rs
│   │   ├── memory_tool.rs               # recall_memory
│   │   ├── knowledge_tool.rs            # search_knowledge / add_knowledge
│   │   ├── planning.rs                  # create_tasks
│   │   ├── reflection.rs                # reflection
│   │   ├── failing_tools.rs             # 故意失败的工具（演示错误恢复）
│   │   ├── transfer.rs                  # transfer_to_agent（动态生成）
│   │   ├── agent_tool.rs                # Agent-as-Tool 包装器
│   │   ├── code.rs                      # 沙箱工具模块入口
│   │   ├── code/                        # 沙箱工具
│   │   │   ├── execute_python.rs  bash.rs  upload.rs
│   │   │   └── wikipedia.rs             # 沙箱内可调用的宿主工具
│   │   ├── file.rs                      # 文件工具模块入口
│   │   ├── file/
│   │   │   ├── policy.rs                # 工作区边界（canonicalize / zip-slip）
│   │   │   ├── read.rs  list.rs  delete.rs  unzip.rs
│   │   │   ├── read/                    # txt / csv / spreadsheet
│   │   │   └── read_media/              # pdf / image / audio
│   │   ├── mcp.rs                       # MCP 工具模块入口
│   │   └── mcp/
│   │       ├── client.rs                # 子进程 MCP 客户端
│   │       └── mcp_tool.rs              # MCP 工具适配
│   │
│   ├── llm.rs
│   ├── llm/                            # ── LLM 接入 ──
│   │   ├── ask.rs                       # 泛型结构化调用 + 重试
│   │   ├── retry.rs                     # 超时 / 429/5xx 退避 / 最大尝试次数
│   │   ├── llm_request.rs               # LlmRequest / build_message
│   │   ├── llm_answer.rs                # TextAnswer
│   │   └── semaphore.rs                 # 全局并发信号量
│   │
│   ├── memory.rs
│   ├── memory/                          # ── 长期记忆 ──
│   │   ├── memory_manager.rs            # save / search / 查重（任务事实）
│   │   ├── task_memory.rs               # TaskMemory 数据结构
│   │   ├── store.rs                     # 任务记忆 SQLite 存储
│   │   ├── prompt.rs                    # 抽取 / 查重 / 策略提示词
│   │   ├── strategy.rs                  # StrategyRule / Add-Skip-Update-Delete
│   │   ├── strategy_store.rs            # 策略规则 SQLite 存储 + TTL/上限淘汰
│   │   └── strategy_manager.rs          # 规则提取 / 冲突判优 / 注入文本
│   │
│   ├── search.rs
│   ├── search/                          # ── 检索 ──
│   │   ├── embedding.rs  chunking.rs
│   │   ├── similarity.rs  vector_search.rs
│   │
│   ├── knowledge.rs
│   ├── knowledge/                       # ── 文档知识库 ──
│   │   ├── knowledge_base.rs            # 入库 / 混合检索编排
│   │   ├── store.rs                     # 门面：SQLite 存储
│   │   ├── store/                       # ── 存储层 ──
│   │   │   ├── schema.rs                # 建表
│   │   │   ├── documents.rs             # 文档 CRUD
│   │   │   ├── chunks.rs                # 切片写入与计数
│   │   │   ├── vector.rs                # 向量检索（全表扫描降级路径）
│   │   │   ├── hybrid.rs                # 混合检索（向量 + 关键词 RRF）
│   │   │   ├── keyword.rs               # 纯关键词检索（BM25）
│   │   │   ├── codec.rs                 # f32 ↔ 小端 blob 编解码
│   │   │   └── tests.rs
│   │   ├── index.rs                     # vec0 向量索引 + FTS5 关键词索引
│   │   ├── tokenizer.rs                 # 中英混合分词（中文 bigram）
│   │   ├── hybrid.rs                    # RRF 融合
│   │   ├── rerank.rs                    # 词覆盖重排 + recall@k / MRR
│   │   ├── model.rs                     # Document / Chunk / SearchHit
│   │   └── embedder.rs                  # Embedder trait + 假实现
│   │
│   ├── a2a/                             # ── A2A 协议 ──
│   │   ├── types.rs                     # Task / Message / Part / Artifact
│   │   ├── types/                       # 数据模型按概念拆分
│   │   │   ├── message.rs               # Message / Part / Role
│   │   │   ├── task.rs                  # Task / TaskStatus / TaskState
│   │   │   └── stream.rs                # 流式事件类型
│   │   ├── error.rs                     # A2A 错误 → JSON-RPC 错误码映射
│   │   ├── jsonrpc.rs                   # JSON-RPC 2.0 信封 + 方法名常量 + 请求校验
│   │   ├── card.rs                      # Agent Card（自描述清单）
│   │   ├── card/                        # 卡片周边类型
│   │   │   ├── interface.rs             # AgentInterface / Capabilities / Provider
│   │   │   ├── skill.rs                 # AgentSkill + 鉴权方案声明
│   │   │   └── build.rs                 # 从项目 Agent 生成 skill 的映射
│   │   ├── task_store/                  # 任务存储与状态机
│   │   │   ├── mod.rs                   # TaskStore trait + 公开导出
│   │   │   ├── memory.rs                # InMemoryTaskStore（进程内 HashMap）
│   │   │   ├── sqlite.rs                # SqliteTaskStore（持久化）
│   │   │   ├── session.rs               # SessionTaskStore（任务状态存进 Session.state）
│   │   │   └── lifecycle.rs             # 状态机 + 历史裁剪 + 产物拼接（纯函数）
│   │   ├── server/                      # 服务端
│   │   │   ├── mod.rs                   # A2AServer / A2AServerState + 路由
│   │   │   ├── handlers.rs              # HTTP 端点与鉴权
│   │   │   ├── task.rs                  # 任务校验 / 定位 / 合并
│   │   │   ├── dispatch.rs              # 方法分派
│   │   │   ├── executor.rs              # 协议 ↔ runtime 桥
│   │   │   └── streaming.rs             # SSE 响应
│   │   ├── client/                      # 客户端
│   │   │   ├── mod.rs                   # A2AClient + 调用原语
│   │   │   ├── discovery.rs             # Agent Card 发现
│   │   │   ├── messaging.rs             # 发消息（阻塞 / 流式）
│   │   │   └── tasks.rs                 # 查询 / 列表 / 取消 / 扩展卡片
│   │   ├── client_tool.rs               # 远端 A2A agent → 本地 Tool
│   │   ├── auth.rs                      # HTTP Bearer Token 鉴权
│   │   └── sse.rs                       # SSE 解析（服务端/客户端共用）
│   │
│   ├── session.rs
│   ├── session/                         # ── 会话 ──
│   │   ├── model.rs                     # Session / State / PendingToolCall
│   │   ├── cost.rs                      # CostConfig（上下文/记忆/工具结果压缩）
│   │   ├── session_manager.rs           # SessionManager trait + 内存实现
│   │   ├── sqlite_manager.rs            # SqliteSessionManager（JSON 落库）
│   │   └── tool_confirmation.rs         # 审批协议与存取
│   │
│   ├── sandbox.rs
│   ├── sandbox/                         # ── 代码沙箱 ──
│   │   ├── config.rs                    # 环境变量开关
│   │   ├── podman.rs                    # Podman / Docker 容器执行器
│   │   ├── runner.rs                    # runner.py 内嵌（include_str!）
│   │   ├── bridge.rs                    # 宿主工具 ↔ 沙箱回调协议
│   │   └── workspace.rs                 # 工作区路径校验
│   │
│   ├── multi_agent.rs
│   ├── multi_agent/                     # ── 多智能体 ──
│   │   ├── node.rs                      # AgentNode trait
│   │   └── workflow/
│   │       ├── sequential.rs  parallel.rs  loop.rs
│   │
│   ├── planning.rs
│   ├── planning/task.rs                 # Task / TaskStatus
│   │
│   ├── gaia.rs
│   ├── gaia/                            # ── 基准评测 ──
│   │   ├── dataset.rs  evaluator.rs  model.rs  solver.rs
│   │
│   ├── eval.rs                          # 门面：采集层总览
│   ├── eval/                            # ── 可观测性 / 评估采集层 ──
│   │   ├── genai.rs                     # GenAI 语义约定属性构造器
│   │   ├── transcript.rs                # Transcript / TranscriptMessage / TranscriptPart
│   │   ├── outcome.rs                   # OutcomeSnapshot / OutcomeSource
│   │   ├── jsonl.rs                     # TraceRecord / JsonlTraceWriter
│   │   ├── cost.rs                      # token → 成本估算（需显式配置单价）
│   │   ├── redact.rs                    # 遥测内容脱敏
│   │   ├── telemetry.rs                 # 门面：Telemetry / TelemetryConfig
│   │   ├── telemetry/                   # ── OTel 装配 ──
│   │   │   ├── config.rs                # 三个开关与环境变量读取
│   │   │   ├── exporter.rs              # 端点 / 认证头 / 协议
│   │   │   ├── provider.rs              # provider 构建与 Tokio runtime 处理
│   │   │   ├── trace_id.rs              # 固定 trace id 生成器
│   │ │   │   └── tests.rs
│   │   └── observer/                    # ── AgentObserver 的后端实现 ──
│   │       ├── mod.rs                   # OTel 观测器的公开导出
│   │       ├── otel.rs                  # 门面
│   │       └── otel/                    # ── 唯一认识 opentelemetry 的地方 ──
│   │           ├── observer.rs           # OtelObserver：AgentObserver 实现
│   │           ├── sink.rs               # OtelSpanSink：ScopeSink 实现
│   │           ├── content.rs            # 根 span 的输入/输出消息属性
│   │           └── tests.rs
│   │
│   ├── evolution.rs                     # 门面：RSI 进化引擎总览
│   ├── evolution/                       # ── RSI 进化引擎（eval 的消费者）──
│   │   ├── genome.rs                    # 基因组捕获 + 全维度整树派生
│   │   ├── case.rs                      # capability / regression 用例加载
│   │   ├── metrics/                     # 工具 / 链路 / 回答 / 延迟 / token / 成本
│   │   │   ├── mod.rs                   # 公共导出
│   │   │   ├── model.rs                 # ToolCall / RunOutcome / RunMetrics / 聚合类型
│   │   │   ├── aggregate.rs             # 逐用例聚合 + Pareto 选择
│   │   │   ├── evaluate.rs              # 单次运行打分
│   │   │   ├── tools.rs                 # 工具正确性 + 入参覆盖
│   │   │   ├── chain.rs                 # 链路 LCS
│   │   │   ├── answer.rs                # 回答准确率
│   │   │   ├── paired.rs                # 配对通过标记
│   │   │   └── tests.rs                 # 指标计算测试
│   │   ├── judge.rs                     # 回答准确率 LLM Judge
│   │   ├── candidate/                   # 7 类候选生成（工具归属感知）
│   │   │   ├── mod.rs                   # 编排 + Dimension / Candidate / 共享工具
│   │   │   ├── no_failure.rs            # 全绿时的成本 / 预算 / 模型探索
│   │   │   ├── prompt.rs                # 提示词候选
│   │   │   ├── tools.rs                 # 工具策略 + 工具链路
│   │   │   ├── model.rs                 # 模型替换
│   │   │   ├── budget.rs                # 步数 / max_tokens
│   │   │   ├── temperature.rs           # 温度
│   │   │   └── tests.rs                 # 候选生成测试
│   │   ├── experiment.rs                # 回放实验与评估温度固定
│   │   ├── gate/                        # 多目标门槛
│   │   │   ├── mod.rs                   # Decision / decide / decide_with_targets 编排
│   │   │   ├── targets.rs               # 目标用例 pass^k 检查
│   │   │   ├── guards.rs                # 回归 / 回答 / 工具 / 链路 / 延迟 / token / 成本守卫
│   │   │   ├── verdict.rs               # 三档判定 + 成本改善
│   │   │   ├── holdout.rs               # 隐藏测试集劣化否决
│   │   │   ├── rollback.rs              # 自动回滚判定
│   │   │   ├── stats.rs                 # 配对计数 + McNemar
│   │   │   └── tests.rs                 # 门槛判定测试
│   │   ├── live.rs                      # LiveTree 热替换 / 回滚
│   │   ├── registry.rs                  # 模型注册表
│   │   ├── cycle.rs                     # 门面：证据→候选→回放→判定→生效
│   │   ├── cycle/                       # ── 循环阶段拆分 ──
│   │   │   ├── outcome.rs               # CycleOutcome / CandidateOutcome / PromotionAudit
│   │   │   ├── stages.rs                # run() 的六个阶段函数
│   │   │   └── tests.rs
│   │   ├── store/                       # .zephyr/evolution.db
│   │   │   ├── mod.rs                   # EvolutionStore + open + now_iso8601
│   │   │   ├── schema.rs                # 建表 / 迁移 / 索引
│   │   │   ├── genomes.rs               # 基因组读写与生效版本
│   │   │   ├── activation.rs            # 提升审计
│   │   │   ├── hints.rs                 # 待淘汰规则
│   │   │   ├── runs.rs                  # 逐次运行指标 / 聚合恢复
│   │   │   ├── meta.rs                  # 元目标状态
│   │   │   └── tests.rs                 # 持久化测试
│   │   ├── budget.rs                    # 单轮 token 预算
│   │   ├── curriculum.rs                # 课程排序（tier → 失败率 → case_id）
│   │   ├── forgetting.rs                # 淘汰已证伪的进化规则
│   │   ├── holdout.rs                   # 隐藏测试集切分
│   │   ├── isolation.rs                 # 评估期工具白名单
│   │   ├── pricing.rs                   # 内置可核实单价 + 三级覆盖
│   │   ├── proposal.rs                  # LLM 提案（带证据引用）
│   │   └── meta.rs                      # 元改进（提案模板版本化）
│   │
│   └── bin/
│       ├── gaia.rs                      # GAIA 评测入口
│       └── wikipedia_mcp_server.rs      # 本地 MCP Server
│
├── tests/
│   ├── layer_boundaries.rs              # 分层依赖方向
│   ├── replan_control_flow.rs           # 重规划控制流
│   ├── prompt_overrides.rs              # 提示词热替换
│   ├── strategy_memory.rs               # 策略规则记忆
│   ├── evolution_gate_parity.rs         # Rust / Python 门槛口径一致
│   ├── evolution_target_alignment.rs    # 目标口径统一
│   ├── evolution_holdout.rs             # 隐藏测试集
│   ├── evolution_isolation.rs           # 评估隔离
│   ├── evolution_curriculum.rs          # 课程排序
│   ├── evolution_pricing.rs             # 成本与定价
│   └── evolution_forgetting.rs          # 遗忘机制
│
├── eval/                                # ── 外部评估层（Python）──
│   ├── trace_case.py                    # TraceCase 数据契约 + JSONL 加载
│   ├── deterministic_metrics.py         # 工具正确性 / 终态断言 / schema 断言
│   ├── case_tiers.py                    # 用例分层 + 课程排序
│   ├── pass_k.py                        # Wilson 置信区间 + pass^k + McNemar
│   ├── promotion_gate.py                # 提升门槛三档判定
│   ├── feedback_gate.py                 # Feedback 判定（复用确定性指标）
│   ├── test_deepeval_gate.py            # CI 门禁 CLI
│   ├── test_deepeval_native.py          # DeepEval 原生 assert_test
│   ├── test_contracts.py                # 采集层 ↔ 评判层数据契约
│   ├── badcase_to_regression.py         # Badcase 回流脚本
│   ├── observe.py                       # 指标观测报告（从 ClickHouse 聚合）
│   ├── show_trace.py                    # 按 trace id 渲染 Langfuse span 树
│   ├── requirements.txt                 # Python 依赖（可选）
│   └── cases/
│       ├── regression.jsonl             # CI 回归集
│       ├── capability.jsonl             # 能力用例
│       └── examples/known_bad.jsonl     # 已知坏例（不参与门禁）
│
└── docker/langfuse/                     # ── 本地中间件 ──
    ├── docker-compose.yml               # Langfuse v4 栈（web / worker / ClickHouse / …）
    ├── generate-env.sh                  # 生成随机密钥与初始 API key（.env 不入库）
    └── .env                             # 本地密钥（gitignore）
```

CI 门禁定义在 `.github/workflows/eval-gate.yml`，主要 job：
`rust-checks`（fmt + clippy + test）、`regression-gate`（确定性回归）、`pass-k-gate`（稳定性）、`observability`（Langfuse 可用性探测），以及定时运行的 `badcase-refill`。
