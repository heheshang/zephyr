# RFC 0001: Zephyr 的 RSI（Recursive Self-Improvement）改造建议

> RFC：0001
> 状态：**Superseded**（被 `src/evolution/` 六维进化引擎取代）
> 类型：设计提案
> 创建：2026-12-04
>
> 基于 2025 年 RSI 综述族的三篇核心工作，结合本仓库现状给出可落地的改造路线。
>
> - _Towards AI That Improves Itself: A Survey of Recursive Self-Improvement_（哈工大(深圳)/港大/国大，2025）
> - _The Path to Recursive Self-Improving Agents_（阿里巴巴，2025）
> - _A Survey of Self-Evolving Agents_（港科大广 / CMU / UCSD，2025）
>
> **状态更新（2026-12-04）**：本文件描述的 `src/improve/` 已被 `src/evolution/` 六维进化引擎替换。
> 本文保留作为**早期 RSI（仅提示词单维）设计记录**；当前实现与真实进化结果见 README「阶段 ㉖ RSI 进化引擎 v2」
> 以及 `src/evolution/`。

---

## 零、实施进度

| 期  | 目标                     | 状态          | 关键产出                                                                                                          |
| --- | ------------------------ | ------------- | ----------------------------------------------------------------------------------------------------------------- |
| 一  | 可编辑目标与版本载体     | ✅ **已实现** | `src/improve/`（`target.rs` / `store.rs` / `prompt_store.rs`）、`src/app/improve_runner.rs`、`.zephyr/improve.db` |
| 二  | Proposal + Feedback 打通 | ✅ **已实现** | `evidence.rs` / `proposal.rs` / `feedback.rs` / `cycle.rs`、`eval/feedback_gate.py`、`/improve` 命令              |
| 三  | Optimization + 回滚      | ✅ **已实现** | `replay.rs`（回放评估）、`gate.rs` + `eval/promotion_gate.py`（三档判定）                                         |
| 四  | 改进机制自身可改进       | ✅ **已实现** | `meta.rs` / `meta_store.rs` / `meta_cycle.rs`、`meta_prompt.txt`、`resolve_meta`                                  |

### 第一期已交付的能力

- **τ1（提示词）成为可编辑目标**，三级优先级：内置常量 < 磁盘 `.zephyr/prompts/<agent>.md` < 被接受的改进版本。
- **状态继承载体**：`.zephyr/improve.db` 的三张表（`proposals` / `evaluations` / `active_versions`），
  满足 RSI 综述对继承状态 _"explicit, reloadable, versioned, and traceable"_ 的要求。
- **证据门槛**：`improve::validate` 拒绝无证据引用、或理由未提及所引用证据的候选。
- **可回滚**：`rollback_to` 让生效版本指回旧候选，版本号继续递增（历史里能看出发生过回滚）。
- **可选能力降级**：改进层不可用时只 warning，提示词回退到内置常量；`ZEPHYR_IMPROVE_ENABLED=0` 可完全关闭。
- **可观测**：`/status` 显示 `customized prompts:`，用户能看出"现在跑的不是内置提示词"。

### 第二期已交付的能力

- **证据层**（`src/improve/evidence.rs`）：把带 `success_criteria` 的失败案例
  变成**有稳定 id、可被引用**的证据对象。没有验收条件的行**不算证据**——
  没有判定依据的轨迹不构成"失败"的证明。
  证据来自 `eval/cases/regression.jsonl` 与 `eval/cases/examples/known_bad.jsonl`，
  与 CI 门禁读的是**同一份文件**。
- **Proposal 生成**（`src/improve/proposal.rs`）：结构化 LLM 输出（JSON Schema 强制），
  强制模型给出 `evidence_refs`；**幻觉引用**（引用了输入里没有的 id）会被拒绝。
  提案针对证据里的 `agent_name`——改 A 的提示词修 B 的错是无效的。
- **Feedback 判定**（`src/improve/feedback.rs` + `eval/feedback_gate.py`）：
  **复用** `eval/deterministic_metrics.py`，Rust 侧不重写任何判定逻辑。
  判定口径只有一份，避免"改进门禁说通过、CI 说失败"。
- **整树派生**（`src/agent/tree.rs::derive_tree`）：候选提示词替换后
  **整棵树**一起派生，父子关系保持完整——只替换根节点会得到断链的树，
  转移能力静默失效。
- **三条硬规则**：没有证据就没有提案 → 提案必须带证据 → 只有通过评估才生效。
  改进循环**不可能**在没有依据的情况下改变系统行为。
- **保守默认**：`auto_promote` 默认 `false`。提升是人的决定——
  几条 badcase 不足以支撑自动提升，真正的 L4 递归需要的是**判定门槛**（第三期）。

### 两期**没有**做的事（避免误解）

- 没有自动生成候选的**线上触发入口**（`/improve` 只读，不触发循环）；
- 没有自动判定接受/拒绝的**promotion 门槛**（pass^k Wilson 下界等）；
- 没有改 `ReflectionTool` 的 `need_replan` 消费（属于独立的一条建议）；
- 没有动 `src/agent/` 的封装与依赖方向——`src/improve/` 站在 `src/eval/` **上层**，
  对 `opentelemetry` 零依赖。

---

## ⚠️ 第二期的致命缺陷与第三期的修复

这一节记录一个**在实现过程中发现的设计缺陷**，以及它的修复。
保留下来是因为它揭示了 RSI 实现里一个容易反复踩的坑。

### 缺陷：判定器喂的是「历史轨迹」，不是「候选跑出来的轨迹」

第二期的 `FeedbackRunner` 把**历史失败轨迹**交给判定器重新判定。
判定器本身完全正确——它算的就是「这次运行的工具调用对不对」。

问题出在**喂给它的东西**：

```text
候选 = 完全无关的提示词   → passed=false, score=0.0
候选 = 另一个候选         → passed=false, score=0.0
候选 = 严格遵循原提示词     → passed=false, score=0.0
```

**判定结果与候选提示词完全无关。**

原因很直白：历史轨迹里的工具调用是**已经发生的事实**。
重新判定它，判的还是那次历史运行，永远不会因为候选提示词改变。
于是那时的判定器是一盏**永远亮的红灯**——它无法区分好候选与坏候选，
第二期的 Feedback 阶段**实际上没有起到任何筛选作用**。

### 修复：回放（replay）

要判定候选提示词好不好，必须**用它跑一遍**：

```text
证据（输入 + 期望）
     │
     ▼
┌──────────────┐
│  回放（replay）│ ← 真正执行 agent，用候选提示词
└──────────────┘
     │ 产生新的 Transcript（新的工具调用、新的输出）
     ▼
判定器 ──▶ 拿**新**轨迹去判定
```

判定器**不需要改**——它一直是对的。错的是喂给它的东西。
`src/improve/replay.rs` 负责回放：派生候选树 → 执行 agent →
采集新的 Transcript → 转成判定器能吃的形状。

> **判定口径仍然只有一份**：`eval/feedback_gate.py` 复用
> `eval/deterministic_metrics.py`。回放结果被转成**与历史轨迹同形**的
> 记录，判定器因此完全不知道（也不需要知道）它拿到的是历史还是回放。

### 回归测试

`the_gate_verdict_depends_on_the_candidate_not_just_the_history`
锁定了这个性质：同样的证据下，实际轨迹不同 → 判定必须不同。

### 教训

> 「让 LLM 评估自己的产出」不够——必须**让产出真的发生**，再评估发生的结果。
> 一个不依赖被评估对象的判定器，永远无法评估那个对象。

---

## 第三期：Optimization + promotion 门槛 ✅ 已实现

### 三档结论

| 结论                | 含义                             | 何时                     |
| ------------------- | -------------------------------- | ------------------------ |
| `Accept`            | 证据充分，候选确实更好           | 修复显著且未引入退化     |
| `NeedsMoreEvidence` | **样本不足**，不能下结论         | 跑次不够 / 修复不显著    |
| `Reject`            | 证据充分，候选没改进或引入了退化 | 有退化 / 持平 / 候选不稳 |

### 判定流程（`eval/promotion_gate.py`）

1. **样本量检查**——每条用例的试验次数 < `min_trials`（默认 3）→ `needs_more_evidence`；
2. **逐用例比较**——
   - `b` = 基线全对但候选不全对（**退化**）；
   - `c` = 基线不全对但候选全对（**修复**）；
3. **有退化 → 拒绝**——候选引入了新的不稳定，不管它修了多少；
4. **无修复 → 拒绝**——持平不算改进；
5. **McNemar 配对检验**——`c` 个修复是否显著；不显著 → `needs_more_evidence`。

### 三个关键取舍

1. **判定逻辑只在 Python 一份**。`src/improve/gate.rs` 是**薄壳**，
   复用 `eval/pass_k.py` 的 Wilson 下界与 McNemar 检验——
   与 CI 门禁同源。Rust 侧再写一份，两边就会漂移。
2. **"样本不足"必须单列一档**。当成「通过」→ 用噪音改系统，循环变成随机游走；
   当成「拒绝」→ 证据永远攒不够，循环永远不前进。正确做法是**承认"不知道"**。
3. **持平不算改进**。"不比原来差"不等于"更好"——否则一个毫无改进的候选
   也能被采纳，那不叫改进，叫换字体。

### 实现中的取舍：pass@k 还是 pass^k

第一版 Rust 实现把两者混用了——`pass_rate` 取「该用例 k 次里最好的一次」
（pass@k 口径），但门槛要求 1.0（pass^k 口径）。两者语义相反，
单元测试立刻暴露了这个不一致。

最终**统一到 pass^k**（k 次全对才算可靠），因为：

- 面向的是「用户一致性」，不是「重试几次总有一次对」；
- 与 `eval/pass_k.py` 的 `pass_k()` 口径一致；
- 「一条用例在 k 次里失败过一次」对用户来说就是「时好时坏」。

顺带一提，McNemar 检验有个统计学事实：**修复 3 条不够显著**（p=0.25），
需要 6 条（p=0.031）才能达到 5% 显著性。这不是 bug——
修复 3 条本来就很难与运气区分开。门槛因此诚实地报 `needs_more_evidence`。

### 验收（已通过）

- 三档结论确实分得开 ✅（`the_promotion_gate_distinguishes_the_three_verdicts`）
- Rust 薄壳与 Python 判定一致 ✅（`the_rust_promotion_gate_agrees_with_the_python_one`）
- 回放产出的轨迹能真正改变判定 ✅（`the_gate_verdict_depends_on_the_candidate_not_just_the_history`）
- 361 个测试通过、clippy 零警告 ✅

## 一、RSI 论文的核心结论（速览）

### 1.1 两篇综述给出的判定标准

RSI 综述把「自我改进」切成**四个阶段**，关键区分点是**状态继承**（state inheritance）：

