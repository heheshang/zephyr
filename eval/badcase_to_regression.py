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


def case_to_regression(
    case: TraceCase,
    criteria: str | None = None,
    tier: str = "regression",
) -> dict[str, Any]:
    """把一条轨迹转成回归用例。

    :param case: 轨迹。
    :param criteria: 终态验收条件。为空时用轨迹里已有的。
    :param tier: 难度分层。默认 ``regression``——坏例是"曾经真的坏过"。
    """
    return {
        # case_id 用 **trace_id** 而不是 conversation_id。
        #
        # 为什么：conversation_id 是**会话**标识，同一个会话里可能有多次
        # 运行；trace_id 才是**这一次运行**的标识。用会话标识会让
        # 同一会话里的多条坏例撞成同一个 case_id——去重时后一条会
        # 悄悄覆盖前一条，那条失败就消失了。
        #
        # 前缀 ``badcase:`` 让它一眼可辨：这不是手写夹具，
        # 是从线上失败自动固化的。
        "case_id": f"badcase:{case.trace_id[:12]}",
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
        # 难度分层——坏例默认是 regression：它记录的是"曾经真的坏过"，
        # 任何时候都必须通过。
        "tier": tier,
        # 归属的 agent——提示词是按 agent 分的，
        # 改进循环要靠它把失败归因到具体 agent 上。
        "agent_name": case.agent_name,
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


def read_existing_ids(output: Path) -> set[str]:
    """读出已有用例的 id。

    :param output: 用例文件。
    :return: 已有 case_id 的集合。文件不存在时是空集。
    """
    if not output.exists():
        return set()

    ids: set[str] = set()
    with output.open("r", encoding="utf-8") as handle:
        for line_number, line in enumerate(handle, start=1):
            line = line.strip()
            if not line:
                continue
            try:
                raw = json.loads(line)
            except json.JSONDecodeError as error:
                raise ValueError(
                    f"{output}:{line_number}: invalid JSON line: {error}"
                ) from error
            case_id = raw.get("case_id")
            if case_id:
                ids.add(case_id)
    return ids


def append_cases(cases: list[TraceCase], output: Path, tier: str = "regression") -> int:
    """把坏例**追加**进用例文件，已存在的跳过。

    # 为什么是追加而不是覆盖

    原来的实现用 ``output.open("w")``——**直接覆盖整个文件**。
    那意味着每跑一次 badcase 回流，手写夹具（calculator-basic 等）
    全部消失，只剩最新那批自动生成的用例。

    这是个会让门禁**静悄悄变弱**的故障：夹具没了，门禁还在跑，
    只是断言的东西少了。回归集应当**只增不减**。

    # 去重

    按 ``case_id`` 去重。同一条失败 trace 被回流多次
    （比如 CI 重跑）不应该产生重复用例——重复的用例会让门禁
    ���同一个缺陷计��多次，掩盖真实失败率。

    :param cases: 轨迹列表。
    :param output: 输出文件。
    :param tier: 难度分层。
    :return: 新增的用例数。
    """
    existing_ids = read_existing_ids(output)

    new_cases: list[dict[str, Any]] = []
    seen: set[str] = set()
    for case in cases:
        regression = case_to_regression(case, tier=tier)
        case_id = regression["case_id"]
        if case_id in existing_ids or case_id in seen:
            continue
        seen.add(case_id)
        new_cases.append(regression)

    if not new_cases:
        print(f"没有新的失败用例（{len(existing_ids)} 条已存在）。")
        return 0

    output.parent.mkdir(parents=True, exist_ok=True)
    with output.open("a", encoding="utf-8") as handle:
        for regression in new_cases:
            handle.write(json.dumps(regression, ensure_ascii=False) + "\n")

    print(f"已追加 {len(new_cases)} 条回归用例 → {output}（原有 {len(existing_ids)} 条保留）")
    print("提示：给每条用例补上 success_criteria（终态验收条件），")
    print("      否则 CI 门禁只能验工具调用，验不了终态。")
    return len(new_cases)


def from_traces(trace_dir: Path, output: Path, tier: str = "regression") -> int:
    """从本地轨迹生成回归用例（追加，不覆盖）。"""
    cases = load_trace_cases(trace_dir)
    badcases = collect_badcases(cases)

    if not badcases:
        print(f"{trace_dir} 里没有失败轨迹。")
        return 0

    return append_cases(badcases, output, tier=tier)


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

    # 去重——同一条 trace 被回流多次不该产生重复用例。
    existing_ids = read_existing_ids(output)
    if regression["case_id"] in existing_ids:
        print(f"回归用例已存在，跳过：{regression['case_id']}")
        return 0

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
        # 前缀与本地轨迹路径统一成 ``badcase:``——
        # 两��来源产出的是同一类东西，用例 id 也该长得一样。
        "case_id": f"badcase:{trace_id[:12]}",
        "input": as_text(raw_input),
        "actual_output": as_text(raw_output),
        "tools_called": tools_called,
        "expected_tools": [],
        "outcome_snapshot": {},
        # 留空由人补：终态验收条件必须来自业务判断，不能自动生成。
        "success_criteria": None,
        # 坏例默认是 regression——"曾经真的坏过"，任何时候都必须通过。
        "tier": "regression",
        # 归属 agent：提示词按 agent 分，改进循环靠它归因。
        # Langfuse 的 trace 里没有这个字段，留空由人补。
        "agent_name": trace.get("metadata", {}).get("agent_name", "")
        if isinstance(trace.get("metadata"), dict)
        else "",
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
    parser.add_argument(
        "--tier",
        default="regression",
        choices=["regression", "capability", "exploratory"],
        help=(
            "新用例的难度分层。默认 regression——坏例是"
            "「曾经真的坏过」，任何时候都必须通过。"
        ),
    )
    args = parser.parse_args()

    output = Path(args.output)

    if args.from_traces:
        count = from_traces(Path(args.from_traces), output, tier=args.tier)
    else:
        count = from_langfuse(args.from_langfuse, output)

    return 0 if count >= 0 else 1


if __name__ == "__main__":
    sys.exit(main())
