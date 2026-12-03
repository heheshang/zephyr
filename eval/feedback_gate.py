"""改进循环的反馈判定脚本（Feedback 阶段）。

# 为什么这个脚本存在

CI 门禁判定"这次运行对不对"，改进循环判定"**这个改动**好不好"。
两者需要**同一套指标口径**——否则会出现"改进门禁说通过、CI 说失败"，
改进循环就失去了意义。

因此这里**不重新实现**指标，而是复用
:mod:`deterministic_metrics` ——CI 门禁用的就是它。

# 输入（stdin，JSON）

.. code-block:: json

    {
      "evidences": [ { ... 见 Evidence 结构 ... } ],
      "candidate_instructions": "候选提示词全文"
    }

其中每条 evidence 是一个**失败案例**，同时充当**评估用例**：
它带 ``expected_tools`` / ``expected_tool_arguments`` /
``success_criteria``，正好是确定性指标需要的输入。

# 输出（stdout，JSON）

.. code-block:: json

    {
      "passed": false,
      "score": 0.5,
      "reason": "2/4 用例的工具正确性未通过",
      "metrics": [
        {"name": "tool_correctness", "passed": false, "score": 0.5, "reason": "..."}
      ]
    }

# 判定规则

候选版本必须在**所有**用例上通过工具正确性与终态断言才算通过。
这是**保守**判定：改进循环宁可不采纳，也不要采纳一个让情况变差的改动。

注意这里与 CI 门禁的一个关键差异：CI 对实时轨迹是宽松的
（实时轨迹没有 ``expected_tools``，跳过工具断言），
而这里每条 evidence 都**必须**声明期望——没有期望就没有可判定的指标。
"""

from __future__ import annotations

import json
import sys
from typing import Any

from deterministic_metrics import (
    MetricResult,
    outcome_assertion,
    tool_correctness,
)
from trace_case import ToolCall, TraceCase


def evidence_to_case(evidence: dict[str, Any]) -> TraceCase:
    """把一条证据转成可跑指标的 :class:`TraceCase`。

    证据的形状与 JSONL 轨迹**刻意保持一致**——它们本来就是同一种
    东西：一次带验收条件的运行记录。这样 Rust 侧解析出来的证据
    可以直接喂给 Python 侧的既有指标，不需要转换层。
    """
    tools_called = [
        ToolCall(
            name=call.get("name", ""),
            arguments=call.get("arguments") or {},
            tool_call_id="",
            success=True,
        )
        for call in (evidence.get("tools_called") or [])
    ]

    return TraceCase(
        trace_id=evidence.get("source_trace_id", ""),
        conversation_id="",
        agent_name=evidence.get("agent_name", ""),
        input=evidence.get("input", ""),
        actual_output=evidence.get("actual_output", ""),
        tools_called=tools_called,
        expected_tools=list(evidence.get("expected_tools") or []),
        outcome_snapshot={},
        success_criteria=evidence.get("success_criteria"),
        transcript=[],
        success=False,
        error=None,
        started_at="",
        expected_tool_arguments=evidence.get("expected_tool_arguments") or {},
        expected_outcome_facts=evidence.get("expected_outcome_facts") or {},
        expected_output_schema=evidence.get("expected_output_schema"),
        has_recorded_success=False,
        case_id=evidence.get("id", ""),
    )


def judge_case(case: TraceCase) -> list[MetricResult]:
    """对单条用例跑确定性指标。

    与 CI 的宽松模式不同，这里用**严格模式**：
    没有声明期望工具的证据必须判失败。

    理由：证据存在的意义就是"它有明确的验收条件"。
    一条连期望都没有的证据，说明它其实不构成失败证据——
    放过它等于让改进循环基于噪音做决策。
    """
    results = [
        tool_correctness(
            case,
            threshold=0.8,
            check_input_parameters=True,
            should_exact_match=False,
            require_assertions=True,
        )
    ]
    results.append(outcome_assertion(case))
    return results


def evaluate(
    evidences: list[dict[str, Any]], candidate_instructions: str
) -> dict[str, Any]:
    """评估候选提示词在全部证据上的表现。"""
    if not evidences:
        return {
            "passed": False,
            "score": 0.0,
            "reason": "没有证据可供评估",
            "metrics": [],
        }

    per_case: list[dict[str, Any]] = []
    all_passed = True

    for evidence in evidences:
        case = evidence_to_case(evidence)
        results = judge_case(case)
        case_passed = all(result.passed for result in results)
        all_passed = all_passed and case_passed
        per_case.append(
            {
                "case_id": case.case_id,
                "passed": case_passed,
                "metrics": [result.to_dict() for result in results],
            }
        )

    # 汇总指标：同名指标取平均分，全通过才算通过。
    summary: dict[str, list[MetricResult]] = {}
    for entry in per_case:
        for metric in entry["metrics"]:
            summary.setdefault(metric["name"], []).append(
                MetricResult(
                    name=metric["name"],
                    passed=metric["passed"],
                    score=metric["score"],
                    reason=metric["reason"],
                    details=metric.get("details", {}),
                )
            )

    metrics = []
    for name, results in summary.items():
        metrics.append(
            MetricResult(
                name=name,
                passed=all(result.passed for result in results),
                score=sum(result.score for result in results) / len(results),
                reason="；".join(dict.fromkeys(result.reason for result in results)),
                details={"cases": len(results)},
            ).to_dict()
        )

    passed_count = sum(1 for entry in per_case if entry["passed"])
    total = len(per_case)

    return {
        "passed": all_passed,
        "score": passed_count / total,
        "reason": f"{passed_count}/{total} 条证据用例通过",
        "metrics": metrics,
        "cases": per_case,
        "candidate_instructions_length": len(candidate_instructions),
    }


def main() -> int:
    try:
        payload = json.load(sys.stdin)
    except json.JSONDecodeError as error:
        json.dump(
            {
                "passed": False,
                "score": 0.0,
                "reason": f"invalid JSON input: {error}",
                "metrics": [],
            },
            sys.stdout,
            ensure_ascii=False,
        )
        return 1

    evidences = payload.get("evidences") or []
    candidate = payload.get("candidate_instructions") or ""

    result = evaluate(evidences, candidate)
    json.dump(result, sys.stdout, ensure_ascii=False)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