| 阶段                     | 含义                                                 | 判据                           |
| ------------------------ | ---------------------------------------------------- | ------------------------------ |
| Evolution（演化）        | 只改进当前产出/轨迹，**不保留**                      | 改完即丢                       |
| Self-Evolution（自演化） | 保留被接受的改进，后续任务复用                       | 跨 run 生效                    |
| Meta-Evolution（元演化） | 改动**产生/评估/应用**后续改进的机制本身             | proposer/verifier/updater 变了 |
| **RSI（递归自改进）**    | 上一轮被接受的改进，成为**下一轮改进循环的起始状态** | 继承 + 继续优化                |

> "The boundary between self-evolution and RSI is therefore not persistence alone: self-evolution requires that a retained improvement affects later tasks or executions, whereas RSI requires that the accepted improvement becomes part of the starting state of a later Proposal–Feedback–Optimization cycle."

两个必须分清的强度等级：

- **Minimal RSI（最小递归）**：只有跨轮状态继承。
- **Recursive Progress（递归进展）**：更强的声明——继承的状态**确实让改进器本身变好了**，公式化为 \(\Phi*k(s*{t+1}, m\_{t+1}) \neq \Phi_k(s_t, m_t)\)，其中 \(\Phi_k = (P_k, E_k, V_k, U_k, B_k)\) 是「提案机制 / 执行环境 / 验证器 / 更新策略 / 资源分配规则」。

综述特别强调：\(\Phi_k\) 里**改随机种子、缓存、日志格式、提示词措辞、工具默认值，都不算**递归进展，除非它是被声明的干预项、有 provenance、有验证证据。

### 1.2 阿里综述的五级能力标尺

把 agent 系统形式化为耦合演化状态 \(x*t = (M_t, H_t, D_t, T_t, I*{mpt})\)：

| 组件         | 含义                                                              | Zephyr 对应物                                       |
| ------------ | ----------------------------------------------------------------- | --------------------------------------------------- |
| \(M_t\)      | 基础模型                                                          | `qwen-plus`（`GPT_6_LUNA_PRO_MODEL`）——**不可演化** |
| \(H_t\)      | **Agent Harness**（执行层：模型看到什么、能做什么、工作流怎么跑） | `src/agent/` + `src/app/prompts.rs` + `src/tool/`   |
| \(D_t\)      | Agent 数据系统                                                    | `src/memory/` + `src/knowledge/` + `eval/cases/`    |
| \(T_t\)      | Agent Trainer                                                     | **缺失**（本项目无权重更新）                        |
| \(I\_{mpt}\) | **改进机制本身**                                                  | **缺失**（本项目无自动提案/评估/集成）              |

| 级别 | 类别               | 自主提案 | 自主实现 | 自主验证 | 改进改进机制 | 领域泛化 |
| ---- | ------------------ | -------- | -------- | -------- | ------------ | -------- |
| L1   | 手工改进           |          |          |          |              |          |
| L2   | 辅助改进           | ✓        |          |          |              |          |
| L3   | **程序化自改进**   | ✓        | ✓        | ✓        |              |          |
| L4   | **有界递归自改进** | ✓        | ✓        | ✓        | ✓            |          |
| L5   | 通用递归自改进     | ✓        | ✓        | ✓        | ✓            | ✓        |

**Zephyr 当前所处位置**：**L4 已达成，L5 的"领域泛化"已达成机制层**
（`EvidenceSource` 可插拔，见下文"四期之后"一节）。

⚠️ **不要直接宣称 L5**——L5 的"通用递归"还有一层要求没验证：
把改进机制部署到**另一个真实系统**上跑通。那需要另一个系统真实的
badcase 语料与评测集，本仓库没有。当前做到的是**机制层可迁移**：
换领域只需换证据适配器，机制代码不动。

**阿里综述的四步流程**：Diagnose → Propose → Evaluate → Integrate。

### 1.2b 第二套阶梯：按「改什么」分（并列记录，不替换）

上一节的阶梯按**自主性维度数**分。另一套阶梯按**改什么**分——
两套轴完全不同，**各自有用**，所以并列记录而不是二选一。

| 级别 | 按「改什么」的定义                   | 仓库对应物                                        | 状态 |
| ---- | ------------------------------------ | ------------------------------------------------- | ---- |
| L1   | 按人类定好的流程试错、保留高分结果   | `src/app/`（手工改提示词）+ `LiveTree::activate`  | ✅   |
| L2   | 自己选优化策略和改写目标             | `Dimension` 六维候选 + `generate_candidates`      | ✅   |
| L3   | 自己规划学习数据、任务课程           | `src/evolution/curriculum.rs`（课程排序）         | ✅   |
| L4   | 上线后根据真实环境持续更新记忆和技能 | `src/memory/`（事实 + 策略规则）                  | ✅   |
| L5   | 改写搜索算法、评估机制和训练逻辑本身 | `src/improve/meta.rs`（只开放 \(P_k\) / \(B_k\)） | ⚠️   |

**两套阶梯的关系**：本节（自主性）与上节（改什么）是**正交**的。
仓库在上节是 L4，在本节是 L2/L4——**两个维度同时达标才算完整**。

**本节剩下一个 ⚠️ 的说明**：

- **L5（改写搜索算法、评估机制和训练逻辑本身）**：
  仓库的元改进只开放 \(P_k\)（提案提示词）与 \(B_k\)（预算），
  \(V_k\)（评估机制）被**刻意锁死**
  （`MetaTargetKind::from_str("meta.promotion_gate")` 返回 `None`）。

  这一条**是刻意的、也是对的**——改门槛 = 改裁判，
  裁判能自己改自己就会自己给自己发奖牌。
  仓库的取舍比文章更保守，但理由成立（见本文档第四期）。

- **L3 已补齐**：`src/evolution/curriculum.rs` 把 CI 侧的排序规则
  （tier → 失败率 → `case_id`）搬进**进化循环**，
  用例选择从 `max_cases` **纯位置截断**改成**按课程排序取前 N 条**，
  提案证据也按同一顺序。
  详见 [`docs/design/evolution-curriculum.md`](../design/evolution-curriculum.md)。

### 1.3 自演化 agent 综述的「改什么」四支柱

\(\Pi = (\Gamma, \{\psi_i\}, \{C_i\}, \{W_i\})\)：

| 支柱         | 含义                        | 典型工作                                                                  |
| ------------ | --------------------------- | ------------------------------------------------------------------------- |
| Models       | 模型权重                    | Self-Challenging Agent、Self-Rewarding Self-Improving                     |
| **Context**  | 指令（prompt）+ 长期记忆    | Expel（经验蒸馏成规则）、Agent Workflow Memory、APE/ProTeGi/PromptBreeder |
| **Tools**    | 工具集的发现/创造/精修/管理 | Voyager、CREATOR、LearnAct                                                |
| Architecture | 拓扑与协作结构              | EvoAgent、AgentSquare、MASS                                               |

### 1.4 对本项目最关键的三条

1. **Proposal → Feedback → Optimization 三段必须解耦**：
   - Proposal 选一个**可编辑目标** \(\tau_t\)，生成候选状态 \(\tilde{s}\_t\)；
   - Feedback 把候选跑起来产生观测 \(o_t = E(\tilde{s}\_t)\)，再由**独立的验证器** \(V\) 解释成证据 \(r_t = V(s_t, \tilde{s}\_t, o_t)\)；
   - Optimization 用更新策略 \(U\) 决定 retain / revise / reject / promote / **rollback**。

   > "favorable evidence does not by itself authorize a persistent change" —— 好结果 ≠ 自动落库。

2. **观测 ≠ 判断**。仓库的 `src/eval/` 已经把这层做对了（采集层不打分），这是**现成的巨大优势**，但目前只用于「看」，没有接上「改」。

3. **继承必须显式、可重载、可版本化、可追溯**。综述原文：_"a transient context effect, random seed, cache entry, logging change, or accidental tool configuration change is not sufficient unless it is declared, retained, and evaluated as the intervention."_

---

## 二、Zephyr 现状盘点：已经站在 L2/L3 的门口

### 2.1 已有资产（对应 RSI 的哪些部分）

```
                    ┌─────────────────────────────────────────┐
                    │      Zephyr 现状 → RSI 组件映射          │
                    └─────────────────────────────────────────┘

  M（模型）      qwen-plus 固定         → 不可演化，也不打算演化 ✓
  ─────────────────────────────────────────────────────────
  H（Harness）   prompts.rs（提示词）    → ★ 可编辑目标 #1
                 tool/（工具集）          → ★ 可编辑目标 #2
                 agent/tree.rs（拓扑）    → ★ 可编辑目标 #3
                 multi_agent/workflow    → ★ 可编辑目标 #4
  ─────────────────────────────────────────────────────────
  D（数据）      memory/（任务记忆）      → ★ 数据系统
                 knowledge/（文档库）      → ★ 数据系统
                 eval/cases/（回归集）    → ★ 评测数据
  ─────────────────────────────────────────────────────────
  反馈通道        eval/（Transcript/Outcome） → ★ Feedback 的 E + V 骨架
                 Langfuse（线上 Judge）      → ★ 已就位
                 DeepEval + pass^k（CI 门禁） → ★ 已就位
  ─────────────────────────────────────────────────────────
  I_mpt（改进机制）  —— 缺失 ——        → ★ RSI 的核心缺口
```

### 2.2 三个已经"半成"的自我改进机制

仓库里已经有三个地方在做「自我改进」的雏形，但都停在 **Evolution** 阶段（改完即丢）：

| 现有机制              | 位置                                                        | 现状                                                | 缺什么                                                                                                      |
| --------------------- | ----------------------------------------------------------- | --------------------------------------------------- | ----------------------------------------------------------------------------------------------------------- |
| **Reflection**        | `src/tool/reflection.rs`                                    | 模型自述分析 + `need_replan` 标志                   | `need_replan` 标志**没有任何下游消费**——它被写进 tool_result 就结束了，不影响控制流                         |
| **Task Memory**       | `src/memory/memory_manager.rs`                              | 从轨迹提取经验 → embedding → 去重 → 落库 → 下次注入 | 提取的是**任务层事实**（"这次算了什么"），不是**策略层规则**（"下次该怎么想"）。离 Expel 式的经验蒸馏差一层 |
| **Context Optimizer** | `src/agent/callback/before_llm_callback/context_optimizer/` | token 超阈值时压缩                                  | 是**上下文管理**，不是改进；压缩后的内容不可回滚、不可版本化                                                |

### 2.3 与 RSI 要求的差距（诚实清单）

