//! 改进层（Improvement Layer）：RSI 循环的编排。
//!
//! # 它在整体架构里的位置
//!
//! ```text
//!   ┌────────────────────────────────────────────────────────┐
//!   │  src/improve/     ← 改进循环（Proposal→Feedback→Optimize）│
//!   │      ▲            ★ 站在采集层**上层**（消费者）           │
//!   │      │                                                │
//!   │  src/eval/        ← 采集层：Transcript / Outcome（只记录） │
//!   │      ▲                                                │
//!   │  src/agent/       ← 编排层（零 opentelemetry 依赖）       │
//!   └────────────────────────────────────────────────────────┘
//! ```
//!
//! # 依赖方向为什么是这样
//!
//! `src/improve/` 是 [`crate::eval`] 的**消费者**，不是它的依赖。
//! 采集层保持"薄而稳定"是本项目已有的设计意图——评判侧的智能可以
//! 随时替换而不动业务代码。如果改进层自己往 span 里塞东西、
//! 自己埋点，就会出现**两套轨迹口径**，改进前后的 trace 无法对比，
//! 于是"改进到底有没有用"这个问题就永远无法回答。
//!
//! 所以本模块：
//!
//! - **不依赖** `opentelemetry`；
//! - **不自己**产生 Transcript / Outcome，只消费已有的 JSONL 与快照；
//! - **不重新实现**评测指标——判定交给现有的 `eval/` 门禁。
//!
//! # 与 Agent 层的关系
//!
//! `src/agent/` 是库层，不打印、不做应用组装。改进循环是**应用层编排**，
//! 因此改进循环的入口在 `src/app/`（见 [`crate::app::improve_runner`]），
//! 本模块只提供"可编辑目标 + 状态仓库 + 提示词读写"这些**纯能力**。
//!
//! # 子模块
//!
//! ```text
//!   improve/
//!   ├── mod.rs          ── 模块入口与总览
//!   ├── target.rs       ── 可编辑目标 τ 的抽象与候选校验
//!   ├── store.rs        ── 改进状态仓库（版本 + provenance + 证据）
//!   ├── prompt_store.rs ── 提示词目标（τ1）的磁盘读写
//!   ├── evidence.rs     ── 证据层：失败案例 → 可引用的证据
//!   ├── proposal.rs     ── Proposal 阶段：LLM 生成候选
//!   ├── feedback.rs     ── Feedback 阶段：调用判定器收集结论
//!   └── cycle.rs        ── 三阶段编排（Proposal→Feedback→Optimization）
//! ```
//!
//! # 当前进度
//!
//! | 阶段 | 状态 |
//! |------|------|
//! | 可编辑目标（τ） | ✅ 提示词（τ1） |
//! | 状态继承载体 | ✅ `ImprovementStore` |
//! | Proposal 生成 | ✅ `ProposalGenerator` |
//! | Feedback 编排 | ✅ `FeedbackRunner` + `eval/feedback_gate.py` |
//! | Optimization 决策 | 🟡 `promote` / `rollback_to` 已就绪；**promotion 门槛**待实现 |
//!
//! # 三条硬规则
//!
//! 1. **没有证据就没有提案**——`ProposalGenerator::propose` 直接拒绝。
//! 2. **提案必须带证据**——`target::validate` 强制，且拒绝幻觉引用。
//! 3. **只有通过评估才生效**——`promote` 只在评估通过时调用。
//!
//! 这三条构成 RSI 的核心安全边界：改进循环**不可能**在没有依据的
//! 情况下改变系统行为。

pub mod cycle;
pub mod evidence;
pub mod feedback;
pub mod gate;
pub mod meta;
pub mod meta_cycle;
pub mod meta_store;
pub mod prompt_store;
pub mod proposal;
pub mod replay;
pub mod store;
pub mod target;

pub use cycle::{ImprovementCycle, ImprovementError, ImprovementOutcome};
pub use evidence::{
    DEFAULT_IMPROVEMENT_TIERS, Evidence, EvidenceKind, EvidenceSource, EvidenceToolCall,
    filter_by_tier, load_all_evidence, load_evidence_file, zephyr_evidence_source,
};
pub use feedback::{FeedbackError, FeedbackResult, FeedbackRunner};
pub use gate::{CaseOutcome, GateError, PromotionDecision, PromotionGate};
pub use meta::{
    DEFAULT_BUDGET_ROUNDS, DEFAULT_PROPOSAL_PROMPT, MetaTarget, MetaTargetKind, parse_budget,
};
pub use meta_cycle::{MetaCycle, MetaOutcome, ProposalQuality};
pub use meta_store::{MetaActiveVersion, MetaProposalRecord, MetaStore};
pub use prompt_store::{PromptStore, resolve_prompts};
pub use proposal::{ProposalError, ProposalGenerator};
pub use replay::{ReplayResult, ReplayRunner, replay_to_evidence};
pub use store::{ActiveVersion, EvaluationRecord, ImprovementStore, ProposalRecord, Verdict};
pub use target::{
    Candidate, EditableTarget, TargetContents, TargetKind, ValidationError, validate,
};
