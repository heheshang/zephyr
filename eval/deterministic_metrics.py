"""确定性指标：工具正确性与终态断言。

# 为什么确定性指标优先

CI 门禁的执行顺序必须是**先用确定性指标拦截硬失败，再让语义 Judge
处理软质量**。理由有三个：

1. **可靠**：断言工具名和入参不会误判；Judge 会。
2. **快**：零 LLM 调用，毫秒级完成；Judge 是秒级。
3. **便宜**：不烧 token。

一条"模型选错了工具"的失败，不应该花一次 LLM 调用和几十秒才能发现。

# 与 DeepEval 的关系

DeepEval 的 ``ToolCorrectnessMetric`` 支持 ``threshold``、
``evaluation_params=[ToolCallParams.INPUT_PARAMETERS]`` 和
``should_exact_match``。本模块提供**同等语义**的本地实现，原因是：

- 本地实现不依赖 deepeval 版本，可以在任何环境跑；
- 能给出更精确的失败原因（哪个工具、期望什么、实际什么）；
- CI 里可以同时用两者：deepeval 的做标准断言，本地的做补充诊断。

如果 deepeval 已安装，``test_deepeval_gate.py`` 会优先用
``ToolCorrectnessMetric``；这里的函数作为不依赖 deepeval 的兜底与诊断。
"""

from __future__ import annotations

import json
from dataclasses import dataclass, field
from typing import Any

from trace_case import TraceCase

@dataclass
class MetricResult:
    """一个指标的判定结果。"""

    name: str
    passed: bool
    score: float
    reason: str
    details: dict[str, Any] = field(default_factory=dict)

    def to_dict(self) -> dict[str, Any]:
        return {
            "name": self.name,
            "passed": self.passed,
            "score": round(self.score, 4),
            "reason": self.reason,
            "details": self.details,
        }


def tool_correctness(
    case: TraceCase,
    threshold: float = 0.8,
    check_input_parameters: bool = True,
    should_exact_match: bool = False,
    require_assertions: bool = False,
) -> MetricResult:
    """工具正确性：断言实际调用的工具与期望一致。

    :param case: 轨迹用例。
    :param threshold: 得分阈值。
    :param check_input_parameters: 是否校验工具入参。
    :param should_exact_match: 是否要求工具集合**完全**一致
        （而不是"期望的工具都被调用了"）。
    :param require_assertions: 是否要求"必须有断言可跑"。

    # 匹配规则

    - **不**要求调用顺序。规范建议"评产出多于死板工具顺序"：
      同一个任务可以有多种正确轨迹，顺序不该成为门禁。
    - 期望的工具**都**被调用 → 工具名这一项满分。
    - 实际调用了期望之外的工具 → 扣分（但只在严格模式下致命）。
    - 入参不匹配 → 在开启 ``check_input_parameters`` 时扣分。
    """
    expected = list(case.expected_tools)
    actual = case.called_tool_names

    if not expected:
        # 没有声明期望工具，这条断言不适用（例如只关心 outcome 的用例）。
        #
        # ⚠️ 严格模式下这**不算通过**。
        #
        # 实时轨迹（.zephyr/traces/*.jsonl）的 expected_tools 恒为空——
        # 采集层只忠实记录"实际调用了什么"，不声明"应该调用什么"。
        # 如果这里放行，一条"完全没调工具"的实时轨迹也会显示 PASS，
        # 门禁就成了一盏永远绿灯的假指示灯。
        #
        # 严格模式用于本地开发时"这次运行到底有没有被断言到"的自检；
        # CI 的默认门禁保持宽松，因为它的断言责任在回归用例上。
        if require_assertions:
            return MetricResult(
                name="tool_correctness",
                passed=False,
                score=0.0,
                reason="未声明 expected_tools，严格模式下不允许跳过断言",
                details={"expected": [], "actual": actual},
            )
        return MetricResult(
            name="tool_correctness",
            passed=True,
            score=1.0,
            reason="未声明 expected_tools，跳过工具正确性断言",
            details={"expected": [], "actual": actual},
        )

    missing = [name for name in expected if name not in actual]
    unexpected = [name for name in actual if name not in expected]

    # 工具名得分：期望工具的覆盖率。
    name_score = 1.0 if not missing else 1.0 - len(missing) / len(expected)

    # 入参得分：期望工具的入参是否匹配。
    parameter_score = 1.0
    parameter_issues: list[str] = []
    if check_input_parameters:
        parameter_score, parameter_issues = _check_parameters(case, expected)
        if missing and parameter_issues:
            # 工具都没调到，入参无从谈起。
            parameter_score = 0.0

    if should_exact_match:
        score = name_score if not unexpected else 0.0
    else:
        # 多调用的工具不算错，但会在细节里标出来。
        score = name_score

    score = min(score, parameter_score)

    passed = score >= threshold and not missing
    if should_exact_match:
        passed = passed and not unexpected

    reasons: list[str] = []
    if missing:
        reasons.append(f"缺少期望的工具: {', '.join(missing)}")
    if unexpected:
        reasons.append(f"调用了额外的工具: {', '.join(unexpected)}")
    if parameter_issues:
        reasons.append("; ".join(parameter_issues))
    if not reasons:
        reasons.append(f"工具调用符合预期: {', '.join(expected)}")

    return MetricResult(
        name="tool_correctness",
        passed=passed,
        score=score,
        reason="；".join(reasons),
        details={
            "expected": expected,
            "actual": actual,
            "missing": missing,
            "unexpected": unexpected,
            "parameter_issues": parameter_issues,
            "failed_tools": case.failed_tool_names,
        },
    )


