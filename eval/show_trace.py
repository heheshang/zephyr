#!/usr/bin/env python3
"""按 trace id 渲染 Langfuse 里的 span 树 —— 一次运行的完整链路。

# 为什么需要这个脚本

``eval/observe.py`` 回答的是**聚合**问题："最近 100 次运行的 p95 是多少"，
但排查单次运行时最需要的恰恰是**细节**：

- 这次调用了哪些工具？入参是什么？结果是什么？
- span 树是什么形状？父子关系对不对？有没有本该是子节点却被平铺的？
- 模型看到的输入和输出的原始内容是什么？

Langfuse 的 UI 能看这些，但要在浏览器里一层层点开。这里直接从
ClickHouse 拉一次，把整棵树打成 ASCII 图，**一眼看完**。

# 数据来源

ClickHouse 的 ``events_core`` 表（Langfuse v4 的 ``events_only`` 模式）。
三个关键列：

===============  =====================================================
列               用途
===============  =====================================================
``trace_id``     一次运行的标识，与 JSONL 轨迹的 ``trace_id`` **一致**
``parent_span_id``  父节点，构成树；根节点为空串
``input``        模型/工具的输入（JSON 字符串）
``output``       模型/工具的输出（JSON 字符串）
===============  =====================================================

# 与 JSONL 轨迹的关系

两者是**同一份事实的两种投影**（详见 ``src/eval/mod.rs``）：

- **JSONL**（``.zephyr/traces/*.jsonl``）：Outcome 投影，给 DeepEval 消费，
  带 ``expected_tools`` / ``success_criteria``，能做断言；
- **ClickHouse**（本脚本）：Transcript 投影，给 Langfuse 消费，
  是**纯观测**，不做任何判定。

``trace_id`` 是两边的对账键——用它可以把 JSONL 的判定结果和
Langfuse 的完整轨迹串起来看。

# 用法

.. code-block:: bash

    # 看最近一次运行
    python3 eval/show_trace.py

    # 看指定的 trace
    python3 eval/show_trace.py --trace-id 249e435f32fa0343c4ba7c3e9886ecdf

    # 看最近的运行，并显示模型输入/输出的完整内容
    python3 eval/show_trace.py --full

    # 列出最近的运行
    python3 eval/show_trace.py --list
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

# 让同目录的模块可以被导入。
sys.path.insert(0, str(Path(__file__).resolve().parent))

from observe import ClickHouse, build_client, load_env_file, DEFAULT_ENV_FILE

# 项目 id，与 docker/langfuse/docker-compose.yml 里的
# LANGFUSE_INIT_PROJECT_ID 保持一致。
DEFAULT_PROJECT = "zephyr-project"


def fetch_spans(client: ClickHouse, project: str, trace_id: str) -> list[dict]:
    """拉取一次运行的全部 span。

    按 ``start_time`` 排序而不是靠父子关系排序——时间序是"实际发生顺序"，
    父子关系只用来画缩进。
    """
    rows = client.query(
        f"""
        SELECT
            trace_id,
            span_id,
            parent_span_id,
            name,
            type,
            start_time,
            end_time,
            model_id,
            usage_details,
            input,
            output,
            status_message
        FROM events_core
        WHERE project_id = '{project}' AND trace_id = '{trace_id}'
        ORDER BY start_time
        """
    )
    return rows


def list_traces(client: ClickHouse, project: str, limit: int) -> list[dict]:
    """列出最近的运行（按 trace 聚合）。"""
    return client.query(
        f"""
        SELECT
            trace_id,
            min(start_time) AS started,
            count() AS spans,
            countIf(type = 'TOOL') AS tools,
            max(status_message) AS error
        FROM events_core
        WHERE project_id = '{project}'
        GROUP BY trace_id
        ORDER BY started DESC
        LIMIT {limit}
        """
    )


def latest_trace_id(client: ClickHouse, project: str) -> str | None:
    """找出最近一次运行的 trace id。"""
    rows = list_traces(client, project, 1)
    if not rows:
        return None
    return rows[0]["trace_id"]


def duration_ms(row: dict) -> float:
    """span 耗时（毫秒）。

    ClickHouse 的 ``end_time`` 是 Nullable，span 还在进行时是 NULL——
    这时按 0 处理，不能让整个脚本崩掉。
    """
    start = row.get("start_time")
    end = row.get("end_time")
    if not start or not end:
        return 0.0
    # start_time 是 DateTime64(6)，转成 datetime 后相减。
    from datetime import datetime

    def parse(value: str) -> datetime:
        return datetime.fromisoformat(value.replace(" ", "T"))

    try:
        return (parse(end) - parse(start)).total_seconds() * 1000
    except (TypeError, ValueError):
        return 0.0


def summarize_json(raw: str | None, limit: int) -> str:
    """把 input/output 压成一行摘要。

    完整内容用 ``--full`` 才展开；默认只给个形状预览，
    免得几百行 JSON 把树冲垮。
    """
    if not raw:
        return ""
    text = raw.strip()
    if not text:
        return ""
    if len(text) <= limit:
        return text.replace("\n", " ")
    return text[:limit].replace("\n", " ") + " …"


def extract_text(raw: str | None) -> str:
    """从 input/output 里抠出人类可读的文本。

    GenAI 规范的格式是 ``[{"role": ..., "parts": [{"content": ...}]}]``，
    但不同 span 类型差异很大（工具 span 是纯参数字符串），
    所以这里做的是"尽力而为"的提取，而不是严格解析。
    """
    if not raw:
        return ""
    text = raw.strip()
    if not text.startswith("[") and not text.startswith("{"):
        return text

    try:
        parsed = json.loads(text)
    except json.JSONDecodeError:
        return text

    chunks: list[str] = []

    def walk(node: object) -> None:
        if isinstance(node, dict):
            # content 字段可能是字符串，也可能嵌套。
            content = node.get("content")
            if isinstance(content, str):
                chunks.append(content)
            elif content is not None:
                walk(content)
            for key, value in node.items():
                if key not in ("content",):
                    walk(value)
        elif isinstance(node, list):
            for item in node:
                walk(item)
        elif isinstance(node, str) and node:
            chunks.append(node)

    walk(parsed)
    if not chunks:
        return text
    return " ".join(chunks)


def build_tree(rows: list[dict]) -> tuple[list[dict], dict[str, list[dict]]]:
    """把 span 列表组织成树。

    返回 ``(roots, children)``：roots 是没有父节点的 span，
    children 是 ``parent_span_id -> [子 span]``。
    """
    by_id = {row["span_id"]: row for row in rows}
    children: dict[str, list[dict]] = {}
    roots: list[dict] = []

    for row in rows:
        parent = row.get("parent_span_id") or ""
        # 父节点不在本次结果里（跨 trace 或数据缺失）时，
        # 把它当根处理——宁可画成孤儿，也不要整棵树消失。
        if parent and parent in by_id:
            children.setdefault(parent, []).append(row)
        else:
            roots.append(row)

    return roots, children


def print_tree(
    rows: list[dict],
    roots: list[dict],
    children: dict[str, list[dict]],
    full: bool,
) -> None:
    """递归打印 span 树。"""
    for root in roots:
        print_span(root, children, depth=0, full=full)


def print_span(
    row: dict,
    children: dict[str, list[dict]],
    depth: int,
    full: bool,
) -> None:
    """打印一个 span 及其子树。"""
    indent = "  " * depth
    connector = "└─ " if depth else ""
    kind = row.get("type") or "?"
    name = row.get("name") or "?"
    elapsed = duration_ms(row)

    header = f"{indent}{connector}{name} [{kind}]"
    detail_bits: list[str] = [f"{elapsed:.0f}ms"]

    model = row.get("model_id")
    if model:
        detail_bits.append(f"model={model}")

    usage = row.get("usage_details") or {}
    if isinstance(usage, dict):
        in_tokens = usage.get("input")
        out_tokens = usage.get("output")
        if in_tokens or out_tokens:
            detail_bits.append(f"tokens={in_tokens or 0}/{out_tokens or 0}")

    error = row.get("status_message")
    if error:
        detail_bits.append(f"ERROR: {error}")

    print(f"{header}  ({', '.join(detail_bits)})")

    # 输入预览。
    raw_input = row.get("input")
    if raw_input:
        if full:
            print(f"{indent}  input: {raw_input}")
        else:
            preview = summarize_json(raw_input, 160)
            if preview:
                print(f"{indent}  in : {preview}")

    # 输出预览。
    raw_output = row.get("output")
    if raw_output:
        if full:
            print(f"{indent}  output: {raw_output}")
        else:
            preview = summarize_json(raw_output, 200)
            if preview:
                print(f"{indent}  out: {preview}")

    for child in children.get(row["span_id"], []):
        print_span(child, children, depth + 1, full=full)


def print_trace_header(row: dict) -> None:
    """打印 trace 的元信息。"""
    trace_id = row.get("trace_id") or ""
    print()
    print("=" * 72)
    print(f"Trace {trace_id}")
    print("=" * 72)


def main() -> int:
    parser = argparse.ArgumentParser(description="渲染 Langfuse 里一次运行的 span 树")
    parser.add_argument("--trace-id", help="要查看的 trace id（默认最近一次）")
    parser.add_argument("--project", default=DEFAULT_PROJECT, help="Langfuse project id")
    parser.add_argument("--clickhouse", help="ClickHouse 地址，如 http://localhost:58123")
    parser.add_argument("--user", help="ClickHouse 用户名")
    parser.add_argument("--password", help="ClickHouse 密码")
    parser.add_argument("--list", action="store_true", help="只列出最近的运行")
    parser.add_argument("--limit", type=int, default=10, help="--list 时显示条数")
    parser.add_argument("--full", action="store_true", help="显示完整的 input/output")
    args = parser.parse_args()

    client = build_client(args)

    try:
        if args.list:
            rows = list_traces(client, args.project, args.limit)
            if not rows:
                print("没有找到任何运行记录。")
                return 1
            print()
            print(f"{'trace_id':<34} {'开始时间':<21} {'spans':>6} {'工具':>5}  错误")
            for row in rows:
                error = row.get("error") or ""
                print(
                    f"{row['trace_id']:<34} {str(row['started']):<21} "
                    f"{int(row['spans']):>6} {int(row['tools']):>5}  {error}"
                )
            return 0

        trace_id = args.trace_id or latest_trace_id(client, args.project)
        if not trace_id:
            print("没有找到任何运行记录。")
            print("提示：确认 ZEPHYR_OTEL_ENABLED=1 已开启，且 Langfuse worker 在运行。")
            return 1

        rows = fetch_spans(client, args.project, trace_id)
        if not rows:
            print(f"trace {trace_id} 没有 span。")
            return 1

        roots, children = build_tree(rows)
        print_trace_header(rows[0])
        print(f"span 总数：{len(rows)}")
        print()
        print_tree(rows, roots, children, full=args.full)

        # 顺带把 JSONL 侧的判定结果对上来——同一 trace_id。
        print()
        print_local_verdict(trace_id)
        return 0
    except RuntimeError as error:
        print(f"错误：{error}")
        return 1


def print_local_verdict(trace_id: str) -> None:
    """打印本地 JSONL 轨迹里这条 trace 的判定结果。

    这是"两种投影对账"：ClickHouse 给的是**观测**，
    JSONL 给的是**判定**（工具正确性 / 终态断言）。
    """
    trace_dir = Path(".zephyr/traces")
    if not trace_dir.exists():
        return

    for path in sorted(trace_dir.glob("*.jsonl")):
        for line in path.read_text(encoding="utf-8").splitlines():
            line = line.strip()
            if not line:
                continue
            try:
                record = json.loads(line)
            except json.JSONDecodeError:
                continue
            if record.get("trace_id") != trace_id:
                continue
            tools = ", ".join(t.get("name", "") for t in record.get("tools_called", []))
            print("── 本地判定（JSONL 投影）" + "─" * 45)
            print(f"  轨迹文件 : {path}")
            print(f"  会话     : {record.get('conversation_id')}")
            print(f"  agent    : {record.get('agent_name')}")
            print(f"  成功     : {record.get('success')}")
            print(f"  工具     : {tools or '(无)'}")
            print(f"  期望工具 : {', '.join(record.get('expected_tools') or []) or '(未声明)'}")
            criteria = record.get("success_criteria")
            if criteria:
                print(f"  终态条件 : {criteria}")
            error = record.get("error")
            if error:
                print(f"  错误     : {error}")
            print()
            print("  注：实时轨迹不声明 expected_tools，工具断言由回归用例负责。")
            return


if __name__ == "__main__":
    sys.exit(main())
