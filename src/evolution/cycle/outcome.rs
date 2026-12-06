//! 循环结果的结构：最终结论、逐候选结论、提升审计。

use crate::evolution::{
    candidate::Dimension, gate::Decision, genome::Genome, metrics::AggregateMetrics,
};

/// 一次候选评估的结论。
///
/// 一行 = 一个候选的一次结论。**候选的证据来自回放**（用候选提示词
/// 真跑一遍），不是从历史轨迹里推断出来的。
#[derive(Clone, Debug)]
pub struct CandidateOutcome {
    /// 第几代（候选代数是全局单调的）。
    pub generation: usize,
    /// 候选改的是哪一维。
    pub dimension: Dimension,
    /// 候选基因组 id。
    pub genome_id: String,
    /// 为什么这么改（人类可读的说明）。
    pub rationale: String,
    /// 候选的实测指标。
    pub metrics: AggregateMetrics,
    /// 门槛判定结论。
    pub decision: Decision,
}

/// 提升审计信息。
///
/// 在**选中**候选那一刻抓取——此时还知道基线质量与判定理由。
/// 提升后再抓就只剩「变了」，不知道「为什么变」。
#[derive(Clone, Debug)]
pub struct PromotionAudit {
    /// 改的是哪一维。
    pub dimension: String,
    /// 为什么这么改。
    pub rationale: String,
    /// 门槛给出的判定理由。
    pub decision_reason: String,
    /// 提升前的质量分。
    pub quality_before: f64,
    /// 提升后的质量分。
    pub quality_after: f64,
}

/// 一轮进化的总结论。
#[derive(Clone, Debug)]
pub struct CycleOutcome {
    /// 基线（原始生效版本）的指标。
    pub baseline: AggregateMetrics,
    /// 每个候选的结论。
    pub candidates: Vec<CandidateOutcome>,
    /// 最终被接受的基因组；`None` 表示没有候选通过门槛。
    pub promoted: Option<Genome>,
    /// 实际跑了多少代（每代接受了一个候选）。
    pub generations_run: usize,
    /// 自动回滚到的父版本 id；`None` 表示没有回滚。
    pub rolled_back: Option<String>,
    /// 本轮消耗的 token。
    pub tokens_spent: u64,
    /// 本轮的 token 预算上限；`None` 表示不限。
    pub token_budget: Option<u64>,
    /// 因预算触顶而**未被评估**的候选数。
    pub candidates_skipped: usize,
    /// 本轮被淘汰的进化规则（用户要看到进化在「清理」）。
    pub hints_forgotten: Vec<String>,
    /// 可见用例数（提案者能看到的）。
    pub visible_cases: usize,
    /// 隐藏用例数（提案者看不到但仍参与判定）。
    pub holdout_cases: usize,
}