| RSI 要求                                            | Zephyr 现状 | 差距                                                                                  |
| --------------------------------------------------- | ----------- | ------------------------------------------------------------------------------------- |
| 可编辑目标 \(\tau_t\) 的显式选择                    | 无          | 提示词/工具/拓扑都是硬编码在 `src/app/prompts.rs`、`build_toolbox()`、`builder.rs` 里 |
| Proposal 阶段                                       | 无          | 没有"生成候选改动"的载体                                                              |
| Feedback：观测 \(o_t\)                              | ✅ 完备     | `Transcript` / `Outcome` / OTel / JSONL                                               |
| Feedback：验证 \(r_t\)                              | 部分        | 有 DeepEval 确定性指标 + pass^k，但**只用于 CI 拦截**，没有「跑候选改动并对比」的能力 |
| Optimization：retain/revise/reject/promote/rollback | 无          | 没有任何持久化改动的接受/回滚机制                                                     |
| 跨轮状态继承                                        | 弱          | 记忆库跨会话保留，但记忆**不改变 agent 行为**，只作为上下文片段注入                   |
| 版本化 / provenance                                 | 无          | 提示词、工具、拓扑改动没有版本记录                                                    |
| 改进机制自身可改进（\(I\_{mpt}\)）                  | 无          | ——                                                                                    |

**判定：Zephyr 目前是 L2（辅助改进）的上沿 + L3 的零部件。**
它有高质量的 Feedback 管道（这是 L3 最难造的部分），但缺 Proposal 和 Optimization 两端。

---

## 三、改造建议（按 ROI 排序）

### 总览：10 条建议的完成状态

| 编号 | 建议                              | 状态 | 核心落地                                        |
| ---- | --------------------------------- | ---- | ----------------------------------------------- |
| 0    | 把 Harness 拆成可编辑目标         | ✅   | `TargetKind` + `EditableTarget`（选 τ1）        |
| 1    | 建立 `src/improve/` 编排层        | ✅   | 14 个模块 + 循环编排                            |
| 2    | `ImprovementStore` 版本化继承载体 | ✅   | `proposals` / `evaluations` / `active_versions` |
| 3    | Proposal 必须带证据               | ✅   | `evidence_refs` 为空直接拒绝                    |
| 4    | Feedback 复用双投影               | ✅   | Rust 只跑不判，判定交给 `eval/` 同一份          |
| 5    | instructions 可热替换             | ✅   | `derive_tree` + `run_with_instructions`         |
| 6    | Optimization 三态 + 一键回滚      | ✅   | `Verdict` 三态 + `rollback_to` + CLI            |
| 7    | `ReflectionTool` 接进控制流       | ✅   | `need_replan` 真正触发重规划                    |
| 8    | 记忆升级为策略规则（Expel）       | ✅   | `StrategyRule` + 四态冲突处理 + TTL             |
| 9    | 回归集升级为评测数据系统          | ✅   | tier 分层 + 课程排序 + badcase 回流             |

**总计：10/10 完成。** 每一节末尾都有「验收」小节，列出对应的测试。

### 建议 0：先明确「改什么」——把 Harness 拆成可编辑目标 ✅ 已实现（选 τ1）

RSI 的第一步是**选定可编辑目标**。本项目的 Harness 有四个天然切面，建议**先只做一个**，验证整条链路：

| 编号   | 可编辑目标 \(\tau_t\)      | 编辑对象                                                 | 预期收益                                                                               | 风险                         |
| ------ | -------------------------- | -------------------------------------------------------- | -------------------------------------------------------------------------------------- | ---------------------------- |
| **τ1** | **提示词（instructions）** | `src/app/prompts.rs` 的常量 → 改为可版本化的 prompt 仓库 | 最高。PromptBreeder/APE/ProTeGi 证明路径成熟；仓库已有 `success_criteria` 可当打分函数 | 低（prompt 不改代码逻辑）    |
| τ2     | 工具集                     | `ToolBox` 的内容                                         | 中高。工具名/描述影响工具选择准确率                                                    | 中（可能引入必然失败的工具） |
| τ3     | Agent 拓扑                 | `src/agent/tree.rs` 的转移关系                           | 中。转移策略错误是常见失败源                                                           | 中高（拓扑改动影响面大）     |
| τ4     | 工作流                     | `src/multi_agent/workflow/`                              | 中                                                                                     | 高                           |

**τ1 的具体做法**：把 `ROOT_INSTRUCTIONS` 等常量替换为**从磁盘加载、带版本号**的 prompt 资源：

```
.zephyr/
├── prompts/
│   ├── v1/
│   │   ├── assistant.md      # 当前生效
│   │   ├── researcher.md
│   │   ├── math.md
│   │   └── coder.md
│   └── v2/                   # 候选版本
└── ...
```

关键约束：**`prompts.rs` 保留为 fallback**（文件缺失时用内置常量），不让 prompt 缺失导致 agent 起不来——这与仓库现有的「可选能力失败只 warning」风格一致。

#### 实现（选 τ1 提示词）

**选 τ1 的理由**：预期收益最高、风险最低（prompt 不改代码逻辑），
且 PromptBreeder / APE / ProTeGi 已证明路径成熟。

落地：

| 位置                          | 内容                                                                                                                                                 |
| ----------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------- |
| `src/improve/target.rs`       | `TargetKind`（**闭集**——只有 `Prompt`）+ `EditableTarget`（`kind` + `key`）+ `Candidate`（content / rationale / **evidence_refs** / parent_version） |
| `src/improve/prompt_store.rs` | `.zephyr/prompts/` 磁盘提示词目录 + `resolve_prompts()`（默认值 → 磁盘 → 生效版本，后者优先级更高）                                                  |
| `src/app/prompts.rs`          | 保留为 **fallback**（文件缺失时用内置常量）                                                                                                          |

**为什么 `TargetKind` 是闭集**：新增种类必须同时想清楚它的"内容"怎么表示、
"生效"怎么做。RSI 的每一步改动都要可回滚，而"可回滚"的前提是
"改了什么"是明确的。

**为什么 `evidence_refs` 为空的候选会被拒绝**：没有证据的候选
一定是噪音，产出它只是浪费一次 LLM 调用。

#### 验收

- `TargetKind` 是闭集，`from_str` 只认 `"prompt"` ✅（`src/improve/target.rs` 5 条测试）
- `EditableTarget::prompt(key)` 定位到具体 agent 的提示词 ✅
- `Candidate` 带 `evidence_refs`，为空时被 `validate` 拒绝 ✅
- 提示词解析顺序：默认值 → 磁盘 → 生效版本 ✅（`tests/rsi_cycle.rs`）

---

### 建议 1：建立 `src/improve/` —— RSI 循环的编排层（核心） ✅ 已实现

这是**最重要的一条**。当前 `src/` 下没有一处是"改进器"，RSI 无从谈起。

建议新建模块，职责严格对齐 P→F→O 三段：

```
src/improve/
├── mod.rs          # 循环编排 + 状态机
├── target.rs       # 可编辑目标 τ 的抽象（Trait + 具体实现）
├── proposal.rs     # Proposal：候选生成
├── feedback.rs     # Feedback：执行 + 取证
├── optimizer.rs    # Optimization：接受/拒绝/回滚策略
├── registry.rs     # 改动登记簿（版本 + provenance）
└── store.rs        # 持久化（SQLite）
```

#### 实际落地（文件名按职责微调）

```
src/improve/
├── mod.rs              # 模块导出 + 状态机入口
├── target.rs           # 建议 0：可编辑目标 τ
├── proposal.rs         # 建议 3：候选生成（必须带证据）
├── feedback.rs         # 建议 4：执行 + 取证
├── replay.rs           # 回放评估（见下方「第二期的致命缺陷」）
├── store.rs            # 建议 2：版本化继承载体
├── gate.rs             # 建议 6：Promotion 门槛
├── cycle.rs            # 改进循环编排（Proposal → Feedback → Optimization）
├── meta.rs             # 建议 L4：改进机制自身可改进
├── meta_cycle.rs       # L4 的元循环
├── meta_store.rs       # L4 的元状态
├── evidence.rs         # 证据加载（含 tier 分层与领域可插拔源）
└── prompt_store.rs     # 提示词三层解析
```

**为什么多了 `replay.rs`**：第二期的 `FeedbackRunner` 把**历史失败轨迹**
交给判定器重新判定。但历史轨迹里的工具调用是**已经发生的事实**——
重新判定它，结果与候选提示词**完全无关**：

```text
  候选 = 完全无关的提示词   → passed=false
  候选 = 另一个候选         → passed=false
  候选 = 严格遵循原提示词     → passed=false
```

那时的判定器是一盏**永远亮的红灯**——它无法区分"好候选"与"坏候选"，
因此第二期的 Feedback 阶段**实际上没有起到筛选作用**。

正确做法是**用它跑一遍**（`replay.rs`），拿**新**轨迹去判定。
判定器本身**不需要改**——它一直是对的，错的是喂给它的东西。

#### 验收

- 循环编排完整：提案 → 验证 → 落地 → 可回滚 ✅（`tests/rsi_cycle.rs` 27 条）
- 回放产出**新轨迹**而非重判历史 ✅（`src/improve/replay.rs` 4 条测试）
- 判定口径**只有一份**（Rust 侧只跑不判，判定交给 `eval/` 的同一个脚本）✅

### 建议 2：`ImprovementStore` —— 显式、可重载、可版本化、可追溯的继承载体 ✅ 已实现

阿里综述点名这是 RSI 的**基础设施前提**（"Observable, scalable, and modifiable training and inference infrastructure"）。RSI 综述也强调继承状态必须 _"explicit, reloadable, versioned, and traceable"_。

建议表结构（沿用仓库已有的 SQLite + rusqlite 风格）：

```sql
-- 一次候选改动（proposal）
CREATE TABLE proposals (
    id              TEXT PRIMARY KEY,
    target_kind     TEXT NOT NULL,   -- prompt | tool | topology | workflow
    target_key      TEXT NOT NULL,   -- 如 "assistant" / "web_search"
    parent_version  INTEGER,         -- 从哪个版本改的（provenance）
    content         TEXT NOT NULL,   -- 候选内容
    rationale       TEXT,            -- LLM 给出的改动理由
    created_at      TEXT NOT NULL
);

-- 一次评估（feedback 的证据）
CREATE TABLE evaluations (
    proposal_id     TEXT NOT NULL,
    run_id          TEXT NOT NULL,   -- 对应 eval/cases/regression.jsonl 的一次运行
    metric_name     TEXT NOT NULL,   -- tool_correctness | outcome_match | pass_k ...
    metric_value    REAL NOT NULL,
    baseline_value  REAL,            -- 改前同指标的基线值
    verdict         TEXT NOT NULL,   -- accept | reject | needs_more_evidence
    evidence_ref    TEXT,            -- 指向 .zephyr/traces/*.jsonl 或 Langfuse trace id
    evaluated_at    TEXT NOT NULL
);

-- 当前生效版本（继承状态）
CREATE TABLE active_versions (
    target_kind     TEXT NOT NULL,
    target_key      TEXT NOT NULL,
    version         INTEGER NOT NULL,
    proposal_id     TEXT NOT NULL,
    activated_at    TEXT NOT NULL,
    PRIMARY KEY (target_kind, target_key)
);
```

