"""Badcase 回流：把失败 trace 固化成 CI 回归用例。

# 闭环的形状

.. code-block:: text

    Langfuse 失败 trace
        │  （trace_id 是入口）
        ▼
    读取 Transcript + Outcome
        │
        ▼
    构造回归用例（eval/cases/*.jsonl）
        │  必须携带 success_criteria（终态断言）
        ▼
    CI 回归集 ──▶ pass^k 门禁的固定成员

# 关键约束：success_criteria 而不是 expected_trajectory

回归用例必须携带**终态验收条件**，而不是"应该按什么顺序调什么工具"。

理由：修复的是 **agent 的实现或 prompt**，而验收条件保持不变。
如果用例记的是"必须先调 A 再调 B"，那么每次重构实现都会让用例失效——
用例会变成负担而不是保护网。

这也是规范里"评产出多于死板工具顺序"的直接推论。

# 为什么 Transcript 完整性是前提

如果 Rust 采集层没有录制 ``gen_ai.input.messages`` / ``gen_ai.output.messages``，
这条失败 trace 就无法被固化为可复现的评估用例——
Badcase 闭环会在源头断裂。

# 用法

.. code-block:: bash

    # 从本地 JSONL 轨迹里挑出失败的，生成回归用例
    python eval/badcase_to_regression.py --from-traces .zephyr/traces

    # 从 Langfuse 拉取指定 trace
    python eval/badcase_to_regression.py --from-langfuse <trace_id>

    # 生成后转成 DeepEval 可消费的 JSONL
    python eval/badcase_to_regression.py --from-traces .zephyr/traces \
        --output eval/cases/regression.jsonl
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))

from trace_case import DEFAULT_TRACE_DIR, TraceCase, load_trace_cases

# 回归用例的默认输出目录。
DEFAULT_CASES_DIR = Path("eval/cases")


def case_to_regression(case: TraceCase, criteria: str | None = None) -> dict[str, Any]:
    """把一条轨迹转成回归用例。

    :param case: 轨迹。
    :param criteria: 终态验收条件。为空时用轨迹里已有的。
    """
    return {
        "case_id": f"{case.conversation_id}:{case.trace_id[:8]}",
        "input": case.input,
        "actual_output": case.actual_output,
        "tools_called": [
            {
                "name": call.name,
                "arguments": call.arguments,
                "tool_call_id": call.tool_call_id,
                "success": call.success,
            }
            for call in case.tools_called
        ],
        "expected_tools": case.expected_tools,
        "outcome_snapshot": case.outcome_snapshot,
        # 终态验收条件——这是回归用例的核心断言。
        "success_criteria": criteria or case.success_criteria,
        "transcript": case.transcript,
        "source_trace_id": case.trace_id,
        "source_conversation_id": case.conversation_id,
        "error": case.error,
    }


def collect_badcases(cases: list[TraceCase]) -> list[TraceCase]:
    """挑出失败轨迹。

    判定"失败"有两个信号：

    1. ``success == false`` —— 运行本身异常终止；
    2. 有工具调用失败 —— 步骤出了问题但运行结束了。

    只看第一个会漏掉"跑完了但做错了"的 case，而那恰恰是最常见的一类。
    """
    badcases = []
    for case in cases:
        if not case.success or case.failed_tool_names:
            badcases.append(case)
    return badcases


def from_traces(trace_dir: Path, output: Path) -> int:
    """从本地轨迹生成回归用例。"""
    cases = load_trace_cases(trace_dir)
    badcases = collect_badcases(cases)

    if not badcases:
        print(f"{trace_dir} 里没有失败轨迹。")
        return 0

    output.parent.mkdir(parents=True, exist_ok=True)
    with output.open("w", encoding="utf-8") as handle:
        for case in badcases:
            regression = case_to_regression(case)
            handle.write(json.dumps(regression, ensure_ascii=False) + "\n")

    print(f"已生成 {len(badcases)} 条回归用例 → {output}")
    print("提示：给每条用例补上 success_criteria（终态验收条件），")
    print("      否则 CI 门禁只能验工具调用，验不了终态。")
    return len(badcases)


def from_langfuse(trace_id: str, output: Path) -> int:
    """从 Langfuse 拉取一条失败 trace 并生成回归用例。

    # 为什么走 Langfuse API 而不是本地文件

    生产环境的失败 trace 只会出现在 Langfuse 里（线上采集），
    本地文件只有开发环境跑出来的那些。Badcase 回流必须能从线上拉。

    # 依赖

    需要 ``LANGFUSE_HOST`` / ``LANGFUSE_PUBLIC_KEY`` / ``LANGFUSE_SECRET_KEY``
    和 ``requests``。认证用 Basic Auth，与 OTLP 导出同一套凭据。
    """
    try:
        import os

        import requests
    except ImportError:
        print("需要 requests 库：pip install requests")
        return 0

    host = os.environ.get("LANGFUSE_HOST", "https://cloud.langfuse.com").rstrip("/")
    public_key = os.environ.get("LANGFUSE_PUBLIC_KEY", "")
    secret_key = os.environ.get("LANGFUSE_SECRET_KEY", "")

    if not public_key or not secret_key:
        print("需要 LANGFUSE_PUBLIC_KEY / LANGFUSE_SECRET_KEY")
        return 0

    url = f"{host}/api/public/traces/{trace_id}"
    response = requests.get(url, auth=(public_key, secret_key), timeout=30)
    response.raise_for_status()
    payload = response.json()

    trace = payload.get("data") or payload
    regression = build_from_langfuse_trace(trace)

    output.parent.mkdir(parents=True, exist_ok=True)
    with output.open("a", encoding="utf-8") as handle:
        handle.write(json.dumps(regression, ensure_ascii=False) + "\n")

    print(f"已生成回归用例 → {output}")
    print("提示：给用例补上 success_criteria（终态验收条件）。")
    return 1


def build_from_langfuse_trace(trace: dict[str, Any]) -> dict[str, Any]:
    """把 Langfuse 的 trace 响应转成回归用例。

    Langfuse 的 trace 结构里，输入输出在 ``input`` / ``output``，
    span 明细在 ``observations``。这里做保守提取——
    拿不准的字段留空，由人补齐，而不是猜。
    """
    trace_id = trace.get("id", "")
    conversation_id = trace.get("sessionId") or trace.get("conversationId") or ""

    raw_input = trace.get("input")
    raw_output = trace.get("output")

    # input/output 可能是字符串，也可能是 dict。
    def as_text(value: Any) -> str:
        if value is None:
            return ""
        if isinstance(value, str):
            return value
        return json.dumps(value, ensure_ascii=False)

    # 工具调用：从 observations 里挑 execute_tool 类型的。
    tools_called: list[dict[str, Any]] = []
    for observation in trace.get("observations") or []:
        if observation.get("type") != "tool":
            continue
        tools_called.append(
            {
                "name": observation.get("name", ""),
                "arguments": observation.get("input") or {},
                "tool_call_id": observation.get("toolCallId") or "",
                "success": True,
            }
        )

    return {
        "case_id": f"langfuse:{trace_id[:8]}",
        "input": as_text(raw_input),
        "actual_output": as_text(raw_output),
        "tools_called": tools_called,
        "expected_tools": [],
        "outcome_snapshot": {},
        # 留空由人补：终态验收条件必须来自业务判断，不能自动生成。
        "success_criteria": None,
        "transcript": trace.get("observations") or [],
        "source_trace_id": trace_id,
        "source_conversation_id": conversation_id,
        "error": trace.get("error"),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description="Badcase → 回归用例")
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument(
        "--from-traces",
        help="从本地 JSONL 轨迹目录挑出失败轨迹",
    )
    source.add_argument(
        "--from-langfuse",
        help="从 Langfuse 拉取指定 trace_id",
    )
    parser.add_argument(
        "--output",
        default=str(DEFAULT_CASES_DIR / "regression.jsonl"),
        help="回归用例输出路径",
    )
    args = parser.parse_args()

    output = Path(args.output)

    if args.from_traces:
        count = from_traces(Path(args.from_traces), output)
    else:
        count = from_langfuse(args.from_langfuse, output)

    return 0 if count >= 0 else 1


if __name__ == "__main__":
    sys.exit(main())
