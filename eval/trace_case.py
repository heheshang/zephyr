"""从 JSONL 轨迹构造 DeepEval ``LLMTestCase``。

# 数据契约

Rust 采集层写出的每一行是一个 JSON 对象，字段与 DeepEval 的
``LLMTestCase`` 一一对应：

======================  ==========================  ==========================
Rust JSONL 字段          DeepEval 概念                用途
======================  ==========================  ==========================
``input``               ``LLMTestCase.input``        语义 Judge 的输入
``actual_output``       ``LLMTestCase.actual_output`` 语义 Judge 的输出
``tools_called``        ``LLMTestCase.tools_called`` 工具正确性指标
``expected_tools``      ``LLMTestCase.expected_tools`` 工具正确性指标
``outcome_snapshot``    （DeepEval 无对应）           终态断言的输入
``success_criteria``    （DeepEval 无对应）           终态验收条件
``transcript``          （DeepEval 无对应）           完整轨迹（Badcase 调试）
======================  ==========================  ==========================

# 执行顺序：确定性优先，Judge 后置

CI 门禁的执行顺序必须是：

1. **确定性指标**（工具正确性、schema、outcome 断言）——零 LLM 调用，
   毫秒级完成，能拦住硬失败；
2. **LLM-as-Judge 语义指标**——只处理代码难以覆盖的语义维度。

把 Judge 放在后面有两个理由：确定性断言更可靠（不会误判），
而且更便宜（不烧 token）。

# 为什么 outcome 断言不能被 Judge 替代

``outcome_snapshot`` 断言的是**环境终态**——"数据库里是否真的多了一条
记录"。这是事实，不是语义问题。Judge 可以判断"回答得好不好"，
但它不能可靠地判断"数据库状态对不对"。因此 outcome 断言必须在
Judge 之前，且是硬门禁。
"""

from __future__ import annotations

import json
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Iterator

# JSONL 轨迹的默认目录，与 Rust 侧的 EVAL_TRACE_DIR 保持一致。
DEFAULT_TRACE_DIR = Path(".zephyr/traces")


@dataclass
class ToolCall:
    """一次工具调用。"""

    name: str
    arguments: dict[str, Any] = field(default_factory=dict)
    tool_call_id: str = ""
    success: bool = True

    @classmethod
    def from_dict(cls, raw: dict[str, Any]) -> "ToolCall":
        return cls(
            name=raw.get("name", ""),
            arguments=raw.get("arguments") or {},
            tool_call_id=raw.get("tool_call_id", ""),
            success=raw.get("success", True),
        )

    def to_deepeval_tool(self) -> dict[str, Any]:
        """转成 DeepEval 的 ``LLMToolCall`` 形状。"""
        return {"name": self.name, "input_parameters": self.arguments}


def extract_outcome_facts(outcome: Any) -> dict[str, Any]:
    """从 ``outcome_snapshot`` 字段里提取终态事实。

    # 为什么两种形状都要认

    Rust 采集层写出的形状是嵌套的::

        {"facts": {"memory_count": 1}, "captured": true}

    而人工/脚本整理的回归用例常写成扁平的::

        {"memory_count": 1}

    两种形状表达的是同一件事，强行统一会让一边写错。
    这里做兼容，而不是要求所有写方都改格式。
    """
    if not outcome:
        return {}
    if isinstance(outcome, dict):
        facts = outcome.get("facts")
        if isinstance(facts, dict):
            return facts
        return outcome
    return {}


