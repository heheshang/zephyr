"""改进循环的提升门槛（Optimization 阶段）。

# 为什么需要门槛

"评估通过"是一个**布尔值**，但 agent 是非确定性系统——
单次通过什么都证明不了。RSI 综述把这类判定叫作
**evidence accumulation**：关键不在于"一次判定"，
而在于"证据的**累积量**是否足够"。

# 三档结论

======================  ====================================================
结论                     含义
======================  ====================================================
``accept``               证据充分，候选确实更好
``needs_more_evidence``  **样本不足**，不能下结论
``reject``               证据充分，候选确实不更好或更差
======================  ====================================================

# 为什么"样本不足"必须单列一档

这是最容易被做错的地方：

- 当成"通过" → 用噪音改系统，改进循环变成随机游走；
- 当成"拒绝" → 证据永远攒不够，循环永远不前进。

正确做法是**明确承认"不知道"**，然后去攒更多证据。

# 判定口径

复用 :mod:`pass_k`——CI 门禁用的就是它：

- **逐用例 pass^k**：一条用例的 k 次运行**全部**成功才算可靠；
- **McNemar 配对检验**：基线与候选跑的是同一批用例，
  配对检验比独立样本比较有更高的统计效率。

# 判定流程

1. **样本量检查**——每条用例的试验次数不足 → ``needs_more_evidence``；
2. **逐用例比较**——
   - ``b`` = 基线可靠但候选**不可靠**（退化）；
   - ``c`` = 基线不可靠但候选**可靠**（修复）；
3. **有退化 → 拒绝**——候选引入了新的不稳定，不管它修了多少；
4. **无修复 → 拒绝**——持平不算改进；
5. **配对检验**——``c`` 个修复在 McNemar 检验下是否显著；
   不显著 → ``needs_more_evidence``（修复太少，还可能是运气）。

# 输入（stdin，JSON）

.. code-block:: json

    {
      "baseline_runs":  [[true, false], [true, true]],
      "candidate_runs": [[true, true],  [true, true]],
      "min_trials": 2,
      "significance": 0.05
    }

``baseline_runs`` / ``candidate_runs`` 的形状是 ``[用例][该用例的第几次运行]``。

# 输出（stdout，JSON）

.. code-block:: json

    {
      "verdict": "accept",
      "baseline_score": 0.5,
      "candidate_score": 1.0,
      "cases": [{"case_id": "case-0", "baseline_passed": false, "candidate_passed": true}],
      "reason": "候选修复了 1 条基线不可靠的用例，且未引入退化",
      "needed_trials": 0
    }
"""

from __future__ import annotations

import json
import sys
from typing import Any

from pass_k import mcnemar_test, pass_k_unbiased

ACCEPT = "accept"
REJECT = "reject"
NEEDS_MORE_EVIDENCE = "needs_more_evidence"

DEFAULT_MIN_TRIALS = 3
DEFAULT_SIGNIFICANCE = 0.05


def case_pass_k(runs: list[bool]) -> float:
    """一条用例的 pass^k：**k 次全部成功**才算通过。

    这是"用户一致性"，而不是"重试几次总有一次对"。

    .. warning::
       这里返回的是**真正的 pass^k**（无偏估计量 ``C(c,k)/C(n,k)``），
       **不是**单次通过率 ``c/n``。

       两者在"全对"时都是 1.0，但在其它情况下差很多：
       ``[True, True, False]`` 下本函数返回 0.0，而 ``c/n`` 会返回 0.667——
       后者会让人误以为"这条用例有 67% 的可靠性"，
       而实际判定（:func:`case_is_reliable`）是"**0% 可靠**"。

       判定请用 :func:`case_is_reliable`；本函数只用于**报告**。

    当 ``k == n``（典型情形）时，本函数退化成「全对=1，否则=0」，
    与 :func:`case_is_reliable` 的 ``all(runs)`` **完全一致**。

    参考：pass^k 的无偏估计量来自超几何分布 —— 从 n 次试验里不放回地
    抽 k 次，全成功的概率是 ``C(c,k)/C(n,k)``。朴素的 ``(c/n)^k``
    是**上偏**的（Jensen 不等式），且偏差随 k 无界增长。
    """
    if not runs:
        return 0.0
    return pass_k_unbiased(
        successes=sum(1 for success in runs if success),
        trials=len(runs),
    )


