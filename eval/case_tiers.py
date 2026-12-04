"""用例的难度分层与课程排序。

# 为什么要分层

当前 ``eval/cases/regression.jsonl`` 里的用例**全是回归防退化**的——
它们断言"曾经坏过的地方现在还好好的"。这意味着：

- 探索期没有位置：新能力测试只能塞进回归集，然后立刻变成硬门禁；
- 收敛期没有豁免：正在尝试的新功能一旦不稳定，PR 就红。

阿里综述把 agent 数据系统 \(D_t\) 描述为包含
"environment generation, task and trajectory synthesis, verification,
and **curriculum adaptation**"。课程（curriculum）就是分层。

# 三档语义

.. code-block:: text

   capability  新能力测试   —— 探索期允许失败，收敛期必须通过
   regression  回归防退化   —— 任何时候都必须通过
   exploratory 探索性用例   —— 永远不阻塞门禁，只观测

.. code-block:: text

   ┌──────────────┬───────────────┬──────────────┬───────────────┐
   │ tier         │ 探索期        │ 收敛期       │ 阻塞门禁      │
   ├──────────────┼───────────────┼──────────────┼───────────────┤
   │ capability   │ 允许失败      │ 必须通过     │ 收敛期阻塞    │
   │ regression   │ 必须通过      │ 必须通过     │ 始终阻塞      │
   │ exploratory  │ 不阻塞        │ 不阻塞       │ 从不阻塞      │
   └──────────────┴───────────────┴──────────────┴───────────────┘

# 关键设计：门禁有两个模式

- **converging（收敛期）**：全部 tier 都必须通过。这是默认。
- **exploring（探索期）**：只有 ``regression`` 档必须通过。

这不是"降低标准"，而是**承认探索期本来就不该有硬门禁**——
一个正在试验的功能，失败率波动是正常的。把它塞进收敛门禁只会
逼着开发者去绕过 CI。

# 为什么缺省 tier 是 regression

字段缺失时取**最严**的那档。宁可把用例当成回归用例，
也不要因为漏写一个字段就让它变成"探索期允许失败"。
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any, Iterable

# 三档 tier 的稳定标识。
TIER_CAPABILITY = "capability"
TIER_REGRESSION = "regression"
TIER_EXPLORATORY = "exploratory"

# 全部合法的 tier。
VALID_TIERS = (TIER_CAPABILITY, TIER_REGRESSION, TIER_EXPLORATORY)

# 门禁模式。
MODE_CONVERGING = "converging"
MODE_EXPLORING = "exploring"

VALID_MODES = (MODE_CONVERGING, MODE_EXPLORING)


@dataclass(frozen=True)
class TierPolicy:
    """某一档 tier 的门禁策略。

    :param blocks_in_converging: 收敛期是否阻塞门禁。
    :param blocks_in_exploring: 探索期是否阻塞门禁。
    """

    blocks_in_converging: bool
    blocks_in_exploring: bool

    def blocks(self, mode: str) -> bool:
        """这一档在给定门禁模式下是否阻塞。

        :param mode: ``converging`` 或 ``exploring``。
        """
        if mode == MODE_EXPLORING:
            return self.blocks_in_exploring
        return self.blocks_in_converging


# 三档的策略。
#
# 为什么 regression 在**两个模式**下都阻塞：
# 回归用例记录的是"曾经真的坏过"的场景。它坏了就是坏了，
# 与当前处于探索期还是收敛期无关。
#
# 为什么 capability 只在收敛期阻塞：
# 新能力还在试验中，失败是正常的。但收敛期意味着"这个能力
# 已经定型了"，此时它必须变稳。
#
# 为什么 exploratory 从不阻塞：
# 它的存在意义就是"观测一下会怎样"。阻塞它等于取消它。
TIER_POLICIES: dict[str, TierPolicy] = {
    TIER_REGRESSION: TierPolicy(
        blocks_in_converging=True,
        blocks_in_exploring=True,
    ),
    TIER_CAPABILITY: TierPolicy(
        blocks_in_converging=True,
        blocks_in_exploring=False,
    ),
    TIER_EXPLORATORY: TierPolicy(
        blocks_in_converging=False,
        blocks_in_exploring=False,
    ),
}


def normalize_tier(raw: Any) -> str:
    """把任意输入规整成合法的 tier。

    :param raw: 原始值（可能是 ``None``、大小写不一致的字符串等）。

    未知值**退回最严的一档**。理由与缺省值一致：
    宁可严格，也不要因为一个拼错的字段名就把用例降级成
    "探索期允许失败"。门禁失效的代价（坏改动悄悄进来）远大于
    多挡一次 CI。
    """
    if not isinstance(raw, str):
        return TIER_REGRESSION
    normalized = raw.strip().lower()
    if normalized in TIER_POLICIES:
        return normalized
    return TIER_REGRESSION


def normalize_mode(raw: Any) -> str:
    """把任意输入规整成合法的门禁模式。

    未知值退回 ``converging``（收敛期）——同样取最严的一档。
    """
    if not isinstance(raw, str):
        return MODE_CONVERGING
    normalized = raw.strip().lower()
    if normalized in VALID_MODES:
        return normalized
    return MODE_CONVERGING


def blocks(tier: Any, mode: Any = MODE_CONVERGING) -> bool:
    """判断某个 tier 在给定模式下是否阻塞门禁。

    :param tier: 用例的 tier。
    :param mode: 门禁模式。
    """
    policy = TIER_POLICIES[normalize_tier(tier)]
    return policy.blocks(normalize_mode(mode))


# ---------------------------------------------------------------------------
# 课程排序
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class CurriculumEntry:
    """课程里的一条用例。

    :param case_id: 用例 id。
    :param tier: tier。
    :param failure_rate: 历史失败率（0.0 ~ 1.0）。
    :param agent_name: 归属的 agent。
    """

    case_id: str
    tier: str
    failure_rate: float
    agent_name: str


def order_curriculum(
    entries: Iterable[CurriculumEntry],
    mode: str = MODE_CONVERGING,
) -> list[CurriculumEntry]:
    """按课程顺序排列用例。

    # 排序规则

    1. **阻塞的排前面**——收敛期里必须通过的用例要**先跑**，
       这样一旦失败能立刻得到反馈，不用等后面的一堆用例跑完；
    2. **失败率高的排前面**——最可能失败的最先跑。
       这就是"按失败率排序，先跑最容易失败的用例（快速反馈）"；
    3. **tier 内的稳定次序**——用 ``case_id`` 兜底，
       保证同样的输入得到同样的顺序（可复现）。

    # 为什么不按难度排

    "难度"在这里是**失败率**的代理指标。真正的难度（比如任务复杂度）
    需要标注，而标注成本高且主观。失败率是可观测的——
    它直接反映了"这条用例有多容易挂"。

    :param entries: 用例列表。
    :param mode: 门禁模式。
    :return: 排好序的用例列表。
    """
    normalized_mode = normalize_mode(mode)

    return sorted(
        entries,
        key=lambda entry: (
            # 阻塞的在前：先跑必须通过的，快速拿到反馈。
            0 if blocks(entry.tier, normalized_mode) else 1,
            # tier 顺序：回归 > 能力 > 探索。
            #
            # 为什么在失败率**之前**：tier 表达的是"这条用例有多重要"，
            # 失败率表达的是"它有多容易挂"。重要性是**定性**的，
            # 容易挂是**定量**的——定量不该压过定性。
            #
            # 换句话说：回归用例哪怕从没挂过，也该先于能力用例跑。
            _tier_rank(entry.tier),
            # 失败率高的在前：最容易挂的最先跑。
            -entry.failure_rate,
            # 稳定兜底，保证可复现。
            entry.case_id,
        ),
    )


def _tier_rank(tier: str) -> int:
    """tier 的排序权重。

    回归用例优先级最高——它们记录的是"曾经真的坏过"。
    """
    order = {TIER_REGRESSION: 0, TIER_CAPABILITY: 1, TIER_EXPLORATORY: 2}
    return order.get(normalize_tier(tier), 3)
