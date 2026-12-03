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

from pass_k import mcnemar_test

ACCEPT = "accept"
REJECT = "reject"
NEEDS_MORE_EVIDENCE = "needs_more_evidence"

DEFAULT_MIN_TRIALS = 3
DEFAULT_SIGNIFICANCE = 0.05


def case_pass_k(runs: list[bool]) -> float:
    """一条用例的 pass^k：k 次**全部**成功的比例。

    这与 :func:`pass_k.pass_k` 口径一致——面向"用户一致性"，
    而不是"重试几次总有一次对"。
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
            "reason": (
                f"候选引入 {regressions} 条退化用例"
                "（基线全对但候选不全对）"
            ),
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
    """逐用例的判定明细。"""
    return [
        {
            "case_id": f"case-{index}",
            "baseline_passed": case_is_reliable(baseline_runs[index]),
            "candidate_passed": case_is_reliable(candidate_runs[index]),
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
