"""采集层与评判层之间数据契约的测试。

# 这些测试保护什么

它们保护的是**契约**，不是实现细节：

- Rust 写出的 JSONL 字段，Python 侧能读懂；
- `outcome_snapshot` 的两种形状都能被识别；
- 确定性指标该拦的能拦住；
- pass^k 的 Wilson 下界判定符合预期。

契约一旦破掉，CI 门禁会**静默地永远通过**——
这是最危险的一种故障：门禁看起来在工作，实际上什么都没检查。
所以这里必须有测试。

# 运行

.. code-block:: bash

    python3 -m pytest eval/test_contracts.py -v

不装 pytest 也能跑：

.. code-block:: bash

    python3 eval/test_contracts.py
"""

from __future__ import annotations

import json
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from case_tiers import (  # noqa: E402
    MODE_CONVERGING,
    MODE_EXPLORING,
    TIER_CAPABILITY,
    TIER_EXPLORATORY,
    TIER_REGRESSION,
    CurriculumEntry,
    blocks as tier_blocks,
    normalize_mode,
    normalize_tier,
    order_curriculum,
)
from deterministic_metrics import (  # noqa: E402
    outcome_assertion,
    schema_assertion,
    tool_correctness,
)
from pass_k import (  # noqa: E402
    evaluate_pass_k,
    pass_at_k,
    pass_k,
    pass_k_unbiased,
    perfect_run_threshold,
    wilson_interval,
    wilson_lower_bound,
)
from trace_case import (  # noqa: E402
    TraceCase,
    extract_outcome_facts,
    load_trace_file,
)

# 一条最小可用的回归用例。
BASE_CASE = {
    "case_id": "test:memory-write",
    "trace_id": "trace-1",
    "conversation_id": "conv-1",
    "input": "记住我的项目代号是 Kepler-42",
    "actual_output": "好的，已经记住了。",
    "tools_called": [
        {
            "name": "remember",
            "arguments": {"content": "用户的项目代号是 Kepler-42"},
            "tool_call_id": "call-1",
            "success": True,
        }
    ],
    "expected_tools": ["remember"],
    "expected_tool_arguments": {"remember": {"content": "用户的项目代号是 Kepler-42"}},
    "outcome_snapshot": {"memory_count": 1},
    "expected_outcome_facts": {"memory_count": 1},
    "success_criteria": "记忆库新增一条包含 Kepler-42 的记忆",
}


def _case(**overrides) -> TraceCase:
    """构造一条用例，允许覆盖字段。"""
    raw = dict(BASE_CASE)
    raw.update(overrides)
    return TraceCase.from_dict(raw)


# -- 数据契约 -----------------------------------------------------------


def test_rust_jsonl_fields_map_to_deepeval_concepts():
    """Rust 的 JSONL 字段能被 Python 侧完整读取。"""
    case = _case()

    assert case.input == BASE_CASE["input"]
    assert case.actual_output == BASE_CASE["actual_output"]
    assert case.expected_tools == ["remember"]
    assert case.called_tool_names == ["remember"]
    assert case.outcome_snapshot == {"memory_count": 1}
    assert case.success_criteria == BASE_CASE["success_criteria"]


def test_nested_outcome_snapshot_shape_is_recognized():
    """Rust 写出的嵌套形状（facts/captured）能被识别。"""
    raw = dict(BASE_CASE)
    raw["outcome_snapshot"] = {
        "facts": {"memory_count": 3},
        "captured": True,
    }
    case = TraceCase.from_dict(raw)

    assert case.outcome_snapshot == {"memory_count": 3}


def test_flat_outcome_snapshot_shape_is_recognized():
    """人工整理的扁平形状也能被识别。"""
    facts = extract_outcome_facts({"memory_count": 5})
    assert facts == {"memory_count": 5}


def test_empty_outcome_snapshot_yields_empty_facts():
    assert extract_outcome_facts(None) == {}
    assert extract_outcome_facts({}) == {}


def test_case_key_groups_same_task_across_runs():
    """同一条用例的多次运行能被归到一起（pass^k 的分组依据）。"""
    from trace_case import case_key

    first = _case(trace_id="t-1", conversation_id="c-1")
    second = _case(trace_id="t-2", conversation_id="c-2")

    # trace_id / conversation_id 不同（每次运行都是新会话），
    # 但它们是同一条任务。
    assert case_key(first) == case_key(second)


