//! 多维指标：工具准确率、链路质量、回答准确率、延迟、token、成本。
//!
//! 指标计算只做**纯函数**，不调用 LLM。回答准确率优先使用 Judge 结果；
//! 没有 Judge 时退化为终态断言 / 运行是否成功。

mod aggregate;
mod answer;
mod chain;
mod evaluate;
mod model;
mod paired;
mod tools;

#[cfg(test)]
mod tests;

pub use aggregate::{aggregate, pareto_best};
pub use answer::answer_accuracy;
pub use chain::chain_score;
pub use evaluate::evaluate_case;
pub use model::{AggregateMetrics, CaseAggregate, RunMetrics, RunOutcome, ToolCall};
pub use paired::paired_passes;
pub use tools::{argument_matches, tool_accuracy};
