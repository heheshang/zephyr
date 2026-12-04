"""pass^k 稳定性门禁：Wilson 置信下界判定。

# 为什么需要置信下界而不是点估计

Agent 是非确定性系统。单次 CI 通过不足以证明可发布。

Anthropic 的框架区分两个指标：

- ``pass@k``：k 次中至少成功一次，衡量**能力上限**；
- ``pass^k``：k 次**全部**成功，面向**用户一致性**。

生产门禁应该约束 ``pass^k``——用户不会接受"重试几次总有一次对"。

但直接比较点估计容易受抽样噪声影响：k=3 时 3/3 到 2/3 的变化
可能只是随机波动。这种"假回归"会让门禁失去意义——
CI 频繁误报，团队就会习惯性地忽略它。

更稳健的做法是引入 **Wilson 置信区间**：

    只有当 pass^k 的置信**下界**低于阈值时才阻断。

这样随机波动不会触发阻断，只有"有统计证据的退化"才会。

# 判定规则

    lower_bound = wilson_lower_bound(successes, trials, confidence)
    blocked = lower_bound < threshold

注意方向：``pass^k`` 越高越好，所以用**下界**——
下界低说明"最坏情况下可能也这么差"，这是我们要拦的情况。

# ⚠️ 三个容易混淆的量（本文档最重要的一节）

名字叫 ``pass^k`` 的东西，在不同文献里有不同的算法。混用会得出
**方向相反**的结论。本文明确区分：

.. code-block:: text

    c = 成功次数, n = 总试验次数, k = 抽样次数

    ┌─────────────────────────┬────────────┬──────────────────────┐
    │ 量                       │ 算法        │ 语义                 │
    ├─────────────────────────┼────────────┼──────────────────────┤
    │ pass@1（单次通过率）      │ c / n      │ 能力：跑一次对不对   │
    │ pass^k（用户一致性）      │ C(c,k)/C(n,k) │ 可靠性：k 次全对吗 │
    │ plug-in（**别用**）       │ (c/n)^k    │ 上偏，且偏差随 k 放大 │
    └─────────────────────────┴────────────┴──────────────────────┘

**本模块的分工**：

- :func:`pass_k` 返回 ``c/n`` —— 名字是历史遗留，实际是 **pass@1**。
  它**只**用于报告"单次通过率"，**不要**用它做判定。
- :func:`pass_k_unbiased` 返回 ``C(c,k)/C(n,k)`` —— 真正的 **pass^k**，
  无偏。当 ``k == n`` 时它退化成「全对=1，否则=0」。
- :func:`evaluate_pass_k` 做**判定**：Wilson 下界 vs 阈值。

**本模块的判定没有踩「Wilson 下界立方」的坑**——
Wilson 下界比的是 ``c/n``（单次通过率），**没有**再取 k 次方。
把 Wilson 下界立方再当 pass^k 的区间是**错的**：
Wilson 区间是对 ``p`` 的，不是对 ``p^k`` 的，立方后不保证覆盖率。

# 阈值怎么定（这里有个容易踩的坑）

Wilson 下界在样本量小时**永远达不到 1.0**：k=3 时 3/3 的下界只有 0.44，
k=5 时 5/5 也只有 0.54。这是统计学事实，不是 bug——
3 次全对不足以让人 95% 确信"成功率 100%"。

所以阈值不能拍脑袋写成 1.0，否则**每一次运行都会被拦**，
门禁会立刻失去意义。

本模块的默认做法是**自校准**：阈值取"当前 k 下 k/k 全成功时的 Wilson 下界"。

.. code-block:: text

    k=3 → 阈值 0.4385
      3/3 → 下界 0.4385  ≥ 阈值  → 通过
      2/3 → 下界 0.2077  < 阈值  → 阻断

    k=5 → 阈值 0.5655
      5/5 → 下界 0.5655  ≥ 阈值  → 通过
      4/5 → 下界 0.3755  < 阈值  → 阻断

这样阈值随 k 自动收紧，语义始终是"**k 次必须全对**"，
同时保留了统计上的稳健性：真的全对时不会误报。

需要别的判定口径时，可以显式传 ``threshold`` 覆盖。

# 配对检验（更严格的可选路径）

对同一 case 的多次 trial 做配对统计检验（如 McNemar 检验），
只有当候选版本**显著劣于**基线时才阻断。这比独立样本比较更有统计效率，
因为两次运行面对的是同一批用例。
"""