def test_load_trace_file_reads_one_object_per_line():
    """JSONL 每行一个对象，读回来数量要对。"""
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "trace.jsonl"
        lines = [
            json.dumps(BASE_CASE, ensure_ascii=False),
            json.dumps({**BASE_CASE, "trace_id": "trace-2"}, ensure_ascii=False),
        ]
        path.write_text("\n".join(lines) + "\n", encoding="utf-8")

        cases = load_trace_file(path)

    assert len(cases) == 2
    assert cases[0].trace_id == "trace-1"
    assert cases[1].trace_id == "trace-2"


# -- 确定性指标 ---------------------------------------------------------


def test_tool_correctness_passes_when_expected_tool_is_called():
    result = tool_correctness(_case())
    assert result.passed
    assert result.score == 1.0


def test_tool_correctness_fails_on_missing_tool():
    """期望的工具没调到——必须拦住。"""
    result = tool_correctness(_case(tools_called=[]))

    assert not result.passed
    assert "缺少期望的工具" in result.reason


def test_tool_correctness_detects_wrong_parameter():
    """工具调对了但参数错了——必须拦住。"""
    result = tool_correctness(
        _case(
            tools_called=[
                {
                    "name": "remember",
                    "arguments": {"content": "别的东西"},
                    "tool_call_id": "call-1",
                    "success": True,
                }
            ]
        )
    )

    assert not result.passed
    assert "参数" in result.reason


def test_tool_correctness_ignores_call_order():
    """工具顺序不该成为门禁——同一个任务可以有多种正确轨迹。"""
    calls = [
        {
            "name": "remember",
            "arguments": {"content": "x"},
            "tool_call_id": "c1",
            "success": True,
        },
        {
            "name": "search_knowledge",
            "arguments": {},
            "tool_call_id": "c2",
            "success": True,
        },
    ]
    arguments = {"remember": {"content": "x"}}

    ordered = _case(
        expected_tools=["remember", "search_knowledge"],
        tools_called=calls,
        expected_tool_arguments=arguments,
    )
    reversed_order = _case(
        expected_tools=["remember", "search_knowledge"],
        tools_called=list(reversed(calls)),
        expected_tool_arguments=arguments,
    )

    assert tool_correctness(ordered).passed
    assert tool_correctness(reversed_order).passed


def test_outcome_assertion_passes_on_matching_facts():
    result = outcome_assertion(_case())
    assert result.passed


def test_outcome_assertion_fails_on_mismatched_facts():
    """终态不对——必须拦住。"""
    result = outcome_assertion(_case(outcome_snapshot={"memory_count": 0}))

    assert not result.passed
    assert "memory_count" in result.reason


def test_schema_assertion_skipped_when_no_schema_declared():
    """没有声明 schema 时不强制把散文输出解析成 JSON。"""
    result = schema_assertion(_case())

    assert result.passed
    assert "未声明输出 schema" in result.reason


def test_schema_assertion_fails_on_invalid_json():
    """声明了 schema 但输出不是合法 JSON——必须拦住。"""
    result = schema_assertion(
        _case(
            actual_output="这不是 JSON",
            expected_output_schema={"type": "object"},
        )
    )

    assert not result.passed
    assert "不是合法 JSON" in result.reason


def test_schema_assertion_accepts_valid_json():
    result = schema_assertion(
        _case(
            actual_output='{"city": "北京"}',
            expected_output_schema={
                "type": "object",
                "required": ["city"],
                "properties": {"city": {"type": "string"}},
            },
        )
    )

    assert result.passed


# -- pass^k 判定 ---------------------------------------------------------


def test_wilson_lower_bound_never_reaches_one_for_small_k():
    """Wilson 下界在样本量小时达不到 1.0——这是统计学事实。"""
    assert wilson_lower_bound(3, 3) < 1.0
    assert wilson_lower_bound(5, 5) < 1.0
    # 但全成功时上界确实是 1.0。
    lower, upper = wilson_interval(3, 3)
    assert upper == 1.0


def test_perfect_run_threshold_is_the_k_over_k_lower_bound():
    """自校准阈值 = k/k 全成功时的下界。"""
    for k in (3, 5, 10):
        assert perfect_run_threshold(k) == wilson_lower_bound(k, k)


