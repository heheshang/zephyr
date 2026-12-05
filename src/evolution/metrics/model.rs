//! 指标数据模型：工具调用、运行事实、逐次/逐用例/基因组聚合。

use serde::{Deserialize, Serialize};

use crate::{eval::outcome::OutcomeSnapshot, execution::TokenBreakdown};

/// 一次工具调用。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ToolCall {
    pub name: String,
    pub arguments: serde_json::Value,
    #[serde(default)]
    pub success: bool,
}

/// 一次运行的事实集合（尚未打分）。
#[derive(Clone, Debug)]
pub struct RunOutcome {
    pub case_id: String,
    pub output: String,
    pub tools_called: Vec<ToolCall>,
    pub latency_ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub steps: usize,
    pub success: bool,
    pub error: Option<String>,
    pub outcome: OutcomeSnapshot,
    pub judged: Option<bool>,
    pub judge_reason: Option<String>,
    /// 本次运行的 token 结构（估算）。
    pub token_breakdown: TokenBreakdown,
}

/// 一条用例的一次运行指标。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RunMetrics {
    pub genome_id: String,
    pub case_id: String,
    pub tier: String,
    pub trial: usize,
    pub pass: bool,
    pub success: bool,
    pub answer_accuracy: f64,
    pub tool_accuracy: f64,
    pub chain_score: f64,
    pub latency_ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub cost_usd: Option<f64>,
    pub steps: usize,
    pub tools_called: Vec<String>,
    pub error: Option<String>,
    /// 实际最终回答（用于事后诊断 Judge）。
    #[serde(default)]
    pub actual_output: String,
    /// Judge 给出的判定理由。
    #[serde(default)]
    pub judge_reason: Option<String>,
    /// token 结构（估算）。
    #[serde(default)]
    pub token_breakdown: TokenBreakdown,
}

/// 一条用例的聚合（k 次运行）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CaseAggregate {
    pub case_id: String,
    pub tier: String,
    pub trials: usize,
    pub passes: usize,
    pub pass_at_1: f64,
    /// 真正的 pass^k：k 次全对才为 1。
    pub pass_k: f64,
    pub answer_accuracy: f64,
    pub tool_accuracy: f64,
    pub chain_score: f64,
    pub mean_latency_ms: u64,
    pub mean_total_tokens: u64,
    /// 该用例实际调用过的工具（多次试验的并集，去重、排序）。
    pub tools_called: Vec<String>,
    /// 多次试验都调用过的工具（交集）。缺失工具判定用它：
    /// “某次跳过了”也算缺失，否则提示词候选不会覆盖偶发跳过。
    pub tools_called_all: Vec<String>,
}

/// 一个基因组在全部用例上的聚合指标。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AggregateMetrics {
    pub genome_id: String,
    pub trials: usize,
    pub case_count: usize,
    pub answer_accuracy: f64,
    pub tool_accuracy: f64,
    pub chain_score: f64,
    pub pass_rate: f64,
    pub pass_k_rate: f64,
    /// 只统计 tier == regression 的 pass^k 均值。
    pub regression_pass_k: f64,
    pub latency_p50_ms: u64,
    pub latency_p95_ms: u64,
    pub mean_total_tokens: u64,
    pub mean_cost_usd: Option<f64>,
    /// 平均每次运行的 token 结构（估算）。
    #[serde(default)]
    pub token_breakdown: TokenBreakdown,
    pub per_case: Vec<CaseAggregate>,
}

impl AggregateMetrics {
    /// 综合"能力"分数：回答准确率优先，工具与链路次之。
    pub fn quality_score(&self) -> f64 {
        self.answer_accuracy * 0.6 + self.tool_accuracy * 0.25 + self.chain_score * 0.15
    }

    /// 是否 Pareto 支配 `other`。
    ///
    /// 目标：回答/工具/链路越大越好，延迟/token/成本越小越好。
    /// 成本只有双方都有值时才参与比较。
    pub fn dominates(&self, other: &Self) -> bool {
        let ge = |a: f64, b: f64| a + 1e-9 >= b;
        let le = |a: f64, b: f64| a <= b;
        let better_or_equal = ge(self.answer_accuracy, other.answer_accuracy)
            && ge(self.tool_accuracy, other.tool_accuracy)
            && ge(self.chain_score, other.chain_score)
            && le(self.latency_p95_ms as f64, other.latency_p95_ms as f64)
            && le(
                self.mean_total_tokens as f64,
                other.mean_total_tokens as f64,
            )
            && match (self.mean_cost_usd, other.mean_cost_usd) {
                (Some(a), Some(b)) => le(a, b),
                _ => true,
            };
        let strictly_better = self.answer_accuracy > other.answer_accuracy + 1e-9
            || self.tool_accuracy > other.tool_accuracy + 1e-9
            || self.chain_score > other.chain_score + 1e-9
            || self.latency_p95_ms < other.latency_p95_ms
            || self.mean_total_tokens < other.mean_total_tokens
            || matches!(
                (self.mean_cost_usd, other.mean_cost_usd),
                (Some(a), Some(b)) if a < b - 1e-9
            );
        better_or_equal && strictly_better
    }
}
