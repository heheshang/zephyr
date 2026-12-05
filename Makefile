# =============================================================================
# Zephyr —— 开发任务编排
# =============================================================================
#
# 这个文件把「开发者每天要敲的那几十条 cargo / python 命令」收敛成
# 一组有名字的任务。原则：
#
#   1. **每个目标都能被单独理解**：名字即意图，不看 Makefile 也能猜到
#      `make test` 是干什么的。
#   2. **不隐藏命令**：所有目标最终落到 cargo / python 的真实命令行，
#      出问题时可以直接把 Makefile 里的那行粘到终端复现。
#   3. **分层**：构建 → 质量 → 测试 → 运行 → 评估 → 本地服务 → 清理。
#      上层目标只依赖下层目标（make 会自动去重，不会重复执行）。
#   4. **端到端闭环**：`make pipeline` 从「起 Langfuse」一路跑到
#      「生成观测报告」，中间不换终端。
#
# 用法：
#
#   make            # 等价于 make help
#   make help       # 列出所有目标
#
# =============================================================================

SHELL := /bin/bash
.SHELLFLAGS := -eu -o pipefail -c
.DEFAULT_GOAL := help

# -- 可覆盖的变量 ----------------------------------------------------------
# 例：make build RUSTFLAGS="-C target-cpu=native"
CARGO ?= cargo
PYTHON ?= python3

# 一次性提问的目标，可覆盖：make ask Q="今天天气怎么样"
Q ?=

# 评估门禁的工具正确性阈值，与 CI 保持一致
TOOL_THRESHOLD ?= 0.8

# pass^k 的重复次数 k，0 表示关闭稳定性门禁
PASS_K ?= 0

# pass^k 阶段用于重复运行的提问内容。
#
# ⚠️ 必须与 eval/cases/regression.jsonl 里某条用例的 `input` **完全一致**：
#    pass^k 按 `(input, expected_tools)` 分组，输入不同会被当成不同用例，
#    各自只跑了一次，门禁就失去意义了。
PASS_K_QUESTION ?= 先算 127 * 89，再把结果加上 4567

# pass^k 判定时是否跳过回归用例。
#
# ⚠️ 默认必须是 1（跳过）。原因：回归用例的 `input` 与
#    PASS_K_QUESTION 相同、但它记录的是"期望"而非"实际"，
#    留在分组里会被当成一次 trial，把 k 次运行算成 k+1 次。
#    CI 的 pass-k 门禁同样带 --no-regression-cases。
PASS_K_NO_REGRESSION ?= 1

# 本地 Langfuse 实例地址（Rust 侧会自行拼出 /api/public/otel/v1/traces）
LANGFUSE_HOST ?= http://localhost:3100

# Langfuse 本地部署目录（compose 文件所在处）
LANGFUSE_DIR := docker/langfuse

# 轨迹输出目录（与 Rust 侧 constant::EVAL_TRACE_DIR 保持一致）
TRACE_DIR ?= .zephyr/traces

# 交给 rustfmt 的 Rust 源码清单。
#
# 显式列出来而不是用 `cargo fmt --all`，是因为 `--all` 会把
# README.md 与 docs/**/*.md 也交给 rustfmt，而 rustfmt 会重排
# markdown 表格的分隔符，产生**几百行纯空白改动**：
#
# ```text
#  README.md | 870 +++++++++++++++++++++++++++++++-------------------------------
#  1 file changed, 435 insertions(+), 435 deletions(-)
# ```
#
# 这类噪音会把真正的代码改动淹没在 `git diff` 里。
# rustfmt 的 `ignore` 选项是 nightly-only，stable 上不可用，
# 所以这里改用「只传 Rust 文件」的方式达到同样效果。
#
# 新增源码目录时要同步更新这里——漏一个目录等于那个目录不被格式化。
#
# 用 `find` 展开成文件列表：rustfmt 不接受目录，只接受文件路径。
RUST_SOURCES := $(shell find src tests examples benches -name '*.rs' 2>/dev/null)

