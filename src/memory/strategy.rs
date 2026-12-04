use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 一条**策略规则**——从过往经历里蒸馏出来的通用指引。
///
/// # 与 `TaskMemory` 的区别
///
/// | 维度 | `TaskMemory` | `StrategyRule` |
/// |------|--------------|----------------|
/// | 记的是什么 | **这次做了什么**（任务层事实） | **下次该怎么做**（策略层规则） |
/// | 粒度 | 一次具体任务 | 一类任务 |
/// | 怎么注入 | 作为 `<PAST_EXPERIENCES>` 片段 | 作为 **instructions**（行为指引） |
/// | 冲突时 | 跳过重复 | **判优后覆盖**（见 `MemoryDecision`） |
///
/// Expel 的关键洞察：_"Rather than only retrieving exact past instances,
/// advanced agents distill experiences into more general guidance."_
///
/// 所以规则记忆不是"更多的事实"，而是**不同类型**的东西：
/// 事实告诉模型「上次是这样」，规则告诉模型「下次应该这样」。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct StrategyRule {
    /// 规则 id。
    ///
    /// 从库里读出来时才有——手工构造的规则没有 id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// 规则适用的**场景**（agent 名）。
    ///
    /// 按 agent 分桶——提示词是按 agent 分的，
    /// 数学 agent 的经验不该塞进 coder 的提示词。
    pub agent_name: String,
    /// 规则正文：「遇到 X 时，先 Y 再 Z」。
    pub rule: String,
    /// 规则的适用范围（哪类任务）。
    pub scope: String,
    /// 这条规则**替代**掉的旧规则 id。
    ///
    /// 非空表示这是一次**更新**而非新增——旧规则还在库里，
    /// 但已被本条取代（`superseded_by`）。
    #[serde(default)]
    pub supersedes: Option<String>,
}

impl StrategyRule {
    /// 建一条新规则。
    pub fn new(
        agent_name: impl Into<String>,
        rule: impl Into<String>,
        scope: impl Into<String>,
    ) -> Self {
        Self {
            id: None,
            agent_name: agent_name.into(),
            rule: rule.into(),
            scope: scope.into(),
            supersedes: None,
        }
    }

    /// 标记为替代某条旧规则。
    pub fn superseding(mut self, old_id: impl Into<String>) -> Self {
        self.supersedes = Some(old_id.into());
        self
    }

    /// 用于 embedding 的文本。
    ///
    /// 包含 scope——查规则时要能按场景召回，
    /// 只匹配 rule 正文会召回一堆不相关的规则。
    pub fn to_embedding_text(&self) -> String {
        format!("Scope: {}\nRule: {}", self.scope, self.rule)
    }

    /// 注入 instructions 时的呈现。
    ///
    /// 格式与 `RecallMemoryTool::format_memories` 分开——
    /// 事实用编号列表（它们是"参考"），
    /// 规则用祈使句（它们是"指令"）。
    pub fn to_instruction_line(&self) -> String {
        format!("- [{}] {}", self.scope, self.rule)
    }
}

/// 规则记忆的更新决策。
///
/// # 为什么要有四态
///
/// 仓库原有的 `MemoryDecision` 只有 `Add` / `Skip`——那是**事实**的语义：
/// 同一个事实不重复记。
///
/// 但规则会**演化**：新规则可能与旧规则矛盾，也可能更精确地覆盖它。
/// 若沿用 Add/Skip，新规则要么被跳过（旧规则继续错着），
/// 要么直接追加（旧规则与新规则并存，互相矛盾）。
///
/// 参照 Mem0 的四种更新语义：
///
/// | 决策 | 含义 | 什么时候用 |
/// |------|------|------------|
/// | `Add` | 新增 | 与已有规则不冲突 |
/// | `Skip` | 跳过 | 已有规则**完全相同** |
/// | `Update` | 覆盖 | 新规则**取代**旧规则（旧规则标记为被取代） |
/// | `Delete` | 删除 | 新规则说明旧规则**已过时**（旧规则被移除） |
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "UPPERCASE")]
pub enum StrategyDecision {
    /// 新增一条规则。
    Add,
    /// 跳过——已有完全相同的规则。
    Skip,
    /// 覆盖旧规则——旧规则标记为被本条取代。
    Update,
    /// 删除旧规则——它已过时。
    Delete,
}

/// 规则冲突判定的结果。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ConflictCheckResult {
    pub decision: StrategyDecision,
    /// 被影响的旧规则 id（`Update` / `Delete` 时有值）。
    #[serde(default)]
    pub target_id: Option<String>,
    /// Explanation for the decision
    pub reason: String,
}

impl ConflictCheckResult {
    /// 是否应该跳过。
    pub fn is_skip(&self) -> bool {
        self.decision == StrategyDecision::Skip
    }

    /// 是否会**影响**某条已存在的规则。
    ///
    /// `Update` 与 `Delete` 都会改动旧规则——它们需要走
    /// 「标记被取代 / 移除」的处理路径。
    pub fn mutates_existing(&self) -> bool {
        matches!(
            self.decision,
            StrategyDecision::Update | StrategyDecision::Delete
        )
    }
}
