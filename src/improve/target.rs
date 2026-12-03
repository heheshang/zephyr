//! 可编辑目标（Editable Target）—— RSI 里被改进的那个"部件"的抽象。
//!
//! # 为什么要有这一层
//!
//! RSI 综述的核心判据是「**状态继承**」：上一轮被接受的改进，
//! 必须成为下一轮改进循环的**起始状态**。要做到这一点，
//! 首先得明确回答一个问题：**改什么？**
//!
//! 在 Zephyr 里，可编辑目标来自 Agent Harness（阿里综述记作 \(H_t\)），
//! 它有四个天然切面：
//!
//! | 编号 | 目标 | 编辑对象 | 本期是否实现 |
//! |------|------|---------|-------------|
//! | τ1 | 提示词 | `src/app/prompts.rs` 的系统提示词 | ✅ 本期 |
//! | τ2 | 工具集 | `ToolBox` 的内容 | ❌ 后续 |
//! | τ3 | Agent 拓扑 | `src/agent/tree.rs` 的转移关系 | ❌ 后续 |
//! | τ4 | 工作流 | `src/multi_agent/workflow/` | ❌ 后续 |
//!
//! 本期只实现 τ1，因为它风险最低、收益最直接，且仓库已有的
//! `eval/cases/regression.jsonl` + `pass^k` 门禁正好可以当打分函数。
//!
//! # 为什么提示词是第一个目标
//!
//! 1. **不改动代码逻辑**——失败的代价可控；
//! 2. **路径成熟**——PromptBreeder / APE / ProTeGi 都证明这条路可行；
//! 3. **可观测**——仓库已有 `success_criteria`（终态验收条件），
//!    可以直接当打分函数，不必新造评测。
//!
//! # 关键约束：候选必须带证据
//!
//! [`EditableTarget::validate`] 会拒绝**没有证据引用**的候选。
//! 原因见 RSI 综述：*"the transition is from generating better candidates
//! to accumulating credible evidence"* —— 没有证据支撑的提案是噪音，
//! 允许它进入评估阶段只会浪费算力并污染回归集。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// 可编辑目标的种类。
///
/// 这是**闭集**——新增种类必须同时想清楚它的"内容"怎么表示、
/// "生效"怎么做。这是刻意的：RSI 的每一步改动都要可回滚，
/// 而"可回滚"的前提是"改了什么"是明确的。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TargetKind {
    /// 系统提示词。
    Prompt,
}

impl TargetKind {
    /// 稳定的字符串标识。用于落库与文件名。
    pub fn as_str(&self) -> &'static str {
        match self {
            TargetKind::Prompt => "prompt",
        }
    }

    /// 从字符串还原。
    ///
    /// # 为什么不实现 `std::str::FromStr`
    ///
    /// 标准 trait 的 `Err` 类型是 `Self::Err`，解析失败时无法表达
    /// "未知种类"之外的信息。这里只需要"认得出 / 认不出"两种结果，
    /// `Option` 恰好够用，且比引入一个 `ParseError` 类型更轻。
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "prompt" => Some(TargetKind::Prompt),
            _ => None,
        }
    }
}

/// 一个可编辑目标的具体实例。
///
/// `kind` + `key` 唯一定位一个目标。例如：
/// - `Prompt` + `"assistant"` → 根助手的系统提示词；
/// - `Prompt` + `"math"` → 数学专家的系统提示词。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct EditableTarget {
    pub kind: TargetKind,
    pub key: String,
}

impl EditableTarget {
    /// 构造一个目标。
    pub fn new(kind: TargetKind, key: impl Into<String>) -> Self {
        Self {
            kind,
            key: key.into(),
        }
    }

    /// 提示词目标。
    pub fn prompt(key: impl Into<String>) -> Self {
        Self::new(TargetKind::Prompt, key)
    }
}

/// 一次候选改动（Proposal 阶段的产物）。
///
/// # 字段为什么是这些
///
/// - `content`：候选内容本身。
/// - `rationale`：**为什么**这么改。必须引用证据，否则无法审计。
/// - `evidence_refs`：**证据引用**（badcase id、trace id 等）。
///   为空的候选会被 [`EditableTarget::validate`] 拒绝。
/// - `parent_version`：从哪个版本改的。这是 **provenance**——
///   RSI 综述要求继承状态 *"explicit, reloadable, versioned, and traceable"*。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    /// 候选内容。
    pub content: String,
    /// 改动理由（应当引用证据）。
    pub rationale: String,
    /// 证据引用（badcase id / trace id / case id）。
    pub evidence_refs: Vec<String>,
    /// 父版本号；`None` 表示从内置默认版本改的。
    pub parent_version: Option<i64>,
}