# 是否在 ask 之后回看链路与跑门禁（0 = 只跑 agent）
OBSERVE ?= 1

# 是否打印完整的模型输入/输出（1 = 完整，缺省 = 摘要）
FULL ?=

# 是否启用严格门禁（1 = 未声明断言的用例判为失败）
STRICT ?=

# -- 声明所有目标都是伪目标（没有同名文件时也能执行）----------------------
.PHONY: help build build-release run repl ask check fmt fmt-check clippy \
        test test-all doc \
        eval-contract eval-gate eval-passk eval-observe eval-badcase \
        eval-native eval-explore eval-curriculum badcase-refill eval-venv trace trace-list \
        langfuse-up langfuse-down langfuse-logs langfuse-env langfuse-ready \
        langfuse-keys \
        pipeline pipeline-local \
        example clean distclean

# =============================================================================
# 帮助
# =============================================================================

## help: 列出所有可用目标
help:
	@echo ""
	@echo "Zephyr —— 可用 make 目标"
	@echo "============================================================"
	@echo ""
	@echo "【构建】"
	@echo "  build           编译 debug 版二进制"
	@echo "  build-release   编译 release 版二进制"
	@echo ""
	@echo "【运行】"
	@echo "  run             启动交互式 REPL（等价于 cargo run）"
	@echo "  repl            同 run，语义更直白的别名"
	@echo "  ask             提问 + 采集 + 链路回看 + 门禁（一按到底）"
	@echo "                  例：make ask Q=\"解释一下 Rust 的所有权\""
	@echo ""
	@echo "【质量】"
	@echo "  check           快速类型检查（不产出代码）"
	@echo "  fmt             格式化全部代码"
	@echo "  fmt-check       检查格式是否合规（CI 用，不修改文件）"
	@echo "  clippy          运行 clippy 静态检查，-D warnings 视为失败"
	@echo ""
	@echo "【测试】"
	@echo "  test            运行全部测试"
	@echo "  test-all        运行测试，含被 #[ignore] 标记的用例"
	@echo ""
	@echo "【评估】"
	@echo "  eval-contract   校验 Rust 采集层与 Python 评判层的数据契约（零依赖）"
	@echo "  eval-gate       运行确定性门禁（零 LLM 调用，CI 同款）"
	@echo "  eval-passk      运行 pass^k 稳定性判定，例：make eval-passk PASS_K=3"
	@echo "  eval-native     运行 DeepEval 原生断言（需先 make eval-venv）"
	@echo "  badcase-refill  从本地轨迹挑出失败用例，固化成候选回归用例"
	@echo "  eval-explore    探索期门禁（只要求 regression 档通过）"
	@echo "  eval-curriculum  按课程顺序跑门禁（易失败的先跑）"
	@echo "  eval-observe    从 Langfuse 拉取指标生成观测报告"
	@echo "  eval-badcase    把失败轨迹固化为回归用例"
	@echo "  trace           回看最近一次运行的 span 树（加 FULL=1 看全文）"
	@echo "  trace-list      列出最近的运行"
	@echo ""
	@echo "【本地服务】"
	@echo "  langfuse-up     启动本地 Langfuse（web + worker + 依赖）"
	@echo "  langfuse-ready  等待本地 Langfuse 服务就绪"
	@echo "  langfuse-down   停止本地 Langfuse（保留数据卷）"
	@echo "  langfuse-logs   跟踪本地 Langfuse 日志"
	@echo "  langfuse-env    生成本地 Langfuse 的 .env（随机密钥，不入库）"
	@echo "  langfuse-keys   打印导出 Langfuse 项目密钥的 export 语句"
	@echo ""
	@echo "【端到端】"
	@echo "  pipeline        完整闭环：Langfuse → 采集 → 门禁 → pass^k → 观测"
	@echo "  pipeline-local  同上，但不依赖 Langfuse（只跑 JSONL 采集层链路）"
	@echo ""
	@echo "【清理】"
	@echo "  clean           清理构建产物（target/）"
	@echo "  distclean       clean + 清理本地数据（.zephyr/、*.db）"
	@echo ""
	@echo "============================================================"
	@echo ""

