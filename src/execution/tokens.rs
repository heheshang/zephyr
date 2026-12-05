//! 一次运行的 token 结构。

use serde::{Deserialize, Serialize};

/// 一次 agent 运行的 token 结构。
///
/// `total` 是各项之和；API 返回的 usage 仍是权威总量，这里用于回答
/// “token 到底花在哪”：系统指令、记忆、策略、历史、工具调用/结果/schema。
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct TokenBreakdown {
    /// 基础 instructions（含安全线与链路提示）。
    pub instructions: u64,
    /// 记忆注入。
    pub memory: u64,
    /// 策略规则注入。
    pub strategy: u64,
    /// 历史消息。
    pub history: u64,
    /// 工具调用参数。
    pub tool_calls: u64,
    /// 工具结果。
    pub tool_results: u64,
    /// 工具 schema。
    pub tool_schema: u64,
    /// 合计。
    pub total: u64,
}

impl TokenBreakdown {
    pub fn merge(&mut self, other: &Self) {
        self.instructions += other.instructions;
        self.memory += other.memory;
        self.strategy += other.strategy;
        self.history += other.history;
        self.tool_calls += other.tool_calls;
        self.tool_results += other.tool_results;
        self.tool_schema += other.tool_schema;
        self.total += other.total;
    }

    pub fn mean(&self, divisor: u64) -> Self {
        if divisor == 0 {
            return Self::default();
        }
        Self {
            instructions: self.instructions / divisor,
            memory: self.memory / divisor,
            strategy: self.strategy / divisor,
            history: self.history / divisor,
            tool_calls: self.tool_calls / divisor,
            tool_results: self.tool_results / divisor,
            tool_schema: self.tool_schema / divisor,
            total: self.total / divisor,
        }
    }
}
