//! 多维指标：工具准确率、链路质量、回答准确率、延迟、token、成本。
//!
//! 指标计算只做**纯函数**，不调用 LLM。回答准确率优先使用 Judge 结果；
//! 没有 Judge 时退化为终态断言 / 运行是否成功。

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use crate::{eval::outcome::OutcomeSnapshot, execution::TokenBreakdown};

use super::case::EvolutionCase;
use crate::constant::{FINAL_ANSWER_TOOL_NAME, TRANSFER_TOOL_NAME};

/// 控制流工具不计入"工具调用链路"指标。
const CHAIN_IGNORED_TOOLS: &[&str] = &[TRANSFER_TOOL_NAME, FINAL_ANSWER_TOOL_NAME];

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

/// 从候选里选 Pareto 前沿中综合质量最高的一个。
pub fn pareto_best<'a>(candidates: &[&'a AggregateMetrics]) -> Option<&'a AggregateMetrics> {
    let front: Vec<&AggregateMetrics> = candidates
        .iter()
        .copied()
        .filter(|candidate| {
            !candidates
                .iter()
                .any(|other| !std::ptr::eq(*other, *candidate) && other.dominates(candidate))
        })
        .collect();
    front.into_iter().max_by(|a, b| {
        a.quality_score()
            .partial_cmp(&b.quality_score())
            .unwrap_or(std::cmp::Ordering::Equal)
    })
}

/// 给一次运行打分。
pub fn evaluate_case(
    genome_id: &str,
    case: &EvolutionCase,
    trial: usize,
    run: &RunOutcome,
) -> RunMetrics {
    let tool_accuracy = tool_accuracy(case, &run.tools_called);
    let chain_score = chain_score(case, &run.tools_called);
    let answer_accuracy = answer_accuracy(case, run);

    // 一条用例"通过"的判定：运行成功、工具基本正确、回答达标、链路不太差。
    let pass = run.success && tool_accuracy >= 0.8 && answer_accuracy >= 0.5 && chain_score >= 0.5;

    RunMetrics {
        genome_id: genome_id.to_owned(),
        case_id: case.case_id.clone(),
        tier: case.tier.clone(),
        trial,
        pass,
        success: run.success,
        answer_accuracy,
        tool_accuracy,
        chain_score,
        latency_ms: run.latency_ms,
        input_tokens: run.input_tokens,
        output_tokens: run.output_tokens,
        total_tokens: run.input_tokens + run.output_tokens,
        cost_usd: crate::eval::cost::estimate_from_env(run.input_tokens, run.output_tokens),
        steps: run.steps,
        tools_called: run
            .tools_called
            .iter()
            .map(|call| call.name.clone())
            .collect(),
        error: run.error.clone(),
        actual_output: run.output.clone(),
        judge_reason: run.judge_reason.clone(),
        token_breakdown: run.token_breakdown.clone(),
    }
}