# =============================================================================
# 构建
# =============================================================================

## build: 编译 debug 版二进制
build:
	$(CARGO) build

## build-release: 编译 release 版二进制
build-release:
	$(CARGO) build --release

# =============================================================================
# 运行
# =============================================================================

## run: 启动交互式 REPL
run: build
	$(CARGO) run

## repl: run 的语义化别名
repl: run

## ask: 一次性提问 —— 采集 + 评测 + 链路回看一按到底
#
# 这是「开发时的最短反馈回路」：按一次，拿到
#
#   1. agent 的回答；
#   2. 这次运行在 Langfuse 里的**完整 span 树**（模型输入/输出、工具入参/出参）；
#   3. 本地 JSONL 轨迹的**判定结果**（与 span 树按 trace_id 对账）；
#   4. 确定性门禁的结果。
#
# 前置条件：
#   - Docker 里的 Langfuse 栈在跑（make langfuse-up）；
#   - docker/langfuse/.env 存在（make langfuse-env）。
# 两者任一缺失都会**明确提示并降级**，不会静默产出"看起来成功"的结果。
#
# 可覆盖的变量：
#   Q                 问题内容
#   LANGFUSE_HOST     Langfuse 地址（默认 http://localhost:3100）
#   OBSERVE=0         跳过链路回看与门禁，只跑 agent
#   FULL=1            打印完整的模型输入/输出（默认只给摘要）
#   STRICT=1          严格门禁：未声明 expected_tools 的轨迹判为失败
ask: build
	@if [ -z "$(Q)" ]; then \
		echo "错误：请通过 Q=... 指定问题，例：make ask Q=\"你好\""; \
		exit 1; \
	fi; \
	echo "===== 准备环境 ====="; \
	if [ ! -f "$(LANGFUSE_DIR)/.env" ]; then \
		echo "⚠️  找不到 $(LANGFUSE_DIR)/.env，无法自动注入 Langfuse 密钥"; \
		echo "    执行 make langfuse-env 生成，或手动 export LANGFUSE_PUBLIC_KEY/SECRET_KEY"; \
		exit 1; \
	fi; \
	set -a; . "$(LANGFUSE_DIR)/.env"; set +a; \
	export LANGFUSE_PUBLIC_KEY="$$LANGFUSE_INIT_PROJECT_PUBLIC_KEY"; \
	export LANGFUSE_SECRET_KEY="$$LANGFUSE_INIT_PROJECT_SECRET_KEY"; \
	export LANGFUSE_HOST=$(LANGFUSE_HOST); \
	export ZEPHYR_OTEL_ENABLED=1; \
	export ZEPHYR_EVAL_TRACE_ENABLED=1; \
	rm -rf "$(TRACE_DIR)"; mkdir -p "$(TRACE_DIR)"; \
	echo "✓ 凭据已载入，轨迹目录已清空：$(TRACE_DIR)"; \
	echo ""; \
	echo "===== 运行 agent ====="; \
	$(CARGO) run -- "$(Q)"; \
	if [ "$(OBSERVE)" = "0" ]; then \
		echo ""; echo "（OBSERVE=0，跳过链路回看与门禁）"; exit 0; \
	fi; \
	echo ""; \
	echo "===== 链路回看（Langfuse span 树） ====="; \
	sleep 3; \
	$(PYTHON) eval/show_trace.py $(if $(FULL),--full,) || echo "⚠️  链路回看失败（Langfuse worker 未就绪？）"; \
	echo ""; \
	echo "===== 确定性门禁 ====="; \
	$(PYTHON) eval/test_deepeval_gate.py --tool-threshold "$(TOOL_THRESHOLD)" $(if $(STRICT),--require-assertions,); \
	if [ -n "$(STRICT)" ]; then \
		echo ""; \
		echo "（STRICT=1：未声明 expected_tools 的实时轨迹已被标红——"; \
		echo "  这说明本次运行没有被工具断言覆盖，判定责任在回归用例上）"; \
	fi

# =============================================================================
# 质量
# =============================================================================

