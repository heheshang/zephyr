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

#[cfg(test)]
mod tests {
    use super::*;

    /// 造一份各桶都是指定值的结构，方便逐桶断言。
    fn uniform(value: u64) -> TokenBreakdown {
        TokenBreakdown {
            instructions: value,
            memory: value,
            strategy: value,
            history: value,
            tool_calls: value,
            tool_results: value,
            tool_schema: value,
            total: value,
        }
    }

    #[test]
    fn merge_adds_every_bucket() {
        // 每一桶都必须累加。漏掉任何一桶，该桶的成本就会归零，
        // 归因报表会指向错误的开销来源。
        let mut breakdown = uniform(10);
        breakdown.merge(&uniform(5));

        assert_eq!(breakdown.instructions, 15);
        assert_eq!(breakdown.memory, 15);
        assert_eq!(breakdown.strategy, 15);
        assert_eq!(breakdown.history, 15);
        assert_eq!(breakdown.tool_calls, 15);
        assert_eq!(breakdown.tool_results, 15);
        assert_eq!(breakdown.tool_schema, 15);
        assert_eq!(breakdown.total, 15);
    }

    #[test]
    fn merging_into_an_empty_breakdown_copies_the_values() {
        let mut breakdown = TokenBreakdown::default();
        breakdown.merge(&uniform(7));

        assert_eq!(breakdown, uniform(7));
    }

    #[test]
    fn merge_keeps_buckets_independent() {
        // 一个桶有值、另一个桶没有时，只累加有值的那一个。
        let mut breakdown = TokenBreakdown {
            instructions: 100,
            total: 100,
            ..TokenBreakdown::default()
        };

        breakdown.merge(&TokenBreakdown {
            memory: 30,
            total: 30,
            ..TokenBreakdown::default()
        });

        assert_eq!(breakdown.instructions, 100);
        assert_eq!(breakdown.memory, 30);
        assert_eq!(breakdown.strategy, 0);
        assert_eq!(breakdown.total, 130);
    }

    #[test]
    fn mean_divides_every_bucket() {
        let mean = uniform(90).mean(3);

        assert_eq!(mean.instructions, 30);
        assert_eq!(mean.memory, 30);
        assert_eq!(mean.strategy, 30);
        assert_eq!(mean.history, 30);
        assert_eq!(mean.tool_calls, 30);
        assert_eq!(mean.tool_results, 30);
        assert_eq!(mean.tool_schema, 30);
        assert_eq!(mean.total, 30);
    }

    #[test]
    fn mean_truncates_towards_zero() {
        // 整数除法向下取整。这里断言的是**当前实现**的行为，
        // 免得有人以为它会四舍五入而改错。
        let mean = uniform(10).mean(3);

        assert_eq!(mean.total, 3, "10 / 3 = 3，余数被丢弃");
    }

    #[test]
    fn mean_with_a_zero_divisor_returns_the_default() {
        // 除以 0 会 panic。这里返回全零结构，
        // 调用方（按样本数求均值）拿到的就是"没有数据"而不是崩溃。
        let mean = uniform(100).mean(0);

        assert_eq!(mean, TokenBreakdown::default());
        assert_eq!(mean.total, 0);
    }

    #[test]
    fn mean_of_an_empty_breakdown_is_empty() {
        let mean = TokenBreakdown::default().mean(5);

        assert_eq!(mean, TokenBreakdown::default());
    }

    #[test]
    fn mean_by_one_is_the_identity() {
        let original = uniform(42);

        assert_eq!(original.mean(1), original);
    }
}
