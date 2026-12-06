//! 本地状态目录与各类数据库 / 轨迹路径。
//!
//! 记忆库、知识库、策略规则、改进状态与轨迹都放在 `.zephyr/` 下。
//! 需要创建目录的代码统一引用它，避免 ".zephyr" 散落各处。

/// 文件工具允许访问的工作区根目录。
///
/// 默认当前目录。设置它可以显式放宽/收窄文件工具的范围；
/// 绝对路径只有落在该根目录内才允许。
pub const WORKSPACE_ROOT_ENV: &str = "ZEPHYR_WORKSPACE_ROOT";

/// 本项目的本地状态目录。
pub const ZEPHYR_DIR: &str = ".zephyr";

/// 长期记忆库文件。
pub const MEMORY_DB: &str = ".zephyr/memory.db";

/// 策略规则库文件。与记忆库同目录、不同文件。
pub const STRATEGY_DB: &str = ".zephyr/strategy.db";

/// 文档知识库文件。与记忆库同目录、不同文件。
pub const KNOWLEDGE_DB: &str = ".zephyr/knowledge.db";

/// 会话历史库文件。进程重启后仍可恢复对话。
pub const SESSION_DB: &str = ".zephyr/sessions.db";

/// A2A 任务库文件。进程重启后任务仍可查询/续接。
pub const A2A_TASK_DB: &str = ".zephyr/a2a_tasks.db";

/// JSONL 轨迹文件的输出目录。
///
/// 相对工作目录，进程退出后仍可被 CI 门禁读取。
pub const EVAL_TRACE_DIR: &str = ".zephyr/traces";
