#!/usr/bin/env python3
"""从 Langfuse 拉取 agent 运行指标，输出可读的观测报告。

# 为什么需要这个脚本

Langfuse 的 UI 适合**逐条**看 trace——"这一次为什么慢""这一次调了什么工具"。
但它不擅长回答**聚合**问题：

- 最近 100 次运行的 p95 延迟是多少？
- 工具调用分布如何？哪个工具最常失败？
- token 消耗的趋势？有没有在某个版本突然上涨？
- 有多少次运行**根本没有任何工具调用**（意味着 agent 在心算）？

这些问题必须从数据层算。Langfuse v4 是 ``events_only`` 模式——
数据统一落在 ClickHouse 的 ``events_core`` 表，旧版的
``/api/public/traces`` 端点已被移除。所以这里直接查 ClickHouse。

# 用法

.. code-block:: bash

    # 读取 docker/langfuse/.env 里的凭据，自动连本机 ClickHouse
    python3 eval/observe.py

    # 指定连接参数
    python3 eval/observe.py \\
        --clickhouse http://localhost:58123 \\
        --user clickhouse --password xxx \\
        --project zephyr-project

    # 看最近 7 天
    python3 eval/observe.py --days 7

# 输出

分四块：**运行概况**（次数、成功率、延迟分位）、**span 结构**
（各操作类型的数量与耗时）、**工具调用**（分布、失败率、参数样本）、
**token 与成本**（输入/输出 token 的分位与总量）。

延迟与 token 的分位数用 ClickHouse 的 ``quantile`` 聚合函数，
一次扫描算完，不依赖外部排序。
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
from pathlib import Path

# 项目根目录（脚本在 eval/ 下）。
ROOT = Path(__file__).resolve().parent.parent

# 默认从 docker/langfuse/.env 读取凭据。
DEFAULT_ENV_FILE = ROOT / "docker" / "langfuse" / ".env"


def load_env_file(path: Path) -> dict[str, str]:
    """读取 ``KEY=VALUE`` 形式的 .env 文件。

    不引入 dotenv 依赖——这个脚本要能在 CI 的裸 Python 里跑。
    """
    values: dict[str, str] = {}
    if not path.exists():
        return values

    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, _, value = line.partition("=")
        values[key.strip()] = value.strip().strip('"').strip("'")
    return values


class ClickHouse:
    """ClickHouse HTTP 查询客户端。

    用 ``clickhouse-client`` 而不是 HTTP 接口：
    - 认证参数直接走命令行，不用拼 URL；
    - 输出格式可控（JSONEachRow），解析简单。
    """

    def __init__(self, host: str, port: int, user: str, password: str) -> None:
        self.host = host
        self.port = port
        self.user = user
        self.password = password

    def query(self, sql: str) -> list[dict]:
        """执行一条查询，返回 dict 列表。"""
        # 显式指定输出格式：`clickhouse-client` 的默认输出是 TSV，
        # 而 TSV 里的制表符会跟 JSON 解析打架。
        if "FORMAT" not in sql.upper():
            sql = f"{sql.rstrip().rstrip(';')} FORMAT JSONEachRow"

        command = [
            "docker",
            "exec",
            "-i",
            f"zephyr-langfuse-clickhouse-1",
            "clickhouse-client",
            "--user",
            self.user,
            "--password",
            self.password,
            "--query",
            sql,
        ]
        try:
            output = subprocess.run(
                command, capture_output=True, text=True, timeout=60, check=False
            )
        except (OSError, subprocess.TimeoutExpired) as error:
            raise RuntimeError(f"ClickHouse 查询失败: {error}") from error

        if output.returncode != 0:
            raise RuntimeError(f"ClickHouse 查询失败: {output.stderr.strip()}")

        rows: list[dict] = []
        for line in output.stdout.splitlines():
            line = line.strip()
            if not line:
                continue
            rows.append(json.loads(line))
        return rows


def format_duration(seconds: float) -> str:
    """把秒数格式化成人类可读形式。"""
    if seconds < 0.001:
        return f"{seconds * 1_000_000:.0f}µs"
    if seconds < 1:
        return f"{seconds * 1_000:.1f}ms"
    return f"{seconds:.2f}s"


def format_count(value: float) -> str:
    """把数字格式化成带千分位的形式。"""
    return f"{int(value):,}"


def print_section(title: str) -> None:
    """打印一个分节标题。"""
    print()
    print(f"── {title} " + "─" * max(0, 60 - len(title)))


def build_client(args: argparse.Namespace) -> ClickHouse:
    """按优先级组装 ClickHouse 客户端。

    优先级：命令行参数 > 环境变量 > .env 文件 > 内置默认值。
    """
    env = load_env_file(DEFAULT_ENV_FILE)
    env.update({k: v for k, v in os.environ.items() if v})

    host = args.clickhouse or env.get("ZEPHYR_CLICKHOUSE_HOST", "http://localhost:58123")
    host = host.replace("http://", "").replace("https://", "")
    host, _, port = host.partition(":")
    port = int(port or 58123)

    user = args.user or env.get("CLICKHOUSE_USER", "clickhouse")
    password = args.password or env.get("CLICKHOUSE_PASSWORD", "")

    return ClickHouse(host=host, port=port, user=user, password=password)


def observe(client: ClickHouse, project: str, days: int) -> None:
    """跑完所有指标查询并打印报告。"""
    since = f"now() - INTERVAL {days} DAY"

    # -- 1. 运行概况 ----------------------------------------------------
    print_section("运行概况")
    rows = client.query(
        f"""
        SELECT
            count() AS total,
            countIf(status_message != '') AS errored,
            round(quantile(0.5)(duration), 4)  AS p50,
            round(quantile(0.95)(duration), 4) AS p95,
            round(quantile(0.99)(duration), 4) AS p99,
            round(avg(duration), 4)            AS avg_dur,
            countDistinct(trace_id)           AS traces
        FROM (
            SELECT
                trace_id,
                -- 统一换算成**秒**：ClickHouse 的 dateDiff 默认按天/秒，
                -- 而毫秒值直接拿去当秒用会让 p50 变成 2000+ 这种假数字。
                max(if(
                    name = 'invoke_agent',
                    dateDiff('millisecond', start_time, end_time) / 1000.0,
                    0
                )) AS duration,
                max(status_message) AS status_message
            FROM events_core
            WHERE project_id = '{project}'
              AND start_time > {since}
              AND name = 'invoke_agent'
            GROUP BY trace_id
        )
        """
    )
    if rows:
        row = rows[0]
        total = int(row["total"])
        errored = int(row["errored"])
        rate = (total - errored) / total * 100 if total else 0.0
        print(f"  运行次数     : {format_count(total)}")
        print(f"  失败次数     : {format_count(errored)}  (成功率 {rate:.1f}%)")
        if total:
            print(
                f"  端到端延迟   : p50 {format_duration(float(row['p50']))}"
                f"  p95 {format_duration(float(row['p95']))}"
                f"  p99 {format_duration(float(row['p99']))}"
            )
            print(f"  平均延迟     : {format_duration(float(row['avg_dur']))}")
    else:
        print("  （最近窗口内没有运行）")

    # -- 2. span 结构 --------------------------------------------------
    print_section("span 结构（按操作类型）")
    rows = client.query(
        f"""
        SELECT
            name,
            type,
            count() AS n,
            round(quantile(0.5)(dur), 4)  AS p50,
            round(quantile(0.95)(dur), 4) AS p95,
            round(sum(dur), 4)            AS total_dur
        FROM (
            SELECT
                name, type,
                dateDiff('millisecond', start_time, end_time) / 1000.0 AS dur
            FROM events_core
            WHERE project_id = '{project}' AND start_time > {since}
        )
        GROUP BY name, type
        ORDER BY n DESC
        """
    )
    if rows:
        print(f"  {'操作':<20} {'类型':<12} {'次数':>8}  {'p50':>10}  {'p95':>10}  {'总耗时':>12}")
        for row in rows:
            print(
                f"  {row['name']:<20} {row['type']:<12} {format_count(row['n']):>8}  "
                f"{format_duration(float(row['p50'])):>10}  "
                f"{format_duration(float(row['p95'])):>10}  "
                f"{format_duration(float(row['total_dur'])):>12}"
            )
    else:
        print("  （无数据）")

    # -- 3. 工具调用 ---------------------------------------------------
    print_section("工具调用")
    rows = client.query(
        f"""
        SELECT
            name,
            count() AS n,
            countIf(status_message != '') AS failed,
            round(avg(if(length(input) > 0, length(input), 0)), 0) AS avg_input_len
        FROM events_core
        WHERE project_id = '{project}'
          AND start_time > {since}
          AND type = 'TOOL'
        GROUP BY name
        ORDER BY n DESC
        """
    )
    if rows:
        print(f"  {'工具':<24} {'次数':>8} {'失败':>8}  {'失败率':>8}  {'平均入参长度':>12}")
        for row in rows:
            n = int(row["n"])
            failed = int(row["failed"])
            rate = failed / n * 100 if n else 0.0
            print(
                f"  {row['name']:<24} {format_count(n):>8} {format_count(failed):>8}  "
                f"{rate:>7.1f}%  {format_count(row['avg_input_len']):>12}"
            )

        # 无工具调用的运行——这类运行往往意味着 agent 在"心算"，
        # 是评估里最值得盯的一类：它们看起来成功，但证据链不完整。
        orphan = client.query(
            f"""
            SELECT count() AS n FROM (
                SELECT trace_id,
                    countIf(type = 'TOOL') AS tools
                FROM events_core
                WHERE project_id = '{project}' AND start_time > {since}
                GROUP BY trace_id
            ) WHERE tools = 0
            """
        )
        if orphan:
            orphan_count = int(orphan[0]["n"])
            print(f"\n  无任何工具调用的运行: {format_count(orphan_count)}  ← 这些运行缺少行为证据")
    else:
        print("  （无工具调用记录）")

    # -- 4. token 与成本 ------------------------------------------------
    print_section("token 与成本")
    rows = client.query(
        f"""
        SELECT
            count() AS generations,
            sum(usage_details['input'])  AS in_tokens,
            sum(usage_details['output']) AS out_tokens,
            round(quantile(0.5)(usage_details['input']), 0)  AS p50_in,
            round(quantile(0.95)(usage_details['input']), 0) AS p95_in,
            round(quantile(0.5)(usage_details['output']), 0) AS p50_out,
            round(quantile(0.95)(usage_details['output']), 0) AS p95_out,
            round(sum(cost_details['total']), 4) AS total_cost
        FROM events_core
        WHERE project_id = '{project}'
          AND start_time > {since}
          AND type = 'GENERATION'
        """
    )
    if rows and int(rows[0]["generations"]):
        row = rows[0]
        in_total = int(row["in_tokens"] or 0)
        out_total = int(row["out_tokens"] or 0)
        print(f"  推理调用次数 : {format_count(row['generations'])}")
        print(
            f"  输入 token   : 总计 {format_count(in_total)}"
            f"  p50 {format_count(row['p50_in'])}  p95 {format_count(row['p95_in'])}"
        )
        print(
            f"  输出 token   : 总计 {format_count(out_total)}"
            f"  p50 {format_count(row['p50_out'])}  p95 {format_count(row['p95_out'])}"
        )
        if row.get("total_cost"):
            print(f"  估算成本     : ${float(row['total_cost']):.4f}")
    else:
        print("  （无推理调用记录）")

    # -- 5. 会话分布 ----------------------------------------------------
    print_section("会话")
    rows = client.query(
        f"""
        SELECT
            countDistinct(session_id) AS sessions,
            countDistinct(trace_id)   AS traces
        FROM events_core
        WHERE project_id = '{project}'
          AND start_time > {since}
          AND session_id != ''
        """
    )
    if rows:
        sessions = int(rows[0]["sessions"])
        traces = int(rows[0]["traces"])
        per_session = traces / sessions if sessions else 0
        print(f"  会话数       : {format_count(sessions)}")
        print(f"  trace 数     : {format_count(traces)}")
        print(f"  每会话平均   : {per_session:.2f} 次运行")


def main() -> int:
    parser = argparse.ArgumentParser(
        description="zephyr agent 指标观测（从 Langfuse 的 ClickHouse 读取）"
    )
    parser.add_argument("--clickhouse", help="ClickHouse 地址，如 http://localhost:58123")
    parser.add_argument("--user", help="ClickHouse 用户名")
    parser.add_argument("--password", help="ClickHouse 密码")
    parser.add_argument("--project", default="zephyr-project", help="Langfuse project id")
    parser.add_argument("--days", type=int, default=1, help="回看窗口（天）")
    args = parser.parse_args()

    try:
        client = build_client(args)
    except RuntimeError as error:
        print(f"错误：{error}", file=sys.stderr)
        return 2

    print(f"Langfuse 观测报告  |  project={args.project}  |  最近 {args.days} 天")

    try:
        observe(client, args.project, args.days)
    except RuntimeError as error:
        print(f"\n错误：{error}", file=sys.stderr)
        print("提示：请确认 Langfuse 栈已启动（docker compose -f docker/langfuse/docker-compose.yml up -d）", file=sys.stderr)
        return 1

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