from __future__ import annotations

import math
from dataclasses import dataclass

# 默认置信水平。95% 对应常用的 z 值 1.959963985。
DEFAULT_CONFIDENCE = 0.95

_Z_SCORES = {
    0.80: 1.2815515655446004,
    0.90: 1.6448536269514722,
    0.95: 1.959963984540054,
    0.98: 2.3263478740408408,
    0.99: 2.5758293035489004,
}


def z_score(confidence: float = DEFAULT_CONFIDENCE) -> float:
    """把置信水平转成 z 值。

    常见置信水平用查表（精度足够），其余用正态分布的近似公式。
    """
    if confidence in _Z_SCORES:
        return _Z_SCORES[confidence]

    # Acklam 逆正态分布近似。
    p = 1.0 - confidence
    if not 0.0 < p < 1.0:
        raise ValueError(f"confidence must be in (0, 1), got {confidence}")

    a = [
        -3.969683028665376e01,
        2.209460984245205e02,
        -2.759285104469687e02,
        1.383577518672690e02,
        -3.066479806614716e01,
        2.506628277459239e00,
    ]
    b = [
        -5.447609879822406e01,
        1.615858368580409e02,
        -1.556989798598866e02,
        6.680131188771972e01,
        -1.328068155288572e01,
    ]
    c = [
        -7.784894002430293e-03,
        -3.223964580411365e-01,
        -2.400758277161838e00,
        -2.549732539343734e00,
        4.374664141464968e00,
        2.938163982698783e00,
    ]
    d = [
        7.784695709041462e-03,
        3.224671290700398e-01,
        2.445134137142996e00,
        3.754408661907416e00,
    ]

    p_low = 0.02425
    p_high = 1.0 - p_low

    if p < p_low:
        q = math.sqrt(-2.0 * math.log(p))
        return (((((c[0] * q + c[1]) * q + c[2]) * q + c[3]) * q + c[4]) * q + c[5]) / (
            (((d[0] * q + d[1]) * q + d[2]) * q + d[3]) * q + 1.0
        )
    if p > p_high:
        q = math.sqrt(-2.0 * math.log(1.0 - p))
        return -(((((c[0] * q + c[1]) * q + c[2]) * q + c[3]) * q + c[4]) * q + c[5]) / (
            (((d[0] * q + d[1]) * q + d[2]) * q + d[3]) * q + 1.0
        )

    q = p - 0.5
    r = q * q
    return (((((a[0] * r + a[1]) * r + a[2]) * r + a[3]) * r + a[4]) * r + a[5]) * q / (
        ((((b[0] * r + b[1]) * r + b[2]) * r + b[3]) * r + b[4]) * r + 1.0
    )


def wilson_interval(
    successes: int, trials: int, confidence: float = DEFAULT_CONFIDENCE
) -> tuple[float, float]:
    """计算比例的 Wilson 置信区间。

    :param successes: 成功次数。
    :param trials: 总次数。
    :param confidence: 置信水平。
    :return: ``(下界, 上界)``，两者都在 [0, 1] 内。
    """
    if trials <= 0:
        raise ValueError("trials must be positive")
    if successes < 0 or successes > trials:
        raise ValueError("successes must be between 0 and trials")

    z = z_score(confidence)
    n = float(trials)
    phat = successes / n
    denominator = 1.0 + z * z / n

    centre = phat + z * z / (2.0 * n)
    margin = z * math.sqrt((phat * (1.0 - phat) + z * z / (4.0 * n)) / n)

    lower = (centre - margin) / denominator
    upper = (centre + margin) / denominator

    return max(0.0, lower), min(1.0, upper)


def wilson_lower_bound(
    successes: int, trials: int, confidence: float = DEFAULT_CONFIDENCE
) -> float:
    """Wilson 置信区间的下界。"""
    lower, _ = wilson_interval(successes, trials, confidence)
    return lower