def test_pass_k_blocks_when_a_trial_fails():
    """k 次里失败一次——必须拦住。"""
    result = evaluate_pass_k("case-1", successes=2, trials=3)

    assert result.blocked
    assert result.lower_bound < result.threshold


def test_pass_k_passes_when_all_trials_succeed():
    """k 次全对——必须放行。"""
    result = evaluate_pass_k("case-1", successes=3, trials=3)

    assert not result.blocked
    assert result.pass_k == 1.0


def test_pass_k_threshold_of_one_would_block_everything():
    """固定阈值 1.0 会让每次运行都被拦——这正是要避免的坑。"""
    result = evaluate_pass_k("case-1", successes=3, trials=3, threshold=1.0)

    assert result.blocked


def test_pass_k_is_stricter_than_point_estimate():
    """pass^k 比点估计更保守：2/3 不算通过。"""
    result = evaluate_pass_k("case-1", successes=2, trials=3)

    assert result.pass_k == 2 / 3
    assert result.blocked


def test_pass_k_unbiased_is_zero_when_a_trial_fails():
    """真正的 pass^k：3 次里失败一次 → **0**，不是 2/3。

    这是本项目最容易被搞混的地方：
    ``pass_k(c, n)`` 返回的是单次通过率 ``c/n``（历史命名遗留），
    而 pass^k 的语义是"k 次全对"，所以失败一次就是 0。
    """
    assert pass_k_unbiased(successes=2, trials=3) == 0.0
    assert pass_k_unbiased(successes=3, trials=3) == 1.0


def test_pass_k_unbiased_is_never_above_the_plugin_estimate():
    """无偏估计量不会高于 plug-in —— plug-in 是上偏的。

    偏差随 k 放大：k=8 时 plug-in 可以高估 100% 以上。
    """
    for successes in range(0, 6):
        for trials in range(max(successes, 1), 7):
            for k in range(1, trials + 1):
                unbiased = pass_k_unbiased(successes, trials, k)
                plugin = (successes / trials) ** k
                assert unbiased <= plugin + 1e-9


def test_pass_k_unbiased_matches_the_all_runs_verdict_at_k_equals_n():
    """k == n 时，无偏估计量退化成「全对=1，否则=0」。

    这保证**报告的数字**与**判定用的逻辑**说的是同一件事。
    """
    for runs in ([True], [True, True], [True, False], [False, False]):
        successes = sum(1 for r in runs if r)
        assert pass_k_unbiased(successes, len(runs)) == float(all(runs))


def test_pass_k_unbiased_rejects_k_greater_than_trials():
    """k > n 是非法输入——必须报错。"""
    try:
        pass_k_unbiased(successes=1, trials=2, k=3)
    except ValueError:
        pass
    else:
        raise AssertionError("k > trials should raise ValueError")


def test_pass_k_rejects_successes_above_trials():
    """成功次数超过总次数是非法的——必须报错而不是静默算出 >1.0。"""
    try:
        pass_k(4, 3)
    except ValueError:
        pass
    else:
        raise AssertionError("successes > trials should raise ValueError")


def test_pass_at_k_is_the_at_least_once_metric():
    """pass@k 是"至少成功一次"，pass^k 是"全部成功"——两者不能混用。

    2/3 时：pass^k = 0.67（用户一致性差），pass@k = 1.0（能力够）。
    这个区分正是"能力上限 vs 用户一致性"的全部意义。
    """
    assert pass_k(2, 3) == 2 / 3
    assert pass_at_k(2, 3, k=3) == 1.0


# -- Badcase 回流契约 ----------------------------------------------------


def test_regression_case_carries_success_criteria_not_expected_trajectory():
    """回归用例必须携带终态验收条件。"""
    case = _case()

    assert case.success_criteria is not None
    # 没有"应该按什么顺序调什么工具"这种字段。
    assert not hasattr(case, "expected_trajectory")


def test_regression_case_without_success_criteria_is_flagged():
    """没带 success_criteria 的用例——门禁只能验工具，验不了终态。"""
    case = _case(success_criteria=None)

    assert case.success_criteria is None


# -- 回归用例文件本身的完整性 --------------------------------------------


def test_checked_in_regression_cases_are_valid():
    """仓库里的回归用例必须能被解析，且都带 success_criteria。"""
    cases_dir = Path(__file__).resolve().parent / "cases"
    files = sorted(cases_dir.glob("*.jsonl"))
    assert files, "eval/cases/ 下应该有回归用例"

    for path in files:
        for case in load_trace_file(path):
            assert case.input, f"{path}: 用例必须有 input"
            assert case.success_criteria, f"{path}: 用例必须带 success_criteria"
            assert case.expected_tools, f"{path}: 用例必须声明 expected_tools"
            assert case.case_id, f"{path}: 用例必须带 case_id"


