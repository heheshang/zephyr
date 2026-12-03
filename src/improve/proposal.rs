//! Proposal 阶段：让 LLM 基于证据生成候选改动。
//!
//! # 核心约束：候选必须带证据
//!
//! 这一层的存在意义，就是把「哪里错了」变成「怎么改」。
//! 如果只是"让 LLM 改改提示词"，产出的一定是噪音——
//! 模型的自我声明不是证据。
//!
//! 因此生成的候选必须同时给出：
//!
//! 1. **改动内容**（`content`）——新的提示词全文；
//! 2. **改动理由**（`rationale`）——必须**提到**所引用的证据 id；
//! 3. **证据引用**（`evidence_refs`）——指向具体的失败案例。
//!
//! 这三条由 [`crate::improve::target::validate`] 强制检查，
//! 不通过的候选**不会**进入评估阶段。
//!
//! # 为什么用结构化输出（JSON Schema）
//!
//! `ask::<T>` 会把 schema 塞进请求并强制严格模式。
//! 自由文本的提案难以自动校验——结构化输出让"证据引用"成为
//! **必填字段**，模型想漏都漏不掉。
//!
//! # 提案的对象是哪个 agent
//!
//! 证据里带 `agent_name`（谁出的错），而提示词是按 agent 分的。
//! 因此提案针对**证据里出错的那个 agent**——这让归因与改动
//! 落在同一个作用域里，不会出现"改 A 的提示词来修 B 的错"。

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    improve::{
        evidence::{Evidence, render_evidences},
        target::{Candidate, EditableTarget, validate},
    },
    llm::ask::ask,
};

/// LLM 生成的提案响应。
///
/// # 字段与 [`Candidate`] 的关系
///
/// 这是**模型能表达的形式**，`Candidate` 是**我们能校验的形式**。
/// 两者分开是因为：模型的输出需要经过校验与归一化才能落库。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RawProposal {
    /// 被改进的 agent 名（必须与证据里的 `agent_name` 对应）。
    pub target_agent: String,
    /// 改动理由。**必须提到所引用的证据 id**。
    pub rationale: String,
    /// 证据引用。必须是本次输入里出现过的证据 id。
    pub evidence_refs: Vec<String>,
    /// 新的提示词全文。
    pub new_instructions: String,
}

/// 提案阶段的失败。
#[derive(Debug, thiserror::Error)]
pub enum ProposalError {
    /// LLM 调用或解析失败。
    #[error("proposal generation failed: {0:#}")]
    Generation(#[from] anyhow::Error),
    /// 候选没通过校验（无证据 / 理由未提及证据 / 内容为空）。
    #[error("candidate failed validation: {0}")]
    Invalid(#[from] crate::improve::target::ValidationError),
    /// LLM 引用的证据 id 不在输入里。
    #[error("candidate cites unknown evidence: {cited:?}; available: {available:?}")]
    UnknownEvidence {
        cited: Vec<String>,
        available: Vec<String>,
    },
    /// 没有证据——**没有证据就没有提案**。
    ///
    /// 这不是"调用失败"，而是"根本不该调用"：没有证据的提案
    /// 一定是噪音，产��它只是浪费一次 LLM 调用。
    #[error("no evidence provided; refusing to propose a change without evidence")]
    NoEvidence,
    /// 证据里没有 agent 名——无法归因到具体提示词。
    #[error("evidence carries no agent_name; cannot attribute the failure")]
    Unattributable,
}

/// 提案生成器。
///
/// `Clone` 是为了对照实验：基线循环与候选循环要并存。
#[derive(Clone)]
pub struct ProposalGenerator {
    model: String,
    /// 提案提示词模板。
    ///
    /// 默认是 [`crate::improve::meta::DEFAULT_PROPOSAL_PROMPT`]。
    /// 第四期允许用**被接受的元改进**替换它——这就是 \(P_k\) 可编辑。
    template: String,
}

impl ProposalGenerator {
    /// 用一个 chat 模型构造（使用默认提案提示词）。
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            template: crate::improve::meta::DEFAULT_PROPOSAL_PROMPT.to_owned(),
        }
    }

    /// 替换提案提示词模板。
    ///
    /// # 这是第四期的入口
    ///
    /// 模板里可以用 `{evidence_text}` 与 `{current_instructions}` 两个占位符。
    /// 模板来自**被接受的元改进**时，改进机制本身就变了——
    /// 这正是 \(\Phi_k\) 里 \(P_k\) 的变化。
    pub fn with_template(mut self, template: impl Into<String>) -> Self {
        self.template = template.into();
        self
    }

    /// 当前使用的模板。
    pub fn template(&self) -> &str {
        &self.template
    }

