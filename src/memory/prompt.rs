pub const TASK_MEMORY_EXTRACTION_PROMPT: &str = r#"You are analyzing an agent's problem-solving record to extract a learning record.

Analyze the following execution history:

<execution_history>
{execution_history}
</execution_history>

Fill in each field precisely:
- task_summary: a short, neutral description of what the user asked — the problem itself, not the outcome.
- approach: only the method/formula/tool the agent actually used to attempt the problem. Do not describe your own analysis process, and do not mention whether it succeeded or failed here.
- final_answer: the answer the agent actually gave (or the corrected answer, if the user provided one).
- is_correct: true only if the agent's answer was correct; false if the agent made a mistake, even if it was later corrected.
- error_analysis: if is_correct is false, explain concretely what went wrong (e.g. used the wrong formula, misread the input) — this field must not be empty when is_correct is false. If is_correct is true, leave this field null.
"#;

pub const DUPLICATE_CHECK_PROMPT: &str = r#"Compare the new memory against existing memories to determine if it's a duplicate.

Existing memories:
{existing_memories}

New memory:
{new_memory}

Decide:
- ADD: This is new information that should be stored
- SKIP: Similar information already exists, no need to store

Judgment criteria:
- Same problem with different approach or different result counts as new information
- Same problem with same approach and same result is a duplicate

Give your decision and a brief reason.
"#;

// ---------------------------------------------------------------------------
// 策略规则（Expel 式蒸馏）
// ---------------------------------------------------------------------------

/// 从执行历史里蒸馏一条策略规则的提示词。
///
/// # 与 `TASK_MEMORY_EXTRACTION_PROMPT` 的区别
///
/// 任务记忆问的是「这次发生了什么」；
/// 这条问的是「**下次遇到这类任务，应该怎么做**」。
///
/// 关键差异在最后一句：**必须是可迁移的指引**，
/// 不是对这一次的具体描述。写"这道题用乘法"没有价值——
/// 写"涉及多位数乘法时先用竖式验算一遍"才有。
pub const STRATEGY_EXTRACTION_PROMPT: &str = r#"You are distilling an agent's execution record into a **generalizable strategy rule**.

Execution history:
<execution_history>
{execution_history}
</execution_history>

Distill ONE rule that would help on **future, similar tasks** — not a description of what happened this time.

Guidelines:
- Write the rule as an actionable instruction: "When X, first Y, then Z."
- Make it **generalizable**: it must apply to a class of tasks, not one instance.
- Scope: name the class of tasks it applies to (e.g. "multi-step arithmetic", "vector-database retrieval").
- Do NOT include specific numbers, names, or answers from this particular run.
- If the execution shows no reusable lesson, return an empty string for "rule".

Fill in:
- rule: the actionable instruction (empty string if there is no reusable lesson)
- scope: the class of tasks this applies to
"#;

/// 规则冲突判定（判优）的提示词。
///
/// # 为什么规则冲突必须**判优**而不是跳过
///
/// 任务记忆的重复可以跳过——那只是冗余。
/// 规则的重复是**矛盾**：prompt 里同时出现"用 v1"和"用 v2"，
/// 模型要么无视规则，要么随机选一个。
///
/// 而规则是注入 **instructions** 的，不是作为参考片段——
/// 它会**直接改变行为**，矛盾的成本比事实矛盾高得多。
pub const STRATEGY_CONFLICT_CHECK_PROMPT: &str = r#"Compare a new strategy rule against existing rules for the same agent.

Existing rules:
{existing_rules}

New rule:
{new_rule}
(scope: {new_scope})

Decide:
- ADD: The new rule covers new ground; keep it alongside the existing ones.
- SKIP: The new rule says the same thing as an existing one; discard it.
- UPDATE: The new rule **replaces** an existing one (it is more accurate or more general). The existing rule is marked superseded.
- DELETE: The new rule shows an existing rule is **outdated** (the situation has changed). Remove the existing rule.

Judgment criteria:
- Same meaning, different wording -> SKIP
- New rule is a strict generalization of an existing one -> UPDATE
- New rule contradicts an existing one AND the new one is correct in the current context -> UPDATE
- New rule shows the old assumption no longer holds -> DELETE

Give your decision and a brief reason.
"#;

/// 策略规则注入 instructions 时的头部。
///
/// # 为什么规则单独一个分区
///
/// 事实用 `<PAST_EXPERIENCES>` 包起来——它们是"参考"，
/// 模型自行判断要不要采纳。
///
/// 规则**不包**——它是"指令"。包起来模型会当成"别人的做法"，
/// 那 Expel 想要的"蒸馏成通用指引"就落空了。
pub const STRATEGY_INJECTION_HEADER: &str = "以下是从过往任务中总结的通用策略，请遵守：";