def case_pass_at_1(runs: list[bool]) -> float:
    """一条用例的 pass@1：**单次**通过率。

    这是"能力"——跑一次能对多少。与 :func:`case_pass_k` 的"可靠性"
    是两个不同的产品需求：

    - 能力够不够 → pass@1
    - 用户体感稳不稳 → pass^k

    差距越大，系统越"时好时坏"。两个数字一起看才说得清问题。
    """
    if not runs:
        return 0.0
    return sum(1 for success in runs if success) / len(runs)


def case_is_reliable(runs: list[bool]) -> bool:
    """一条用例是否**全对**。

    "全对"才算可靠：一条用例在 k 次里有一次失败，
    对用户来说就是"时好时坏"。
    """
    return bool(runs) and all(runs)


def score_of(runs: list[list[bool]]) -> float:
    """整体可靠率：可靠用例占全部用例的比例。"""
    if not runs:
        return 0.0
    reliable = sum(1 for case in runs if case_is_reliable(case))
    return reliable / len(runs)


def evaluate(
    baseline_runs: list[list[bool]],
    candidate_runs: list[list[bool]],
    min_trials: int = DEFAULT_MIN_TRIALS,
    significance: float = DEFAULT_SIGNIFICANCE,
) -> dict[str, Any]:
    """判定候选是否够格生效。"""
    case_count = min(len(baseline_runs), len(candidate_runs))

    if case_count == 0:
        return {
            "verdict": NEEDS_MORE_EVIDENCE,
            "baseline_score": 0.0,
            "candidate_score": 0.0,
            "cases": [],
            "reason": "没有任何试验结果，无法判定",
            "needed_trials": min_trials,
        }

    # ---- 样本量检查 ----
    # 每条用例的运行次数都要够。
    min_observed = min(
        min(len(case) for case in baseline_runs[:case_count]),
        min(len(case) for case in candidate_runs[:case_count]),
    )
    if min_observed < min_trials:
        return {
            "verdict": NEEDS_MORE_EVIDENCE,
            "baseline_score": score_of(baseline_runs[:case_count]),
            "candidate_score": score_of(candidate_runs[:case_count]),
            "cases": build_cases(baseline_runs, candidate_runs, case_count),
            "reason": (
                f"样本不足：最少的一条只跑了 {min_observed} 次，"
                f"至少需要 {min_trials} 次才能下结论"
            ),
            "needed_trials": min_trials - min_observed,
        }

    baseline_score = score_of(baseline_runs[:case_count])
    candidate_score = score_of(candidate_runs[:case_count])

    # ---- 逐用例比较 ----
    baseline_flags: list[bool] = []
    candidate_flags: list[bool] = []
    for index in range(case_count):
        baseline_flags.append(case_is_reliable(baseline_runs[index]))
        candidate_flags.append(case_is_reliable(candidate_runs[index]))

    # b：基线可靠但候选不可靠 —— 退化。
    regressions = sum(
        1 for base, cand in zip(baseline_flags, candidate_flags) if base and not cand
    )
    # c：基线不可靠但候选可靠 —— 修复。
    fixes = sum(
        1 for base, cand in zip(baseline_flags, candidate_flags) if not base and cand
    )

    cases = build_cases(baseline_runs, candidate_runs, case_count)

    # ---- 有退化 → 拒绝 ----
    # 候选引入了新的不稳定，不管它修了多少——修复可以回退，
    # 退化会直接影响用户。
    if regressions > 0:
        return {
            "verdict": REJECT,
            "baseline_score": baseline_score,
            "candidate_score": candidate_score,
            "cases": cases,
            "reason": (f"候选引入 {regressions} 条退化用例（基线全对但候选不全对）"),
            "needed_trials": 0,
        }

    # ---- 无修复 → 拒绝 ----
    # 持平不算改进。"不比原来差"不等于"更好"。
    if fixes == 0:
        return {
            "verdict": REJECT,
            "baseline_score": baseline_score,
            "candidate_score": candidate_score,
            "cases": cases,
            "reason": (
                f"候选未带来改进（基线可靠率 {baseline_score:.2}，"
                f"候选 {candidate_score:.2}），持平不算改进"
            ),
            "needed_trials": 0,
        }

    # ---- 配对检验 ----
    # 只关心"改进"这个方向：候选可靠而基线不可靠的情况（c）
    # 显著多于反方向。
    #
    # ``mcnemar_test`` 只实现了"劣化"方向，所以这里直接用它
    # 传入**交换后**的序列，让它的判定方向对准我们关心的方向。
    p_value, significant = mcnemar_test(candidate_flags, baseline_flags)
    # ``mcnemar_test`` 返回的是"是否显著劣化"；交换后它变成
    # "是否显著改进"。
    if not significant:
        return {
            "verdict": NEEDS_MORE_EVIDENCE,
            "baseline_score": baseline_score,
            "candidate_score": candidate_score,
            "cases": cases,
            "reason": (
                f"候选修复了 {fixes} 条用例，但配对检验未达显著"
                f"（p={p_value:.3f} ≥ {significance}）——"
                "修复数量太少，还可能是运气"
            ),
            "needed_trials": 0,
        }

    return {
        "verdict": ACCEPT,
        "baseline_score": baseline_score,
        "candidate_score": candidate_score,
        "cases": cases,
        "reason": (
            f"候选修复了 {fixes} 条基线不可靠的用例，且未引入退化"
            f"（配对检验 p={p_value:.4f}）"
        ),
        "needed_trials": 0,
    }


