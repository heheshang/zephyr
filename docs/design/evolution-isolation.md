# 进化评估的隔离边界：工具白名单，而非容器沙箱

> 状态：**已实现**（本文是设计记录，不是新需求提案）

## 1. 问题：评估期挂着全部危险工具

文章第 4、8 条：

- 第 4 条：实证演化 = 大模型生成修改方案 + **隔离沙箱**跑真实评测 + 留高分分支；
- 第 8 条（RAND 2026.10）：把**评估集和执行环境隔离**已是头部实验室的硬规定。

Zephyr 现状：`ExperimentConfig::blocked_tools` 是**黑名单**，
默认只挡 `add_knowledge`：

```rust
blocked_tools: vec!["add_knowledge".to_owned()],
```

于是评估期 agent 的工具箱里挂着 `bash_tool` / `execute_python` /
`delete_file` / `upload_file`——一次「进化」= 一次不受限的代码执行。

## 2. 关键判断：沙箱是过度设计

第一反应是「把进化评估搬进 Podman 容器」。**但那是错的**，理由如下。

### 2.1 评估用例根本不需要那些工具

当前全部 9 条评估用例用到的工具只有三个：

| 用例                        | 期望工具                    |
| --------------------------- | --------------------------- |
| `capability:reflect-before-calc` | `reflection`, `calculator` |
| `regression:calculator-basic`     | `calculator`           |
| `regression:knowledge-search`     | `search_knowledge`      |
| `regression:multi-tool-chain`     | `calculator`            |
| `regression:structured-output`    | `search_knowledge`      |
| `capability:multi-hop-retrieval`  | `search_knowledge`      |

**没有一条需要跑代码、删文件或上传文件。**

危险工具之所以在评估期可用，只是因为「agent 有这个工具箱」——
它们是**被顺带挂上去的**，不是被**需要的**。

### 2.2 容器化解决的是「执行环境」，但风险不在那里

危险工具真正的风险是**对外部状态的副作用**：

| 工具           | 副作用                                   |
| -------------- | ---------------------------------------- |
| `bash_tool`    | 任意 shell（在沙箱里，但沙箱有 bridge 回调宿主工具） |
| `execute_python` | 同上                                     |
| `delete_file`  | **删宿主工作区的真实文件**                |
| `upload_file`  | **读宿主任意文件并外发**                  |

容器化解决前两个（勉强），但**解决不了后两个**——文件工具走的是宿主路径。
而且容器化带来巨大的复杂度：容器生命周期、bridge 回调协议、
状态同步、超时与清理、失败降级……

### 2.3 正确的解法：工具白名单

评估期**只给评估真正需要的工具**。这样：

- 危险工具**根本不在工具箱里**，模型看不到、也就不会调；
- 副作用**物理上不可能发生**，不需要容器来兜底；
- 复杂度**几乎为零**——`enabled_tools` 已经是既有机制。

**一句话**：不是「在笼子里跑危险工具」，而是「不给它危险工具」。

## 3. 设计

### 3.1 白名单从哪来

**从评估用例自己推导**——不是硬编码清单。

```text
评估用例的 expected_tools ∪ transfer_to_agent / reflection 等控制流工具
```

理由：

- **自动跟随用例**：加一条新用例要用 `web_search`，白名单自动加上，
  不用改代码；
- **不会漏**：白名单漏了某个工具，评估就测不了那个能力——
  这会让「改进」在错误的样本上做决策；
- **不会多**：白名单只含用例真正期望的。

### 3.2 必须保留的控制流工具

有两类工具**不在用例的 `expected_tools` 里，但评估必须能用**：

| 工具                | 为什么必须保留                                  |
| ------------------- | ----------------------------------------------- |
| `transfer_to_agent` | 多 agent 协作；`multi-tool-chain` 依赖它      |
| `reflection`        | 重规划控制流；`reflect-before-calc` 显式要求    |
| `final_answer`      | 收敛输出                                         |

这些是**结构性工具**——没有它们，agent 连「怎么结束」都做不到，
评估测的就不是真实能力了。

### 3.3 白名单的兜底

从用例推导有一个风险：**用例集为空或推导失败** → 白名单为空 → agent 一个工具都没有 → 评估测不出任何东西。

所以要有**兜底**：白名单推导不出任何东西时，退回「保留全部非危险工具」。

什么叫「非危险工具」？仓库已有精确判据——
`Tool::requires_confirmation()` 默认 `false`，只有 4 个会改变外部状态的工具覆写为 `true`
（`delete_file` / `bash_tool` / `execute_python` / `upload_file`）。

这与仓库既有约定完全一致（AGENTS.md 明确记录了这 4 个工具）。

## 4. 实现

### 4.1 新增 `src/evolution/isolation.rs`

```rust
/// 评估期允许使用的工具集合。
pub fn allowed_tools(cases: &[EvolutionCase]) -> BTreeSet<String>;

/// 该工具是否改变外部状态（副作用）。
pub fn is_dangerous(tool_name: &str) -> bool;
```

### 4.2 接入 `evaluate_genome`

`ExperimentConfig` 增加 `tool_allowlist: Option<BTreeSet<String>>`：

- `Some(白名单)` → 只留白名单里的工具（**同时**移除 `tool_chain` 里的其它工具）；
- `None` → 维持现有黑名单行为。

`evaluate_genome` 在构造 `experiment_genome` 时应用白名单。

### 4.3 可见性

`/evolve` 输出要显示：

```text
评估隔离：仅 5 个工具可用（白名单），危险工具已隔离
```

**必须可见**——用户要能确认「这次进化没有在你的机器上乱跑东西」。

## 5. 验收

- 白名单从用例**自动推导**，加用例不用改代码 ✅
- 控制流工具（`transfer_to_agent` / `reflection` / `final_answer`）**保留** ✅
- 4 个危险工具在评估期**不可用** ✅
- 白名单推导失败 → 退回「非危险工具」兜底 ✅
- 可见性：输出显示隔离状态 ✅
- **评估能力不被削弱**：现有用例仍能全部跑通（回归测试锁住）✅

## 6. 不做什么

- **不做容器化**——见第 2 节，风险不在执行环境上。
- **不改工具本身的行为**——只改「评估期挂哪些工具」。
- **不放开危险工具的开关**——真需要时（比如新增要测代码执行的用例），
  在用例的 `expected_tools` 里显式声明，由白名单推导自然放行——
  这样「谁要求跑代码」是可追溯的。
