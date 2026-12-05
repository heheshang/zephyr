//! 多目标门槛：回答准确率优先，工具/链路/延迟/token/成本作为约束。
//!
//! 全自动进化意味着门槛必须**保守**：任何硬指标退化都直接拒绝，
//! 只有"更好且没有明显变差"才接受。样本不足时明确返回
//! `NeedsMoreEvidence`，不拿噪音改系统。

use serde::{Deserialize, Serialize};

use super::metrics::{AggregateMetrics, CaseAggregate, paired_passes};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Decision {
    Accept { reason: String },
    Reject { reason: String },
    NeedsMoreEvidence { reason: String },
}

impl Decision {
    pub fn is_accept(&self) -> bool {
        matches!(self, Self::Accept { .. })
    }

    /// 是否是**明确拒绝**（区别于「证据不足」）。
    ///
    /// 遗忘机制只对明确拒绝生效：`needs_more_evidence` 是「还不知道」，
    /// 不是「已知有害」。LLM 有采样随机性，同一条规则可能这次没生效、
    /// 下次生效——按「证据不足」就删，会把还在起作用的东西删掉。
    pub fn is_reject(&self) -> bool {
        matches!(self, Self::Reject { .. })
    }

    /// 三档结论的短标签，用于把「拒绝」与「证据不足」区分开。
    ///
    /// 这两档**必须**在界面上可区分：
    /// 「候选变好了但证据不足」与「候选没变好」是两种完全不同的下一步——
    /// 前者该去攒更多证据，后者该放弃这条线索。混成一句
    /// 「不比基线更好」会把两者都记成"没进展"，改进循环就不知道往哪走。
    pub fn verdict_label(&self) -> &'static str {
        match self {
            Self::Accept { .. } => "[通过]",
            Self::Reject { .. } => "[拒绝]",
            Self::NeedsMoreEvidence { .. } => "[证据不足]",
        }
    }

    pub fn reason(&self) -> &str {
        match self {
            Self::Accept { reason }
            | Self::Reject { reason }
            | Self::NeedsMoreEvidence { reason } => reason,
        }
    }
}

/// 判定候选是否优于基线（不要求特定用例改善）。
pub fn decide(
    baseline: &AggregateMetrics,
    candidate: &AggregateMetrics,
    min_trials: usize,
) -> Decision {
    decide_with_targets(baseline, candidate, min_trials, &[])
}

/// 判定候选在**隐藏测试集**上是否没有劣化。
///
/// # 为什么需要
///
/// 提案者与门槛用同一批用例时，「针对这批用例过拟合」和「真的变好了」
/// 在指标上不可区分。隐藏测试集就是那批「提案者没见过的用例」。
///
/// 关键在于**只在 holdout 上单独判**：一个「可见集大胜、holdout 完败」的候选
/// 会被总体提升掩盖（可见集占 80%）。
/// 所以这里是**硬否决**——holdout 劣化即拒绝，不看其它指标。
///
/// # 为什么不要求 holdout 改善
///
/// holdout 的作用是**检验**「这条规则是不是只对可见集有效」，
/// 不是提供额外信息。要求 holdout 也改善会让门槛过严：
/// 样本只有 1 条时，改善与否几乎全是噪声。
/// 所以口径是「**不得劣化**」——能挡住「过拟合型候选」就够了。
pub fn decide_holdout(
    baseline: &AggregateMetrics,
    candidate: &AggregateMetrics,
    holdout_ids: &std::collections::BTreeSet<String>,
) -> Option<Decision> {
    if holdout_ids.is_empty() {
        return None;
    }

    let score = |metrics: &AggregateMetrics| -> Option<f64> {
        let cases: Vec<&CaseAggregate> = metrics
            .per_case
            .iter()
            .filter(|case| holdout_ids.contains(&case.case_id))
            .collect();
        if cases.is_empty() {
            return None;
        }
        Some(
            cases
                .iter()
                .map(|case| {
                    case.answer_accuracy * 0.6 + case.tool_accuracy * 0.25 + case.chain_score * 0.15
                })
                .sum::<f64>()
                / cases.len() as f64,
        )
    };

    let (Some(baseline_score), Some(candidate_score)) = (score(baseline), score(candidate)) else {
        // holdout 用例没有评估数据 → 无法判定。
        //
        // 这里**不拒绝**：数据缺失与「已判定劣化」是两回事。
        // 拒绝会把「评估没覆盖到 holdout」误报成「候选过拟合」。
        return None;
    };

    if candidate_score + 0.01 < baseline_score {
        return Some(Decision::Reject {
            reason: format!(
                "隐藏测试集劣化：{:.3} -> {:.3}（提案者看不到这批用例）",
                baseline_score, candidate_score
            ),
        });
    }
    None
}