    /// 基于证据生成一个候选改动。
    ///
    /// # 参数
    ///
    /// - `evidences`：失败证据。**至少要有一条**——没有证据就没有提案。
    /// - `current_instructions`：被改进 agent 当前的提示词。
    ///
    /// # 返回
    ///
    /// 校验通过的 [`Candidate`]，以及它针对的 [`EditableTarget`]。
    ///
    /// # 校验链
    ///
    /// 1. LLM 返回的证据引用必须都在输入里（防止幻觉引用）；
    /// 2. [`validate`] 检查内容非空、有证据、理由提及证据。
    pub async fn propose(
        &self,
        evidences: &[Evidence],
        current_instructions: &str,
    ) -> Result<(EditableTarget, Candidate), ProposalError> {
        if evidences.is_empty() {
            return Err(ProposalError::NoEvidence);
        }

        // 被改进的 agent：由证据里的 agent_name 决定。
        //
        // 取第一条证据的 agent 名——一批证据如果来自不同 agent，
        // 应该分开提案，而不是混在一起改一个提示词。
        let target_agent = evidences
            .first()
            .map(|evidence| evidence.agent_name.clone())
            .unwrap_or_default();
        if target_agent.is_empty() {
            return Err(ProposalError::Unattributable);
        }

        let prompt = build_prompt(evidences, current_instructions, &self.template);
        let raw: RawProposal = ask(&self.model, &prompt).await?;

        // 证据引用必须真实存在——模型幻觉出一个 id 就是在作弊。
        let available: Vec<String> = evidences.iter().map(|e| e.id.clone()).collect();
        let unknown: Vec<String> = raw
            .evidence_refs
            .iter()
            .filter(|reference| !available.contains(reference))
            .cloned()
            .collect();
        if !unknown.is_empty() {
            return Err(ProposalError::UnknownEvidence {
                cited: unknown,
                available,
            });
        }

        let candidate = Candidate {
            content: raw.new_instructions,
            rationale: raw.rationale,
            evidence_refs: raw.evidence_refs,
            parent_version: None,
        };

        validate(&candidate)?;

        Ok((EditableTarget::prompt(target_agent), candidate))
    }
}

/// 构造提案提示词。
///
/// # 结构
///
/// 三段：角色与任务 → 证据 → 当前提示词 → 输出要求。
///
/// **当前提示词放在证据之后**是有意的：先看"错在哪"，
/// 再看"原来是怎么说的"，模型更容易提出针对性的改动，
/// 而不是脱离现状重写。
///
/// # 模板可替换
///
/// `template` 是提案提示词的模板（含 `{evidence_text}` 与
/// `{current_instructions}` 两个占位符）。传入 [`crate::improve::meta::DEFAULT_PROPOSAL_PROMPT`]
/// 即为默认行为；传入**被接受的元改进**即为第四期的行为。
///
/// # 模板里的占位符
///
/// - `{evidence_text}`——渲染好的证据块；
/// - `{current_instructions}`——当前提示词全文。
///
/// 缺少占位符不会 panic——`format!` 会把不认识的占位符原样留下。
/// 这对元改进是**刻意的**：一个改坏了的模板，最坏结果是提案质量下降，
/// 而不是一个 panic 把整个改进循环搞崩。
fn build_prompt(evidences: &[Evidence], current_instructions: &str, template: &str) -> String {
    let evidence_text = render_evidences(evidences);

    template
        .replace("{evidence_text}", &evidence_text)
        .replace("{current_instructions}", current_instructions)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence(id: &str, agent: &str) -> Evidence {
        Evidence {
            id: id.to_owned(),
            kind: crate::improve::evidence::EvidenceKind::KnownBad,
            input: "计算 127 * 89".to_owned(),
            tools_called: vec![],
            expected_tools: vec!["calculator".to_owned()],
            expected_tool_arguments: serde_json::Map::new(),
            actual_output: "11303".to_owned(),
            success_criteria: "必须调用 calculator".to_owned(),
            source_trace_id: "trace-1".to_owned(),
            tier: "regression".to_owned(),
            agent_name: agent.to_owned(),
        }
    }

    #[test]
    fn the_prompt_contains_evidence_current_prompt_and_requirements() {
        let evidences = vec![evidence("known-bad:x", "math")];
        let prompt = build_prompt(
            &evidences,
            "你是数学专家。",
            crate::improve::meta::DEFAULT_PROPOSAL_PROMPT,
        );

        assert!(prompt.contains("known-bad:x"));
        assert!(prompt.contains("你是数学专家。"));
        assert!(prompt.contains("rationale"));
        assert!(prompt.contains("evidence_refs"));
    }

    #[test]
    fn the_prompt_shows_the_current_instructions_after_the_evidence() {
        // 先看错误、再看现状——顺序影响提案质量。
        let evidences = vec![evidence("known-bad:x", "math")];
        let prompt = build_prompt(
            &evidences,
            "MARKER",
            crate::improve::meta::DEFAULT_PROPOSAL_PROMPT,
        );

        let evidence_at = prompt.find("known-bad:x").expect("evidence present");
        let current_at = prompt.find("MARKER").expect("current prompt present");
        assert!(evidence_at < current_at, "证据应当在当前提示词之前");
    }

    #[tokio::test]
    async fn proposing_without_evidence_is_refused() {
        let generator = ProposalGenerator::new("test-model");
        let result = generator.propose(&[], "当前提示词").await;
        assert!(result.is_err());
    }
}
