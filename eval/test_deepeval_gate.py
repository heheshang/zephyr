"""CI 门禁入口：确定性断言 + pass^k 稳定性判定。

# 心智模型

"把 LLM 评测写成 pytest 单测"：``assert_test()`` 的通过/失败直接对应
CI 的返回码。这让评估天然适合作为**合并门禁**——
失败就是非零退出码，PR 不能合并。

# 执行顺序（不可调换）

.. code-block:: text

    1. 确定性指标   ── 零 LLM 调用，毫秒级，拦硬失败
       ├─ ToolCorrectnessMetric（threshold=0.8, INPUT_PARAMETERS）
       ├─ Outcome 断言（环境终态）
       └─ Schema 校验（结构化输出）
    2. pass^k 门禁  ── Wilson 置信下界，拦"时好时坏"
    3. LLM-as-Judge ── 语义指标，只在确定性指标全过后运行

# 用法

.. code-block:: bash

    # 单次确定性门禁
    python eval/test_deepeval_gate.py

    # 带 pass^k（需要先跑 k 次产生 k 份轨迹）
    python eval/test_deepeval_gate.py --pass-k 3

    # 打印轨迹摘要（不判定）
    python eval/test_deepeval_gate.py --dry-run
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

# 让同目录的模块可以被导入。
sys.path.insert(0, str(Path(__file__).resolve().parent))

from deterministic_metrics import MetricResult, run_deterministic_metrics
from pass_k import evaluate_pass_k
from case_tiers import (
    MODE_CONVERGING,
    MODE_EXPLORING,
    CurriculumEntry,
    blocks as tier_blocks,
    normalize_mode,
    normalize_tier,
    order_curriculum,
)
from trace_case import (
    DEFAULT_TRACE_DIR,
    TraceCase,
    case_key,
    group_by_conversation,
    load_trace_cases,
    load_trace_file,
)


def case_key_of(case: TraceCase) -> str:
    """用例的身份标识（转发到 :func:`trace_case.case_key`）。

    单独起一个名字是为了让调用点读起来是在问"这个用例是谁"，
    而不是"去算一个 key"。
    """
    return case_key(case)


# 默认的工具正确性阈值。
# DeepEval 的 ToolCorrectnessMetric 默认是 0.5；这里按业务调高到 0.8——
# 工具选错是硬失败，不该被"调对了大部分"蒙混过关。
DEFAULT_TOOL_THRESHOLD = 0.8


def evaluate_case(
    case: TraceCase,
    tool_threshold: float = DEFAULT_TOOL_THRESHOLD,
    check_input_parameters: bool = True,
    should_exact_match: bool = False,
    require_assertions: bool = False,
) -> list[MetricResult]:
    """对单个用例跑确定性指标。"""
    return run_deterministic_metrics(
        case,
        tool_threshold=tool_threshold,
        check_input_parameters=check_input_parameters,
        should_exact_match=should_exact_match,
        require_assertions=require_assertions,
    )


def summarize_case(case: TraceCase) -> str:
    """生成一行可读的摘要。

    # 为什么状态有三种

    - ``PASS`` / ``FAIL``：轨迹**记录**了本次运行的结果（``success`` 字段）。
      这是实时轨迹的情形。
    - ``REGRESSION``：回归用例。它记录的是"期望"，不是"实际"——
      它成没成由确定性指标判定，不看 ``success`` 字段。

    把回归用例显示成 ``FAIL`` 会误导人——它只是没有那个字段而已。
    """
    if not case.has_recorded_success:
        status = "REGRESSION"
    else:
        status = "PASS" if case.success else "FAIL"

    tools = ", ".join(case.called_tool_names) or "(无工具调用)"
    identifier = case.trace_id[:8] if case.trace_id else (case.case_id or "?")
    return f"[{status}] {identifier} input={case.input[:40]!r} tools=[{tools}]"


def print_trace_summary(cases: list[TraceCase]) -> None:
    """打印所有轨迹的摘要——用于人工查看采集层是否正常工作。"""
    print(f"== 轨迹摘要（{len(cases)} 条）==")
    for case in cases:
        print(summarize_case(case))
        if case.error:
            print(f"         error: {case.error}")
        if case.success_criteria:
            print(f"         criteria: {case.success_criteria}")


# 候选用例文件名——badcase 回流的产出，**不参与**默认门禁。
#
# 理由见 `load_regression_cases` 里的说明。
CANDIDATES_FILE_NAME = "candidates.jsonl"


def load_regression_cases(
    explicit_paths: list[str],
    disabled: bool,
    cases_dir: Path | None = None,
) -> list[TraceCase]:
    """加载回归用例。

    :param explicit_paths: 命令行显式指定的用例文件。
    :param disabled: 是否跳过 ``eval/cases/`` 下的默认回归用例。
    :param cases_dir: 默认回归用例目录。默认是 ``eval/cases/``；
        显式传入便于测试。

    # 为什么回归用例和实时轨迹放在一起判定

    回归用例记录的是"曾经真的坏过"的场景。CI 应该在每次 PR 上
    重新验证它们还是绿的——否则修好的 bug 会在下一次重构里悄悄回来。

    所以它们不是"补充材料"，而是**同一道门禁的一部分**。
    """
    if disabled and not explicit_paths:
        return []

    paths: list[Path] = [Path(item) for item in explicit_paths]
    if not disabled:
        if cases_dir is None:
            cases_dir = Path(__file__).resolve().parent / "cases"
        if cases_dir.exists():
            # 只加载**正式**回归用例。
            #
            # 刻意排除 ``candidates.jsonl``——那是 badcase 回流的
            # **候选**文件：里面的用例多半没有 ``success_criteria``
            # （终态验收条件必须来自业务判断，不能自动生成），
            # 也没有 ``expected_tools``。
            #
            # 两者都缺时，工具正确性断言会被**跳过**，用例直接显示 PASS。
            # 让候选文件进默认门禁，等于往门禁里掺"永远绿"的用例——
            # 门禁看起来在跑，实际断言的东西越来越少。
            #
            # 候选用例要进回归集，得先经人工补齐断言，再移入正式文件。
            paths.extend(
                sorted(
                    path
                    for path in cases_dir.glob("*.jsonl")
                    if path.name != CANDIDATES_FILE_NAME
                )
            )

    cases: list[TraceCase] = []
    for path in paths:
        if not path.exists():
            # 提示走 stderr——stdout 要留给 `--json` 的 JSON 输出。
            print(f"跳过不存在的用例文件：{path}", file=sys.stderr)
            continue
        cases.extend(load_trace_file(path))
    return cases


def run_deterministic_gate(
    cases: list[TraceCase],
    tool_threshold: float = DEFAULT_TOOL_THRESHOLD,
    check_input_parameters: bool = True,
    should_exact_match: bool = False,
    require_assertions: bool = False,
) -> tuple[bool, list[tuple[TraceCase, list[MetricResult]]]]:
    """跑确定性门禁。

    :return: ``(是否通过, [(用例, 指标结果)])``。
    """
    results: list[tuple[TraceCase, list[MetricResult]]] = []
    all_passed = True

    for case in cases:
        metrics = evaluate_case(
            case,
            tool_threshold=tool_threshold,
            check_input_parameters=check_input_parameters,
            should_exact_match=should_exact_match,
            require_assertions=require_assertions,
        )
        results.append((case, metrics))

        if any(not metric.passed for metric in metrics):
            all_passed = False

    return all_passed, results


def run_pass_k_gate(
    cases: list[TraceCase],
    threshold: float | None = None,
    metrics_by_case: dict[str, list[MetricResult]] | None = None,
) -> tuple[bool, list[Any]]:
    """跑 pass^k 稳定性门禁。

    :param threshold: Wilson 置信下界阈值。``None`` 表示自校准——
        取"当前 k 下 k/k 全成功时的下界"，语义即"k 次必须全对"。
    :param metrics_by_case: 按 case key 索引的确定性指标结果。
        用于在没有记录 ``success`` 字段时推导本次运行是否成功。

    # 为什么不能用固定阈值 1.0

    Wilson 下界在样本量小时永远达不到 1.0（k=3 全对也只有 0.44），
    写成 1.0 会把**每一次**运行都拦掉，门禁立刻失去意义。
    自校准阈值让判定保持"k 次必须全对"的语义，同时不误报。

    # 成功与否的来源

    优先级：

    1. 轨迹记录里的 ``success`` 字段（Rust 采集层写的，是**事实**）；
    2. 确定性指标的判定结果（回归用例没有 ``success`` 字段时用这个）。

    回归用例里没有 ``success`` 是正常的——它记录的是"期望"，
    不是"实际"。但 pass^k 需要知道"这次运行成没成"，
    所以用确定性指标的结果来推导。
    """
    groups = group_by_conversation(cases)
    gate_results = []

    for key, group in groups.items():
        successes = 0
        for case in group:
            if case.has_recorded_success:
                successes += 1 if case.success else 0
                continue
            metrics = (metrics_by_case or {}).get(case_key_of(case))
            if metrics is None:
                # 既没有记录也没有指标——保守起见算失败，
                # 不能因为"判不出来"就放过。
                continue
            if all(metric.passed for metric in metrics):
                successes += 1

        result = evaluate_pass_k(
            case_id=key[:80],
            successes=successes,
            trials=len(group),
            threshold=threshold,
        )
        gate_results.append(result)

    blocked = any(result.blocked for result in gate_results)
    return not blocked, gate_results


def apply_curriculum(cases: list[Any], mode: str) -> list[Any]:
    """按课程顺序排列用例。

    :param cases: 用例列表。
    :param mode: 门禁模式。
    :return: 排好序的用例列表（顺序与输入一致，只是换了次序）。

    # 为什么排序必须**稳定且可复现**

    同样的输入必须得到同样的顺序——否则 CI 的失败会变得不可复现，
    开发者无法判断"这次红和上次红是不是同一件事"。
    ``order_curriculum`` 用 ``case_id`` 兜底保证了这一点。
    """
    # 先算每条用例的"失败率"。
    #
    # 实时轨迹有 ``success`` 字段（记录了本次结果），
    # 回归用例没有（它记录的是"期望"）——
    # 后者的失败率只能从指标推导，这里统一按"没有指标结果 = 未知"处理，
    # 给一个中性的 0.5，不让它排到最前面抢注意力。
    failure_rates: dict[str, float] = {}
    for case in cases:
        key = case_key_of(case)
        if case.has_recorded_success:
            failure_rates[key] = 0.0 if case.success else 1.0
        else:
            failure_rates.setdefault(key, 0.5)

    entries = [
        CurriculumEntry(
            case_id=case.case_id or case.trace_id or f"case-{index}",
            tier=normalize_tier(case.tier),
            failure_rate=failure_rates.get(case_key_of(case), 0.5),
            agent_name=case.agent_name,
        )
        for index, case in enumerate(cases)
    ]

    ordered = order_curriculum(entries, mode=mode)

    # 按排好的顺序还原用例。
    #
    # 用 (case_id, trace_id) 做键——实时轨迹没有 case_id，
    # 只能靠 trace_id 区分。
    by_key: dict[str, Any] = {}
    for case in cases:
        key = f"{case.case_id}|{case.trace_id}"
        by_key.setdefault(key, case)

    # 按排好的顺序还原用例。
    #
    # 用 ``(case_id, trace_id)`` 做键——实时轨迹没有 case_id，
    # 只能靠 trace_id 区分。同一键可能对应多条（同一用例的多次运行），
    # 所以用队列而不是直接索引，保持原有的相对次序。
    buckets: dict[str, list[Any]] = {}
    for case in cases:
        key = case.case_id or case.trace_id
        buckets.setdefault(key, []).append(case)

    result: list[Any] = []
    for entry in ordered:
        bucket = buckets.get(entry.case_id)
        if bucket:
            result.append(bucket.pop(0))

    return result


def main() -> int:
    parser = argparse.ArgumentParser(description="zephyr 评估 CI 门禁")
    parser.add_argument(
        "--trace-dir",
        default=str(DEFAULT_TRACE_DIR),
        help="JSONL 轨迹目录（默认 .zephyr/traces）",
    )
    parser.add_argument(
        "--tool-threshold",
        type=float,
        default=DEFAULT_TOOL_THRESHOLD,
        help=f"工具正确性阈值（默认 {DEFAULT_TOOL_THRESHOLD}）",
    )
    parser.add_argument(
        "--no-input-parameters",
        action="store_true",
        help="不校验工具入参",
    )
    parser.add_argument(
        "--exact-match",
        action="store_true",
        help="要求工具集合完全一致（不允许额外调用）",
    )
    parser.add_argument(
        "--pass-k",
        type=int,
        default=0,
        help="启用 pass^k 门禁：值是期望的重复运行次数 k（0 表示不启用）",
    )
    parser.add_argument(
        "--pass-k-threshold",
        type=float,
        default=None,
        help=(
            "pass^k 的 Wilson 置信下界阈值（默认 None = 自校准，取 k/k 全成功时的下界）"
        ),
    )
    parser.add_argument(
        "--gate-mode",
        choices=[MODE_CONVERGING, MODE_EXPLORING],
        default=MODE_CONVERGING,
        help=(
            "门禁模式：converging（收敛期，全部 tier 必须通过，默认）"
            "或 exploring（探索期，只要求 regression 档通过）"
        ),
    )
    parser.add_argument(
        "--curriculum",
        action="store_true",
        help="按课程顺序排列用例：阻塞的优先、失败率高的优先",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="只打印轨迹摘要，不做判定",
    )
    parser.add_argument(
        "--cases",
        action="append",
        default=[],
        help=(
            "额外的回归用例文件（可重复）。默认会加载 eval/cases/*.jsonl 里的回归用例"
        ),
    )
    parser.add_argument(
        "--no-regression-cases",
        action="store_true",
        help="不加载 eval/cases/ 下的回归用例，只跑实时轨迹",
    )
    parser.add_argument(
        "--require-assertions",
        action="store_true",
        help=(
            "严格模式：未声明 expected_tools 的用例判为失败。"
            "实时轨迹不声明 expected_tools，启用后它们会被标红——"
            "用于本地自检'这次运行到底有没有被断言到'"
        ),
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="以 JSON 输出判定结果",
    )
    args = parser.parse_args()

    cases = load_trace_cases(args.trace_dir)

    # 回归用例：已固化的历史 badcase。
    #
    # 它们和实时轨迹一起进同一道门禁——回归用例是"曾经真的坏过"的
    # 那些 case，重构后必须仍然是绿的。
    regression_cases = load_regression_cases(args.cases, args.no_regression_cases)
    if regression_cases and not args.json:
        # `--json` 时**不能**往 stdout 打别的东西——
        # 那会让调用方（CI 的回写步骤）解析 JSON 失败。
        # 提示信息走 stderr，stdout 只留 JSON。
        print(
            f"已加载 {len(regression_cases)} 条回归用例"
            f"（来自 {len(args.cases) or 1} 个来源）",
            file=sys.stderr,
        )
    cases = cases + regression_cases

    # ---- 课程排序 ----
    #
    # 按"阻塞优先 + 失败率高的优先"排序，让最容易挂的用例先跑。
    #
    # 失败率从哪来？本次运行里没通过的用例算 1，通过的算 0。
    # 它不是历史统计（那需要额外的存储），但方向是对的：
    # 当前就失败的用例一定值得先跑。
    if args.curriculum:
        cases = apply_curriculum(cases, mode=normalize_mode(args.gate_mode))

    if args.dry_run:
        print_trace_summary(cases)
        return 0

    if not cases:
        # 没有轨迹不等于通过。但 CI 里第一次跑（还没产生轨迹）不该直接红，
        # 否则新克隆的仓库永远无法通过 CI。用退出码 0 + 明确提示，
        # 让"没跑"和"跑失败"在日志里可区分。
        #
        # `--json` 时必须输出**合法 JSON**——否则调用方
        # （CI 的回写步骤）会解析失败。一条"没跑"的空报告
        # 正是回写层要能处理的输入。
        if args.json:
            print(
                json.dumps(
                    {
                        "deterministic_passed": True,
                        "cases": [],
                        "note": "没有找到轨迹文件——采集层没开或还没跑过",
                    },
                    ensure_ascii=False,
                    indent=2,
                )
            )
        else:
            print("没有找到轨迹文件——采集层没开或还没跑过。")
            print(
                f"提示：设置 ZEPHYR_EVAL_TRACE_ENABLED=1 后运行 agent，"
                f"轨迹会落到 {args.trace_dir}"
            )
        return 0

    passed, results = run_deterministic_gate(
        cases,
        tool_threshold=args.tool_threshold,
        check_input_parameters=not args.no_input_parameters,
        should_exact_match=args.exact_match,
        require_assertions=args.require_assertions,
    )

    # ---- 按 tier 过滤：决定哪些用例能阻塞门禁 ----
    #
    # `passed` 是"全部用例的指标都过了"。但探索期不该被
    # capability 档的波动卡住，所以要按 tier 与模式重新算。
    #
    # 关键点：**不阻塞 ≠ 不判定**。所有用例照常判定、照常记录，
    # 只是"没过的"那些不影响退出码。
    mode = normalize_mode(args.gate_mode)
    blocking_results = [
        (case, metrics)
        for case, metrics in results
        if tier_blocks(case.tier, mode)
    ]
    blocking_passed = all(
        all(metric.passed for metric in metrics) for _, metrics in blocking_results
    )

    # 被 tier 豁免掉的失败用例——它们不阻塞门禁，但必须**可见**。
    waived_failures = [
        (case, metrics)
        for case, metrics in results
        if not tier_blocks(case.tier, mode)
        and not all(metric.passed for metric in metrics)
    ]

    pass_k_passed = True
    pass_k_results: list[Any] = []
    if args.pass_k > 0:
        # 把确定性指标结果传给 pass^k：回归用例没有 `success` 字段时，
        # 用指标判定推导"这次运行成没成"。
        metrics_by_case = {case_key_of(case): metrics for case, metrics in results}
        pass_k_passed, pass_k_results = run_pass_k_gate(
            cases,
            threshold=args.pass_k_threshold,
            metrics_by_case=metrics_by_case,
        )

    if args.json:
        payload: dict[str, Any] = {
            "deterministic_passed": blocking_passed,
            "gate_mode": mode,
            "cases": [
                {
                    "trace_id": case.trace_id,
                    "input": case.input,
                    "success": case.success,
                    "tier": normalize_tier(case.tier),
                    "blocking": tier_blocks(case.tier, mode),
                    "metrics": [metric.to_dict() for metric in metrics],
                }
                for case, metrics in results
            ],
        }
        if waived_failures:
            # 被豁免的失败也要进 JSON——回写层要能看见它们。
            payload["waived_failures"] = [
                {
                    "trace_id": case.trace_id,
                    "case_id": case.case_id,
                    "tier": normalize_tier(case.tier),
                    "failed_metrics": [
                        metric.name for metric in metrics if not metric.passed
                    ],
                }
                for case, metrics in waived_failures
            ]
        if args.pass_k > 0:
            payload["pass_k_passed"] = pass_k_passed
            payload["pass_k"] = [result.to_dict() for result in pass_k_results]
        print(json.dumps(payload, ensure_ascii=False, indent=2))
    else:
        print(f"== 确定性指标（模式：{mode}）==")
        for case, metrics in results:
            failed = [metric for metric in metrics if not metric.passed]
            tier = normalize_tier(case.tier)
            blocking = tier_blocks(tier, mode)
            if not failed:
                status = "PASS"
            elif blocking:
                status = "FAIL"
            else:
                # 豁免的失败——**必须可见**，否则探索期会静悄悄地坏掉。
                status = "WAIVED"
            identifier = case.trace_id[:8] if case.trace_id else (case.case_id or "?")
            print(f"[{status}] {identifier} tier={tier} {case.input[:50]!r}")
            for metric in metrics:
                marker = "  ok " if metric.passed else "  ✗  "
                print(f"{marker}{metric.name}: {metric.reason}")

        if args.pass_k > 0:
            print("\n== pass^k 稳定性门禁 ==")
            for result in pass_k_results:
                marker = "PASS" if not result.blocked else "BLOCK"
                print(f"[{marker}] {result.reason}")

    overall = blocking_passed and pass_k_passed
    if not overall:
        print("\n门禁失败：本次 PR 不能合并。", file=sys.stderr)
    else:
        print("\n门禁通过。", file=sys.stderr)

    return 0 if overall else 1


if __name__ == "__main__":
    sys.exit(main())