def _check_parameters(
    case: TraceCase, expected: list[str]
) -> tuple[float, list[str]]:
    """检查期望工具的入参是否与声明一致。

    # 判定方式

    对每个期望工具，取**第一次**调用它的记录，把它的入参与
    ``case.expected_tools`` 旁边的参数声明比对。

    这里不引入"期望入参"的独立字段——回归用例的期望写在
    ``expected_tools`` 里（工具名列表）。要校验入参，
    回归用例应当额外声明 ``expected_tool_arguments``。
    """
    expected_arguments: dict[str, dict[str, Any]] = getattr(
        case, "expected_tool_arguments", {}
    )
    if not expected_arguments:
        return 1.0, []

    issues: list[str] = []
    checked = 0

    for name in expected:
        declared = expected_arguments.get(name)
        if declared is None:
            continue

        call = next((c for c in case.tools_called if c.name == name), None)
        if call is None:
            continue

        checked += 1
        for key, want in declared.items():
            got = call.arguments.get(key)
            if got != want:
                issues.append(
                    f"工具 {name} 的参数 {key} 期望 {want!r}，实际 {got!r}"
                )

    if checked == 0:
        return 1.0, []

    score = 1.0 - len(issues) / max(1, checked)
    return max(0.0, score), issues


def outcome_assertion(
    case: TraceCase,
    expected_facts: dict[str, Any] | None = None,
) -> MetricResult:
    """终态断言：检查环境终态是否符合验收条件。

    :param case: 轨迹用例。
    :param expected_facts: 期望的终态事实。键是 ``outcome_snapshot``
        里的键，值可以是精确值，也可以是只包含期望键的子集。

    # 为什么这是硬门禁

    终态是**事实**，不是语义问题。Judge 可以评"回答好不好"，
    但不能可靠地评"数据库状态对不对"。因此终态断言必须在
    Judge 之前，且失败即阻断。

    # 子集语义

    ``expected_facts`` 只列出要检查的键——其他键（记忆库总数、
    知识库切片数等）不做断言，因为它们会随其它活动漂移。
    """
    if expected_facts is None:
        expected_facts = getattr(case, "expected_outcome_facts", None)

    if not expected_facts:
        return MetricResult(
            name="outcome_assertion",
            passed=True,
            score=1.0,
            reason="未声明终态期望，跳过终态断言",
        )

    issues: list[str] = []
    for key, want in expected_facts.items():
        got = case.outcome_fact(key)
        if got != want:
            issues.append(f"终态 {key} 期望 {want!r}，实际 {got!r}")

    passed = not issues
    return MetricResult(
        name="outcome_assertion",
        passed=passed,
        score=1.0 if passed else 0.0,
        reason="；".join(issues) if issues else "终态符合验收条件",
        details={
            "expected": expected_facts,
            "actual": case.outcome_snapshot,
        },
    )


