//! 改进机制自身的可编辑目标（元改进 / Meta-Evolution）。
//!
//! # 这一层做什么
//!
//! 前三期把「被改进的对象」做成了可编辑目标（系统提示词 τ1）。
//! 第四期把**改进机制自己**也变成可编辑目标。
//!
//! RSI 综述对递归进展的判据是：
//!
//! > \(\Phi_k(s_{t+1}, m_{t+1}) \neq \Phi_k(s_t, m_t)\)，其中
//! > \(\Phi_k = (P_k, E_k, V_k, U_k, B_k)\)
//!
//! 即：提案机制 / 执行环境 / 验证器 / 更新策略 / 资源分配规则，
//! **至少有一个变了**，且这个改变是被声明、有 provenance、有验证证据的。
//!
//! # 只开放 \(P_k\) 与 \(B_k\)，\(V_k\) 保持人工门控
//!
//! 这是有界递归（L4）的合理边界，理由是**风险等级不同**：
//!
//! | 组件 | 内容 | 开放？ | 理由 |
//! |------|------|--------|------|
//! | \(P_k\) | 提案提示词 | ✅ | 低风险：改坏了最坏是"提案质量下降" |
//! | \(B_k\) | 预算（轮数/试验次数） | ✅ | 低风险：改坏了最坏是"多花点钱" |
//! | \(V_k\) | promotion 门槛 | ❌ | **高风险**：改门槛 = 改裁判 |
//! | \(E_k\) | 执行环境 | ❌ | 高风险：改环境 = 改实验条件 |
//! | \(U_k\) | 更新策略 | ❌ | 高风险：改策略 = 改"接受什么" |
//!
//! **改门槛绝不能自证通过。** 如果 \(V_k\) 可以自己改自己，
//! 那么"改进循环通过了门槛"这句话就失去意义——
//! 裁判可以自己给自己发奖牌。这不是风险管理，这是自欺。
//!
//! 所以 \(V_k\) 的改动**永远需要人工确认**，而且本模块**不提供**它的编辑入口。
//!
//! # 关键约束：元改进也必须带证据
//!
//! 「改进机制自己变好了」不能靠声明。它必须能被**评估**：
//!
//! - 改了 \(P_k\)（提案提示词）→ 用**改进循环自己的产出质量**来评估；
//! - 改了 \(B_k\)（预算）→ 用**达到同等结论所需的成本**来评估。
//!
//! 这意味着元改进的评估**依赖**普通改进循环——没有跑过一轮，
//! 就无从判断提案机制变好了还是变坏了。
//!
//! # 不做的事
//!
//! - 不改 `eval/` 里的任何判定逻辑（那属于 \(V_k\)，人工门控）；
//! - 不让元改进**自动生效**——它比普通改进更敏感，默认全部走人工。

use serde::{Deserialize, Serialize};

/// 元改进目标的种类。
///
/// # 为什么是闭集
///
/// 与 [`crate::improve::target::TargetKind`] 同理：
/// 新增种类必须同时想清楚"内容怎么表示"与"生效怎么做"。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum MetaTargetKind {
    /// 提案提示词（\(P_k\)）——生成候选时给 LLM 的那段指令。
    ProposalPrompt,
    /// 预算（\(B_k\)）——每轮改进的试验次数。
    Budget,
}

impl MetaTargetKind {
    /// 稳定的字符串标识。
    pub fn as_str(&self) -> &'static str {
        match self {
            MetaTargetKind::ProposalPrompt => "meta.proposal_prompt",
            MetaTargetKind::Budget => "meta.budget",
        }
    }

    /// 从字符串还原。
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "meta.proposal_prompt" => Some(MetaTargetKind::ProposalPrompt),
            "meta.budget" => Some(MetaTargetKind::Budget),
            _ => None,
        }
    }

    /// 这个目标是否**允许自动生效**。
    ///
    /// # 为什么元改进全部返回 `false`
    ///
    /// 元改进改的是"改进怎么发生"。让改进机制自己决定自己的改动生效，
    /// 等于让一个未经验证的改动去影响后续所有判断——
    /// 包括"这个改动好不好"的判断本身。
    ///
    /// 因此元改进**一律走人工确认**。这不是保守，是**逻辑必然**：
    /// 一个能被自动采纳的元改进，会让"改进通过了门槛"这句话
    /// 在下一轮变成"改进自己声明自己通过"。
    pub fn allows_auto_promote(&self) -> bool {
        let _ = self;
        false
    }
}

/// 元改进目标的具体实例。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct MetaTarget {
    pub kind: MetaTargetKind,
    /// 目标内的子键。
    ///
    /// 例如 `ProposalPrompt` + `"default"` 表示默认提案提示词。
    pub key: String,
}

impl MetaTarget {
    /// 构造一个元目标。
    pub fn new(kind: MetaTargetKind, key: impl Into<String>) -> Self {
        Self {
            kind,
            key: key.into(),
        }
    }