## check: 快速类型检查
check:
	$(CARGO) check --all-targets

## fmt: 格式化全部 Rust 代码（**不含 markdown**）
#
# 不能直接用 `cargo fmt --all`：它会连带重排 README 与 docs 里的
# 表格分隔符，产生**几百行纯空白改动**：
#
# ```text
#  README.md | 870 +++++++++++++++++++++++++++++++-------------------------------
#  1 file changed, 435 insertions(+), 435 deletions(-)
# ```
#
# 这类噪音会把真正的代码改动淹没在 `git diff` 里，review 时容易漏看。
# rustfmt 的 `ignore` 选项是 nightly-only，stable 上用不了，
# 所以这里显式列出 Rust 源码目录——格式化的对象只有 `.rs` 文件。
fmt:
	$(CARGO) fmt --all -- $(RUST_SOURCES)

## fmt-check: 检查格式合规性（只查 Rust 代码）
fmt-check:
	$(CARGO) fmt --all -- --check $(RUST_SOURCES)

## clippy: 静态检查（零警告才算通过）
clippy:
	$(CARGO) clippy --all-targets -- -D warnings

# =============================================================================
# 测试
# =============================================================================

## test: 运行全部测试
test:
	$(CARGO) test

## test-all: 运行测试，含被忽略的用例
test-all:
	$(CARGO) test -- --include-ignored

## doc: 构建 API 文档
doc:
	$(CARGO) doc --no-deps --open

# =============================================================================
# 评估
# =============================================================================
#
# 分层说明（与 .github/workflows/eval-gate.yml 一致）：
#   确定性门禁 **只依赖 Python 标准库**，永远可用；
#   DeepEval / LLM-as-Judge 是可选增强，需要 eval/requirements.txt。
#
# ⚠️ 一个容易误读的点
#
#   实时轨迹（.zephyr/traces/*.jsonl）的 `expected_tools` 是**空的**——
#   采集层只忠实记录"实际调用了什么"，不声明"应该调用什么"。
#   所以实时轨迹上的工具正确性断言会被**跳过**（打印 "未声明 expected_tools"）。
#
#   真正在断言的是**回归用例**（eval/cases/regression.jsonl）：
#   它声明了 expected_tools 与 success_criteria，
#   记录的是"曾经真的坏过"的场景，重构后必须仍然是绿的。
#
#   因此「实时轨迹 + 回归用例」一起进门禁，两者是互补关系：
#   前者覆盖新问题，后者守住旧修复。
# =============================================================================

## eval-contract: 校验采集层与评判层的数据契约
eval-contract:
	$(PYTHON) eval/test_contracts.py

## eval-gate: 运行确定性门禁
#
# 会同时判定：实时轨迹（.zephyr/traces）+ 回归用例（eval/cases/）。
# 回归用例才是真正在断言 expected_tools 的那部分。
eval-gate:
	$(PYTHON) eval/test_deepeval_gate.py --tool-threshold "$(TOOL_THRESHOLD)"

## eval-passk: pass^k 稳定性判定（需先产生 k 份轨迹）
eval-passk:
	@if [ "$(PASS_K_NO_REGRESSION)" = "1" ]; then \
		$(PYTHON) eval/test_deepeval_gate.py \
			--tool-threshold "$(TOOL_THRESHOLD)" \
			--pass-k "$(PASS_K)" \
			--no-regression-cases; \
	else \
		$(PYTHON) eval/test_deepeval_gate.py \
			--tool-threshold "$(TOOL_THRESHOLD)" \
			--pass-k "$(PASS_K)"; \
	fi

## eval-explore: 探索期门禁（只要求 regression 档通过）
#
# 探索期正在试验的新功能（capability 档）失败是正常的。
# 用这个目标跑，能看清"哪些是回归坏了、哪些只是新功能还不稳"。
eval-explore:
	$(PYTHON) eval/test_deepeval_gate.py \
		--tool-threshold "$(TOOL_THRESHOLD)" \
		--gate-mode exploring \
		--curriculum