def schema_assertion(case: TraceCase, schema: dict[str, Any] | None = None) -> MetricResult:
    """结构化输出断言：检查最终输出是否符合 JSON schema。

    # 什么时候这条断言才适用

    只有当用例**声明了 schema**（``expected_output_schema``）时才做校验。
    没有声明 schema 时不强制把输出解析成 JSON——

    Agent 的常规输出是自然语言散文，不是 JSON。对散文做 JSON 解析
    必然失败，那不是"agent 做错了"，而是"断言用错了地方"。

    需要检查结构化输出时，用例显式声明 schema：

    .. code-block:: json

        {
          "actual_output": "{\\"city\\": \\"北京\\"}",
          "expected_output_schema": {
            "type": "object",
            "required": ["city"]
          }
        }
    """
    if schema is None:
        schema = getattr(case, "expected_output_schema", None)

    if schema is None:
        return MetricResult(
            name="schema_assertion",
            passed=True,
            score=1.0,
            reason="未声明输出 schema，跳过结构化输出断言",
        )

    output = case.actual_output.strip()
    if not output:
        return MetricResult(
            name="schema_assertion",
            passed=False,
            score=0.0,
            reason="最终输出为空",
        )

    # 去掉 markdown 代码块围栏。
    if output.startswith("```"):
        lines = output.splitlines()
        if lines and lines[0].startswith("```"):
            lines = lines[1:]
        if lines and lines[-1].strip() == "```":
            lines = lines[:-1]
        output = "\n".join(lines).strip()

    try:
        parsed = json.loads(output)
    except json.JSONDecodeError as error:
        return MetricResult(
            name="schema_assertion",
            passed=False,
            score=0.0,
            reason=f"最终输出不是合法 JSON: {error}",
        )

    try:
        import jsonschema  # type: ignore
    except ImportError:
        return MetricResult(
            name="schema_assertion",
            passed=True,
            score=1.0,
            reason="未安装 jsonschema，跳过 schema 校验（输出是合法 JSON）",
        )

    try:
        jsonschema.validate(parsed, schema)
    except Exception as error:  # jsonschema 的异常类型随版本变化
        return MetricResult(
            name="schema_assertion",
            passed=False,
            score=0.0,
            reason=f"最终输出不符合 schema: {error}",
        )

    return MetricResult(
        name="schema_assertion",
        passed=True,
        score=1.0,
        reason="最终输出符合 schema",
    )


def run_deterministic_metrics(
    case: TraceCase,
    tool_threshold: float = 0.8,
    check_input_parameters: bool = True,
    should_exact_match: bool = False,
    expected_facts: dict[str, Any] | None = None,
    require_assertions: bool = False,
) -> list[MetricResult]:
    """跑完所有确定性指标。

    顺序即优先级：工具正确性 → 终态断言 → schema。
    任何一个失败都足以阻断合并。

    :param require_assertions: 透传给工具正确性指标——
        严格模式下"没有可跑的断言"也算失败。
    """
    return [
        tool_correctness(
            case,
            threshold=tool_threshold,
            check_input_parameters=check_input_parameters,
            should_exact_match=should_exact_match,
            require_assertions=require_assertions,
        ),
        outcome_assertion(case, expected_facts),
        schema_assertion(case),
    ]