/// 聚合多次运行。按 `case_id` 分组；每组的 `trials` 可能不同。
pub fn aggregate(genome_id: &str, runs: &[RunMetrics]) -> AggregateMetrics {
    let mut by_case: BTreeMap<&str, Vec<&RunMetrics>> = BTreeMap::new();
    for run in runs {
        by_case.entry(run.case_id.as_str()).or_default().push(run);
    }

    let mut per_case = Vec::new();
    for (case_id, case_runs) in &by_case {
        let trials = case_runs.len();
        let passes = case_runs.iter().filter(|run| run.pass).count();
        let mean = |values: Vec<f64>| {
            if values.is_empty() {
                0.0
            } else {
                values.iter().sum::<f64>() / values.len() as f64
            }
        };
        per_case.push(CaseAggregate {
            case_id: (*case_id).to_owned(),
            tier: case_runs[0].tier.clone(),
            trials,
            passes,
            pass_at_1: passes as f64 / trials as f64,
            pass_k: if passes == trials { 1.0 } else { 0.0 },
            answer_accuracy: mean(case_runs.iter().map(|r| r.answer_accuracy).collect()),
            tool_accuracy: mean(case_runs.iter().map(|r| r.tool_accuracy).collect()),
            chain_score: mean(case_runs.iter().map(|r| r.chain_score).collect()),
            mean_latency_ms: mean_u64(case_runs.iter().map(|r| r.latency_ms).collect()),
            mean_total_tokens: mean_u64(case_runs.iter().map(|r| r.total_tokens).collect()),
            tools_called: {
                let mut tools = case_runs
                    .iter()
                    .flat_map(|run| run.tools_called.iter().cloned())
                    .collect::<Vec<_>>();
                tools.sort();
                tools.dedup();
                tools
            },
            tools_called_all: {
                let mut intersection: Option<Vec<String>> = None;
                for run in case_runs {
                    let mut tools = run.tools_called.clone();
                    tools.sort();
                    tools.dedup();
                    intersection = Some(match intersection {
                        None => tools,
                        Some(previous) => previous
                            .into_iter()
                            .filter(|tool| tools.contains(tool))
                            .collect(),
                    });
                }
                intersection.unwrap_or_default()
            },
        });
    }

    let mean = |values: Vec<f64>| {
        if values.is_empty() {
            0.0
        } else {
            values.iter().sum::<f64>() / values.len() as f64
        }
    };
    let regression_pass = per_case
        .iter()
        .filter(|case| case.tier == "regression")
        .map(|case| case.pass_k)
        .collect::<Vec<_>>();

    let latencies = runs.iter().map(|run| run.latency_ms).collect::<Vec<_>>();
    let costs = runs
        .iter()
        .filter_map(|run| run.cost_usd)
        .collect::<Vec<_>>();

    let mut breakdown = TokenBreakdown::default();
    for run in runs {
        breakdown.merge(&run.token_breakdown);
    }
    let breakdown = breakdown.mean(runs.len() as u64);

    AggregateMetrics {
        genome_id: genome_id.to_owned(),
        trials: runs.len().checked_div(per_case.len().max(1)).unwrap_or(0),
        case_count: per_case.len(),
        answer_accuracy: mean(runs.iter().map(|run| run.answer_accuracy).collect()),
        tool_accuracy: mean(runs.iter().map(|run| run.tool_accuracy).collect()),
        chain_score: mean(runs.iter().map(|run| run.chain_score).collect()),
        pass_rate: mean(runs.iter().map(|run| run.pass as u8 as f64).collect()),
        pass_k_rate: mean(per_case.iter().map(|case| case.pass_k).collect()),
        regression_pass_k: mean(regression_pass),
        latency_p50_ms: percentile(&latencies, 0.50),
        latency_p95_ms: percentile(&latencies, 0.95),
        mean_total_tokens: mean_u64(runs.iter().map(|run| run.total_tokens).collect()),
        mean_cost_usd: if costs.is_empty() {
            None
        } else {
            Some(mean(costs))
        },
        token_breakdown: breakdown,
        per_case,
    }
}

fn mean_u64(values: Vec<u64>) -> u64 {
    if values.is_empty() {
        0
    } else {
        values.iter().sum::<u64>() / values.len() as u64
    }
}

