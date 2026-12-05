# 进化课程排序：按失败率排学习数据

> 状态：**已实现**（本文是设计记录，不是新需求提案）

## 1. 问题：用例选择是「位置」而非「课程」

文章第 2 条的五级阶梯里，L3 是「**自己规划学习数据、任务课程**」。

仓库现状：

```rust
// src/evolution/experiment.rs
let cases = match config.max_cases {
    Some(limit) => &cases[..cases.len().min(limit)],   // ← 纯位置截断
    None => cases,
};
```

`max_cases` 默认 6，而全部用例有 9 条——**每次评估只跑前 6 条**。
哪 6 条取决于文件里的顺序，不取决于「哪条更需要修」。

同样的问题在提案侧：`generate_candidates` 收到的是 `&self.cases`（全量），
但**证据**是从 `current_metrics` 里挑的，挑的规则是
「`capability` 且 `pass_at_1 < 1.0`」——只看 tier 与是否失败，
不看**失败得多厉害**。

## 2. 已有可复用的实现：CI 侧的课程排序

`eval/case_tiers.py` 的 `order_curriculum` 已经实现了正确的排序规则：

```python
key=lambda entry: (
    0 if blocks(entry.tier, mode) else 1,   # 阻塞的在前
    _tier_rank(entry.tier),                  # tier 顺序
    -entry.failure_rate,                     # 失败率高的在前
    entry.case_id,                           # 兜底，保证可复现
)
```

**关键设计决定已经在那条注释里**：

> tier 表达的是「这条用例有多重要」，失败率表达的是「它有多容易挂」。
> 重要性是**定性**的，容易挂是**定量**的——**定量不该压过定性**。
> 换句话说：回归用例哪怕从没挂过，也该先于能力用例跑。

这条最初写反了，是 `test_the_curriculum_puts_blocking_cases_first` 抓出来的。
**进化侧必须沿用同一条规则**——否则 CI 与进化对「先跑哪条」有不同答案，
而 CI 的失败不可复现就等于没有门禁。

## 3. 设计

### 3.1 排序口径：与 CI 侧**完全一致**

```text
阻塞优先 → tier 顺序 → 失败率降序 → case_id 兜底
```

失败率的定义：**`(1 - pass_k)`**，用 `pass_k` 而不是 `pass_at_1`
——「一条用例在 k 次里失败过一次」对用户就是「时好时坏」，
那是真正的不稳定，比「偶尔失败一次」更该先修。

### 3.2 失败率从哪来

`EvolutionStore::failed_cases(genome_id)` 已经能给出每个用例的 `pass_k`。
进化循环每轮开头都有 `current_metrics`（当轮基线评估的结果），
**不需要额外的存储**。

### 3.3 排序结果用在哪

**两处**，且**必须一致**：

| 位置     | 现状                              | 改成                            |
| -------- | --------------------------------- | ------------------------------- |
| 提案证据 | `capability` 且 `pass_at_1 < 1.0` | 课程排序后的前 N 条**失败**用例 |
| 评估用例 | `&cases[..min(max_cases)]`        | 课程排序后的前 `max_cases` 条   |

**为什么评估也要排序**：评估用例决定「这次改进到底好不好」。
如果每次评估跑的是同一批（按位置截断的）用例，
那么「候选在没被评估的用例上退化」这件事就看不见——
**指标不可比**，而且退化会被系统性漏掉。

### 3.4 排序必须是**确定性**的

同样的输入必须给出同样的顺序，否则：

- CI 的失败不可复现；
- 历史指标失去可比性。

`case_id` 兜底就是为此。**没有随机化**。

### 3.5 隐藏测试集不参与课程排序

holdout 用例**仍然参与评估**，但**不参与提案**。
排序时要把它们分开处理：

- 提案证据：只用**可见集**排序后的结果；
- 评估：可见集与 holdout **都**要跑，但各自按课程排序。

⚠️ **绝不能**因为排序而把 holdout 挤出评估集——
那样「隐藏测试集」就名存实亡了（这正是 §1 里提到的那个坑的同类）。

## 4. 实现

### 4.1 新增 `src/evolution/curriculum.rs`

```rust
/// 按课程顺序排列用例。
pub fn order_curriculum(cases: &[EvolutionCase], failure_rates: &BTreeMap<String, f64>)
    -> Vec<EvolutionCase>;
```

排序键与 CI 侧逐项对应。

### 4.2 接入

- `EvolutionCycle::run`：算出失败率表 → 排好课程 →
  提案证据用排好序的可见集，评估用排好序的全集；
- `ExperimentConfig` 增加 `case_order: Option<Vec<String>>`
  （排好序的 `case_id` 列表）——**评估侧只认顺序，不自己排**，
  避免两处各排一次得出不同结果。

### 4.3 可见性

`/evolve` 要显示课程顺序，让用户知道「这轮先修哪条」：

```text
课程顺序：regression:calculator-basic（失败率 100%）、capability:reflect-before-calc（失败率 50%）…
```

## 5. 验收

- 排序规则与 CI 侧**逐项一致**（阻塞 → tier → 失败率 → case_id）✅
- 失败率用 `1 - pass_k`，不是 `1 - pass_at_1` ✅
- **回归用例哪怕从没挂过也排在前面**（定性压过定量）✅
- 排序确定性：同样输入同样输出 ✅
- 提案证据来自课程排序后的前 N 条**失败**用例 ✅
- 评估用例按课程排序，**holdout 仍在评估集里** ✅
- `/evolve` 显示课程顺序 ✅

## 6. 不做什么

- **不引入随机化**——课程要可复现。
- **不改 tier 的语义**——tier 是定性重要性，排序只是用它当第一优先级。
- **不让 holdout 参与提案**——那是隐藏测试集的全部意义。