/// 判定候选是否优于基线，并要求指定目标用例至少有改善。
///
/// `required_cases` 通常来自本轮触发的**失败证据**（全部 tier 的
/// `pass_k < 1.0` 用例，按课程顺序）。候选必须让这些用例的
/// **pass^k** 高于基线，否则拒绝。
/// 这防止"靠其他用例的提升通过门槛，但目标问题没修"的假进化。
///
/// ⚠️ **用 `pass_k` 而不是 `pass_at_1`**：
/// 一条用例 3 次里对 2 次时，`pass_at_1 = 0.67`（看起来「还行」），
/// 但 `pass_k = 0`（**时好时坏**）。
/// 提案证据层（`candidate.rs`）用 `pass_k < 1.0` 判定它失败、要改进它；
/// 门槛若用 `pass_at_1` 比较，候选把比例从 0.67 提到 0.75 就能过，
/// 而它**依然不稳定**——「提案认为要修」与「门槛认为修好了」之间留了空隙。
///
/// 口径与层内其它地方一致（课程排序用 `1 - pass_k`、
/// 提案证据用 `pass_k < 1.0`、`pass_k_rate` 用 `mean(pass_k)`）。
///
/// ⚠️ **目标用例必须从 `pass_k == 0` 变成 `pass_k > 0`**——
/// 也就是 k 次全对才算修好。这比 `pass_at_1` 严格得多，是**故意的**：
/// 门槛偏严是安全的方向（少提升几个候选，但不会变坏），
/// 偏松则用噪音改系统，循环变成随机游走。
/// 代价是「更稳定但仍不稳定」的候选（`0/3 → 2/3`）会被拒——
/// 这也**是有意的**：「更稳定」不等于「修好了」，
/// 用户看到的仍是「时好时坏」。
///
/// 设计文档：[`docs/design/evolution-target-alignment.md`](../../docs/design/evolution-target-alignment.md)。
pub fn decide_with_targets(
    baseline: &AggregateMetrics,
    candidate: &AggregateMetrics,
    min_trials: usize,
    required_cases: &[String],
) -> Decision {
    if candidate.case_count < 2 || candidate.trials < min_trials {
        return Decision::NeedsMoreEvidence {
            reason: format!(
                "样本不足：cases={} trials={}（要求 cases>=2, trials>={min_trials}）",
                candidate.case_count, candidate.trials
            ),
        };
    }

    for case_id in required_cases {
        let baseline_case = baseline
            .per_case
            .iter()
            .find(|case| &case.case_id == case_id);
        let candidate_case = candidate
            .per_case
            .iter()
            .find(|case| &case.case_id == case_id);
        let (Some(baseline_case), Some(candidate_case)) = (baseline_case, candidate_case) else {
            return Decision::Reject {
                reason: format!("目标用例 '{case_id}' 缺少评估数据"),
            };
        };
        // ⚠️ 门槛逐条检查目标用例，**第一个未改善的就是拒绝原因**。
        // 所以目标清单的顺序有诊断价值——它按课程顺序排（回归优先），
        // 报出来的第一条就是最该修的那条。
        if candidate_case.pass_k <= baseline_case.pass_k {
            return Decision::Reject {
                reason: format!(
                    "目标用例 '{case_id}' 未改善：pass^k {:.3} -> {:.3}（需 k 次全对才算修好）",
                    baseline_case.pass_k, candidate_case.pass_k
                ),
            };
        }
    }

    if candidate.regression_pass_k + 0.01 < baseline.regression_pass_k {
        return Decision::Reject {
            reason: format!(
                "回归集 pass^k 下降：{} -> {}",
                baseline.regression_pass_k, candidate.regression_pass_k
            ),
        };
    }
    if candidate.answer_accuracy + 0.02 < baseline.answer_accuracy {
        return Decision::Reject {
            reason: format!(
                "回答准确率下降：{:.3} -> {:.3}",
                baseline.answer_accuracy, candidate.answer_accuracy
            ),
        };
    }
    if candidate.tool_accuracy + 0.02 < baseline.tool_accuracy {
        return Decision::Reject {
            reason: format!(
                "工具准确率下降：{:.3} -> {:.3}",
                baseline.tool_accuracy, candidate.tool_accuracy
            ),
        };
    }
    if candidate.chain_score + 0.05 < baseline.chain_score {
        return Decision::Reject {
            reason: format!(
                "工具链路质量下降：{:.3} -> {:.3}",
                baseline.chain_score, candidate.chain_score
            ),
        };
    }
    if baseline.latency_p50_ms > 0
        && candidate.latency_p50_ms > baseline.latency_p50_ms.saturating_mul(15) / 10 + 250
    {
        return Decision::Reject {
            reason: format!(
                "中位延迟超出预算：{}ms -> {}ms",
                baseline.latency_p50_ms, candidate.latency_p50_ms
            ),
        };
    }
    // p95 只保留一个绝对异常上限，避免一次网络卡死拖垮整个候选。
    if candidate.latency_p95_ms > 60_000 {
        return Decision::Reject {
            reason: format!("p95 延迟超过 60s：{}ms", candidate.latency_p95_ms),
        };
    }
    if baseline.mean_total_tokens > 0
        && candidate.mean_total_tokens > baseline.mean_total_tokens.saturating_mul(13) / 10
    {
        return Decision::Reject {
            reason: format!(
                "token 使用量超出预算：{} -> {}",
                baseline.mean_total_tokens, candidate.mean_total_tokens
            ),
        };
    }
    if let (Some(base_cost), Some(candidate_cost)) =
        (baseline.mean_cost_usd, candidate.mean_cost_usd)
        && candidate_cost > base_cost * 1.30
    {
        return Decision::Reject {
            reason: format!("成本超出预算：${base_cost:.4} -> ${candidate_cost:.4}"),
        };
    }

    let baseline_passes = paired_passes(baseline);
    let candidate_passes = paired_passes(candidate);
    let mut improved = 0usize;
    let mut regressed = 0usize;
    for (case_id, baseline_pass) in &baseline_passes {
        let Some(candidate_pass) = candidate_passes.get(case_id) else {
            continue;
        };
        match (*baseline_pass, *candidate_pass) {
            (false, true) => improved += 1,
            (true, false) => regressed += 1,
            _ => {}
        }
    }
    let p_value = mcnemar_exact(regressed, improved);

    // ---- 与 `eval/promotion_gate.py` 同源的三档判定 ----
    //
    // 这里的分档必须与 Python 侧**逐条对应**，否则会出现
    // 「进化说通过、CI 说失败」或反过来的情况。
    //
    // | 情形                    | 结论                 |
    // |-------------------------|----------------------|
    // | 有退化                  | reject（证据充分，确实更差） |
    // | 无修复（持平）           | reject（持平不算改进） |
    // | 有修复但配对检验不显著    | needs_more_evidence（**证据不足**） |
    // | 有修复且配对检验显著      | accept（证据充分，确实更好） |
    //
    // 第三档是**「样本不足必须单列」**的直接后果：
    // 当成「通过」→ 用噪音改系统，循环变成随机游走；
    // 当成「拒绝」→ 证据永远攒不够，循环永远不前进。
    // 正确做法是明确承认「不知道」，然后去攒更多证据。

    // 有退化 → 拒绝：候选引入了新的不稳定，不管它修了多少。
    // 修复可以回退，退化会直接影响用户。
    if regressed > 0 {
        return Decision::Reject {
            reason: format!(
                "候选引入 {regressed} 条退化用例（基线全对但候选不全对）：修复 {improved} 条"
            ),
        };
    }

    // 延迟收益用中位数判定：p95 在小样本下几乎等于最大值，一次网络抖动
    // 就能让“无效果”的候选看起来快了 70%。p95 只作为上限守卫。
    //
    // 这一档必须在「无修复 → 拒绝」**之前**：
    // 成本/延迟是**独立的改进轴**——通过数一条没变但延迟降了 30%，
    // 同样是变好了。Python 侧只判定通过数（没有成本维度），
    // 但 Rust 侧有成本维度，两边都保留各自的轴。
    let latency_gain =
        1.0 - candidate.latency_p50_ms as f64 / baseline.latency_p50_ms.max(1) as f64;
    let token_gain =
        1.0 - candidate.mean_total_tokens as f64 / baseline.mean_total_tokens.max(1) as f64;
    let cost_gain = match (baseline.mean_cost_usd, candidate.mean_cost_usd) {
        (Some(base), Some(candidate)) if base > 0.0 => 1.0 - candidate / base,
        _ => 0.0,
    };
    if latency_gain > 0.20 || token_gain > 0.20 || cost_gain > 0.20 {
        return Decision::Accept {
            reason: format!(
                "成本指标改善且无硬指标退化：中位延迟改善 {:.0}%，token 改善 {:.0}%，成本改善 {:.0}%",
                latency_gain * 100.0,
                token_gain * 100.0,
                cost_gain * 100.0
            ),
        };
    }

    // 无修复 → 拒绝：「不比原来差」不等于「更好」，持平不算改进。
    if improved == 0 {
        return Decision::Reject {
            reason: format!(
                "候选未带来改进：修复 0 条（基线质量 {:.3}，候选 {:.3}），持平不算改进",
                baseline.quality_score(),
                candidate.quality_score()
            ),
        };
    }

    if p_value < 0.05 {
        return Decision::Accept {
            reason: format!(
                "回答/工具通过数显著提升：修复 {improved}，退化 {regressed}，McNemar p={p_value:.4}"
            ),
        };
    }

    if candidate.tool_accuracy > baseline.tool_accuracy + 0.05
        || candidate.chain_score > baseline.chain_score + 0.05
    {
        return Decision::Accept {
            reason: format!(
                "工具/链路指标提升：工具 {:.3} -> {:.3}，链路 {:.3} -> {:.3}",
                baseline.tool_accuracy,
                candidate.tool_accuracy,
                baseline.chain_score,
                candidate.chain_score
            ),
        };
    }

    // 有修复、有退化 0，但配对检验不显著 → **证据不足**，不是「没变好」。
    //
    // 这一档必须与上面两条区分开：候选确实修好了东西，只是修复数量
    // 还不足以与运气区分。报成 reject 会让「变好了」被记成「没变好」，
    // 下一步就不知道该去攒证据还是该放弃这条线索。
    Decision::NeedsMoreEvidence {
        reason: format!(
            "候选修复了 {improved} 条用例，但配对检验未达显著（p={p_value:.3} ≥ 0.05）——\
             修复数量太少，还可能是运气；需要更多证据才能确认",
            p_value = p_value
        ),
    }
}