**这张表就是 RSI 的「继承」实体**。没有它，改进只是"改了提示词文件"，有它，改进才是"可版本化的状态继承"。

#### 实现

`src/improve/store.rs` —— 三张表与上表**逐字一致**（外加 `evidence_refs` JSON 列）。

```text
  proposals ────────▶ evaluations ────────▶ active_versions
      │                     │                      │
      │                     │                      └─ 当前生效版本（继承状态）
      │                     └─ 评估证据（可重载）
      └─ 候选改动（带 provenance：parent_version）
```

**`active_versions` 是「继承」实体**——它记录"当前生效的是哪个候选的第几版"。

**关键：`promote` 与 `rollback_to` 都在这张表上操作**，
所以回滚不是"重新改一遍提示词"，而是"把指针移回去"——
一步到位，且版本号连续（见建议 6）。

**provenance 的载体是 `parent_version`**：候选从哪个版本改的。
没有它，"递归进展"无从判定——那只是随机游走。

#### 验收

- 三张表建表语句与设计一致 ✅（`src/improve/store.rs` 8 条测试）
- `promote` 设置生效版本并**递增**版本号 ✅
- `rollback_to` 把生效版本指回旧候选 ✅
- 提案带 `evidence_refs`（provenance 可追溯）✅
- 评估记录落进 `evaluations` ✅（`tests/rsi_cycle.rs`）

### 建议 3：Proposal —— 让 LLM 生成候选改动，但**必须带证据** ✅ 已实现

不要做一个"让 LLM 随便改提示词"的功能，那会产出垃圾。正确的做法（对齐 ProTeGi / Expel）：

**输入**：badcase 证据（来自 Langfuse Judge 的失败样本，或 `eval/cases/examples/known_bad.jsonl`）
**输出**：结构化的候选改动 + **引用了哪个 badcase 的哪一段**

```rust
pub struct Proposal {
    pub target: EditableTarget,      // τ
    pub content: String,             // 候选内容
    pub rationale: String,           // 为什么这么改（必须引用 badcase）
    pub evidence_refs: Vec<String>,  // 引用了哪些 trace / case id
}
```

关键约束：`evidence_refs` 为空的提案**直接拒绝**。综述原话：_"the transition is from generating better candidates to accumulating credible evidence"_——没有证据的提案是噪音。

仓库里 `eval/badcase_to_regression.py` 已经存在，正好是 badcase → 回归用例的桥，可以直接复用它的产物作为 Proposal 的输入。

#### 实现

`src/improve/proposal.rs` —— `ProposalGenerator`：

| 约束                            | 落地                                   |
| ------------------------------- | -------------------------------------- |
| `evidence_refs` 为空 → **拒绝** | `ProposalError::NoEvidence`            |
| 证据必须带 `agent_name`         | `ProposalError::MissingAgentName`      |
| 被改进的 agent 由证据决定       | 从证据的 `agent_name` 推导，不手工指定 |

**为什么"没有证据就不产出"**：没有证据的提案一定是噪音，
产出它只是浪费一次 LLM 调用。综述原话：
_"the transition is from generating better candidates to accumulating credible evidence"_。

**为什么 agent 名从证据推导**：提示词是**按 agent 分**的，
改 A 的提示词修不了 B 的错。手工指定 agent 会引入归因错误——
那比不产出更糟。

**证据来源可插拔**（见 L5 一节）：`EvidenceSource` 让提案者能吃别的领域的证据。

#### 验收

- 无证据 → 报错不产出 ✅（`src/improve/proposal.rs` 3 条测试）
- 证据无 `agent_name` → 报错 ✅
- agent 名从证据推导 ✅
- 提案提示词要求引用 `evidence_refs` ✅

### 建议 4：Feedback —— 复用现有的双投影，不重造轮子 ✅ 已实现

**这是本项目最大的优势所在**。`src/eval/` 已经把「同一份事实的两种投影」做对了：

```
             Transcript ──OTLP──▶ Langfuse（线上 Judge / badcase 发现）
        ┌─────┘
     agent 运行
        └─────▶ Outcome ──JSONL──▶ DeepEval（确定性指标 + pass^k）
```

Feedback 阶段要做的事**只是编排**，不需要新造评测：

```
┌─────────────────────────────────────────────────────┐
│  Feedback 阶段                                       │
│                                                     │
│  1. 冻结基线：baseline = active_versions 当前内容    │
│  2. 装载候选：临时切到 candidate，跑回归集           │
│  3. 取证：                                        │
│     ├─ 确定性：ToolCorrectness / Outcome 断言        │
│     │  （eval/deterministic_metrics.py，已有）       │
│     ├─ 稳定性：pass^k Wilson 下界（eval/pass_k.py，已有）│
│     └─ 语义：LLM-as-Judge（Langfuse 侧，已有）       │
│  4. 产出 evaluations 行（含 baseline_value 对比）    │
└─────────────────────────────────────────────────────┘
```

**必须强调的一点（阿里综述的 "Safety and controllability under recursive self-modification"）**：改动必须**只影响被评估的那个面**。当前 `builder.rs` 是「先建 agent 树，再注入 observer/工具」的一次性流程，prompt 改动要能**在树建好后热替换**，否则每次评估都要重启进程，迭代速度直接崩掉。

这引出一个具体改造：

#### 实现

`src/improve/feedback.rs` —— `FeedbackRunner`：

| 阶段          | 落地                                           |
| ------------- | ---------------------------------------------- |
| 1. 冻结基线   | `active_versions` 当前内容                     |
| 2. 装载候选   | 派生候选树（见建议 5）                         |
| 3. 取证       | 跑回归集 → 产出**新轨迹**（`replay.rs`）       |
| 4. 产出评估行 | 写进 `evaluations`（含 `baseline_value` 对比） |

**关键：Rust 侧不判定，只负责跑与收集。**

判定逻辑**只在 `eval/` 里有一份**（`deterministic_metrics.py`）。
Rust 侧若另写一套，两边就会漂移——CI 用一套口径，
改进循环用另一套口径，于是"改进门禁说通过了，CI 说失败了"。

依赖方向：

```text
  src/improve/feedback.rs  ──▶  启动 python eval/ 脚本
        │                          ▲
        └── 不 import 任何判定逻辑 ──┘
```

`src/improve/` 对 `eval/` 是**调用方**，不是依赖方。
采集层（`src/eval/`）保持"薄而稳定"——它不知道谁在消费它的产物。

**`replay.rs` 修的是第二期的致命缺陷**：那时把**历史失败轨迹**
交给判定器重新判定，而历史轨迹里的工具调用是**已经发生的事实**——
重判它，结果与候选提示词**完全无关**（永远 `passed=false`）。
判定器一直是对的，错的是喂给它的东西。

#### 验收

- Rust 侧**不 import** 任何判定逻辑 ✅（`src/improve/feedback.rs` 4 条测试）
- 回放产出**新轨迹**（新工具调用、新输出）✅
- 判定结果来自 `eval/` 脚本的 JSON 输出 ✅
- 评估记录带 `baseline_value` 对比 ✅
- **不绕过 `src/eval/` 自己埋点** ✅（这是「必须避开的陷阱 3」）

### 建议 5：`Agent` 的 instructions 从「构造期固定」变为「可热替换」 ✅ 已实现

当前 `Agent` 的 `instructions` 是构造时传入的 `Vec<String>`，且字段全私有（这是阶段 ㉑ 有意的封装决策，**不要破坏它**）。解法不是把字段改回 `pub`，而是**在 runner 层做替换**：

```rust
// src/app/runner.rs（新增）
/// 跑一个"候选 prompt 版本"下的 agent 树。
///
/// 关键：agent 树保持不变（观察器、工具箱、拓扑都是同一份），
/// 只有 instructions 被替换。这样评估差异只能来自 prompt 本身——
/// 变量隔离，否则没法归因。
pub async fn run_with_instructions(
    base: &App,
    overrides: &HashMap<String, String>,  // agent_name → 新 instructions
    input: &str,
) -> anyhow::Result<AgentResult<serde_json::Value>>;
```

实现上，`Agent` 加一个**不破坏封装**的入口：

```rust
// src/agent/model.rs
impl Agent {
    /// 派生一个 instructions 被替换的副本。
    ///
    /// 返回新 Agent 而不是修改自身：Agent 树是多 agent 共享的
    /// （子 agent 被 coordinator 当工具调用），改原对象会影响并发运行。
    pub fn with_instructions(self, instructions: Vec<String>) -> Self { ... }
}
```

> ⚠️ 注意 `src/agent/tree.rs` 的父子引用用的是 `Weak<Agent>` + `OnceLock`。派生副本会**断开父子关系**——所以热替换版必须是**整棵树一起派生**，不能只派生一个节点。这是一个实现时容易踩的坑。

#### 实现

三层落地：

| 层           | 位置                                               | 职责                     |
| ------------ | -------------------------------------------------- | ------------------------ |
| 派生副本     | `src/agent/model.rs` 的 `Agent::with_instructions` | 单个 agent 的不可变派生  |
| **整树派生** | `src/agent/tree.rs` 的 `derive_tree`               | 递归派生，保持父子关系   |
| **通用入口** | `src/app/runner.rs` 的 `run_with_instructions`     | 在指定提示词版本下跑一次 |

**`derive_tree` 是关键**——它递归派生子节点，让父节点指向**派生后的副本**，
而不是原来的。只派生一个节点会让 coordinator 仍指向旧 agent，
转移调用跑到旧提示词上——**静默失效**。

**变量隔离**：`derive_tree` 复制除 instructions 外的全部配置，
但 **callbacks 逐个复制时共享同一个 `Arc` 实例**——候选与基线共用同一套 callback，
否则差异会混入 callback 的行为变化。

#### `run_with_instructions` 与 `ReplayRunner` 的分工

两者都做「换提示词再跑」，但用途不同：

|              | `ReplayRunner`               | `run_with_instructions`  |
| ------------ | ---------------------------- | ------------------------ |
| 换几个 agent | **一个**                     | **任意多个**             |
| 输入来源     | `Evidence.input`             | 任意字符串               |
| 输出         | `ReplayResult`（判定器形状） | `RunOutcome`（原始结果） |
| 用途         | 判定候选提示词好坏           | **多 agent 的整体对比**  |

`ReplayRunner` 是**判定专用**的窄接口；`run_with_instructions` 是**通用**的——
想用候选提示词跑一次看看会怎样、不想引入判定语义时用它。

**基线也走派生路径**（`run_baseline`，overrides 为空）——
保证基线与候选**除了 instructions 以外完全一致**。
若基线走原树、候选走派生树，两者在 callbacks 注册顺序等细节上可能有差异，
那会让差异里混入"非 prompt 因素"。

#### 验收