@dataclass
class TraceCase:
    """一条轨迹，对应一个 DeepEval ``LLMTestCase``。"""

    trace_id: str
    conversation_id: str
    agent_name: str
    input: str
    actual_output: str
    tools_called: list[ToolCall]
    expected_tools: list[str]
    outcome_snapshot: dict[str, Any]
    success_criteria: str | None
    transcript: list[dict[str, Any]]
    success: bool
    error: str | None
    started_at: str
    # 用例 id。
    #
    # 实时轨迹没有这个字段（它靠 trace_id 标识），
    # 回归用例有（`case_id` 是它的稳定身份）。
    case_id: str = ""
    # 期望的工具入参（工具名 → 参数字典）。
    #
    # Rust 采集层不产出这个字段——它不知道"应该传什么参数"，
    # 那是评测用例的声明。回归用例可以带上它，用来校验
    # ``ToolCorrectnessMetric`` 的 ``INPUT_PARAMETERS`` 维度。
    expected_tool_arguments: dict[str, dict[str, Any]] = field(default_factory=dict)
    # 期望的终态事实（outcome_snapshot 键 → 期望值）。
    #
    # 同样是评测侧的声明，Rust 采集层只负责如实记录终态。
    expected_outcome_facts: dict[str, Any] = field(default_factory=dict)
    # 期望的输出 JSON schema。
    #
    # 只有声明了它，schema 断言才会启用——agent 的常规输出是自然语言
    # 散文，强行做 JSON 解析会让这条断言永远失败。
    expected_output_schema: dict[str, Any] | None = None
    # 本次运行是否**记录**了成功状态。
    #
    # 回归用例里没有这个字段——它记录的是"期望"，不是"实际"。
    # 这个标志让门禁能区分两种语义：
    # - 有记录：success 是这次运行的真实结果（pass^k 用它）；
    # - 无记录：success 要由确定性指标的判定结果推导。
    has_recorded_success: bool = False
    # 用例的难度分层。
    #
    # 缺省是 ``regression``——**最严格**的一档。
    #
    # 为什么缺省取最严：宁可把用例当成回归用例（严格），
    # 也不要因为漏写一个字段就让它变成"探索期允许失败"。
    # 字段缺失时的默认值必须是**保守**的那个。
    tier: str = "regression"

    @classmethod
    def from_dict(cls, raw: dict[str, Any]) -> "TraceCase":
        return cls(
            trace_id=raw.get("trace_id", ""),
            conversation_id=raw.get("conversation_id", ""),
            agent_name=raw.get("agent_name", ""),
            input=raw.get("input", ""),
            actual_output=raw.get("actual_output", ""),
            tools_called=[
                ToolCall.from_dict(item) for item in (raw.get("tools_called") or [])
            ],
            expected_tools=list(raw.get("expected_tools") or []),
            outcome_snapshot=extract_outcome_facts(raw.get("outcome_snapshot")),
            success_criteria=raw.get("success_criteria"),
            transcript=raw.get("transcript", {}).get("messages", [])
            if isinstance(raw.get("transcript"), dict)
            else (raw.get("transcript") or []),
            success=raw.get("success", False),
            error=raw.get("error"),
            started_at=raw.get("started_at", ""),
            expected_tool_arguments=raw.get("expected_tool_arguments") or {},
            expected_outcome_facts=raw.get("expected_outcome_facts") or {},
            expected_output_schema=raw.get("expected_output_schema"),
            has_recorded_success="success" in raw,
            case_id=raw.get("case_id", ""),
            tier=raw.get("tier", "regression") or "regression",
        )

    # -- DeepEval 投影 --------------------------------------------------

    def to_llm_test_case(self) -> Any:
        """构造 DeepEval 的 ``LLMTestCase``。

        DeepEval 未安装时抛 ``ImportError``，并给出明确的安装提示——
        这条路径只在跑 CI 门禁时才会用到，本地开发不需要装。
        """
        try:
            from deepeval.test_case import LLMTestCase
        except ImportError as error:  # pragma: no cover - 依赖缺失时的提示
            raise ImportError(
                "deepeval is not installed; run `pip install deepeval` to use "
                "the CI gate"
            ) from error

        # expected_tools 在不同 deepeval 版本里的构造参数名不一样：
        # 早期版本叫 `expected_tools`，有的版本叫 `expected_tool_names`。
        # 这里先试标准参数名，失败再退回属性赋值。
        try:
            return LLMTestCase(
                input=self.input,
                actual_output=self.actual_output,
                tools_called=[call.to_deepeval_tool() for call in self.tools_called],
                expected_tools=list(self.expected_tools),
            )
        except TypeError:  # pragma: no cover - 版本差异兜底
            case = LLMTestCase(
                input=self.input,
                actual_output=self.actual_output,
                tools_called=[call.to_deepeval_tool() for call in self.tools_called],
            )
            if self.expected_tools:
                try:
                    case.expected_tools = list(self.expected_tools)
                except AttributeError:  # pragma: no cover - 版本差异兜底
                    pass
            return case

    def to_deepeval_tool_calls(self) -> list[dict[str, Any]]:
        """工具调用投影，供自研的确定性断言使用。"""
        return [call.to_deepeval_tool() for call in self.tools_called]

    # -- 确定性断言的输入 ------------------------------------------------

    @property
    def called_tool_names(self) -> list[str]:
        """按调用顺序列出工具名。"""
        return [call.name for call in self.tools_called]

    @property
    def failed_tool_names(self) -> list[str]:
        """列出执行失败的工具名。"""
        return [call.name for call in self.tools_called if not call.success]

    def outcome_fact(self, key: str) -> Any:
        """读取一个终态事实。"""
        return self.outcome_snapshot.get(key)

    def transcript_text(self) -> str:
        """把完整轨迹渲染成可读文本。

        用于 Badcase 归因——"读轨迹"比"读日志"信息更全。
        """
        lines: list[str] = []
        for message in self.transcript:
            role = message.get("role", "?")
            for part in message.get("parts", []):
                kind = part.get("type")
                if kind == "text":
                    lines.append(f"[{role}] {part.get('content', '')}")
                elif kind == "tool_call":
                    lines.append(
                        f"[{role}] tool_call {part.get('name', '')}"
                        f"({json.dumps(part.get('arguments', {}), ensure_ascii=False)})"
                    )
                elif kind == "tool_call_response":
                    status = "ok" if part.get("success", True) else "error"
                    lines.append(
                        f"[tool] tool_call_response {part.get('id', '')}"
                        f" ({status}): {part.get('result', '')}"
                    )
        return "\n".join(lines)