/// 校验失败的原因。
///
/// 分开列举而不是返回字符串，是为了让调用方能**按情况处理**：
/// 有的失败该"重新提案"，有的该"直接拒绝"。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidationError {
    /// 内容为空——没有可用的改动。
    EmptyContent,
    /// 没有证据引用。RSI 的核心要求：改进必须基于可核对的证据。
    NoEvidence,
    /// 理由里没有提到任何证据引用。
    RationaleDoesNotCiteEvidence,
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ValidationError::EmptyContent => write!(f, "candidate content is empty"),
            ValidationError::NoEvidence => write!(
                f,
                "candidate carries no evidence reference; an improvement must cite \
                 the badcase or trace it was derived from"
            ),
            ValidationError::RationaleDoesNotCiteEvidence => write!(
                f,
                "rationale does not mention any of the cited evidence references"
            ),
        }
    }
}

impl std::error::Error for ValidationError {}

/// 校验一个候选是否可以进入评估阶段。
///
/// # 校验什么
///
/// 1. 内容非空；
/// 2. **有证据引用**——这是硬性要求；
/// 3. 理由里**提到了**证据引用——避免"挂名证据"。
///
/// # 为什么要求 3
///
/// 只要求"有引用"的话，最省事的做法是随手填一个无关的 id，
/// 让校验通过。这条规则让"引用"必须真的出现在理由里，
/// 相当于要求提案者解释「**基于这条证据**我做了这个改动」。
pub fn validate(candidate: &Candidate) -> Result<(), ValidationError> {
    if candidate.content.trim().is_empty() {
        return Err(ValidationError::EmptyContent);
    }

    if candidate.evidence_refs.is_empty() {
        return Err(ValidationError::NoEvidence);
    }

    let cites = candidate
        .evidence_refs
        .iter()
        .any(|reference| candidate.rationale.contains(reference.as_str()));
    if !cites {
        return Err(ValidationError::RationaleDoesNotCiteEvidence);
    }

    Ok(())
}

/// 一组可编辑目标的内容（agent 名 → 内容）。
///
/// 用 `BTreeMap` 而不是 `HashMap`：序列化后 key 顺序稳定，
/// 落盘内容逐字节可比，便于 diff 与回归。
pub type TargetContents = BTreeMap<String, String>;

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(content: &str, rationale: &str, refs: &[&str]) -> Candidate {
        Candidate {
            content: content.to_owned(),
            rationale: rationale.to_owned(),
            evidence_refs: refs.iter().map(|s| (*s).to_owned()).collect(),
            parent_version: Some(1),
        }
    }

    #[test]
    fn a_well_formed_candidate_passes_validation() {
        let candidate = candidate(
            "new instructions",
            "because case-42 failed to call the calculator",
            &["case-42"],
        );
        assert_eq!(validate(&candidate), Ok(()));
    }

    #[test]
    fn empty_content_is_rejected() {
        let candidate = candidate("   ", "because case-42 failed", &["case-42"]);
        assert_eq!(validate(&candidate), Err(ValidationError::EmptyContent));
    }

    #[test]
    fn a_candidate_without_evidence_is_rejected() {
        let candidate = candidate("new instructions", "it seems better", &[]);
        assert_eq!(validate(&candidate), Err(ValidationError::NoEvidence));
    }

    #[test]
    fn a_candidate_that_does_not_mention_its_evidence_is_rejected() {
        // 挂了证据 id，但理由里没提——这是"挂名证据"。
        let candidate = candidate("new instructions", "it seems better", &["case-42"]);
        assert_eq!(
            validate(&candidate),
            Err(ValidationError::RationaleDoesNotCiteEvidence)
        );
    }

    #[test]
    fn target_kind_round_trips_through_its_string_form() {
        let kind = TargetKind::Prompt;
        assert_eq!(TargetKind::from_str(kind.as_str()), Some(kind));
        assert_eq!(TargetKind::from_str("unknown"), None);
    }
}