/// 自动回滚判定：当前生效版本相对父版本是否显著退化。
///
/// 只在样本口径一致（case_count / trials 相同）时比较；阈值刻意保守，
/// 避免小样本波动触发回滚。
pub fn should_rollback(parent: Option<&AggregateMetrics>, active: &AggregateMetrics) -> bool {
    let Some(parent) = parent else {
        return false;
    };
    if parent.case_count != active.case_count || parent.trials != active.trials {
        return false;
    }
    let regressed_regression = active.regression_pass_k + 0.20 < parent.regression_pass_k;
    let regressed_answer = active.answer_accuracy + 0.15 < parent.answer_accuracy;
    let regressed_tool = active.tool_accuracy + 0.15 < parent.tool_accuracy;
    regressed_regression || regressed_answer || regressed_tool
}

/// 精确 McNemar 检验（双侧）。
pub fn mcnemar_exact(b: usize, c: usize) -> f64 {
    let n = b + c;
    if n == 0 {
        return 1.0;
    }
    let k = b.min(c);
    let mut tail = 0.0;
    for i in 0..=k {
        tail += choose(n, i) * 0.5f64.powi(n as i32);
    }
    (2.0 * tail).min(1.0)
}

fn choose(n: usize, k: usize) -> f64 {
    let k = k.min(n - k);
    let mut result = 1.0;
    for i in 0..k {
        result *= (n - i) as f64 / (i + 1) as f64;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evolution::metrics::{AggregateMetrics, CaseAggregate};

    fn metrics(genome_id: &str, pass: f64) -> AggregateMetrics {
        AggregateMetrics {
            genome_id: genome_id.to_owned(),
            trials: 3,
            case_count: 2,
            answer_accuracy: pass,
            tool_accuracy: pass,
            chain_score: pass,
            pass_rate: pass,
            pass_k_rate: pass,
            regression_pass_k: pass,
            latency_p50_ms: 100,
            latency_p95_ms: 200,
            mean_total_tokens: 1000,
            mean_cost_usd: None,
            token_breakdown: Default::default(),
            per_case: vec![
                CaseAggregate {
                    case_id: "c1".to_owned(),
                    tier: "regression".to_owned(),
                    trials: 3,
                    passes: if pass > 0.5 { 3 } else { 0 },
                    pass_at_1: pass,
                    pass_k: if pass > 0.5 { 1.0 } else { 0.0 },
                    answer_accuracy: pass,
                    tool_accuracy: pass,
                    chain_score: pass,
                    mean_latency_ms: 100,
                    mean_total_tokens: 1000,
                    tools_called: Vec::new(),
                    tools_called_all: Vec::new(),
                },
                CaseAggregate {
                    case_id: "c2".to_owned(),
                    tier: "regression".to_owned(),
                    trials: 3,
                    passes: if pass > 0.5 { 3 } else { 0 },
                    pass_at_1: pass,
                    pass_k: if pass > 0.5 { 1.0 } else { 0.0 },
                    answer_accuracy: pass,
                    tool_accuracy: pass,
                    chain_score: pass,
                    mean_latency_ms: 100,
                    mean_total_tokens: 1000,
                    tools_called: Vec::new(),
                    tools_called_all: Vec::new(),
                },
            ],
        }
    }

    #[test]
    fn mcnemar_is_one_when_there_are_no_discordant_pairs() {
        assert_eq!(mcnemar_exact(0, 0), 1.0);
    }

    /// 构造一组「每条用例是否可靠（全对）」可控的指标。
    ///
    /// `reliable` 给出每条用例在基线/候选里的可靠性标记，
    /// 用来精确控制 McNemar 的「修复 / 退化」配对数。
    fn metrics_with_reliability(
        genome_id: &str,
        reliable: &[bool],
        answer: f64,
    ) -> AggregateMetrics {
        let per_case = reliable
            .iter()
            .enumerate()
            .map(|(index, ok)| CaseAggregate {
                case_id: format!("c{index}"),
                tier: "regression".to_owned(),
                trials: 3,
                passes: if *ok { 3 } else { 0 },
                pass_at_1: if *ok { 1.0 } else { 0.0 },
                pass_k: if *ok { 1.0 } else { 0.0 },
                answer_accuracy: answer,
                tool_accuracy: answer,
                chain_score: answer,
                mean_latency_ms: 100,
                mean_total_tokens: 1000,
                tools_called: Vec::new(),
                tools_called_all: Vec::new(),
            })
            .collect::<Vec<_>>();
        let pass = reliable.iter().filter(|ok| **ok).count() as f64 / reliable.len() as f64;
        AggregateMetrics {
            genome_id: genome_id.to_owned(),
            trials: 3,
            case_count: reliable.len(),
            answer_accuracy: answer,
            tool_accuracy: answer,
            chain_score: answer,
            pass_rate: pass,
            pass_k_rate: pass,
            regression_pass_k: pass,
            latency_p50_ms: 100,
            latency_p95_ms: 200,
            mean_total_tokens: 1000,
            mean_cost_usd: None,
            token_breakdown: Default::default(),
            per_case,
        }
    }

    #[test]
    fn a_candidate_that_regresses_a_case_is_rejected() {
        // 基线可靠、候选不可靠 → 退化 → 拒绝（证据充分，确实更差）。
        let baseline = metrics_with_reliability("base", &[true, true], 1.0);
        let candidate = metrics_with_reliability("cand", &[true, false], 1.0);
        let decision = decide(&baseline, &candidate, 3);
        assert!(
            matches!(decision, Decision::Reject { .. }),
            "有退化必须拒绝，实际：{}",
            decision.reason()
        );
    }

    #[test]
    fn a_flat_candidate_is_rejected_because_holding_even_is_not_improvement() {
        // 两条都可靠、候选一条都没修 → 持平 → 拒绝。
        let baseline = metrics_with_reliability("base", &[true, true], 1.0);
        let candidate = metrics_with_reliability("cand", &[true, true], 1.0);
        let decision = decide(&baseline, &candidate, 3);
        assert!(
            matches!(decision, Decision::Reject { .. }),
            "持平必须拒绝，实际：{}",
            decision.reason()
        );
        assert!(
            decision.reason().contains("持平不算改进"),
            "理由必须说清是「持平」而不是「更差」：{}",
            decision.reason()
        );
    }

    #[test]
    fn an_improvement_without_significance_needs_more_evidence() {
        // 关键一档：候选修好了 1 条用例，但 McNemar 不显著（p=1.000）。
        //
        // 这**不是**「没变好」——它是「变好了但证据不足」。
        // 报成 reject 会让「有希望但样本不够」与「完全没进展」混在一起，
        // 改进循环就不知道该去攒证据还是该放弃这条线索。
        let baseline = metrics_with_reliability("base", &[false, true], 1.0);
        let candidate = metrics_with_reliability("cand", &[true, true], 1.0);
        let decision = decide(&baseline, &candidate, 3);
        assert!(
            matches!(decision, Decision::NeedsMoreEvidence { .. }),
            "修复但不显著必须是「证据不足」，实际：{}",
            decision.reason()
        );
    }

    #[test]
    fn a_significant_improvement_is_accepted() {
        // 修复 6 条 → McNemar p=0.031 < 0.05 → 通过。
        let baseline_reliable = [false, false, false, false, false, false, true, true];
        let candidate_reliable = [true, true, true, true, true, true, true, true];
        let baseline = metrics_with_reliability("base", &baseline_reliable, 1.0);
        let candidate = metrics_with_reliability("cand", &candidate_reliable, 1.0);
        let decision = decide(&baseline, &candidate, 3);
        assert!(
            decision.is_accept(),
            "显著提升必须通过，实际：{}",
            decision.reason()
        );
    }

    #[test]
    fn the_three_verdicts_have_distinguishable_labels() {
        // 「拒绝」与「证据不足」在界面上必须可区分——
        // 否则用户看到的都是「没通过」，无法判断该攒证据还是该放弃。
        assert_eq!(
            Decision::Accept {
                reason: String::new()
            }
            .verdict_label(),
            "[通过]"
        );
        assert_eq!(
            Decision::Reject {
                reason: String::new()
            }
            .verdict_label(),
            "[拒绝]"
        );
        assert_eq!(
            Decision::NeedsMoreEvidence {
                reason: String::new()
            }
            .verdict_label(),
            "[证据不足]"
        );
    }

    #[test]
    fn six_improved_and_zero_regressed_is_significant() {
        assert!(mcnemar_exact(0, 6) < 0.05);
    }

    #[test]
    fn a_target_case_must_improve_even_if_overall_metrics_do() {
        let baseline = metrics("base", 0.0);
        let mut candidate = metrics("cand", 0.0);
        // 只改善 c2，c1（目标）保持失败。
        let case = &mut candidate.per_case[1];
        case.passes = 3;
        case.pass_at_1 = 1.0;
        case.pass_k = 1.0;
        case.answer_accuracy = 1.0;
        case.tool_accuracy = 1.0;
        case.chain_score = 1.0;
        candidate.answer_accuracy = 0.5;
        candidate.tool_accuracy = 0.5;
        candidate.chain_score = 0.5;

        let decision = decide_with_targets(&baseline, &candidate, 3, &["c1".to_owned()]);
        assert!(
            decision.reason().contains("目标用例"),
            "目标用例未改善时必须拒绝：{}",
            decision.reason()
        );
    }

    #[test]
    fn an_improved_target_is_not_rejected_by_the_target_guard() {
        let baseline = metrics("base", 0.0);
        let candidate = metrics("cand", 1.0);
        let decision = decide_with_targets(&baseline, &candidate, 3, &["c1".to_owned()]);
        assert!(
            !decision.reason().contains("目标用例"),
            "目标用例已改善，不应被目标守卫拒绝：{}",
            decision.reason()
        );
    }

    #[test]
    fn a_p95_outlier_without_median_gain_is_not_accepted() {
        let mut baseline = metrics("base", 1.0);
        baseline.latency_p50_ms = 1_000;
        baseline.latency_p95_ms = 40_000;
        let mut candidate = metrics("cand", 1.0);
        candidate.latency_p50_ms = 900;
        candidate.latency_p95_ms = 9_000;

        let decision = decide(&baseline, &candidate, 3);
        assert!(
            matches!(decision, Decision::Reject { .. }),
            "p95 异常不能掩盖中位数没有改善：{}",
            decision.reason()
        );
    }

    #[test]
    fn a_median_latency_gain_is_accepted() {
        let mut baseline = metrics("base", 1.0);
        baseline.latency_p50_ms = 1_000;
        baseline.latency_p95_ms = 2_000;
        let mut candidate = metrics("cand", 1.0);
        candidate.latency_p50_ms = 700;
        candidate.latency_p95_ms = 1_800;

        let decision = decide(&baseline, &candidate, 3);
        assert!(
            decision.is_accept(),
            "中位延迟改善 30% 应接受：{}",
            decision.reason()
        );
    }

    #[test]
    fn median_latency_budget_is_fifteen_percent_plus_250ms() {
        let mut baseline = metrics("base", 1.0);
        baseline.latency_p50_ms = 1000;
        baseline.latency_p95_ms = 2000;
        let mut candidate = metrics("cand", 1.0);
        candidate.latency_p50_ms = 1700;
        candidate.latency_p95_ms = 2000;
        let decision = decide(&baseline, &candidate, 3);
        assert!(
            !decision.reason().contains("延迟"),
            "1700ms 在 1.5x + 250ms 预算内，不应因延迟拒绝：{}",
            decision.reason()
        );

        candidate.latency_p50_ms = 1800;
        let decision = decide(&baseline, &candidate, 3);
        assert!(
            decision.reason().contains("中位延迟"),
            "1800ms 超出预算，应因中位延迟拒绝：{}",
            decision.reason()
        );
    }

    #[test]
    fn rollback_triggers_only_on_matching_sample_shapes() {
        let parent = metrics("parent", 1.0);
        let mut active = metrics("active", 1.0);
        active.regression_pass_k = 0.5;
        assert!(should_rollback(Some(&parent), &active));

        active.case_count = 3;
        assert!(!should_rollback(Some(&parent), &active));
    }

    #[test]
    fn small_fluctuation_does_not_trigger_rollback() {
        let parent = metrics("parent", 1.0);
        let mut active = metrics("active", 1.0);
        active.tool_accuracy = 0.90;
        assert!(!should_rollback(Some(&parent), &active));
    }

    #[test]
    fn a_regression_is_rejected() {
        let baseline = metrics("base", 1.0);
        let candidate = metrics("cand", 0.0);
        assert!(matches!(
            decide(&baseline, &candidate, 3),
            Decision::Reject { .. }
        ));
    }

    /// 真实进化记录里的那次误判，完整地锁在这里。
    ///
    /// 场景（2026-12-04，第 10 轮）：
    ///
    /// - 确定性候选的 transfer 规则**修好了**目标用例
    ///   （`capability:reflect-before-calc` 0/1 → 1/1）；
    /// - 但回归用例 `regression:calculator-basic` 有一次失败，
    ///   失败理由是 Judge 因为出现了 `transfer_to_agent` 而判负——
    ///   而验收条件只要求「calculator 被调用一次」；
    /// - 于是回归 pass^k 3/3 → 2/3，候选被守卫挡下，**规则永远无法生效**。
    ///
    /// 这个测试锁住「Judge 修正后，候选能通过门槛」这条完整链路：
    /// 它同时覆盖目标守卫、回归守卫与工具指标接受分支。
    #[test]
    fn the_routing_tool_judge_fix_unblocks_the_target_fixing_candidate() {
        // 基线：capability 失败，三条回归全过。
        let mut baseline = metrics("genesis", 1.0);
        baseline.tool_accuracy = 0.875;
        baseline.chain_score = 0.812;
        baseline.per_case[0].tier = "capability".to_owned();
        baseline.per_case[0].passes = 0;
        baseline.per_case[0].pass_at_1 = 0.0;
        baseline.per_case[0].pass_k = 0.0;
        baseline.per_case[0].answer_accuracy = 0.5;
        baseline.per_case[0].tool_accuracy = 0.5;
        baseline.per_case[0].chain_score = 0.667;

        // 候选：capability 修好，回归在 Judge 修正后仍全过。
        let mut candidate = metrics("g1-prompt-fixed", 1.0);
        candidate.tool_accuracy = 1.0;
        candidate.chain_score = 0.917;
        candidate.per_case[0].tier = "capability".to_owned();
        candidate.per_case[0].passes = 3;
        candidate.per_case[0].pass_at_1 = 1.0;
        candidate.per_case[0].pass_k = 1.0;
        candidate.per_case[0].answer_accuracy = 1.0;
        candidate.per_case[0].tool_accuracy = 1.0;
        candidate.per_case[0].chain_score = 1.0;

        let decision = decide_with_targets(&baseline, &candidate, 3, &["c1".to_owned()]);

        assert!(
            decision.is_accept(),
            "修好目标用例且回归无退化的候选必须被接受：{}",
            decision.reason()
        );
    }

    /// 构造一条指定用例的指标（用于 holdout 判定）。
    fn metrics_with_case_quality(
        genome_id: &str,
        case_id: &str,
        quality: f64,
        visible_quality: f64,
    ) -> AggregateMetrics {
        let mut result = metrics(genome_id, visible_quality);
        result.per_case[0].case_id = case_id.to_owned();
        result.per_case[0].answer_accuracy = quality;
        result.per_case[0].tool_accuracy = quality;
        result.per_case[0].chain_score = quality;
        result.per_case[1].case_id = "visible".to_owned();
        result.per_case[1].answer_accuracy = visible_quality;
        result.per_case[1].tool_accuracy = visible_quality;
        result.per_case[1].chain_score = visible_quality;
        result
    }

    #[test]
    fn a_candidate_that_degrades_the_holdout_is_rejected() {
        // 「可见集大胜、隐藏集完败」是过拟合的典型形态。
        // 总体提升会被可见集（占 80%）掩盖，
        // 所以必须在 holdout 上**单独**判。
        let baseline = metrics_with_case_quality("base", "holdout-case", 0.8, 0.8);
        let candidate = metrics_with_case_quality("cand", "holdout-case", 0.2, 1.0);
        let holdout_ids = std::collections::BTreeSet::from(["holdout-case".to_owned()]);

        let decision = decide_holdout(&baseline, &candidate, &holdout_ids);

        let Some(Decision::Reject { reason }) = decision else {
            panic!("隐藏集劣化必须被拒绝，实际：{decision:?}");
        };
        assert!(
            reason.contains("隐藏测试集劣化"),
            "拒绝理由要指向隐藏集：{reason}"
        );
    }

    #[test]
    fn a_candidate_that_holds_the_holdout_is_not_rejected() {
        // holdout 的作用是**检验**「规则是不是只对可见集有效」，
        // 不是提供额外信息——所以口径是「不得劣化」，
        // 不要求 holdout 也改善（样本只有 1 条时改善与否几乎全是噪声）。
        let baseline = metrics_with_case_quality("base", "holdout-case", 0.8, 0.8);
        let candidate = metrics_with_case_quality("cand", "holdout-case", 0.9, 1.0);
        let holdout_ids = std::collections::BTreeSet::from(["holdout-case".to_owned()]);

        assert!(decide_holdout(&baseline, &candidate, &holdout_ids).is_none());
    }

    #[test]
    fn no_holdout_means_no_holdout_verdict() {
        // 切分关闭（比例 0）时，不该凭空造出判定。
        let baseline = metrics("base", 1.0);
        let candidate = metrics("cand", 0.0);
        assert!(decide_holdout(&baseline, &candidate, &Default::default()).is_none());
    }

    #[test]
    fn missing_holdout_data_is_not_treated_as_degradation() {
        // 数据缺失 ≠ 已判定劣化。
        // 拒绝会把「评估没覆盖到 holdout」误报成「候选过拟合」。
        let baseline = metrics("base", 1.0);
        let candidate = metrics("cand", 0.0);
        let holdout_ids = std::collections::BTreeSet::from(["not-evaluated".to_owned()]);

        assert!(decide_holdout(&baseline, &candidate, &holdout_ids).is_none());
    }
}