fn percentile(values: &[u64], p: f64) -> u64 {
    if values.is_empty() {
        return 0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let index = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[index.min(sorted.len() - 1)]
}

/// 工具正确性：期望工具覆盖率 × 入参匹配度。
///
/// 不要求调用顺序——顺序由 `chain_score` 单独衡量。
pub fn tool_accuracy(case: &EvolutionCase, calls: &[ToolCall]) -> f64 {
    let expected = &case.expected_tools;
    if expected.is_empty() {
        return 1.0;
    }

    let actual: Vec<&str> = calls.iter().map(|call| call.name.as_str()).collect();
    let missing: Vec<&String> = expected
        .iter()
        .filter(|name| !actual.contains(&name.as_str()))
        .collect();
    let name_score = 1.0 - missing.len() as f64 / expected.len() as f64;

    let mut checked = 0usize;
    let mut issues = 0usize;
    for name in expected {
        let Some(declared) = case.expected_tool_arguments.get(name) else {
            continue;
        };
        let Some(call) = calls.iter().find(|call| &call.name == name) else {
            continue;
        };
        checked += 1;
        if let serde_json::Value::Object(declared) = declared {
            for (key, want) in declared {
                let got = call.arguments.get(key);
                if !argument_matches(got, want) {
                    issues += 1;
                }
            }
        }
    }
    let parameter_score = if checked == 0 {
        1.0
    } else {
        1.0 - issues as f64 / checked as f64
    };

    let mut score = name_score.min(parameter_score);
    if !missing.is_empty() && issues > 0 {
        score = score.min(0.0);
    }
    score.clamp(0.0, 1.0)
}

/// 判断一次工具调用的入参是否符合期望。
///
/// # 为什么自由文本不能按「完全相等」比
///
/// 真实进化记录里的 42 次失败说明了问题：`capability:multi-hop-retrieval`
/// 期望 `search_knowledge(query="向量索引 关键词召回")`，而 agent 实际传的是
/// `"向量索引构建方法 关键词召回技术"`——**语义更具体、答案完全正确**
/// （`answer_accuracy = 1.0`），却因为字符串不等被判 `tool_accuracy = 0.0`，
/// 于是这条用例从第 4 代起**永远过不了门槛**，进化被一条措辞差异锁死。
///
/// 自由文本（查询词、摘要）没有唯一正确答案，按完全相等判定等于
/// 要求 agent 逐字复述夹具——那是在测「记不记得原文」，不是「做没做对」。
///
/// 判定分两档：
///
/// - **结构化值**（数字、布尔、null、数组、对象）→ 仍然要求**完全相等**；
///   `{"first_number": 2}` 与 `{"first_number": 3}` 是不同的计算，不能放宽。
/// - **自由文本**（字符串）→ 要求**分词覆盖**：期望里的每个词都被实际
///   文本覆盖即算通过。实际文本可以更具体、可以有额外词，
///   但不能丢掉期望里的任何词。
///
/// 覆盖判定用**字符 bigram** 集合：中文没有空格分词，按空白切分会把
/// 整句当一个 token，期望串永远匹配不上。
pub fn argument_matches(got: Option<&serde_json::Value>, want: &serde_json::Value) -> bool {
    let Some(got) = got else {
        return false;
    };
    match (got, want) {
        // 结构化值：完全相等，没有商量余地。
        (serde_json::Value::Object(_), _)
        | (serde_json::Value::Array(_), _)
        | (serde_json::Value::Number(_), _)
        | (serde_json::Value::Bool(_), _)
        | (serde_json::Value::Null, _) => got == want,
        // 自由文本：分词覆盖。
        (serde_json::Value::String(got), serde_json::Value::String(want)) => text_covers(want, got),
        _ => got == want,
    }
}

/// 文本覆盖判定：期望文本的每个 bigram 都出现在实际文本里。
///
/// 允许实际文本**更长、更具体**（覆盖率的常见形态），
/// 但不允许**丢失**期望里的内容——那才是真的没做到。
fn text_covers(want: &str, got: &str) -> bool {
    if want.trim().is_empty() {
        return true;
    }
    if want == got {
        return true;
    }
    let want_grams = bigrams(want);
    if want_grams.is_empty() {
        return got.contains(want.trim());
    }
    let got_grams = bigrams(got);
    want_grams.iter().all(|gram| got_grams.contains(gram))
}

/// 字符 bigram 集合；单字符 token 退化为该字符本身。
///
/// **按空白切分后逐 token 取 bigram**，不跨 token 边界。
///
/// 这一点是必要的：期望串 `"向量索引 关键词召回"` 若整体取 bigram，
/// 会产生一个跨词边界的 `引关`——它在期望里是「索引」的尾字加「关键词」的首字，
/// 纯属切分产物。而实际串 `"向量索引构建方法 关键词召回技术"` 里 `索` 接的是 `构`，
/// 于是 `引关` 不存在，判定误判为「没覆盖」。
///
/// 跨词边界的 bigram 衡量的是**切分方式**，不是**内容**。
/// 逐 token 取 bigram 只比较真正的字符内容。
fn bigrams(text: &str) -> std::collections::BTreeSet<String> {
    let mut grams = std::collections::BTreeSet::new();
    for token in text.split_whitespace() {
        let chars: Vec<char> = token.chars().collect();
        match chars.len() {
            0 => continue,
            1 => {
                grams.insert(chars[0].to_string());
            }
            _ => {
                grams.extend(chars.windows(2).map(|pair| pair.iter().collect()));
            }
        }
    }
    grams
}

/// 工具调用链路：期望顺序与实际顺序的 LCS F1。
pub fn chain_score(case: &EvolutionCase, calls: &[ToolCall]) -> f64 {
    let expected: Vec<&str> = case
        .expected_tools
        .iter()
        .map(String::as_str)
        .filter(|name| !CHAIN_IGNORED_TOOLS.contains(name))
        .collect();
    if expected.is_empty() {
        return 1.0;
    }

    let actual: Vec<&str> = calls
        .iter()
        .map(|call| call.name.as_str())
        .filter(|name| !CHAIN_IGNORED_TOOLS.contains(name))
        .collect();
    if actual.is_empty() {
        return 0.0;
    }

    let lcs = lcs_len(&expected, &actual);
    2.0 * lcs as f64 / (expected.len() + actual.len()) as f64
}

/// 回答准确率：Judge > 终态断言 > 运行成功。
pub fn answer_accuracy(case: &EvolutionCase, run: &RunOutcome) -> f64 {
    if let Some(judged) = run.judged {
        return if judged { 1.0 } else { 0.0 };
    }

    if !case.expected_outcome_facts.is_empty() {
        let ok = case
            .expected_outcome_facts
            .iter()
            .all(|(key, want)| run.outcome.get(key).map(|got| got == want).unwrap_or(false));
        return if ok { 1.0 } else { 0.0 };
    }

    if run.success { 1.0 } else { 0.0 }
}

fn lcs_len(a: &[&str], b: &[&str]) -> usize {
    let mut dp = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            dp[i][j] = if a[i - 1] == b[j - 1] {
                dp[i - 1][j - 1] + 1
            } else {
                dp[i - 1][j].max(dp[i][j - 1])
            };
        }
    }
    dp[a.len()][b.len()]
}