`tests/prompt_overrides.rs`（6 条）：

- 派生树的**父子关系没断**（子 agent 的 parent 指向派生副本）✅
- **工具箱是共享的同一份**（`Arc::ptr_eq`）✅
- **基线不被派生修改**（候选与基线能并存）✅
- 空 overrides 产出等价树 ✅
- **可同时替换多个 agent** ✅
- 两边看到同样的工具 ✅

### 建议 6：Optimization —— 接受 / 拒绝 / 回滚三态，且回滚必须能一键执行 ✅ 已实现

```rust
pub enum Verdict {
    Accept,                 // 提升为 active
    Reject,                 // 丢弃
    NeedsMoreEvidence,      // 证据不足（pass^k 样本不够）
}
```

**Promotion 门槛**（建议起步值，后续按实测调）：

- 确定性指标**不得变差**（硬否决）；
- `pass^k` 的 Wilson **下界**不得低于基线（复用 `eval/pass_k.py` 的自校准阈值逻辑）；
- 至少在 N 个 badcase 上有**净改善**。

**Rollback 必须是一等公民**。`active_versions` 表的设计让回滚 = 把 `version` 指回旧版本 + 在 `evaluations` 里记一笔 `verdict=rollback`。阿里综述把 "rollback versions, safety alerts, incident logs, and human review" 列为递归自修改下的必要安全设施——本项目应该把 rollback 做成**一条命令**，而不是一次手工改文件。

#### 实现

`src/improve/gate.rs` —— `PromotionGate` + `Verdict`：

```rust
pub enum Verdict {
    Accept,             // 提升为 active
    Reject,             // 丢弃
    NeedsMoreEvidence,  // 证据不足（pass^k 样本不够）
}
```

**判定顺序**（`src/improve/gate.rs`）：

1. 候选引入**退化** → `Reject`；
2. 候选**无修复**（持平）→ `Reject`；
3. `pass^k` 样本不够 → `NeedsMoreEvidence`；
4. 否则 → `Accept`。

**回滚**：`ImprovementStore::rollback_to(proposal_id)` 把 `active_versions`
的指针移回旧候选，**版本号连续**（不是"重新改一遍提示词"）。

CLI 入口（`src/app/improve_cli.rs`）：

```text
  propose <agent>   生成提案
  list <agent>      列出提案与生效版本
  show <id>         展示提案详情
  promote <id>      提升为生效版本
  rollback <agent>  回滚到上一版
```

**回滚在无上一版时**会**明确报错**而非静默失败——
静默失败是最糟的一种：用户以为回滚了，实际没有。

#### 验收

- 三态判定可区分 ✅（`src/improve/gate.rs` 4 条测试）
- **退化 → Reject** ✅
- **持平 → Reject** ✅
- **样本不够 → NeedsMoreEvidence** ✅
- **Rust 侧判定与 Python 侧一致** ✅（`the_rust_promotion_gate_agrees_with_the_python_one`）
- 回滚把生效版本指回旧候选 ✅（`src/improve/store.rs`）
- 无上一版时回滚**明确报错** ✅（`tests/rsi_cycle.rs`）
- CLI 全流程可跑 ✅（`tests/rsi_cycle.rs` 27 条）

### 建议 7：把 `ReflectionTool` 接进控制流 ✅ 已实现

这是**投入最小、见效最快**的一条。

#### 之前的问题

`src/tool/reflection.rs` 的 `need_replan: bool` 被解析出来，但 `reflection()` 只是把标志拼进一句话返回给模型看，**没有任何代码消费这个标志**。

```rust
// src/tool/reflection.rs（之前）
pub fn reflection(analysis: &str, need_replan: bool) -> String {
    if need_replan {
        format!("Reflection recorded (REPLAN NEEDED): {analysis}")
    } else {
        format!("Reflection recorded: {analysis}")
    }
}
```

模型说"需要重新规划"，系统只当成一串文本——那时的 reflection 是**装饰性工具**。

#### 现在的实现

沿用 `transfer_to_agent` 的既有模式：**工具表达意图，运行时落实意图**。

```text
  工具（只读 context）──▶ 解析参数 ──▶ 运行时写 context
```

`Tool::execute` 收到的是 `&ExecutionContext`（只读），
所以「修改执行状态」集中到运行时里做——与转移工具完全同构。

关键改动：

| 位置                       | 改动                                                                                 |
| -------------------------- | ------------------------------------------------------------------------------------ |
| `src/constant.rs`          | 新增 `REFLECTION_TOOL_NAME`（工具名会出现在控制流判断里，不能散成字面量）            |
| `src/agent/context.rs`     | 新增 `replan_requested` / `replan_count` 字段、`request_replan()` 与 `replan()` 方法 |
| `src/agent/runtime/act.rs` | 新增 `act_reflection()`——拦截反思调用并写入上下文                                    |
| `src/agent/runtime.rs`     | 消费 `replan_requested`，在转移**之前**触发重规划                                    |
| `src/tool/reflection.rs`   | 抽出 `ReflectionArgs::parse` / `needs_replan` / `analysis_or_placeholder`            |

#### 三个关键设计决策

**1. 重规划 = 清空旧轨迹，不是追加一句提示**

```rust
// 保留：用户的原始请求（role == "user"）
// 丢弃：assistant 消息 + 工具调用 + 工具结果
```

留着旧轨迹，模型会在旧思路上打补丁——那是**修订**（revision），
不是**重规划**（replan）。但**用户的原始请求必须留下**——
它是任务的定义，丢掉它就变成"重新编一个任务"。

**2. 重规划优先于转移**

反思说的是"这条路走不通"，转移说的是"换个人走"。
前者是**思路**问题，后者是**分工**问题——思路不对时换个专家多半还是不对。
所以先处理重规划。

**3. 重规划次数有上限（`MAX_REPLANS = 2`）**

没有上限时"反思 → 重规划 → 又反思 → 再重规划"会无限循环。
达到上限后**继续走完当前路径**——一个走不通但能出结果的答案，
优于一个永远走不到的答案。

#### 边界：什么**不**触发重规划

- **参数解析失败** → 不触发。一个坏参数不该造成行为改写；
- **`need_replan` 缺省为 `false`** → 不触发；
- **待审批的工具调用** → 不受影响。待审批是**用户的事**，
  重规划不该让用户的审批队列消失。

#### 这不构成 RSI

它仍是单轮内的局部修订 = **Evolution 阶段**。
但它把「自我诊断」从装饰性工具变成**有控制流后果的机制**，
是后续接入 Proposal 的天然入口。

#### 验收（已通过）

- `need_replan=true` 真的请求重规划 ✅
- `need_replan=false` 不请求 ✅
- 参数损坏不触发重规划 ✅
- 反思调用/结果仍进事件流（轨迹不丢）✅
- 重规划丢掉 assistant/tool 轨迹但**保留用户请求** ✅
- 重规划次数被上限约束 ✅
- 420 个测试通过、clippy 零警告 ✅

### 建议 8：记忆从「任务事实」升级为「策略规则」（对齐 Expel） ✅ 已实现

`src/memory/` 原来的 `TaskMemory` 提取的是**这次做了什么**（任务层事实）；`MemoryInjectionCallback` 把它注入上下文，但**不改变 agent 的行为策略**。

Expel 的关键洞察是：_"Rather than only retrieving exact past instances, advanced agents distill experiences into more general guidance."_

#### 核心区分：事实与规则是两种东西

| 维度       | `TaskMemory`（事实）          | `StrategyRule`（规则）          |
| ---------- | ----------------------------- | ------------------------------- |
| 记的是什么 | **这次做了什么**              | **下次该怎么做**                |
| 粒度       | 一次具体任务                  | 一类任务                        |
| 注入形态   | `<PAST_EXPERIENCES>` 参考片段 | **instructions 行为指引**       |
| 冲突时     | 跳过重复（冗余无害）          | **判优后覆盖/删除**（矛盾有害） |
| 淘汰       | 无                            | TTL + 条数上限                  |

最后一行是关键：**规则过时是「行为错了」，事实过时只是「参考错了」**。
规则注入 instructions，它会**直接改变行为**，所以它需要更严的治理。

#### 为什么不包在标签里

事实包在 `<PAST_EXPERIENCES>` 里是**对的**——它是"参考"，模型自行判断要不要采纳。

规则包进去就**错了**：模型会把它当成"别人的做法"而不是"我要遵守的规则"，
那 Expel 想要的"蒸馏成通用指引"就落空了。它需要以**指令**的身份出现。

#### 四态更新语义（对齐 Mem0）

事实只有 `Add` / `Skip`（同一个事实不重复记）。
规则会**演化**，所以多两态：

| 决策     | 含义 | 什么时候用                                 |
| -------- | ---- | ------------------------------------------ |
| `Add`    | 新增 | 与已有规则不冲突                           |
| `Skip`   | 跳过 | 已有规则**完全相同**                       |
| `Update` | 覆盖 | 新规则**取代**旧规则（旧规则标记为被取代） |
| `Delete` | 删除 | 新规则说明旧规则**已过时**                 |

`Update` 不删除旧规则，只标记 `superseded_by`——保留历史才能回答"这条规则是怎么演化的"。
但**被取代的规则不再注入**：注入两条矛盾版本，比只注入旧的更糟。

#### 三个风险处置（对应原建议的 ⚠️）

1. **上限 + TTL**——`MAX_STRATEGY_RULES = 50`，`STRATEGY_RULE_TTL_DAYS = 90`。
   淘汰**最旧**的（按 `created_at` 毫秒精度）。
2. **冲突检测**——新规则先找**够相似的**旧规则（`CONFLICT_CANDIDATE_THRESHOLD = 0.7`），
   交给 LLM 判优。相似度不够的不给 LLM 看——那只是浪费一次调用，还可能得到乱结论。
   判优失败时按 `Add` 处理（**保守**：跳过会让新规则永远进不来，
   覆盖会误删正确的旧规则——前者损失小得多）。
3. **按 agent 分桶**——规则存 `agent_name`，注入时按 agent 取。
   数学 agent 的经验不该进 coder 的提示词。

#### 刻意不做的事

- **不用 sqlite-vec 的 ANN 索引**做规则检索——近似最近邻的排序不保证精确，
  而冲突判定要求"够相似的才给 LLM 看"，用近似结果会漏掉恰好卡在阈值边界上的那条。
  规则数量有上限（50），全量算余弦的成本可忽略。
- **规则不参与事实的查重流程**——两套存储、两套生命周期，
  混在一张表里最后会变成一堆 `kind = ?` 的条件分支。

#### 验收（已通过）

`tests/strategy_memory.rs`（11 条）：