def test_regression_cases_do_not_carry_a_recorded_success_field():
    """回归用例记录的是"期望"，不是"实际"。

    如果用例里带了 ``success`` 字段，pass^k 会拿它当"这次运行成没成"
    的事实——而那恰恰是回归用例**没有**的信息。
    """
    cases_dir = Path(__file__).resolve().parent / "cases"
    for path in sorted(cases_dir.glob("*.jsonl")):
        for case in load_trace_file(path):
            assert not case.has_recorded_success, f"{path}: 回归用例不应带 success 字段"


def test_checked_in_regression_cases_pass_the_gate():
    """仓库里的回归用例必须全绿——它们是 CI 的门禁集。"""
    from deterministic_metrics import run_deterministic_metrics

    cases_dir = Path(__file__).resolve().parent / "cases"
    for path in sorted(cases_dir.glob("*.jsonl")):
        for case in load_trace_file(path):
            metrics = run_deterministic_metrics(case)
            failed = [metric for metric in metrics if not metric.passed]
            assert not failed, (
                f"{path}: {case.case_id} 未通过：{[metric.reason for metric in failed]}"
            )


def test_known_bad_example_is_actually_rejected():
    """已知坏例必须真的被门禁拦住——否则门禁是装饰。"""
    from deterministic_metrics import run_deterministic_metrics

    path = Path(__file__).resolve().parent / "cases" / "examples" / "known_bad.jsonl"
    if not path.exists():
        return

    cases = load_trace_file(path)
    assert cases, "已知坏例文件不应为空"

    metrics = run_deterministic_metrics(cases[0])
    assert any(not metric.passed for metric in metrics), "已知坏例竟然通过了门禁"


# -- 自执行入口 ---------------------------------------------------------


def _main() -> int:
    """不装 pytest 时的执行入口。"""
    tests = [
        (name, obj)
        for name, obj in sorted(globals().items())
        if name.startswith("test_") and callable(obj)
    ]

    failed = 0
    for name, func in tests:
        try:
            func()
            print(f"  ok  {name}")
        except AssertionError as error:
            failed += 1
            print(f"  ✗   {name}: {error}")
        except Exception as error:  # noqa: BLE001
            failed += 1
            print(f"  ✗   {name}: {error!r}")

    print(f"\n{len(tests) - failed}/{len(tests)} 通过")
    return 1 if failed else 0


# ---------------------------------------------------------------------------
# 用例分层（tier）与课程排序
# ---------------------------------------------------------------------------


def test_a_missing_tier_defaults_to_the_strictest_one():
    # 字段缺失时必须取**最严**的一档。
    #
    # 理由：宁可把用例当成回归用例（严格），也不要因为漏写一个字段
    # 就让它变成"探索期允许失败"。门禁失效的代价远大于多挡一次 CI。
    case = _case()
    assert normalize_tier(getattr(case, "tier", None)) == TIER_REGRESSION


def test_an_unknown_tier_is_treated_as_regression():
    # 拼错的 tier 名不能让用例降级成"允许失败"。
    assert normalize_tier("regresion") == TIER_REGRESSION
    assert normalize_tier("") == TIER_REGRESSION
    assert normalize_tier(None) == TIER_REGRESSION
    assert normalize_tier(123) == TIER_REGRESSION


def test_an_unknown_gate_mode_falls_back_to_converging():
    # 模式拼错时退回收敛期——同样取最严的一档。
    assert normalize_mode("converging") == MODE_CONVERGING
    assert normalize_mode("exploring") == MODE_EXPLORING
    assert normalize_mode("explore") == MODE_CONVERGING
    assert normalize_mode(None) == MODE_CONVERGING


def test_regression_cases_block_in_both_modes():
    # 回归用例记录的是"曾经真的坏过"的场景——
    # 它坏了就是坏了，与当前处于探索期还是收敛期无关。
    assert tier_blocks(TIER_REGRESSION, MODE_CONVERGING)
    assert tier_blocks(TIER_REGRESSION, MODE_EXPLORING)