## eval-curriculum: 按课程顺序跑门禁
#
# 阻塞的用例先跑、失败率高的先跑——快速拿到反馈。
eval-curriculum:
	$(PYTHON) eval/test_deepeval_gate.py \
		--tool-threshold "$(TOOL_THRESHOLD)" \
		--curriculum

## badcase-refill: 从本地轨迹挑出失败用例，固化成候选回归用例
#
# **追加**进 eval/cases/candidates.jsonl（不覆盖既有回归集）。
# 候选用例不进默认门禁——它们缺 success_criteria 与 expected_tools，
# 断言会被跳过。人工补齐后移入 eval/cases/regression.jsonl 才生效。
badcase-refill:
	$(PYTHON) eval/badcase_to_regression.py \
		--from-traces $(TRACE_DIR) \
		--output eval/cases/candidates.jsonl \
		--tier regression

## eval-native: 运行 DeepEval 原生断言（可选增强路径）
eval-native:
	$(PYTHON) eval/test_deepeval_native.py

## eval-observe: 从 Langfuse 拉取指标生成观测报告
eval-observe:
	$(PYTHON) eval/observe.py

## trace: 回看最近一次运行的 span 树（Langfuse）
#
# 打印模型输入/输出、工具入参/出参，并按 trace_id 与本地 JSONL 判定对账。
# 加 FULL=1 看完整内容。
trace:
	$(PYTHON) eval/show_trace.py $(if $(FULL),--full,)

## trace-list: 列出最近的运行
trace-list:
	$(PYTHON) eval/show_trace.py --list

## eval-badcase: 把失败轨迹固化为回归用例
eval-badcase:
	$(PYTHON) eval/badcase_to_regression.py --from-traces $(TRACE_DIR)

## eval-venv: 创建/更新评估用的 Python 虚拟环境
eval-venv:
	@if [ ! -d ".venv" ]; then \
		$(PYTHON) -m venv .venv; \
		echo "✓ 已创建 .venv"; \
	fi
	.venv/bin/pip install --quiet --upgrade pip
	.venv/bin/pip install --quiet -r eval/requirements.txt
	@echo "✓ 依赖已安装。用法：source .venv/bin/activate && make eval-native"

# =============================================================================
# 本地服务（Langfuse）
# =============================================================================

## langfuse-up: 启动本地 Langfuse
langfuse-up:
	cd $(LANGFUSE_DIR) && docker compose up -d
	@echo ""
	@echo "Langfuse 已启动。等待 web + worker 就绪后访问："
	@echo "  $(LANGFUSE_HOST)"
	@echo ""
	@echo "在 Rust 侧启用导出："
	@echo "  export LANGFUSE_HOST=$(LANGFUSE_HOST)"
	@echo "  export LANGFUSE_PUBLIC_KEY=<项目 Public Key>"
	@echo "  export LANGFUSE_SECRET_KEY=<项目 Secret Key>"
	@echo "  export ZEPHYR_OTEL_ENABLED=1"

## langfuse-ready: 等待本地 Langfuse 服务就绪
#
# 为什么必须等 worker
#
# span 的写入路径是 web → redis 队列 → worker → clickhouse，
# 不是 web 直接写 clickhouse。worker 没起来，span 会堆在队列里，
# UI 和观测报告都看不到任何 trace。
langfuse-ready:
	@echo "等待 Langfuse 就绪（web + worker 都要 healthy）..."
	@cd $(LANGFUSE_DIR) && \
	for i in $$(seq 1 60); do \
		if docker compose ps --format json 2>/dev/null | grep -q '"Health":"healthy"'; then \
			echo "✓ Langfuse 已就绪"; \
			exit 0; \
		fi; \
		sleep 5; \
	done; \
	echo "✗ 等待超时（300s）。排查：make langfuse-logs"; \
	exit 1

## langfuse-down: 停止本地 Langfuse（保留数据卷）
langfuse-down:
	cd $(LANGFUSE_DIR) && docker compose down

## langfuse-logs: 跟踪本地 Langfuse 日志
langfuse-logs:
	cd $(LANGFUSE_DIR) && docker compose logs -f