- 规则渲染成指令而非事实 ✅
- embedding 文本包含 scope（能按场景召回）✅
- 四态决策可区分、`Update`/`Delete` 会改动旧规则 ✅
- 按 agent 分桶 ✅
- **被取代的规则不再生效，但历史保留** ✅
- `Delete` 的规则彻底消失 ✅
- 规则数被上限约束 ✅
- **最旧的先被淘汰** ✅
- 相似度排序正确 ✅
- embedding 维度不匹配返回 0 相似度（不是垃圾数字）✅

449 个 Rust 测试通过、45/45 契约测试通过、clippy 零警告 ✅

### 建议 9：回归集从「静态夹具」升级为「评测数据系统」 ✅ 已实现（分层 + 课程）

阿里综述里 \(D_t\)（Agent Data System）是五大组件之一，包含 "environment generation, task and trajectory synthesis, verification, and curriculum adaptation"。

当前 `regression.jsonl` 是手写用例（calculator-basic / knowledge-search / multi-tool-chain / structured-output）。要做 RSI，它需要变成：

1. **有难度分层**：区分「新能力测试」与「回归防退化」——前者允许失败（探索期），后者必须通过（收敛期）。
2. **有课程（curriculum）**：按失败率排序，先跑最容易失败的用例（快速反馈），跑通了再放宽。
3. **可自动扩展**：每次线上 badcase（Langfuse Judge 判负）自动固化成新用例——仓库已有 `eval/badcase_to_regression.py`，把它接进 CI 就能持续长大。

#### 已实现：难度分层（三档 tier）

用例新增 `tier` 字段，三档语义（`eval/case_tiers.py` 是唯一权威定义）：

| tier          | 含义               | 探索期   | 收敛期   |
| ------------- | ------------------ | -------- | -------- |
| `regression`  | 曾经坏过的地方坏了 | **阻塞** | **阻塞** |
| `capability`  | 新能力还不稳定     | 不阻塞   | **阻塞** |
| `exploratory` | 只是观测           | 不阻塞   | 不阻塞   |

**关键设计：门禁有两个模式。**

- `converging`（收敛期，默认）：全部 tier 都必须通过。这是 PR 门禁该有的严格度。
- `exploring`（探索期）：只有 `regression` 档必须通过。

这不是"降低标准"，而是**承认探索期本来就不该有硬门禁**——
一个正在试验的功能，失败率波动是正常的。把它塞进收敛门禁只会逼着开发者去绕过 CI。

**不阻塞 ≠ 不判定。** 所有用例照常判定、照常记录，只是没过的那些不影响退出码。
被豁免的失败在输出里显示为 `[WAIVED]`——**必须可见**，否则探索期会静悄悄地坏掉。

**缺省 tier 是 `regression`（最严的一档）。** 理由：宁可把用例当成回归用例，
也不要因为漏写一个字段就让它变成"探索期允许失败"。
门禁失效的代价（坏改动悄悄进来）远大于多挡一次 CI。
Python 侧与 Rust 侧（`Evidence::tier`）口径完全一致。

用法：

```bash
python3 eval/test_deepeval_gate.py --gate-mode converging   # 默认
python3 eval/test_deepeval_gate.py --gate-mode exploring    # 探索期
make eval-explore                                       # Makefile 快捷方式
```

CI 工作流新增 `gate_mode` 输入（`workflow_dispatch` 可选）。

#### 已实现：课程排序

```bash
python3 eval/test_deepeval_gate.py --curriculum
make eval-curriculum
```

排序规则（`order_curriculum`）：

1. **阻塞的排前面**——收敛期里必须通过的用例先跑，失败能立刻得到反馈；
2. **tier 顺序：回归 > 能力 > 探索**；
3. **失败率高的排前面**——"先跑最容易失败的用例"，快速反馈；
4. **tier 内的稳定次序**——用 `case_id` 兜底，保证**可复现**。

第 2 条必须在第 3 条**之前**：tier 表达的是"这条用例有多重要"，
失败率表达的是"它有多容易挂"。重要性是**定性**的，容易挂是**定量**的——
定量不该压过定性。换句话说：回归用例哪怕从没挂过，也该先于能力用例跑。

第 4 条不可省：同样的输入必须得到同样的顺序，否则 CI 的失败会变得不可复现，
开发者无法判断"这次红和上次红是不是同一件事"。

> **实现注记**：这条规则最初写反了（失败率排在 tier 之前），
> 是 `test_the_curriculum_puts_blocking_cases_first` 这条契约测试抓出来的——
> 低失败率的能力用例压过了回归用例。测试的价值就在这里。

#### 已实现：分层贯通到改进循环

`Evidence` 新增 `tier` 字段，改进循环按 tier 筛证据
（`filter_by_tier` + `DEFAULT_IMPROVEMENT_TIERS = ["regression", "capability"]`）。

`exploratory` 的失败**不驱动**提示词改动——它的存在意义是"观测一下会怎样"，
把它喂给提案者会让它去修一个**没人要求修**的问题，那是噪音。

#### 已实现：回写层感知 tier

门禁 JSON 新增 `gate_mode` 与 `waived_failures` 字段。回写层把被豁免的失败
单独记成一条 `metric_name = "waived"` 的评估记录。

**为什么不混进 deterministic 的通过率**：混进去会让那个数字**语义不明**——
0.8 到底是"80% 通过"还是"80% 通过且另有 3 条被豁免"？
分开记，回写层读出来的每个数字都有唯一含义。

#### 已实现：自动扩展（子项 3）

`eval/badcase_to_regression.py` 现在接进了 CI，并且修掉了三个真实缺陷。

**修掉的三个缺陷**

1. **覆盖整个文件**（最严重）。原实现用 `output.open("w")`——
   每跑一次 badcase 回流，手写夹具（calculator-basic 等）**全部消失**，
   只剩最新那批自动生成的用例。

   这是个会让门禁**静悄悄变弱**的故障：夹具没了，门禁还在跑，
   只是断言的东西少了。回归集应当**只增不减**。

   现在改为 `append_cases()`：**追加 + 按 `case_id` 去重**。
   去重是必要的——同一条失败 trace 被回流多次（CI 重跑）不该产生重复用例，
   重复用例会���门禁把同一个缺陷**计多次**，掩盖真实失败率。

2. **`case_id` 用错字段**。原来用 `conversation_id`（**会话**标识）：
   同一个会话里可能有多次运行，多条坏例会撞成同一个 id——
   去重时后一条悄悄覆盖前一条，那条失败就消失了。
   现在用 `trace_id`（**这一次运行**的标识），前缀 `badcase:`。

3. **缺 `tier` 与 `agent_name`**。`tier` 决定它能不能阻塞门禁；
   `agent_name` 让改进循环能把失败**归因**到具体 agent 上——
   提示词是按 agent 分的，改 A 的提示词修不了 B 的错。

**候选用例不进默认门禁**

自动生成的用例写到 `eval/cases/candidates.jsonl`，**刻意被排除**在默认门禁之外
（`CANDIDATES_FILE_NAME`）。理由：它们多半没有 `success_criteria`
（终态验收条件必须来自业务判断，不能自动生成），也没有 `expected_tools`。
两者都缺时，工具正确性断言会被**跳过**，用例直接显示 PASS。

让候选文件进默认门禁 = 往门禁里掺"永远绿"的用例——
门禁看起来在跑，实际断言的东西越来越少。

候选用例要进回归集，得先经人工补齐断言，再移入 `eval/cases/regression.jsonl`。

**CI 接线**

新增 `badcase-refill` job：

- 触发：`schedule`（每 6 小时一次）+ 手动 `workflow_dispatch`；
- 频率取 6 小时：不能再密（Langfuse 的 judge 有摄入延迟，刚判负的 trace
  此刻可能还查不到），也不能更疏（一天的 badcase 攒太多才回流，复核的人会崩溃）；
- 只做两件事：把用例追加进候选文件、产出 diff 开 PR 让人复核。
  **不自动合并**——候选用例缺 `success_criteria`，直接进回归集会让断言不到位。

本地：`make badcase-refill`。

#### 验收（已通过）

- 三档 tier 的门禁语义 ✅（`test_regression_cases_block_in_both_modes` 等 4 条契约测试）
- 缺省/未知 tier 取最严 ✅（`test_a_missing_tier_defaults_to_the_strictest_one` 等）
- 课程排序：阻塞优先 + **tier 优先于失败率** + 可复现 ✅（3 条契约测试）
- **端到端验证**：一条故意失败的 `capability` 用例——
  收敛期退出码 **1**（`[FAIL]`），探索期退出码 **0**（`[WAIVED]`）
- 分层贯通到 Rust 侧证据 ✅（4 条 Rust 测试）
- 回写层记录豁免 ✅（3 条测试）
- **badcase 追加而非覆盖** ✅（`test_badcases_are_appended_not_written_over` 等 5 条）
- **候选用例不进默认门禁** ✅（`test_candidate_cases_are_excluded_from_the_default_gate`）
- 契约测试 45/45 通过、427 个 Rust 测试通过、clippy 零警告 ✅

---

## 四、依赖方向与架构原则（必须遵守，否则会腐化）

### 4.1 严格保持「后端 → agent」的依赖方向

仓库现在的依赖方向是**做对的**，RSI 改造不能破坏它：

```
src/agent/observer.rs   ← 契约（trait + scope + ObserverContext）
       ▲
       │ 实现
src/eval/observer/      ← 后端（唯一认识 opentelemetry 的地方）
```

**新模块 `src/improve/` 必须站在 `src/eval/` 的**上层**（消费者），而不是反过来**：

```
src/improve/   ← 消费 Transcript/Outcome/JSONL，不重新实现埋点
      ▲
      │
src/eval/      ← 采集层（保持薄而稳定）
```

`src/improve/` **绝不能**直接依赖 `opentelemetry`、不能自己往 span 里塞东西。它只读 `src/eval/jsonl.rs` 产出的 JSONL 和 `src/eval/outcome.rs` 的快照。

> 理由：采集层保持薄而稳定，是评判侧的智能可以随时替换而不动业务代码的根本原因（这正是 `src/eval/mod.rs` 模块文档写的设计意图）。RSI 层如果自己造埋点，采集层就会重新变厚，两套轨迹口径会"说法不一"。

### 4.2 不要在 `src/improve/` 里重新实现评测

`eval/` 目录下的 Python（`deterministic_metrics.py` / `pass_k.py` / `test_deepeval_gate.py`）已经实现了确定性指标与 pass^k 统计。Rust 侧调用它们的方式：

- 方案 A（推荐）：`src/improve/` 只负责**产出候选 + 落盘 traces**，**判定交给现有 CI 门禁**。Rust 侧读回 `evaluations` 表的结论。
- 方案 B：Rust 侧 `std::process::Command` 调 `python eval/test_deepeval_gate.py`，解析退出码。

方案 A 更符合现有架构（CI 门禁已经工作），且避免 Rust/Python 双份指标实现漂移。

### 4.3 `src/improve/` 不应该进 `src/agent/`

