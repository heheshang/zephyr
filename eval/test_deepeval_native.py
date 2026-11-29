"""DeepEval 原生测试：把评估写成 pytest 风格的断言。

# 为什么要有一个 DeepEval 原生版本

``test_deepeval_gate.py`` 是不依赖 deepeval 的**兜底与诊断**实现。
本文件用 DeepEval 官方的 ``assert_test`` 跑同一批断言，作用是：

- 验证 DeepEval 的 ``ToolCorrectnessMetric`` 与本地实现**判定一致**——
  两边不一致时，说明有一边的理解偏了；
- 在装了 deepeval 的环境里，走标准 ``deepeval test run`` 流程，
  拿到它自己的报告格式。

# 心智模型

"把 LLM 评测写成 pytest 单测"：``assert_test()`` 的通过/失败直接对应
CI 的返回码。

# 为什么 CI 的默认门禁不跑这个文件

CI 的第一道门禁**刻意不装 deepeval**：它是 CI 的地基，必须在任何环境下
都能跑；装了 deepeval 反而引入一堆传递依赖的失败面。
这个文件是**可选**的增强路径——需要 DeepEval 的原生报告时才跑。

# 用法

.. code-block:: bash

    pip install -r eval/requirements.txt
    deepeval test run eval/test_deepeval_native.py

未安装 deepeval 时整个模块被跳过——CI 里可以先跑不依赖的兜底门禁。
"""

from __future__ import annotations

import sys
from pathlib import Path

# 让同目录的模块可以被导入。
sys.path.insert(0, str(Path(__file__).resolve().parent))

from trace_case import DEFAULT_TRACE_DIR, TraceCase, load_trace_cases, load_trace_file

try:
    from deepeval.metrics import ToolCorrectnessMetric
    from deepeval.test_case import LLMTestCase
    from deepeval.test_run import assert_test

    DEEPEVAL_AVAILABLE = True
except ImportError:  # pragma: no cover - 依赖缺失时跳过整个模块
    DEEPEVAL_AVAILABLE = False


# 工具正确性阈值。
#
# DeepEval 的默认是 0.5；这里调到 0.8——工具选错是硬失败，
# 不该被"调对了大部分"蒙混过关。
TOOL_THRESHOLD = 0.8

# 回归用例目录。
CASES_DIR = Path(__file__).resolve().parent / "cases"


def _build_cases() -> list[LLMTestCase]:
    """从 JSONL 轨迹构造 DeepEval 的 ``LLMTestCase``。

    同时加载实时轨迹与回归用例——它们是同一道门禁的两部分。
    """
    traces = load_trace_cases(DEFAULT_TRACE_DIR)

    if CASES_DIR.exists():
        for path in sorted(CASES_DIR.glob("*.jsonl")):
            traces.extend(load_trace_file(path))

    cases = []
    for trace in traces:
        if not trace.expected_tools:
            # 没有声明期望工具的用例不适合工具正确性指标。
            continue
        cases.append(trace.to_llm_test_case())
    return cases


def _build_traces() -> list[TraceCase]:
    """加载全部轨迹（实时 + 回归），供终态断言使用。"""
    traces = load_trace_cases(DEFAULT_TRACE_DIR)

    if CASES_DIR.exists():
        for path in sorted(CASES_DIR.glob("*.jsonl")):
            traces.extend(load_trace_file(path))

    return traces


if DEEPEVAL_AVAILABLE:

    def test_tool_correctness():
        """工具正确性：断言实际调用的工具与期望一致。

        零 LLM 调用——这类断言必须在 Judge 之前跑。

        ``evaluation_params`` 用 ``ToolCallParams.INPUT_PARAMETERS``
        显式声明校验工具入参：只对工具名，说明不了"参数构造对了没有"。
        """
        from deepeval.metrics import ToolCallParams

        metric = ToolCorrectnessMetric(
            threshold=TOOL_THRESHOLD,
            evaluation_params=[ToolCallParams.INPUT_PARAMETERS],
            include_reason=True,
        )

        cases = _build_cases()
        for case in cases:
            assert_test(case, [metric])

    def test_outcome_assertion():
        """终态断言：环境终态必须符合验收条件。

        这是**事实**断言，不是语义判断——因此它不依赖 LLM，
        也不受 Judge 漂移影响。
        """
        from deterministic_metrics import outcome_assertion

        for trace in _build_traces():
            expected = trace.expected_outcome_facts
            if not expected:
                continue
            result = outcome_assertion(trace, expected)
            assert result.passed, f"{trace.trace_id}: {result.reason}"

    def test_schema_assertion():
        """结构化输出断言：只有声明了 schema 的用例才校验。"""
        from deterministic_metrics import schema_assertion

        for trace in _build_traces():
            if not trace.expected_output_schema:
                continue
            result = schema_assertion(trace)
            assert result.passed, f"{trace.trace_id}: {result.reason}"

else:  # pragma: no cover - 依赖缺失时的占位

    def test_deepeval_not_installed():
        """deepeval 未安装时跳过整个模块。"""
        import pytest

        pytest.skip("deepeval is not installed")