/// 按 case_id 取基线/候选的通过标记，供 McNemar 使用。
pub fn paired_passes(metrics: &AggregateMetrics) -> HashMap<&str, bool> {
    metrics
        .per_case
        .iter()
        .map(|case| (case.case_id.as_str(), case.pass_k >= 1.0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case() -> EvolutionCase {
        EvolutionCase {
            case_id: "c1".to_owned(),
            agent_name: "math".to_owned(),
            input: "1+1".to_owned(),
            expected_tools: vec!["calculator".to_owned()],
            expected_tool_arguments: BTreeMap::new(),
            expected_outcome_facts: BTreeMap::new(),
            success_criteria: None,
            tier: "regression".to_owned(),
        }
    }

    fn call(name: &str) -> ToolCall {
        ToolCall {
            name: name.to_owned(),
            arguments: serde_json::json!({}),
            success: true,
        }
    }

    /// 一条带自由文本入参（检索 query）的用例。
    fn search_case() -> EvolutionCase {
        let mut case = case();
        case.expected_tools = vec!["search_knowledge".to_owned()];
        case.expected_tool_arguments = BTreeMap::from([(
            "search_knowledge".to_owned(),
            serde_json::json!({"query": "向量索引 关键词召回"}),
        )]);
        case
    }

    #[test]
    fn a_more_specific_query_still_covers_the_expected_terms() {
        // 真实进化记录：42 次运行答案全对，却因查询词措辞不同被判 tool_accuracy=0，
        // 从第 4 代起这条用例永远过不了门槛。覆盖判定让它重新能被评价。
        let case = search_case();
        let calls = vec![ToolCall {
            name: "search_knowledge".to_owned(),
            arguments: serde_json::json!({"query": "向量索引构建方法 关键词召回技术"}),
            success: true,
        }];
        assert_eq!(tool_accuracy(&case, &calls), 1.0);
    }

    #[test]
    fn a_query_that_drops_the_expected_terms_still_fails() {
        // 放宽的是「措辞」，不是「内容」：丢掉期望里的词照样判失败。
        let case = search_case();
        let calls = vec![ToolCall {
            name: "search_knowledge".to_owned(),
            arguments: serde_json::json!({"query": "向量索引"}),
            success: true,
        }];
        assert_eq!(tool_accuracy(&case, &calls), 0.0);
    }

    #[test]
    fn structured_arguments_still_require_exact_equality() {
        // 数字是「不同的计算」，不能因为「差不多」就放过。
        let mut case = case();
        case.expected_tools = vec!["calculator".to_owned()];
        case.expected_tool_arguments = BTreeMap::from([(
            "calculator".to_owned(),
            serde_json::json!({"first_number": 2, "second_number": 2}),
        )]);
        let calls = vec![ToolCall {
            name: "calculator".to_owned(),
            arguments: serde_json::json!({"first_number": 2, "second_number": 3}),
            success: true,
        }];
        assert_eq!(tool_accuracy(&case, &calls), 0.0);
    }

    #[test]
    fn an_exactly_matching_query_passes() {
        let case = search_case();
        let calls = vec![ToolCall {
            name: "search_knowledge".to_owned(),
            arguments: serde_json::json!({"query": "向量索引 关键词召回"}),
            success: true,
        }];
        assert_eq!(tool_accuracy(&case, &calls), 1.0);
    }

    #[test]
    fn a_missing_argument_is_a_failure() {
        let case = search_case();
        let calls = vec![ToolCall {
            name: "search_knowledge".to_owned(),
            arguments: serde_json::json!({}),
            success: true,
        }];
        assert_eq!(tool_accuracy(&case, &calls), 0.0);
    }

    fn candidate(quality: f64, latency: u64, tokens: u64) -> AggregateMetrics {
        AggregateMetrics {
            genome_id: "g".to_owned(),
            trials: 3,
            case_count: 1,
            answer_accuracy: quality,
            tool_accuracy: quality,
            chain_score: quality,
            pass_rate: quality,
            pass_k_rate: quality,
            regression_pass_k: quality,
            latency_p50_ms: latency,
            latency_p95_ms: latency,
            mean_total_tokens: tokens,
            mean_cost_usd: None,
            token_breakdown: Default::default(),
            per_case: Vec::new(),
        }
    }

    #[test]
    fn pareto_prefers_a_dominating_candidate() {
        let a = candidate(0.8, 100, 1000);
        let b = candidate(0.9, 90, 900);
        assert!(b.dominates(&a));
        assert!(!a.dominates(&b));
        let best = pareto_best(&[&a, &b]).unwrap();
        assert_eq!(best.genome_id, "g");
        assert_eq!(best.answer_accuracy, 0.9);
    }

    #[test]
    fn pareto_keeps_tradeoffs_on_the_front() {
        let fast = candidate(0.8, 50, 500);
        let accurate = candidate(0.9, 200, 2000);
        assert!(!fast.dominates(&accurate));
        assert!(!accurate.dominates(&fast));
        let best = pareto_best(&[&fast, &accurate]).unwrap();
        // 两者都在前沿，按综合质量选准确率更高的。
        assert_eq!(best.answer_accuracy, 0.9);
    }

    #[test]
    fn missing_tool_lowers_accuracy() {
        assert_eq!(tool_accuracy(&case(), &[call("web_search")]), 0.0);
        assert_eq!(tool_accuracy(&case(), &[call("calculator")]), 1.0);
    }

    #[test]
    fn chain_score_rewards_expected_order() {
        let calls = [call("calculator"), call("calculator")];
        assert!((chain_score(&case(), &calls) - 2.0 / 3.0).abs() < 1e-9);
        let calls = [call("calculator"), call("web_search")];
        assert!(chain_score(&case(), &calls) < 1.0);
    }

    #[test]
    fn tools_called_all_is_the_intersection_across_trials() {
        let case = case();
        let mut run1 = RunOutcome {
            case_id: case.case_id.clone(),
            output: "4".to_owned(),
            tools_called: vec![call("calculator")],
            latency_ms: 10,
            input_tokens: 1,
            output_tokens: 1,
            steps: 1,
            success: true,
            error: None,
            outcome: OutcomeSnapshot::empty(),
            judged: Some(true),
            judge_reason: None,
            token_breakdown: Default::default(),
        };
        let run2 = RunOutcome {
            tools_called: Vec::new(),
            ..run1.clone()
        };
        run1.judged = Some(true);
        let metrics = vec![
            evaluate_case("g", &case, 0, &run1),
            evaluate_case("g", &case, 1, &run2),
        ];
        let agg = aggregate("g", &metrics);
        assert_eq!(agg.per_case[0].tools_called, vec!["calculator".to_owned()]);
        assert!(
            agg.per_case[0].tools_called_all.is_empty(),
            "有一次没调用，就不算每次都调用"
        );
    }

    #[test]
    fn pass_k_requires_all_trials() {
        let case = case();
        let mut runs = Vec::new();
        for trial in 0..3 {
            let run = RunOutcome {
                case_id: case.case_id.clone(),
                output: String::new(),
                tools_called: vec![call("calculator")],
                latency_ms: 10,
                input_tokens: 1,
                output_tokens: 1,
                steps: 1,
                success: true,
                error: None,
                outcome: OutcomeSnapshot::empty(),
                judged: Some(trial != 2),
                judge_reason: None,
                token_breakdown: Default::default(),
            };
            runs.push(evaluate_case("g", &case, trial, &run));
        }
        let agg = aggregate("g", &runs);
        assert_eq!(agg.per_case[0].pass_at_1, 2.0 / 3.0);
        assert_eq!(agg.per_case[0].pass_k, 0.0);
    }
}