def pass_k(successes: int, trials: int) -> float:
    """pass^k：**k 次全部成功**的概率估计。

    这是"用户视角的一致性"：跑 k 次，能不能每次都对。

    .. warning::
       **这个函数返回的是单次通过率 ``p̂ = c/n``，不是 ``p^k``。**

       命名与文档历史上写的是 "pass^k"，但算出来的是 ``p̂``。
       两者在 ``c == n`` 时相同（都是 1.0），在其它情况下差很多：
       ``c=2, n=3`` 时本函数返回 0.667，而真正的 ``pass^k`` 应该是 0
       （3 次里失败过一次，对用户就是"时好时坏"）。

       判定**不要**依赖这个数值——判定请用
       :func:`eval.promotion_gate.case_is_reliable`（``all(runs)``），
       或本模块的 :func:`evaluate_pass_k`（Wilson 下界比较）。

    如果需要**真正**的 pass^k 点估计，用
    :func:`pass_k_unbiased`（无偏估计量 ``C(c,k)/C(n,k)``）。

    :param successes: 成功次数。
    :param trials: 总运行次数。
    """
    if trials <= 0:
        raise ValueError("trials must be positive")
    if successes < 0 or successes > trials:
        raise ValueError("successes must be between 0 and trials")
    return successes / trials


def pass_k_unbiased(successes: int, trials: int, k: int | None = None) -> float:
    """pass^k 的**无偏**点估计量：``C(c, k) / C(n, k)``。

    # 为什么要无偏估计量

    最直觉的算法是 plug-in：``p̂^k = (c/n)^k``。但它是**上偏**的。

    原因是 Jensen 不等式：``x^k`` 在 ``[0, 1]`` 上是**凸**的（k >= 2），
    所以 ``E[(c/n)^k] >= (E[c/n])^k = p^k``。抽样噪声在 ``c/n`` 上是对称的，
    但**取 k 次方之后不对称**了——高于 p 的幸运抽样被放大得更多，
    低于 p 的被压得更小。净效果是系统性高估。

    偏差随 k **无界增长**：p=0.75, n=10 时，k=2 偏 3%，k=8 偏 101%。
    实测数据上，plug-in 在 4600 次 agent rollout 上把 pass^8 高估了
    20%–147%——**而且对最不可靠的 agent 高估最严重**，
    恰恰是部署决策最关心的那一端。

    无偏估计量来自一个计数论证：从 n 次试验里**不放回**地抽 k 次，
    这 k 次全是成功的概率是超几何分布 ``C(c, k) / C(n, k)``。
    因为试验 i.i.d.，任意 k 子集与 k 次全新试验同分布，
    所以这个条件概率对 c 的分布求期望就恰好等于 ``p^k``。

    # 与判定逻辑的关系

    当 ``k == n``（门禁的典型情形：跑 k 次就是 k 次）时，
    ``C(c, k) / C(n, k)`` **退化成「全对=1，否则=0」**——
    与 :func:`eval.promotion_gate.case_is_reliable` 的 ``all(runs)`` 完全一致。

    这正是本模块判定想要的口径：**k 次全对才算可靠**。

    :param successes: 成功次数 c。
    :param trials: 总运行次数 n。
    :param k: 抽样次数。``None`` 表示取 ``trials``（即"跑几次就要全对几次"）。
    """
    if trials <= 0:
        raise ValueError("trials must be positive")
    if successes < 0 or successes > trials:
        raise ValueError("successes must be between 0 and trials")
    if k is None:
        k = trials
    if k <= 0:
        raise ValueError("k must be positive")
    if k > trials:
        raise ValueError("k must not exceed trials")
    if successes < k:
        # C(c, k) = 0 —— 不够 k 次成功，抽不出全成功的 k 子集。
        return 0.0
    return math.comb(successes, k) / math.comb(trials, k)


def pass_at_k(successes: int, trials: int, k: int = 1) -> float:
    """pass@k：k 次中至少成功一次的概率估计。

    这是"能力上限"。用于对照 pass^k：两个数字的差距越大，
    说明系统越"时好时坏"。

    这里用**无偏**估计量 ``1 - C(n-c, k) / C(n, k)``，
    与 :func:`pass_k_unbiased` 同一套口径。
    对本项目的小 k（3–5）足够。

    :param successes: 成功次数。
    :param trials: 总运行次数。
    :param k: 抽样次数。
    """
    if trials <= 0:
        raise ValueError("trials must be positive")
    if successes < 0 or successes > trials:
        raise ValueError("successes must be between 0 and trials")
    if k <= 0:
        raise ValueError("k must be positive")
    if k > trials:
        return 1.0 if successes > 0 else 0.0

    # 失败次数。
    failures = trials - successes
    if failures < k:
        return 1.0

    numerator = math.comb(failures, k)
    denominator = math.comb(trials, k)
    return 1.0 - numerator / denominator