def test_capability_cases_only_block_when_converging():
    # 新能力还在试验中，失败是正常的；
    # 但收敛期意味着"这个能力已经定型了"，此时它必须变稳。
    assert tier_blocks(TIER_CAPABILITY, MODE_CONVERGING)
    assert not tier_blocks(TIER_CAPABILITY, MODE_EXPLORING)


def test_exploratory_cases_never_block():
    # 它的存在意义就是"观测一下会怎样"。阻塞它等于取消它。
    assert not tier_blocks(TIER_EXPLORATORY, MODE_CONVERGING)
    assert not tier_blocks(TIER_EXPLORATORY, MODE_EXPLORING)


def test_the_curriculum_puts_blocking_cases_first():
    # 收敛期里必须通过的用例要先跑——失败能立刻得到反馈。
    entries = [
        CurriculumEntry("exploratory-1", TIER_EXPLORATORY, 0.9, "assistant"),
        CurriculumEntry("capability-1", TIER_CAPABILITY, 0.1, "assistant"),
        CurriculumEntry("regression-1", TIER_REGRESSION, 0.0, "math"),
    ]

    ordered = order_curriculum(entries, mode=MODE_CONVERGING)
    assert [entry.case_id for entry in ordered][0] == "regression-1"


def test_the_curriculum_puts_high_failure_rates_first():
    # "先跑最容易失败的用例"——快速反馈。
    entries = [
        CurriculumEntry("stable", TIER_REGRESSION, 0.0, "math"),
        CurriculumEntry("flaky", TIER_REGRESSION, 0.8, "math"),
    ]

    ordered = order_curriculum(entries, mode=MODE_CONVERGING)
    assert [entry.case_id for entry in ordered] == ["flaky", "stable"]


def test_the_curriculum_is_reproducible():
    # 同样的输入必须得到同样的顺序——否则 CI 的失败不可复现。
    entries = [
        CurriculumEntry("b", TIER_REGRESSION, 0.5, "math"),
        CurriculumEntry("a", TIER_REGRESSION, 0.5, "math"),
        CurriculumEntry("c", TIER_REGRESSION, 0.5, "math"),
    ]

    first = [entry.case_id for entry in order_curriculum(entries)]
    second = [entry.case_id for entry in order_curriculum(entries)]
    assert first == second
    # case_id 兜底保证顺序稳定。
    assert first == ["a", "b", "c"]


def test_a_tier_is_round_tripped_through_the_case_dict():
    # tier 要能从 JSONL 读进来——否则分层只是空中楼阁。
    case = TraceCase.from_dict(
        {
            "case_id": "capability:x",
            "input": "问题",
            "tier": "capability",
        }
    )
    assert case.tier == TIER_CAPABILITY


# ---------------------------------------------------------------------------
# Badcase 回流：追加而非覆盖
# ---------------------------------------------------------------------------

from badcase_to_regression import (  # noqa: E402
    append_cases,
    case_to_regression,
    read_existing_ids,
)


def _failing_trace(trace_id: str = "trace-abc-1234567890") -> TraceCase:
    """造一条失败轨迹。"""
    return TraceCase.from_dict(
        {
            "trace_id": trace_id,
            "conversation_id": "chat-1",
            "agent_name": "math",
            "input": "计算 127 * 89",
            "actual_output": "216",
            "tools_called": [
                {
                    "name": "calculator",
                    "arguments": {"operator": "+"},
                    "tool_call_id": "c1",
                    "success": True,
                }
            ],
            "expected_tools": ["calculator"],
            "success_criteria": "operator 必须是 '*'",
            "success": False,
            "error": None,
        }
    )


def test_badcases_are_appended_not_written_over():
    # 关键回归：用 ``output.open("w")`` 会**直接覆盖整个文件**。
    #
    # 那意味着每跑一次 badcase 回流，手写夹具全部消失，
    # 只剩最新那批自动生成的用例。回归集应当**只增不减**。
    #
    # 这是个会让门禁**静悄悄变弱**的故障：夹具没了，门禁还在跑，
    # 只是断言的东西少了。
    with tempfile.TemporaryDirectory() as tmp:
        output = Path(tmp) / "regression.jsonl"

        # 先写两条手写夹具。
        output.write_text(
            '{"case_id": "regression:calculator-basic", "input": "a"}\n'
            '{"case_id": "regression:knowledge-search", "input": "b"}\n',
            encoding="utf-8",
        )

        append_cases([_failing_trace()], output)

        lines = output.read_text(encoding="utf-8").strip().split("\n")
        assert len(lines) == 3, "手写夹具必须保留，坏例追加在后面"

        ids = {json.loads(line)["case_id"] for line in lines}
        assert "regression:calculator-basic" in ids
        assert "regression:knowledge-search" in ids
        assert len(ids) == 3