## langfuse-env: 生成本地 Langfuse 的 .env（随机密钥）
langfuse-env:
	cd $(LANGFUSE_DIR) && ./generate-env.sh

## langfuse-keys: 从本地 Langfuse .env 导出项目 API key 到当前 shell
#
# 为什么需要这一步
#
# 本地 Langfuse 首次启动时由 compose 用 LANGFUSE_INIT_PROJECT_*_KEY
# 自动建好项目，但 Rust 侧导出 OTLP 需要的是 LANGFUSE_PUBLIC_KEY /
# LANGFUSE_SECRET_KEY —— 两个不同的环境变量名。
# 不做这层转换的话，用户得手动去 .env 里翻键名，容易漏配。
#
# ⚠️ 密钥只留在当前 shell，不落盘、不进 git。
langfuse-keys:
	@if [ ! -f "$(LANGFUSE_DIR)/.env" ]; then \
		echo "错误：找不到 $(LANGFUSE_DIR)/.env，先执行 make langfuse-env"; \
		exit 1; \
	fi
	@set -a; . "$(LANGFUSE_DIR)/.env"; set +a; \
	echo "export LANGFUSE_PUBLIC_KEY=$$LANGFUSE_INIT_PROJECT_PUBLIC_KEY"; \
	echo "export LANGFUSE_SECRET_KEY=$$LANGFUSE_INIT_PROJECT_SECRET_KEY"

# =============================================================================
# 端到端闭环
# =============================================================================
#
# 采集层与评判层的分工（详见 src/eval/mod.rs 的模块文档）：
#
#   Transcript（完整轨迹）  ──OTLP──▶  Langfuse：线上 Judge / Badcase 固化
#   Outcome（环境终态）    ──JSONL─▶  DeepEval：CI 确定性门禁 / pass^k
#
# 采集层**只忠实记录**，绝不打分；"什么算好"全部由外部评判层决定。
# =============================================================================

## pipeline: 完整闭环（Langfuse → 采集 → 门禁 → pass^k → 观测）
#
# 依赖外部凭据：OPENAI_API_KEY / OPENAI_BASE_URL（模型）、
# LANGFUSE_PUBLIC_KEY / LANGFUSE_SECRET_KEY（导出）。
# 缺凭据时相应步骤会跳过并提示，不会静默产出"假绿"。
#
# 用法：
#
#   make pipeline                    # 单次采集 + 门禁 + 观测
#   make pipeline PASS_K=3           # 额外跑 pass^k 稳定性门禁
#   make pipeline PASS_K=3 LANGFUSE_HOST=https://cloud.langfuse.com
pipeline: langfuse-up langfuse-ready build
	@echo ""; \
	echo "===== 第 0 步：准备凭据与轨迹目录 ====="; \
	if [ -f "$(LANGFUSE_DIR)/.env" ]; then \
		set -a; . "$(LANGFUSE_DIR)/.env"; set +a; \
		export LANGFUSE_PUBLIC_KEY="$$LANGFUSE_INIT_PROJECT_PUBLIC_KEY"; \
		export LANGFUSE_SECRET_KEY="$$LANGFUSE_INIT_PROJECT_SECRET_KEY"; \
		echo "✓ 已从 $(LANGFUSE_DIR)/.env 载入 Langfuse 项目密钥"; \
	else \
		echo "⚠️  未找到 $(LANGFUSE_DIR)/.env，跳过本地密钥注入"; \
		echo "   若用云端 Langfuse，请自行 export LANGFUSE_PUBLIC_KEY/SECRET_KEY"; \
	fi; \
	export LANGFUSE_HOST=$(LANGFUSE_HOST); \
	export ZEPHYR_OTEL_ENABLED=1; \
	export ZEPHYR_EVAL_TRACE_ENABLED=1; \
	rm -rf "$(TRACE_DIR)"; \
	mkdir -p "$(TRACE_DIR)"; \
	echo "✓ 轨迹目录已清空：$(TRACE_DIR)"; \
	echo ""; \
	echo "===== 第 1 步：契约校验 ====="; \
	$(PYTHON) eval/test_contracts.py; \
	echo ""; \
	echo "===== 第 2 步：跑一次真实运行，采集轨迹 ====="; \
	echo "（同时开启 OTLP 导出与 JSONL 落盘）"; \
	$(CARGO) run -- "$(PASS_K_QUESTION)"; \
	echo ""; \
	echo "===== 第 3 步：确定性门禁 ====="; \
	$(PYTHON) eval/test_deepeval_gate.py --tool-threshold "$(TOOL_THRESHOLD)"; \
	echo ""; \
	echo "===== 第 4 步：pass^k 稳定性门禁 ====="; \
	if [ "$(PASS_K)" -gt 0 ]; then \
		echo "（重复运行 $(PASS_K) 次）"; \
		for i in $$(seq 1 $(PASS_K)); do \
			echo "--- pass^k 第 $$i / $(PASS_K) 次 ---"; \
			$(CARGO) run --release -- "$(PASS_K_QUESTION)"; \
		done; \
		if [ "$(PASS_K_NO_REGRESSION)" = "1" ]; then \
			$(PYTHON) eval/test_deepeval_gate.py \
				--tool-threshold "$(TOOL_THRESHOLD)" \
				--pass-k "$(PASS_K)" \
				--no-regression-cases; \
		else \
			$(PYTHON) eval/test_deepeval_gate.py \
				--tool-threshold "$(TOOL_THRESHOLD)" \
				--pass-k "$(PASS_K)"; \
		fi; \
	else \
		echo "PASS_K=0，跳过稳定性门禁"; \
	fi; \
	echo ""; \
	echo "===== 第 5 步：观测报告 ====="; \
	$(PYTHON) eval/observe.py; \
	echo ""; \
	echo "===== 闭环完成 ====="; \
	echo "轨迹目录：$(TRACE_DIR)"; \
	echo "观测报告基于 Langfuse UI：$(LANGFUSE_HOST)"

