# 进化目标口径统一：`required_cases` 与门槛判定

> 状态：**已实施**
> 关联：`src/evolution/cycle.rs` / `src/evolution/gate.rs` / `src/evolution/curriculum.rs`

## 1. 问题

第 20 轮补完课程排序后，进化层里**同一个概念有三种定义**。

「本轮必须修好的用例」（`required_cases`）与
「门槛如何判定候选修好了」（`decide_with_targets`），
在 tier 选择和通过率口径上都与层内其它地方**不一致**。

| 位置 | 定义 | 口径 |
| --- | --- | --- |
| `cycle.rs` 的 `required_cases` | `tier == "capability" && pass_at_1 < 1.0` | 只看能力用例；`pass_at_1` |
| `gate.rs` 的目标判定 | `candidate.pass_at_1 <= baseline.pass_at_1` → 拒 | `pass_at_1` |
| `candidate.rs` 的提案证据 | `pass_k < 1.0` | `pass_k` |
| `curriculum.rs` 的课程排序 | `1 - pass_k` | `pass_k` |
| `metrics.rs` 的 `pass_k_rate` | `mean(pass_k)` | `pass_k` |

## 2. 两个具体缺陷

### 2.1 回归用例失败不进「必须修」清单

`required_cases` 只取 `tier == "capability"`。

门槛确实单独保护回归集（`regression_pass_k` 下降即拒），
但那是**整体均值**口径。它掩盖了单条退化：

> 一条回归用例从「3/3 全对」变成「2/3」，
> 另一条回归用例从「3/3」变成「3/3」——
> 均值不变，**门槛放行**。

而 `pass_k` 下这条用例的 `pass_k` 从 `1.0` 掉到 `0.0`，
是明确的退化。提案证据层（`pass_k < 1.0`）本来就会把它算作失败，
但门槛的「必须修」清单里没有它，**候选可以绕开它通过门槛**。

**修正**：`required_cases` 取**全部 tier 的失败用例**，
按课程顺序排列（回归优先）。

### 2.2 门槛用 `pass_at_1` 而全层用 `pass_k`

一条用例 3 次里对 2 次：

| 指标 | 值 | 含义 |
| --- | --- | --- |
| `pass_at_1` | `0.67` | 单次成功率——**它看起来「还行」** |
| `pass_k` | `0.0` | k 次全对才算 1——**它是不稳定的** |

提案证据层用 `pass_k < 1.0` 判定它失败、要改进它；
门槛却用 `pass_at_1` 比较——候选把比例从 `0.67` 提到 `0.75` 就能过，
**而它依然时好时坏**。

这与仓库既有的用户口径直接冲突：

> 「一条用例在 k 次里失败过一次」对用户就是「时好时坏」。

`pass_k` 是**面向用户一致性**的口径，`pass_at_1` 是内部诊断口径。
两者混用会让「提案认为要修」与「门槛认为修好了」产生空隙。

## 3. 设计取舍

### 3.1 `required_cases` 改为「全部 tier 的失败用例」

```text
原：tier == "capability" && pass_at_1 < 1.0
新：pass_k < 1.0（全部 tier），按课程顺序
```

**为什么不只补上回归？** 因为「必须修」的语义是
「本轮提案所依据的失败证据」——它应该与**提案证据层完全一致**。
提案证据层已经是 `pass_k < 1.0`（全部 tier），
两处不一致本身就是 bug 的根源。

### 3.2 门槛目标判定改用 `pass_k`

目标用例必须**从 `pass_k == 0` 变成 `pass_k > 0`**。

⚠️ 这比 `pass_at_1` 严格得多：一个 3 次里对 2 次的用例
（`pass_k = 0`）必须变成 3 次全对（`pass_k = 1`）才算修好。

这是**故意的**——门槛偏严是安全的方向：
- 偏严 → 少提升几个候选 → 进化慢一点但不会变坏
- 偏松 → 用噪音改系统 → 进化变成随机游走

仓库一贯如此取舍（`auto_promote` 默认 `false`、
`needs_more_evidence` 单列一档、`holdout` 硬否决）。

⚠️ **但「必须变成 1.0」过严的副作用**：一个本质不稳定、
但比基线更稳定的候选（`0/3 → 2/3`）会被拒。
这是**有意的**——「更稳定但仍不稳定」不该被当成「修好了」。
真正的修复是让 k 次全对；否则用户看到的仍是「时好时坏」。

### 3.3 排序：目标清单按课程顺序

`required_cases` 按课程顺序（tier → 失败率 → `case_id`）排列。

顺序的意义：门槛**逐条检查**目标用例，第一个未改善的就是拒绝原因。
排在前面的是**最该修**的，门槛报出的第一条失败原因才有诊断价值。

## 4. 影响面

| 位置 | 变化 |
| --- | --- |
| `cycle.rs` 的 `required_cases` | 全部 tier + `pass_k` + 课程排序 |
| `gate.rs` 的 `decide_with_targets` | 目标判定改用 `pass_k` |
| `candidate.rs` 的提案证据 | **不变**（已是 `pass_k < 1.0` 全部 tier） |

## 5. 验证

- `tests/evolution_gate_targets.rs`（新增）：
  - 回归用例失败会进目标清单（不再被漏掉）
  - `pass_k = 0` 的用例必须变成 `pass_k > 0` 才算修好
  - `pass_at_1` 上升但 `pass_k` 仍为 0 → **拒绝**
  - 目标清单按课程顺序（回归在前）
- 全量 `cargo test`、`cargo clippy -D warnings`、`make fmt-check`