`src/agent/` 是**库层**，不打印、不做应用层组装。改进循环是**应用层编排**，应放在 `src/app/` 或独立的 `src/improve/`，通过 `App` 提供的接口（`App::root` / `App::memory` / `App::knowledge` / `App::evaluator`）访问能力。

这与 `AGENTS.md` 里已有的约定一致：**`Features` 只保留推不出来的四项**，其他从 `App` 推导。改进循环的开关（如 `ZEPHYR_IMPROVE_ENABLED`）应该走 `src/env.rs` 的 `env_flag()`，env 名常量进 `src/constant.rs`。

---

## 五、落地路线（分四期，每期可验证）

### 第一期：可编辑目标与版本载体（L3 前置） ✅ 已实现

| 任务                                        | 交付物                                              | 状态                             |
| ------------------------------------------- | --------------------------------------------------- | -------------------------------- |
| `EditableTarget` 抽象                       | 只支持 `Prompt` 一种，含候选校验规则                | ✅ `src/improve/target.rs`       |
| `ImprovementStore`                          | 三张表 + `rusqlite` 实现，落 `.zephyr/improve.db`   | ✅ `src/improve/store.rs`        |
| prompt 从常量改为**可加载 + 常量 fallback** | `prompts.rs` 保留为默认；磁盘层 `prompt_store.rs`   | ✅ `src/improve/prompt_store.rs` |
| 应用层接线                                  | `src/app/improve_runner.rs`；`/status` 显示自定义项 | ✅ `src/app/improve_runner.rs`   |
| 开关                                        | `ZEPHYR_IMPROVE_ENABLED`（默认开启）                | ✅ `src/constant.rs`             |

**实现中修正的两处设计细节**（与初稿不同，以代码为准）：

1. **`App` 没有加 `improvement` 字段**。改进层当前只需要"读出生效提示词"，
   这个动作在组装期一次性完成，运行时并不需要持有 store。少一个字段就少一处
   两份状态可能不一致的地方——与 `AGENTS.md` 里 `Features` 的设计意图一致。
2. **磁盘内容的优先级低于被接受的改进**。初稿说"磁盘优先"，
   但那样一次未经评估的手工编辑就能覆盖掉有证据支撑的改进，RSI 循环随时会断。
   现在的顺序是：内置常量 < 磁盘 < **生效版本**。

**验收**（已通过）：

- `.zephyr/improve.db` 建成 ✅
- 磁盘提示词能被加载并**真正送进模型** ✅（`the_resolved_prompt_actually_reaches_the_agent_instructions`）
- 缺文件时行为与今天完全一致 ✅
- 状态跨进程重启可重载 ✅（`state_survives_reopening_the_store`）
- `ZEPHYR_IMPROVE_ENABLED=0` 后磁盘提示词确实不生效 ✅（运行时验证）
- 330 个测试通过、clippy 零警告 ✅

### 第二期：Proposal + Feedback 打通（L3 达成） ✅ 已实现

| 任务                       | 交付物                                                                                               | 状态                                       |
| -------------------------- | ---------------------------------------------------------------------------------------------------- | ------------------------------------------ |
| `Proposal` 结构 + LLM 生成 | 输入 badcase（`eval/cases/examples/known_bad.jsonl` + Langfuse 导出），输出带 `evidence_refs` 的候选 | ✅ `src/improve/proposal.rs`               |
| `evidence_refs` 为空即拒绝 | 校验 + **幻觉引用拒绝**（引用输入里没有的 id 一律拒绝）                                              | ✅ `src/improve/target.rs` + `proposal.rs` |
| 候选内容落库               | 含 `parent_version` provenance                                                                       | ✅ `src/improve/store.rs`（第一期）        |
| `evaluations` 落库         | 含 `baseline_value` 对比                                                                             | ✅ `src/improve/store.rs`（第一期）        |
| 证据层                     | 带 `success_criteria` 的失败案例 → 有稳定 id 的证据对象                                              | ✅ `src/improve/evidence.rs`               |
| 整树热替换                 | `derive_tree` 保留父子关系与工具箱                                                                   | ✅ `src/agent/tree.rs`                     |
| 判定复用                   | **复用** `eval/deterministic_metrics.py`，Rust 侧不重写判定逻辑                                      | ✅ `eval/feedback_gate.py`                 |
| 循环编排                   | Proposal → Feedback → Optimization 三阶段串联                                                        | ✅ `src/improve/cycle.rs`                  |
| 只读状态查看               | `/improve` 命令（不触发循环）                                                                        | ✅ `src/app/commands.rs`                   |

**实现中的关键取舍**：

1. **证据只来自带验收条件的用例**（`regression.jsonl` + `known_bad.jsonl`），
   **不来自 `.zephyr/traces/*.jsonl`**。实时轨迹只有"实际发生了什么"，
   没有"应该发生什么"——没有判定依据的轨迹不构成"失败"的证据。
2. **判定逻辑只在 Python 侧有一份**。Rust 侧通过 stdin/stdout JSON 调用
   `eval/feedback_gate.py`，不 import 任何判定规则。
   代价是多一次进程启动，收益是口径永远一致。
3. **`auto_promote` 默认 `false`**。自动提升听起来很"自我改进"，
   但它绕过了"人看一眼再采纳"这道闸门，而当前证据量（几条 badcase）
   根本不足以支撑。真正的 L4 递归需要的是**判定门槛**（第三期）。

**验收**（已通过）：

- 三条真实 badcase 被判定脚本判为**失败** ✅（`the_gate_script_correctly_fails_on_the_known_badcases`）
- 期望被满足的用例被判为**通过** ✅（判定器不是永远判失败的假指示灯）
- 候选提示词能整树替换，树结构与转移能力不丢失 ✅
- 派生树保留模型 / 工具箱 / 步数 / callback（变量隔离）✅
- 351 个测试通过、clippy 零警告 ✅

### 第三期：Optimization + 回滚（L4 前置）

| 任务                   | 交付物                               | 状态                                                      |
| ---------------------- | ------------------------------------ | --------------------------------------------------------- |
| Promotion 门槛实现     | 确定性指标 + pass^k Wilson 下界对比  | ✅ `eval/promotion_gate.py`（三档判定，复用 `pass_k.py`） |
| `active_versions` 切换 | 一条命令提升/回滚                    | ✅ `zephyr-improve promote` / `rollback`                  |
| CI 门禁接入            | `eval/` 的判定结果回写 `evaluations` | ✅ `zephyr-improve write-back` + `make eval-writeback`    |
| 改进循环触发入口       | 一条命令跑完整循环                   | ✅ `zephyr-improve run <agent>`                           |

**验收**：能演示"提出一个改动 → 证据不足被拒 → 补充样本 → 提升 → 再回滚"。

### 第四期：改进机制自身可改进（L4） ✅ 已实现

这是最难也最有价值的一期。RSI 综述的判据：

\[
\Phi*k(s*{t+1}, m\_{t+1}) \neq \Phi_k(s_t, m_t), \quad \Phi_k = (P_k, E_k, V_k, U_k, B_k)
\]

#### 开放范围：只开放 \(P_k\) 与 \(B_k\)

| 组件    | 内容           | 开放？ | 理由                               |
| ------- | -------------- | ------ | ---------------------------------- |
| \(P_k\) | 提案提示词     | ✅     | 低风险：改坏了最坏是"提案质量下降" |
| \(B_k\) | 预算（轮数）   | ✅     | 低风险：改坏了最坏是"多花点钱"     |
| \(V_k\) | promotion 门槛 | ❌     | **高风险**：改门槛 = 改裁判        |
| \(E_k\) | 执行环境       | ❌     | 高风险：改环境 = 改实验条件        |
| \(U_k\) | 更新策略       | ❌     | 高风险：改策略 = 改"接受什么"      |

> **改门槛绝不能自证通过。** 如果 \(V_k\) 可以自己改自己，
> 那么"改进循环通过了门槛"这句话就失去意义——裁判可以自己给自己发奖牌。
> 这不是风险管理，是**逻辑必然**。

实现上，`MetaTargetKind` 只有两个变体，**没有门槛**——
`MetaTargetKind::from_str("meta.promotion_gate")` 返回 `None`，
这被集成测试 `the_gate_target_cannot_be_edited_through_the_meta_layer` 锁定。

#### 元改进必须跑过普通改进才能评估

这是本期的核心约束。「提案机制变好了」意味着：
**用新提案机制跑出来的候选，比用旧机制跑出来的更好。**

```text
元改进候选（新的提案提示词 / 预算）
     │
     ▼
用它跑一整轮普通改进 ──▶ 得到候选质量指标
     │
     ▼
与基线（默认提案提示词）的候选质量对比
     │
     ▼
门槛判定 → 三档结论
```

没有跑过普通改进，就无从判断提案机制变好了还是变坏了。
这意味着元改进的评估**天然昂贵**——它要跑完整轮次。

#### 提案质量怎么量化

用**候选的可验证性**作为代理指标，分过程与结果两层：

- **过程指标**：候选是否通过 `validate`（有证据、理由提及证据）；
- **结果指标**：候选的回放是否通过判定。

**只有结果指标才能作为「机制变好了」的证据**——
过程指标变好但结果没变好，说明只是"提案更花哨了"。

#### 关键实现决策

1. **元改进一律不自动生效**。
   `MetaTargetKind::allows_auto_promote()` 对**所有**种类返回 `false`。
   能被自动采纳的元改进，会让"改进通过了门槛"在下一轮变成
   "改进自己声明自己通过"。
2. **提升必须显式传 `confirmed: true`**（`MetaStore::promote`）。
   这让"谁批准了这个改动"变成**调用点必须回答的问题**。
3. **元状态与普通状态分表存**（`meta_proposals` / `meta_evaluations` /
   `meta_active_versions` vs `proposals` / `evaluations` / `active_versions`）。
   两类状态的**安全等级不同**——分开存则由**表本身**承担这个区分，
   而不是变成一个容易漏掉的运行时判断。
4. **预算目标不参与提案质量评估**，如实返回 `NeedsMoreEvidence`。
   预算影响的是**成本**，需要独立的成本指标——不编数字。
5. **非法预算回退默认值，不 clamp**。预算为 0 会让门槛永远无法下结论，
   那不是"更保守"，是**坏了**。

#### 验收（已通过）

- 提案模板可替换 ✅（`the_proposal_template_can_be_replaced`）
- 元改进未确认不得提升 ✅（`a_meta_proposal_cannot_be_promoted_without_human_confirmation`）
- 门槛目标不可通过元层编辑 ✅（`the_gate_target_cannot_be_edited_through_the_meta_layer`）
- 元改进跨重启生效 ✅（`an_accepted_meta_change_survives_a_restart_and_changes_the_template`）
- 元状态与普通状态互不干扰 ✅（`meta_state_is_separate_from_regular_improvement_state`）
- 388 个测试通过、clippy 零警告 ✅

