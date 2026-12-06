# 已知限制与改进方向

> 本表只列**当前代码仍然存在**的限制；已落地的项移到底部「已解决」表，避免把历史待办当成现状。

| 现状                                                                  | 改进方向                                                                                                    |
| --------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------- |
| `ContextOptimizer.compaction` 的 `enable_compaction` 默认关闭         | 按场景开启                                                                                                  |
| 危险工具确认是阻塞式终端 `stdin` 读取                                 | 抽象为异步确认接口，适配 GUI / Web                                                                          |
| 控制面只有终端：提示词 / 工具 / RAG 只能改代码并重启                  | Tauri 控制台（RFC 0003：`docs/rfcs/0003-tauri-agent-console.md`）                                           |
| 工具启用写死在 `src/app/builder.rs`，运行时不可决策                   | `ToolRegistry` + `ToolPolicy`（JSON 持久化，重启生效）                                                      |
| 本地只有 JSONL 文本，没有 trace 索引与逐步事件步号                    | `LocalTraceStore` + `LiveObserver` + `step_markers`                                                         |
| capability 仍有偶发波动：temperature=0 也不完全消除模型随机性         | 增加 trials / 更强规则，或引入可复现的模型采样参数                                                          |
| 热替换只覆盖 genome 中的维度；新增工具/agent 拓扑仍需重启             | 把工具注册表与拓扑也纳入可版本化配置                                                                        |
| 自动回滚只在样本口径一致且退化超过保守阈值时触发                      | 引入更稳定的监控样本与在线漂移检测                                                                          |
| 当前用例的上下文约 3.4k token，其中工具 schema 占 70.8%               | 按需工具披露 / 精简工具描述 / 把低频工具移出 assistant                                                      |
| LLM 提案可能通过证据校验但实际无效                                    | 由回放与目标守卫拒绝；可增加提案规则的真实性/可执行性约束                                                   |
| 元改进只比较“被接受的候选”；底层用例太难时两个模板都可能没有候选      | 提供可解的元评估用例，或对提案做更细的可执行性验证                                                          |
| 当前用例的上下文低于压缩/摘要阈值，压缩类成本杠杆难以触发             | 增加长上下文用例，或按实际请求大小动态设定阈值                                                              |
| 沙箱的 `--timeout` 等 flag 是 Podman 专属，Docker 下会被跳过          | 抽象容器运行时接口（`podman` / `docker` 已可用，缺的是 flag 差异的完整抽象）                                |
| `MAX_TRANSFERS = 8` 为固定常量                                        | 改为可配置项                                                                                                |
| 沙箱 `lifetime` 到期后需重建会话，状态不跨容器                        | 引入可持久化工作区卷                                                                                        |
| 取消 future 不保证终止已 spawn 的沙箱子进程                           | 把 `Cancellation` 继续传入沙箱执行器                                                                        |
| 终端启动仍生成新的 `chat-<uuid>`，未按历史 session id 恢复            | 增加 `--resume` / 最近会话恢复                                                                              |
| 只统计 token/成本，没有每回合/每任务的强制预算上限                    | 在 `ExecutionContext` 上增加 budget 并在超限时中止（进化层的单轮预算不覆盖用户回合）                        |
| 流式输出直接打印增量，不做 Markdown 后处理                            | 引入增量渲染器；当前可设 `ZEPHYR_STREAMING=0` 退回 termimad                                                 |
| RAG 重排是基于词覆盖的确定性重排，不是语义 reranker                   | 接入 cross-encoder 或 LLM reranker，并复用 `recall@k` / `MRR` 评估                                          |
| A2A SSE 只发状态/产物事件，没有 token 级增量                          | 协议层无 token delta 定义；如需实时文本可另加扩展事件                                                       |
| A2A 服务端路径不调用 `Evaluator::finish_turn()`，不产生 JSONL 投影    | 在 `src/a2a/server/executor.rs` 收尾处补一次 `finish_turn()`                                                |
| 跨进程 A2A 没有 W3C `traceparent` 传播，远端会另起一棵独立 trace 树   | 在 A2A 客户端/服务端注入与提取 trace 上下文                                                                 |
| A2A 服务端默认绑定 `127.0.0.1`，无 TLS                                | 对外暴露时加反向代理终结 TLS                                                                                |
| A2A 鉴权仅支持 Bearer Token 一种方案                                  | 扩展 `Authenticator` 支持 OAuth2 / mTLS                                                                     |
| A2A 推送通知（`PushNotificationConfig`）未实现                        | 按规范补齐 webhook 回调                                                                                     |
| 采集层不内置评分，Judge 与门禁均需外部中间件在线                      | 提供轻量本地降级（规则评分）供离线开发                                                                      |
| JSONL 轨迹只落本地文件，无跨进程汇聚                                  | 增加可选的 HTTP 上报端点                                                                                    |
| OTLP 导出失败仅告警，不阻断主流程                                     | 增加采样率与失败率指标上报                                                                                  |
| `src/constant/prompts.rs` 的 `SYSTEM_INSTRUCTION` 只被示例使用，生产路径不用  | 让终端提示词也走 `src/app/prompts.rs`，或降级到示例内                                                       |

