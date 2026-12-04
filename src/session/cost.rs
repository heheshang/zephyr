//! 进化引擎的成本配置。
//!
//! 这些参数决定一次 LLM 请求里**真正带多少上下文**：
//!
//! ```text
//!   instructions + 历史消息 + 记忆注入 + 工具结果
//!                         │
//!        ┌────────────────┼────────────────┐
//!        ▼                ▼                ▼
//!   memory_top_k   上下文压缩阈值    工具结果压缩阈值
//! ```
//!
//! 配置挂在 `Session.state` 上，回调在每次请求前读取。这样 genome 可以
//! 按候选改变成本策略，而不需要重建整棵 agent 树或全局改环境变量。

use serde::{Deserialize, Serialize};

use super::model::Session;

/// `Session.state` 中保存成本配置的键。
pub const COST_CONFIG_KEY: &str = "__zephyr_cost_config";

/// 成本相关参数。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CostConfig {
    /// 上下文优化器的触发阈值（token）。
    pub context_token_threshold: usize,
    /// 是否启用工具结果压缩（把大块工具输出换成占位文本）。
    pub enable_compaction: bool,
    /// 记忆自动注入时取多少条。
    pub memory_top_k: usize,
    /// `web_search` 结果超过多少字符时压缩。
    pub tool_result_compress_threshold: usize,
    /// 工具结果压缩后保留多少片段。
    pub tool_result_compress_top_k: usize,
    /// 工具结果进入上下文前的硬截断字符数；0 表示不截断。
    pub tool_result_max_chars: usize,
}

impl Default for CostConfig {
    fn default() -> Self {
        Self {
            context_token_threshold: 20_000,
            enable_compaction: false,
            memory_top_k: 3,
            tool_result_compress_threshold: 2_000,
            tool_result_compress_top_k: 3,
            tool_result_max_chars: 0,
        }
    }
}

/// 把成本配置写进会话状态。
pub fn set_cost_config(session: &mut Session, config: &CostConfig) {
    if let Ok(value) = serde_json::to_value(config) {
        session.state.insert(COST_CONFIG_KEY.to_owned(), value);
    }
}

/// 读取成本配置；没有配置时返回 `None`（回调回退到自身默认值）。
pub fn cost_config(session: &Session) -> Option<CostConfig> {
    session
        .state
        .get(COST_CONFIG_KEY)
        .and_then(|value| serde_json::from_value(value.clone()).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cost_config_round_trips_through_session_state() {
        let mut session = Session::new("s1".to_owned(), None);
        let config = CostConfig {
            context_token_threshold: 8_000,
            enable_compaction: true,
            memory_top_k: 1,
            tool_result_compress_threshold: 800,
            tool_result_compress_top_k: 2,
            tool_result_max_chars: 1_000,
        };
        set_cost_config(&mut session, &config);
        assert_eq!(cost_config(&session), Some(config));
    }
}
