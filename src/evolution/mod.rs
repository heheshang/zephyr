//! RSI 自我进化引擎。
//!
//! # 六维基因组
//!
//! ```text
//!   Genome
//!   ├── prompt          回答准确率
//!   ├── model           模型替换
//!   ├── max_steps       响应时间 / 步数
//!   ├── max_tokens      token 使用量
//!   ├── temperature     行为稳定性
//!   ├── enabled_tools   工具调用准确率
//!   └── tool_chain      工具调用链路
//! ```
//!
//! # 循环
//!
//! ```text
//!   证据（失败用例 / 指标退化）
//!        │
//!        ▼
//!   候选生成（六维）
//!        │
//!        ▼
//!   回放实验（同批用例、k 次、独立会话）
//!        │
//!        ▼
//!   多目标门槛（准确率优先 + 工具/链路/延迟/token 约束）
//!        │
//!        ├── accept  → LiveTree 热替换
//!        ├── reject
//!        └── needs_more_evidence
//! ```
//!
//! 引擎是 `src/eval/` 的上层消费者：只读取轨迹与用例，不自己埋点。

pub mod budget;
pub mod candidate;
pub mod case;
pub mod curriculum;
pub mod cycle;
pub mod experiment;
pub mod forgetting;
pub mod gate;
pub mod genome;
pub mod holdout;
pub mod isolation;
pub mod judge;
pub mod live;
pub mod meta;
pub mod metrics;
pub mod pricing;
pub mod proposal;
pub mod registry;
pub mod store;

pub use budget::TokenBudget;
pub use candidate::{Candidate, Dimension, generate_candidates};
pub use case::{EvolutionCase, load_cases, load_default_cases};
pub use curriculum::{FailureRates, case_order, failure_rates, order_curriculum};
pub use cycle::{CandidateOutcome, CycleOutcome, EvolutionCycle};
pub use experiment::{ExperimentConfig, evaluate_genome};
pub use forgetting::{ForgettingPolicy, RejectedHint};
pub use gate::decide_holdout;
pub use gate::{Decision, decide};
pub use genome::{AgentGenome, Genome};
pub use holdout::{CaseSplit, DEFAULT_HOLDOUT_RATIO, split_cases};
pub use isolation::{DANGEROUS_TOOLS, allowed_tools, fallback_allowed_tools, is_dangerous};
pub use live::{LiveSnapshot, LiveTree};
pub use meta::{MetaCycle, MetaOutcome, ProbeSummary};
pub use metrics::{AggregateMetrics, RunMetrics, aggregate, evaluate_case};
pub use pricing::{PriceBook, PriceEntry, PriceOrigin, resolve_prices};
pub use registry::{ModelSpec, load_registry};
pub use store::EvolutionStore;