def perfect_run_threshold(trials: int, confidence: float = DEFAULT_CONFIDENCE) -> float:
    """自校准阈值：k 次**全部成功**时的 Wilson 下界。

    这是本模块推荐的阈值口径。理由见模块文档：Wilson 下界在样本量小时
    永远达不到 1.0，用固定阈值 1.0 会把每一次运行都拦掉。

    语义始终是"k 次必须全对"，但判定用的是有统计依据的下界比较。
    """
    return wilson_lower_bound(trials, trials, confidence)


@dataclass
class GateResult:
    """一次门禁判定的结果。"""

    case_id: str
    successes: int
    trials: int
    pass_k: float
    lower_bound: float
    threshold: float
    blocked: bool
    reason: str

    def to_dict(self) -> dict:
        return {
            "case_id": self.case_id,
            "successes": self.successes,
            "trials": self.trials,
            "pass_k": round(self.pass_k, 4),
            "lower_bound": round(self.lower_bound, 4),
            "threshold": round(self.threshold, 4),
            "blocked": self.blocked,
            "reason": self.reason,
        }


def evaluate_pass_k(
    case_id: str,
    successes: int,
    trials: int,
    threshold: float | None = None,
    confidence: float = DEFAULT_CONFIDENCE,
) -> GateResult:
    """对单个 case 做 pass^k 门禁判定。

    :param case_id: 用例标识。
    :param successes: 成功次数。
    :param trials: 总运行次数（k）。
    :param threshold: 置信下界阈值。``None`` 表示用自校准阈值
        （当前 k 下 k/k 全成功时的 Wilson 下界）。
    :param confidence: 置信水平。
    """
    pass_k_value = pass_k(successes, trials)
    lower = wilson_lower_bound(successes, trials, confidence)
    threshold = (
        perfect_run_threshold(trials, confidence) if threshold is None else threshold
    )

    blocked = lower < threshold
    if blocked:
        reason = (
            f"pass^k={pass_k_value:.2f} 的 Wilson {confidence:.0%} 下界 {lower:.2f} "
            f"低于阈值 {threshold:.2f}（{successes}/{trials} 次成功）"
        )
    else:
        reason = (
            f"pass^k={pass_k_value:.2f} 的 Wilson {confidence:.0%} 下界 {lower:.2f} "
            f"达到阈值 {threshold:.2f}（{successes}/{trials} 次成功）"
        )

    return GateResult(
        case_id=case_id,
        successes=successes,
        trials=trials,
        pass_k=pass_k_value,
        lower_bound=lower,
        threshold=threshold,
        blocked=blocked,
        reason=reason,
    )


def mcnemar_test(
    baseline: list[bool], candidate: list[bool]
) -> tuple[float, float]:
    """McNemar 配对检验：候选版本是否显著劣于基线。

    对同一批用例的两次运行做配对比较。配对检验比独立样本比较
    更有统计效率——两次运行面对的是同一批用例，个体差异被消掉了。

    只关心"劣化"这个方向：候选失败而基线成功的情况（b）
    显著多于候选成功而基线失败的情况（c）。

    :param baseline: 基线各用例是否成功。
    :param candidate: 候选版本各用例是否成功。
    :return: ``(p 值, 是否在 5% 水平上显著劣化)``。
    """
    if len(baseline) != len(candidate):
        raise ValueError("baseline and candidate must have the same length")

    # b: 基线成功、候选失败；c: 基线失败、候选成功。
    b = sum(1 for base, cand in zip(baseline, candidate) if base and not cand)
    c = sum(1 for base, cand in zip(baseline, candidate) if not base and cand)

    n = b + c
    if n == 0:
        # 没有分歧，用例表现完全一致。
        return 1.0, False

    # 精确二项检验（双侧）。
    p_value = min(1.0, 2.0 * binomial_tail(n, b, 0.5))

    # 只有"劣化"方向显著才算问题。
    degraded_significantly = p_value < 0.05 and b > c

    return p_value, degraded_significantly


def binomial_tail(n: int, k: int, p: float) -> float:
    """二项分布 ``P(X >= k)``。"""
    if k <= 0:
        return 1.0
    if k > n:
        return 0.0

    total = 0.0
    for i in range(k, n + 1):
        total += math.comb(n, i) * (p**i) * ((1.0 - p) ** (n - i))
    return min(1.0, total)