def build_cases(
    baseline_runs: list[list[bool]],
    candidate_runs: list[list[bool]],
    case_count: int,
) -> list[dict[str, Any]]:
    """逐用例的判定明细。

    每条用例同时报两个数：

    - ``*_passed``：pass^k（可靠性）——**判定用的就是这个**。
      k 次必须全对，一次失败就是"时好时坏"。
    - ``*_pass_at_1``：pass@1（能力）—— 单次通过率。
      它回答"跑一次大概能对多少"，与可靠性是**两个不同的产品需求**。

    两者差距大 = 系统"时好时坏"：能力够，但一致性差。
    只报 pass^k 会让"能力明明够、只是一直不稳定"这件事看不出来。
    """
    return [
        {
            "case_id": f"case-{index}",
            "baseline_passed": case_is_reliable(baseline_runs[index]),
            "candidate_passed": case_is_reliable(candidate_runs[index]),
            "baseline_pass_at_1": round(case_pass_at_1(baseline_runs[index]), 4),
            "candidate_pass_at_1": round(case_pass_at_1(candidate_runs[index]), 4),
        }
        for index in range(case_count)
    ]


def main() -> int:
    try:
        payload = json.load(sys.stdin)
    except json.JSONDecodeError as error:
        json.dump(
            {
                "verdict": NEEDS_MORE_EVIDENCE,
                "baseline_score": 0.0,
                "candidate_score": 0.0,
                "cases": [],
                "reason": f"invalid JSON input: {error}",
                "needed_trials": DEFAULT_MIN_TRIALS,
            },
            sys.stdout,
            ensure_ascii=False,
        )
        return 1

    result = evaluate(
        baseline_runs=payload.get("baseline_runs") or [],
        candidate_runs=payload.get("candidate_runs") or [],
        min_trials=int(payload.get("min_trials") or DEFAULT_MIN_TRIALS),
        significance=float(payload.get("significance") or DEFAULT_SIGNIFICANCE),
    )
    json.dump(result, sys.stdout, ensure_ascii=False)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