> **已解决的历史限制**（此前版本曾列为待办，现已落地）：
>
> | 历史限制                                             | 现状                                                                                          |
> | ---------------------------------------------------- | --------------------------------------------------------------------------------------------- |
> | 自动进化每轮消耗真实 token，没有单轮预算硬上限       | `ZEPHYR_EVOLUTION_MAX_TOKENS`，超限跳过候选并可见（`src/evolution/budget.rs`）                |
> | 自动提升会直接热替换生效版本，用户看不见、无法否决   | `activation_audit` 审计账 + `/evolve-log`（`src/evolution/store/`）                         |
> | 进化层没有遗忘机制：版本/提案只增不减                | 淘汰被明确证伪的进化规则，`evolved_hints` 记账 + 跨轮待淘汰清单（`src/evolution/forgetting.rs`）|
> | 提案可见的用例与判分用例同源，过拟合不可区分         | `src/evolution/holdout.rs`：holdout 对提案者隐藏，仍参与判分；劣化即硬否决                    |
> | 进化评估没有沙箱，危险工具全可用                     | `src/evolution/isolation.rs`：评估期工具白名单，从用例 `expected_tools` 推导                   |
> | 模型注册表未内置价格，成本门槛需手工配置             | `src/evolution/pricing.rs`：内置可核实默认价（带来源/生效月份）+ 三级覆盖                     |
> | 目标守卫只要求 capability 用例改善，其他 tier 被绕过 | 「必须修的」= 全部 tier 的 `pass_k < 1.0`，门槛用 `pass_k` 判定（`tests/evolution_target_alignment.rs`）|
> | `think()` 硬编码模型常量                             | 已改为 `self.model()`，并支持 `ZEPHYR_MODEL_*` 覆盖                                            |
> | 向量检索全表扫描 + 内存算余弦                        | 知识库走 sqlite-vec `vec0` 近似最近邻（O(log N)）                                              |
> | 知识库只有向量召回，无关键词召回                     | 已补 FTS5 + BM25，两路 RRF 融合排序                                                            |
> | 同 id 重复入库旧切片残留                             | `replace_chunks()` 先删旧切片再写新切片，入库幂等                                              |
> | `ToolBox` 为裸 `HashMap`，规则散落调用点             | 升为具名 `struct`，规则收进类型                                                                |
> | 会话与 A2A 任务只在内存，重启即丢                    | 默认 `SqliteSessionManager` / `SqliteTaskStore`                                                |
> | A2A 异步模式不执行、取消只改状态                     | `returnImmediately` 后台执行；`CancelTask` 取消 LLM/工具                                       |
> | 文件工具可访问任意路径                               | `ZEPHYR_WORKSPACE_ROOT` + canonicalize + zip-slip 防护                                         |
> | 工具输出可被当作指令执行                             | 统一 `<tool_output>` 包装 + 固定安全指令                                                       |
> | 主 LLM 路径无超时/重试、无真流式                     | `llm::retry` + SSE 流式 + 未吐字失败回退                                                       |
> | 轨迹没有 token/成本/步数/转移路径                    | `TraceRecord` 新增对应字段与可选成本估算                                                       |
> | 三个模块环（agent ↔ llm/session/tool）               | 共享内核下沉 + `tests/layer_boundaries.rs` 守护                                                |