### 集成层：CLI 入口与 CI 回写 ✅ 已实现

前三/四期把能力都造出来了，但缺**入口**。这一节补上。

#### 为什么是独立的 CLI 而不是斜杠命令

REPL 里的 `/improve` **只读**。原因是提升动作的语义：

```text
  提升 → 改掉生效的提示词 → 但**已构造的 agent 不会变** → 必须重启才生效
```

在 REPL 里执行提升会造成"我执行了提升但看起来没变化"的困惑——
用户会以为功能坏了。所以：**查看在 REPL 里，动作在 CLI 里**。

CLI 的命令集：

```text
  zephyr-improve propose  <agent>          生成候选提案
  zephyr-improve list     <agent>          列出该目标的提案
  zephyr-improve show    <proposal-id>    查看提案详情与评估记录
  zephyr-improve promote <proposal-id>    提升为生效版本
  zephyr-improve rollback <agent>          回滚到上一版
  zephyr-improve run     <agent> [rounds] 跑完整改进循环（含回放与门槛）
  zephyr-improve write-back <report.json> <proposal-id> [run-id]
                                         把 CI 门禁结果回写进评估记录
```

#### 提升永远是独立的、人工的动作

`run` 跑完**只记录**判定结果，**不自动提升**——即使门槛判定为 `accept`。
要提升必须再单独执行 `promote`。

这与 RSI 综述的 _"favorable evidence does not by itself authorize a
persistent change"_ 一致，也与 `auto_promote` 默认 `false` 的既有约定一致。

#### CI 门禁回写：让两套历史对得上账

之前有**两套**判定：

- 改进循环的判定 → 进 `evaluations`；
- CI 门禁的判定 → 只体现在 CI 的红绿上，**改进状态仓库里什么都没有**。

结果是 CI 判负了，但 `zephyr-improve show <proposal>` 看不到任何记录。
`write-back` 把 CI 的 JSON 结果转成 `EvaluationRecord` 写进去，
三档结论的口径与 promotion 门槛**一致**（全过 `accept` / 有失败 `reject` /
pass^k 样本不足 `needs_more_evidence`）。

#### ⚠️ 顺带修掉的一个真 bug：`--json` 的输出不是合法 JSON

`eval/test_deepeval_gate.py` 有**三条 print 混进了 stdout**：

```text
  "已加载 N 条回归用例（来自 1 个来源）"
  "跳过不存在的用例文件：..."
  "门禁通过。"
```

这让 `--json` 的输出**根本无法被 `json.load` 解析**——CI 的回写步骤
注定失败。修法：提示信息一律走 **stderr**，stdout 只留 JSON；
"没有轨迹"那条路径改为输出**合法的空报告 JSON**。

集成测试 `the_gate_json_output_is_machine_parseable` 锁定 stdout 的纯净性。

#### 另一处口径修正：通过率必须从**指标**算，不是从 `success` 字段算

门禁断言的是**指标**（`metric.passed`），而 `case.success` 是轨迹里
**记录的**结果。两者含义不同：

- `success` 是采集层写下的事实；
- 指标是**判定结果**——门禁真正断言的东西。

回归用例里 `success` 常常是空的（它记录的是"期望"，不是"实际"）。
按 `success` 算，通过率会与门禁自己的判定**对不上账**。

实测证据：22 条用例里 `success=true` 的只有 18 条，但**没有一条**
有失败的指标——门禁判 `deterministic_passed: true`。
按 `success` 算会得到 0.82，按指标算是 1.00。**后者才是对的**。

另外，**没有指标的用例不算失败**——门禁自己的逻辑是
`any(not metric.passed for metric in metrics)`，空列表上为假。

#### 验收（已通过）

- CLI 六条命令的参数解析 ✅（`the_improve_cli_parses_every_documented_command`）
- `--json` 输出是合法 JSON ✅（`the_gate_json_output_is_machine_parseable`）
- 门禁结果能落进评估历史 ✅（`the_gate_writeback_lands_in_the_evaluation_history`）
- **真实运行验证**：`propose math` 生成提案（正确引用了三个证据 id）→
  `list` 标出生效版本 → `show` 展示详情 → `promote` 提升到第 1 版 →
  `/improve` 确认生效 → `rollback` 在无上一版时**明确报错**而非静默失败
- 412 个测试通过、clippy 零警告 ✅

### 四期之后：还差什么才算 L5

| 维度                   | 当前            | L5 要求                   |
| ---------------------- | --------------- | ------------------------- |
| 自主提案 / 实现 / 验证 | ✅              | ✅                        |
| 改进改进机制           | ✅ \(P_k, B_k\) | ✅ 全部五项               |
| **领域泛化**           | ✅ 证据源可插拔 | ✅ 改进机制能迁移到新领域 |

#### 领域泛化：怎么才算做到了 ✅

「改进机制能迁移到新领域」这句话在代码上有个精确的含义：
**机制本身不认识任何具体领域**。

机制住在 `src/improve/` 里（提案 → 验证 → 落地），
它只认 `Evidence` 这个数据结构——
不认 "math agent"、"calculator 工具"、"sqlite-vec 向量库"。

真正绑死领域的是**证据从哪来**。所以泛化的关键是**证据源可插拔**：

```rust
// src/improve/evidence.rs
pub struct EvidenceSource {
    files: Vec<PathBuf>,
    provider: Option<Box<dyn Fn(&str) -> Option<Vec<Evidence>> + Send + Sync>>,
}
```

- `with_files(...)`——证据文件（Zephyr 用的是回归集 + known_bad）；
- `with_provider(...)`——领域专属的证据提供者，**按 agent 名**被调用
  （因为证据必须能归因到具体 agent，而 agent 名是领域概念）。

而 `zephyr_evidence_source()` 是**唯一一个**知道"Zephyr 的证据在哪"的地方。
换到新领域时**改那一个函数**——写一个新的适配器，机制一行都不用动。

**两个刻意的设计**：

1. **文件不存在 = 跳过，不是错误。** 新领域迁移过来时，某个证据文件可能
   **还没有**——那不是"坏了"，是"还没有"。让缺文件把整个迁移卡死，
   反而违背泛化的目的。
2. **提供者返回 `None` = 正常情况，不是错误。** 新领域刚开始时没有证据
   是常态，不是故障。

**验收**：新增 `tests/domain_generalization.rs`（11 条），
用一个**和 Zephyr 完全无关的领域**（客服工单：agent 名 `support_agent`、
工具 `refund_lookup`、验收条件关于退款）跑一遍机制：

- 机制接受任意领域的证据 ✅
- 证据源能为别的领域服务 ✅
- 归因在别的领域同样成立 ✅（提示词按 agent 分，改 A 修不了 B 的错）
- 状态仓库接受别的领域的 target ✅
- **Zephyr 自己的适配器照常工作** ✅（抽象不能为了泛化而牺牲现有能力）

> **诚实说明**：这证明的是**机制层面的可迁移性**——
> 机制能处理别的领域的证据、能按别的领域的 agent 归因、能存别的领域的提案。
> 它**不**等于「把机制部署到另一个真实系统上跑通了」——
> 那需要另一个系统真实的 badcase 语料与评测集。

---

## 六、必须避开的四个陷阱

### 陷阱 1：把「让 LLM 自己改提示词」当成 RSI

没有基线、没有回归集、没有对照实验的自动改提示词，只是在**随机游走**。仓库现有的 `regression.jsonl` + `pass_k.py` 就是防这个的——**必须先有门禁，再开自动改进**。顺序不能反。

### 陷阱 2：把 `ReflectionTool` 的自我声明当成改进

模型说"我反思了，需要重新规划"，不等于系统变好了。RSI 综述反复强调 **evidence-based acceptance**。`need_replan` 标志被消费，只能算 Execution 层的局部修订（Evolution），不是 Self-Evolution，更不是 RSI。

### 陷阱 3：绕过 `src/eval/` 自己埋点

改进循环自己抓 span、自己记 trace，会导致两套轨迹口径不一致，最后**无法判断改进到底有没有用**——因为改进前后的 trace 是两套格式。这是仓库现有 `eval/` 架构最核心的价值，破坏它等于自毁 RSI 的观测基础。

### 陷阱 4：继承状态不可回滚

一旦"改进"直接改写了 `prompts.rs` 或 `.env`，就没有基线可对照、也没有回滚路径。**任何改动必须先落 `proposals` 表，评估通过后才提升到 `active_versions`**。这个"先提案后落地"的顺序，就是 RSI 的安全边界。

---

## 七、一句话总结

> Zephyr 已经把 RSI 最难的部分（**Feedback**：高质量的 Transcript/Outcome 双投影 + Langfuse/DeepEval 双下游 + pass^k 统计）造好了，但**两端是空的**：
> **Proposal** 端没有「可编辑目标 + 候选生成 + 证据引用」，
> **Optimization** 端没有「版本化继承 + 接受/回滚」。
>
> 最小可行的 RSI 路径是：
> **先把提示词变成可版本化的可编辑目标（τ1）**，
> **再建 `src/improve/` 把 Proposal→Feedback→Optimization 串起来**，
> **最后用现有的 `regression.jsonl` + `pass^k` 当门禁**。
>
> 做到这一步，Zephyr 从 L2 跨到 L3（程序化自改进）；
> 再把提案提示词本身纳入可编辑目标，才够到 L4（有界递归自改进）。

---

## 附：参考论文与仓库锚点

| 论文                                    | 本项目对应锚点                                                                               |
| --------------------------------------- | -------------------------------------------------------------------------------------------- |
| Proposal→Feedback→Optimization 循环     | ✅ `src/improve/{proposal,feedback,cycle}.rs`                                                |
| 状态继承 / 递归进展判据                 | ✅ `src/improve/store.rs` 的 `active_versions` 表                                            |
| 五级能力标尺（L1–L5）                   | 判定基准，**L4 已达成**；L5 的领域泛化达成**机制层**（`EvidenceSource`）                     |
| Harness 自改进                          | `src/app/prompts.rs`、`src/tool/`、`src/agent/tree.rs`                                       |
| Data System 自改进                      | `src/memory/`、`src/knowledge/`、`eval/cases/`                                               |
| Expel（经验→规则蒸馏）                  | `src/memory/memory_manager.rs`、`src/agent/callback/before_llm_callback/memory_injection.rs` |
| ProTeGi / PromptBreeder（提示词演化）   | `src/app/prompts.rs`（τ1 的算法参考）                                                        |
| Agent Workflow Memory（子任务序列复用） | `src/multi_agent/workflow/`、`src/planning/`                                                 |
| Voyager / CREATOR（工具创造）           | `src/tool/`、`src/skill.rs`                                                                  |
| 安全与可控性（回滚/审计/人工介入）      | 待建 `src/improve/optimizer.rs` 的 rollback + `src/constant.rs` 的 env 常量                  |
