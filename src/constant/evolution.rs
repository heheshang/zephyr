//! RSI 进化层的开关、用例文件与状态库路径。
//!
//! 这些常量属于"递归自改进"能力的开关与路径。
//! 集中管理的原因与遥测常量一样：env 名与路径都是易漂移的字符串。

/// 进化状态仓库的数据库文件。
///
/// 与记忆库、知识库同在 `.zephyr/` 目录，但用不同的 db 文件，互不干扰。
/// **不清空**：数据跨会话保留，这是 RSI 状态继承的前提。
/// 进化引擎的基因组 / 指标 / 激活历史。
pub const EVOLUTION_DB: &str = ".zephyr/evolution.db";

/// 是否启用自动进化循环（默认开启）。
pub const EVOLUTION_AUTO_ENV: &str = "ZEPHYR_EVOLUTION_AUTO";

/// 每隔多少个用户回合触发一次自动进化。
pub const EVOLUTION_EVERY_TURNS_ENV: &str = "ZEPHYR_EVOLUTION_EVERY_TURNS";

/// 自动进化每条用例跑几次。
pub const EVOLUTION_TRIALS_ENV: &str = "ZEPHYR_EVOLUTION_TRIALS";

/// 自动进化最多使用多少条用例。
pub const EVOLUTION_MAX_CASES_ENV: &str = "ZEPHYR_EVOLUTION_MAX_CASES";

/// 每轮最多评估多少个候选。
pub const EVOLUTION_MAX_CANDIDATES_ENV: &str = "ZEPHYR_EVOLUTION_MAX_CANDIDATES";

/// 评估时统一使用的 temperature（默认 0，降低采样方差）。
pub const EVOLUTION_TEMPERATURE_ENV: &str = "ZEPHYR_EVOLUTION_TEMPERATURE";

/// 多代搜索的最大代数。
pub const EVOLUTION_GENERATIONS_ENV: &str = "ZEPHYR_EVOLUTION_GENERATIONS";

/// 生效版本明显退化时是否自动回滚。
pub const EVOLUTION_AUTO_ROLLBACK_ENV: &str = "ZEPHYR_EVOLUTION_AUTO_ROLLBACK";

/// 是否让 LLM 基于失败证据生成额外提示词候选。
pub const EVOLUTION_LLM_PROPOSALS_ENV: &str = "ZEPHYR_EVOLUTION_LLM_PROPOSALS";

/// 单轮进化的 token 硬上限（0 或未设置 = 不限）。
///
/// 结构上限（用例条数 / 重复次数 / 候选数 / 代数）管的是「跑多少条用例」，
/// 管不住「花了多少 token」——单条用例的 token 用量不是常数，
/// 且进化循环自己就能把成本推上去（提示词变长、步数调大）。
///
/// 0 视为**不限**（与其它环境变量的「0 = 没配」惯例一致）；
/// 但非零值一旦设了**必须真的生效**，不能因为「默认不限」而漏掉。
pub const EVOLUTION_MAX_TOKENS_ENV: &str = "ZEPHYR_EVOLUTION_MAX_TOKENS";

/// 隐藏测试集占全部用例的比例（默认 0.2，设为 0 关闭切分）。
///
/// 提案者看不到 holdout 的失败证据，但 holdout **仍然**参与
/// 基线与候选的评估——否则两者不在同一批上，指标不可比。
///
/// 这是「Reward Hacking 防线」：提案者与门槛用同一批用例时，
/// 「针对这批用例过拟合」与「真的变好了」在指标上不可区分。
pub const EVOLUTION_HOLDOUT_RATIO_ENV: &str = "ZEPHYR_EVOLUTION_HOLDOUT_RATIO";

/// 回归用例文件（改进循环的证据来源之一）。
///
/// 与 `eval/` 门禁读的是**同一份文件**——改进循环与 CI 门禁
/// 必须看同一批用例，否则两边会得出矛盾结论。
pub const EVAL_REGRESSION_CASES: &str = "eval/cases/regression.jsonl";

/// 能力用例文件。
///
/// capability 用例（新能力，优先加载以便小样本进化覆盖）。
pub const EVAL_CAPABILITY_CASES: &str = "eval/cases/capability.jsonl";

/// 已知 badcase 文件（改进循环的证据来源之一）。
///
/// 这些是**人工固化**的失败样本，是回归用例的补充。
pub const EVAL_KNOWN_BAD_CASES: &str = "eval/cases/examples/known_bad.jsonl";
