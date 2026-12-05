# 设计记录（已实现）

> 定位：本目录是**已结束设计的历史记录**，用于理解项目为什么是现在这样；
> 不是当前规范，也不是待办列表。当前行为以代码为准。
>
> **新需求 / 新方案请走 [RFC 流程](../rfcs/README.md)。**
> 不要在 `docs/design/` 里写未实现的提案；RFC 状态变为 `Implemented` 后，
> 再在这里补一份**实现摘要**（不复制整份 RFC）。

## 索引

| 文档                                                             | 对应实现                                                             | 状态   |
| ---------------------------------------------------------------- | -------------------------------------------------------------------- | ------ |
| [`core-refactor.md`](core-refactor.md)                           | 阶段 ㉔ 核心封装重构：`ToolBox` 具名类型、`Agent` 字段私有化         | 已实现 |
| [`eval-decoupling.md`](eval-decoupling.md)                       | 阶段 ㉑ 评测与运行时解耦：`src/eval/` 采集层 + `observation.rs` 契约 | 已实现 |
| [`evolution-token-budget.md`](evolution-token-budget.md)         | `ZEPHYR_EVOLUTION_MAX_TOKENS` 单轮预算（`src/evolution/budget.rs`）  | 已实现 |
| [`evolution-forgetting.md`](evolution-forgetting.md)             | 淘汰已证伪规则（`src/evolution/forgetting.rs`）                      | 已实现 |
| [`evolution-holdout.md`](evolution-holdout.md)                   | 隐藏测试集切分（`src/evolution/holdout.rs`）                         | 已实现 |
| [`evolution-isolation.md`](evolution-isolation.md)               | 评估期工具白名单（`src/evolution/isolation.rs`）                     | 已实现 |
| [`evolution-pricing.md`](evolution-pricing.md)                   | 成本并列报告与内置可核实单价（`src/evolution/pricing.rs`）           | 已实现 |
| [`evolution-curriculum.md`](evolution-curriculum.md)             | 课程排序（`src/evolution/curriculum.rs`）                            | 已实现 |
| [`evolution-target-alignment.md`](evolution-target-alignment.md) | 目标口径统一：`required_cases` 与门槛判定（`gate.rs` / `cycle.rs`）  | 已实现 |

## 写作要求

1. **只记录已合并的行为**：文档里的路径、常量、环境变量必须能在当前代码中找到；
2. **写清取舍**：为什么不用另一个方案，失败时的降级行为是什么；
3. **给出代码证据**：文件路径 + 关键类型/函数名，必要时附测试名；
4. **不写未来计划**：未做的部分放到 RFC 或 `docs/guides/limitations.md`；
5. 文档失配时，以代码为准并更新文档，不要保留“曾经计划”的表述。