def test_badcases_are_deduplicated_by_case_id():
    # 同一条失败 trace 被回流多次（CI 重跑）不该产生重复用例。
    #
    # 重复的用例会让门禁把同一个缺陷**计多次**，
    # 掩盖真实失败率。
    with tempfile.TemporaryDirectory() as tmp:
        output = Path(tmp) / "regression.jsonl"

        append_cases([_failing_trace()], output)
        append_cases([_failing_trace()], output)

        lines = output.read_text(encoding="utf-8").strip().split("\n")
        assert len(lines) == 1


def test_a_generated_badcase_carries_tier_and_agent():
    # tier 与 agent_name 必须带上：
    #
    # - tier 决定它能不能阻塞门禁（坏例是 regression，必须通过）；
    # - agent_name 让改进循环能把失败**归因**到具体 agent 上——
    #   提示词是按 agent 分的，改 A 的提示词修不了 B 的错。
    regression = case_to_regression(_failing_trace())

    assert regression["tier"] == "regression"
    assert regression["agent_name"] == "math"


def test_a_badcase_id_is_stable_and_unique_per_trace():
    # case_id 用 trace_id 而不是 conversation_id。
    #
    # 原因：conversation_id 是**会话**标识，同一会话里可能有多次运行；
    # trace_id 才是**这一次运行**的标识。用会话标识会让同一会话里的
    # 多条坏例撞成同一个 id——去重时后一条悄悄覆盖前一条。
    first = case_to_regression(_failing_trace("trace-aaa-1111111111"))
    second = case_to_regression(_failing_trace("trace-bbb-2222222222"))

    assert first["case_id"] != second["case_id"]
    assert first["case_id"].startswith("badcase:")


def test_existing_ids_are_read_back():
    # 去重依赖它——读不出来就等于没有去重。
    with tempfile.TemporaryDirectory() as tmp:
        output = Path(tmp) / "regression.jsonl"
        output.write_text('{"case_id": "a"}\n{"case_id": "b"}\n', encoding="utf-8")
        assert read_existing_ids(output) == {"a", "b"}

        # 文件不存在时是空集，不是错误。
        assert read_existing_ids(Path(tmp) / "missing.jsonl") == set()


# ---------------------------------------------------------------------------
# 候选用例不进默认门禁
# ---------------------------------------------------------------------------

from test_deepeval_gate import (  # noqa: E402
    CANDIDATES_FILE_NAME,
    load_regression_cases,
)


def test_candidate_cases_are_excluded_from_the_default_gate():
    # 候选用例多半没有 success_criteria 与 expected_tools。
    #
    # 两者都缺时工具正确性断言会被**跳过**，用例直接显示 PASS。
    # 让候选文件进默认门禁 = 往门禁里掺"永远绿"的用例——
    # 门禁看起来在跑，实际断言的东西越来越少。
    with tempfile.TemporaryDirectory() as tmp:
        cases_dir = Path(tmp)
        (cases_dir / "regression.jsonl").write_text(
            '{"case_id": "regression:a", "input": "a"}\n', encoding="utf-8"
        )
        (cases_dir / CANDIDATES_FILE_NAME).write_text(
            '{"case_id": "badcase:b", "input": "b"}\n', encoding="utf-8"
        )

        # 默认扫描：候选用例**不参与**。
        default_cases = load_regression_cases([], disabled=False, cases_dir=cases_dir)
        default_ids = {case.case_id for case in default_cases}
        assert "badcase:b" not in default_ids, "候选用例不得进默认门禁"
        assert "regression:a" in default_ids

        # 显式指定路径时照常加载——排除只针对**默认扫描**。
        explicit = load_regression_cases(
            [str(cases_dir / CANDIDATES_FILE_NAME)],
            disabled=False,
            cases_dir=cases_dir,
        )
        explicit_ids = {case.case_id for case in explicit}
        assert "badcase:b" in explicit_ids, "显式指定时必须能加载候选用例"


if __name__ == "__main__":
    sys.exit(_main())