def load_trace_cases(
    trace_dir: Path | str = DEFAULT_TRACE_DIR,
) -> list[TraceCase]:
    """从目录里读取所有 JSONL 轨迹文件。

    目录不存在时返回空列表——CI 里第一次跑还没有轨迹是正常的。
    """
    directory = Path(trace_dir)
    if not directory.exists():
        return []

    cases: list[TraceCase] = []
    for path in sorted(directory.glob("*.jsonl")):
        cases.extend(load_trace_file(path))
    return cases


def load_trace_file(path: Path | str) -> list[TraceCase]:
    """从一个 JSONL 文件读取轨迹。"""
    cases: list[TraceCase] = []
    with Path(path).open("r", encoding="utf-8") as handle:
        for line_number, line in enumerate(handle, start=1):
            line = line.strip()
            if not line:
                continue
            try:
                raw = json.loads(line)
            except json.JSONDecodeError as error:
                raise ValueError(
                    f"{path}:{line_number}: invalid JSON line: {error}"
                ) from error
            cases.append(TraceCase.from_dict(raw))
    return cases


def iter_trace_cases(
    trace_dir: Path | str = DEFAULT_TRACE_DIR,
) -> Iterator[TraceCase]:
    """流式读取轨迹（k 次重复运行时省内存）。"""
    yield from load_trace_cases(trace_dir)


def group_by_conversation(cases: list[TraceCase]) -> dict[str, list[TraceCase]]:
    """按会话分组。

    pass^k 门禁需要把"同一条用例的 k 次运行"归到一起。
    Rust 侧每次运行用**不同的** session id（`chat-<uuid>`），
    所以这里按 `(input, expected_tools)` 归组更可靠——
    它标识的是"同一个任务"，而不是"同一段对话"。
    """
    groups: dict[str, list[TraceCase]] = {}
    for case in cases:
        key = case_key(case)
        groups.setdefault(key, []).append(case)
    return groups


def case_key(case: TraceCase) -> str:
    """用例的身份标识。

    用 ``(input, expected_tools)`` 而不是 trace_id：同一个任务
    在 CI 里跑 k 次会得到 k 个不同的 trace_id，但它们是同一条用例。
    """
    tools = ",".join(sorted(case.expected_tools))
    return f"{case.input}||{tools}"