## pipeline-local: 同上，但不依赖 Langfuse
#
# 只走 JSONL 采集层链路——不需要 Docker、不需要 Langfuse 凭据。
# 适合「没有网络 / 只想验证采集层是否正常」的场合。
pipeline-local: build
	@echo ""; \
	echo "===== 第 1 步：契约校验 ====="; \
	$(PYTHON) eval/test_contracts.py; \
	echo ""; \
	echo "===== 第 2 步：采集轨迹 ====="; \
	rm -rf "$(TRACE_DIR)"; \
	mkdir -p "$(TRACE_DIR)"; \
	ZEPHYR_EVAL_TRACE_ENABLED=1 $(CARGO) run -- "$(PASS_K_QUESTION)"; \
	echo ""; \
	echo "===== 第 3 步：确定性门禁 ====="; \
	$(PYTHON) eval/test_deepeval_gate.py --tool-threshold "$(TOOL_THRESHOLD)"; \
	echo ""; \
	echo "===== 第 4 步：Badcase 固化 ====="; \
	$(PYTHON) eval/badcase_to_regression.py --from-traces "$(TRACE_DIR)"; \
	echo ""; \
	echo "===== 本地链路完成 ====="; \
	echo "轨迹目录：$(TRACE_DIR)"; \
	echo "回归用例：eval/cases/regression.jsonl"

# =============================================================================
# 示例
# =============================================================================

## example: 运行指定示例，例：make example NAME=knowledge_demo
example:
	@if [ -z "$(NAME)" ]; then \
		echo "错误：请通过 NAME=... 指定示例，例：make example NAME=knowledge_demo"; \
		exit 1; \
	fi
	$(CARGO) run --example "$(NAME)"

# =============================================================================
# 清理
# =============================================================================

## clean: 清理构建产物
clean:
	$(CARGO) clean

## distclean: 清理构建产物与本地数据
distclean:
	$(CARGO) clean
	rm -rf .zephyr
	rm -f memory_test.db knowledge_demo.db
	rm -f *.db-wal *.db-shm *.db-journal