    /// 提案提示词目标。
    pub fn proposal_prompt(key: impl Into<String>) -> Self {
        Self::new(MetaTargetKind::ProposalPrompt, key)
    }

    /// 预算目标。
    pub fn budget(key: impl Into<String>) -> Self {
        Self::new(MetaTargetKind::Budget, key)
    }
}

/// 元改进的默认内容。
///
/// # 提案提示词的默认值
///
/// 必须与 [`crate::improve::proposal::build_prompt`] 生成的默认提示词**语义一致**。
/// 两处分开的原因是：默认提示词是"代码里的基线"，
/// 而元改进让它**可以被外部替换**——被替换时，代码里的版本仍然作为兜底。
///
/// # 预算的默认值
///
/// 3 轮——与 `eval/promotion_gate.py` 的 `min_trials` 默认值一致。
/// 少于 3 轮，门槛会永远返回 `needs_more_evidence`。
pub const DEFAULT_PROPOSAL_PROMPT: &str = include_str!("meta_prompt.txt");

/// 默认预算：每轮改进的试验次数。
pub const DEFAULT_BUDGET_ROUNDS: usize = 3;

/// 预算的最小值。
///
/// 小于这个值门槛无法下结论——预算再省也没有意义。
pub const MIN_BUDGET_ROUNDS: usize = 3;

/// 预算的最大值。
///
/// 上限保护：预算失控会烧掉大量 LLM 调用。
pub const MAX_BUDGET_ROUNDS: usize = 50;

/// 元改进的内容集合（key → 内容）。
pub type MetaContents = std::collections::BTreeMap<String, String>;

/// 解析预算值。
///
/// # 为什么要有解析层
///
/// 预算可能来自磁盘文件（人写的）、数据库（被接受的改进）、
/// 或代码默认值。三个来源的表示形式可能不同——
/// 解析层把它们统一成 `Option<usize>`，让调用方只处理"有值/没值"。
///
/// # 非法值怎么处理
///
/// 返回 `None`——调用方应当回退到默认值，而不是用 0 或 1。
/// 预算为 0 会让门槛永远无法下结论，那不是"更保守"，是**坏了**。
pub fn parse_budget(raw: &str) -> Option<usize> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed: usize = trimmed.parse().ok()?;
    if !(MIN_BUDGET_ROUNDS..=MAX_BUDGET_ROUNDS).contains(&parsed) {
        return None;
    }
    Some(parsed)
}

/// 把预算渲染成可存储的字符串。
pub fn render_budget(rounds: usize) -> String {
    rounds.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_target_kinds_round_trip_through_their_string_form() {
        for kind in [MetaTargetKind::ProposalPrompt, MetaTargetKind::Budget] {
            assert_eq!(MetaTargetKind::from_str(kind.as_str()), Some(kind));
        }
        assert_eq!(MetaTargetKind::from_str("unknown"), None);
        // 普通目标不能被误认成元目标。
        assert_eq!(MetaTargetKind::from_str("prompt"), None);
    }

    #[test]
    fn no_meta_target_allows_auto_promotion() {
        // 关键不变量：元改进一律走人工确认。
        //
        // 一个能被自动采纳的元改进，会让"改进通过了门槛"在下一轮
        // 变成"改进自己声明自己通过"——裁判给自己发奖牌。
        assert!(!MetaTargetKind::ProposalPrompt.allows_auto_promote());
        assert!(!MetaTargetKind::Budget.allows_auto_promote());
    }

    #[test]
    fn a_valid_budget_is_parsed() {
        assert_eq!(parse_budget("5"), Some(5));
        assert_eq!(parse_budget("  7  "), Some(7));
        assert_eq!(
            parse_budget(&MIN_BUDGET_ROUNDS.to_string()),
            Some(MIN_BUDGET_ROUNDS)
        );
    }

    #[test]
    fn an_invalid_budget_is_rejected_rather_than_clamped() {
        // 非法值返回 None，调用方回退默认值——
        // 而不是悄悄 clamp 成 0（那会让门槛永远无法下结论）。
        assert_eq!(parse_budget("0"), None);
        assert_eq!(parse_budget("1"), None);
        assert_eq!(parse_budget(""), None);
        assert_eq!(parse_budget("abc"), None);
        assert_eq!(parse_budget(&(MAX_BUDGET_ROUNDS.to_string() + "0")), None);
    }

    #[test]
    fn the_default_budget_is_at_least_the_gate_minimum() {
        // 默认预算必须够门槛下结论，否则默认配置就是坏的。
        //
        // 用 `parse_budget` 往返验证——直接比较常量会被编译器折叠，
        // 那样这条测试就什么都测不到。
        assert_eq!(
            parse_budget(&DEFAULT_BUDGET_ROUNDS.to_string()),
            Some(DEFAULT_BUDGET_ROUNDS)
        );
    }

    #[test]
    fn the_default_proposal_prompt_is_not_empty() {
        assert!(!DEFAULT_PROPOSAL_PROMPT.trim().is_empty());
    }
}
