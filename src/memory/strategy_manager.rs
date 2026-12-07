use std::sync::Arc;

use crate::{
    knowledge::embedder::{ApiEmbedder, Embedder},
    llm::ask::ask,
    memory::{
        prompt::{
            STRATEGY_CONFLICT_CHECK_PROMPT, STRATEGY_EXTRACTION_PROMPT, STRATEGY_INJECTION_HEADER,
        },
        store::TaskMemoryStore,
        strategy::{ConflictCheckResult, StrategyDecision, StrategyRule},
        strategy_store::StrategyRuleStore,
    },
};

/// 查重时只用**足够相似**的规则做 LLM 判定。
///
/// 低于这个相似度的规则大概率讲的是别的事，不值得让 LLM 看。
const CONFLICT_CANDIDATE_THRESHOLD: f32 = 0.7;

/// 判优时最多取多少条近邻。
const CONFLICT_CHECK_TOP_K: usize = 3;

/// 策略规则管理器。
///
/// # 与 `TaskMemoryManager` 的分工
///
/// | | `TaskMemoryManager` | `StrategyRuleManager` |
/// |---|---|---|
/// | 提取什么 | 这次做了什么 | 下次该怎么做 |
/// | 冲突时 | 跳过重复 | **判优后覆盖/删除** |
/// | 注入形态 | `<PAST_EXPERIENCES>` 参考片段 | instructions 行为指引 |
/// | 淘汰 | 无 | TTL + 条数上限 |
///
/// # 为什么规则要单独一个管理器
///
/// 因为**语义不同**。事实冲突了（同一件事记了两遍），
/// 跳过重复就行。规则冲突了（新旧说法矛盾），
/// 必须**判优**——直接追加会让 prompt 里同时出现"用 v1"和"用 v2"。
///
/// 事实的冲突是冗余，规则的冲突是**矛盾**——后者会改变行为。
pub struct StrategyRuleManager {
    store: StrategyRuleStore,
    chat_model: String,
    /// 文本向量化契约（与事实记忆、知识库共用同一份抽象）。
    ///
    /// 冲突判优只对"足够相似"的旧规则调用 LLM；相似度来自这里。
    /// 注入后测试可以替换成确定性实现，不需要 embedding 接口。
    embedder: Box<dyn Embedder>,
}

impl StrategyRuleManager {
    /// 打开规则库。
    pub fn new(
        db_path: &str,
        chat_model: impl Into<String>,
        embedding_model: impl Into<String>,
    ) -> anyhow::Result<Self> {
        Self::with_embedder(
            db_path,
            chat_model,
            Box::new(ApiEmbedder::new(embedding_model)),
        )
    }

    /// 用自定义向量化器打开规则库（测试或替换后端时使用）。
    pub fn with_embedder(
        db_path: &str,
        chat_model: impl Into<String>,
        embedder: Box<dyn Embedder>,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            store: StrategyRuleStore::open(db_path)?,
            chat_model: chat_model.into(),
            embedder,
        })
    }

    /// 对一段文本求向量。
    async fn embed(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        let mut embeddings = self
            .embedder
            .embed(std::slice::from_ref(&text.to_owned()))
            .await?;
        embeddings
            .pop()
            .ok_or_else(|| anyhow::anyhow!("embedder returned no vector"))
    }

    /// 从执行历史里蒸馏一条策略规则并保存。
    ///
    /// 返回 `Some(id)` 表示已保存，`None` 表示跳过
    /// （提取失败、嵌入失败、或判重后跳过）。
    ///
    /// # 失败不报错
    ///
    /// 规则记忆是**辅助功能**。提取失败不该让整个会话失败——
    /// 那是"少了一条规则"，不是"系统坏了"。
    pub async fn distill(
        &self,
        agent_name: &str,
        execution_history: &str,
    ) -> anyhow::Result<Option<String>> {
        let rule = match self.extract(agent_name, execution_history).await {
            Ok(rule) => rule,
            Err(err) => {
                tracing::warn!("strategy extraction failed: {err}");
                return Ok(None);
            }
        };

        let embedding = match self.embed(&rule.to_embedding_text()).await {
            Ok(embedding) => embedding,
            Err(err) => {
                tracing::warn!("strategy embedding failed: {err}");
                return Ok(None);
            }
        };

        // 找可能冲突的旧规则。
        let candidates = self.find_conflict_candidates(&rule, &embedding).await?;

        if !candidates.is_empty() {
            match self.decide(&rule, &candidates).await? {
                ConflictCheckResult {
                    decision: StrategyDecision::Skip,
                    ..
                } => {
                    tracing::info!("strategy rule skipped as duplicate");
                    return Ok(None);
                }
                ConflictCheckResult {
                    decision: StrategyDecision::Update,
                    target_id: Some(target_id),
                    ..
                } => {
                    // 覆盖：先加新规则，再标记旧规则被取代。
                    //
                    // 顺序很重要——先标记的话，新规则加失败会留下
                    // 一条"没有替代者"的空洞。
                    let id = uuid::Uuid::new_v4().to_string();
                    let new_rule = rule.superseding(target_id.clone());
                    self.store.add(&id, &new_rule, &embedding)?;
                    self.store.mark_superseded(&target_id, &id)?;
                    return Ok(Some(id));
                }
                ConflictCheckResult {
                    decision: StrategyDecision::Delete,
                    target_id: Some(target_id),
                    ..
                } => {
                    // 删除：旧规则已过时，直接移除。
                    self.store.remove(&target_id)?;
                    let id = uuid::Uuid::new_v4().to_string();
                    self.store.add(&id, &rule, &embedding)?;
                    return Ok(Some(id));
                }
                _ => {
                    // Add——继续往下走。
                }
            }
        }

        let id = uuid::Uuid::new_v4().to_string();
        self.store.add(&id, &rule, &embedding)?;
        Ok(Some(id))
    }

    /// 取某个 agent 的生效规则，并渲染成 instructions 片段。
    ///
    /// 返回 `None` 表示没有可用规则——**不注入任何东西**。
    ///
    /// # 为什么规则注入 instructions 而不是作为参考片段
    ///
    /// 事实是"参考"——模型可以自行判断要不要采纳。
    /// 规则是"指令"——它要改变行为。
    ///
    /// 如果把规则也包在 `<PAST_EXPERIENCES>` 里，
    /// 模型会把它当成"别人的做法"而不是"我要遵守的规则"，
    /// 那 Expel 想要的"蒸馏成通用指引"就落空了。
    pub fn instructions_for(&self, agent_name: &str) -> anyhow::Result<Option<String>> {
        let rules = self.store.active_rules(agent_name)?;
        if rules.is_empty() {
            return Ok(None);
        }

        let lines: Vec<String> = rules
            .iter()
            .map(StrategyRule::to_instruction_line)
            .collect();
        let body = lines.join("\n");

        Ok(Some(format!("{STRATEGY_INJECTION_HEADER}\n{body}")))
    }

    /// 取某个 agent 的生效规则。
    pub fn active_rules(&self, agent_name: &str) -> anyhow::Result<Vec<StrategyRule>> {
        self.store.active_rules(agent_name)
    }

    /// 从执行历史里提取策略规则。
    async fn extract(
        &self,
        agent_name: &str,
        execution_history: &str,
    ) -> anyhow::Result<StrategyRule> {
        let prompt = STRATEGY_EXTRACTION_PROMPT.replace("{execution_history}", execution_history);
        let extracted: StrategyExtraction = ask(&self.chat_model, &prompt).await?;

        let rule = extracted.rule.trim();
        let scope = extracted.scope.trim();

        if rule.is_empty() {
            // 没有可复用的教训——这是**正常结果**，不是失败。
            return Err(anyhow::anyhow!(
                "strategy extraction produced an empty rule"
            ));
        }

        Ok(StrategyRule::new(agent_name, rule, scope))
    }

    /// 找出可能与新规则冲突的旧规则。
    async fn find_conflict_candidates(
        &self,
        rule: &StrategyRule,
        embedding: &[f32],
    ) -> anyhow::Result<Vec<StrategyRule>> {
        let active = self.store.active_rules(&rule.agent_name)?;
        if active.is_empty() {
            return Ok(Vec::new());
        }

        // 只把**够相似**的交给 LLM 判优。
        //
        // 相似度不够高的规则讲的是别的事，让 LLM 判"是否矛盾"
        // 只会浪费一次调用，还可能得到乱七八糟的结论。
        let candidates = self
            .store
            .similar_rules(&rule.agent_name, embedding, CONFLICT_CHECK_TOP_K)?
            .into_iter()
            .filter(|(score, _found)| *score >= CONFLICT_CANDIDATE_THRESHOLD)
            .map(|(_score, found)| found)
            .collect::<Vec<_>>();

        Ok(candidates)
    }

    /// 让 LLM 判优：新规则与旧规则是什么关系。
    async fn decide(
        &self,
        rule: &StrategyRule,
        candidates: &[StrategyRule],
    ) -> anyhow::Result<ConflictCheckResult> {
        let existing = candidates
            .iter()
            .map(|candidate| format!("- [{}] {}", candidate.scope, candidate.rule))
            .collect::<Vec<_>>()
            .join("\n");

        let prompt = STRATEGY_CONFLICT_CHECK_PROMPT
            .replace("{existing_rules}", &existing)
            .replace("{new_rule}", &rule.rule)
            .replace("{new_scope}", &rule.scope);

        let verdict: ConflictVerdict = ask(&self.chat_model, &prompt).await?;

        let decision = verdict.decision;

        Ok(ConflictCheckResult {
            decision,
            target_id: candidates
                .first()
                .and_then(|candidate| candidate.id.clone()),
            reason: verdict.reason,
        })
    }
}

/// 提取结果的结构化响应。
///
/// 用类型化的 `ask`（带 JSON Schema）而不是手写 `serde_json::from_str`——
/// 后者要自己解析模型返回的字符串，前者由 `ask` 保证响应符合 schema。
#[derive(Debug, Clone, serde::Deserialize, schemars::JsonSchema)]
pub struct StrategyExtraction {
    /// 可复用的策略规则。空字符串表示"没有可复用的教训"。
    pub rule: String,
    /// 规则适用的任务类别。
    #[serde(default = "default_scope")]
    pub scope: String,
}

/// 默认 scope。
fn default_scope() -> String {
    "通用".to_owned()
}

/// 冲突判定的结构化响应。
#[derive(Debug, Clone, serde::Deserialize, schemars::JsonSchema)]
pub struct ConflictVerdict {
    /// 决策。
    pub decision: StrategyDecision,
    /// 理由。
    #[serde(default)]
    pub reason: String,
}

/// 便捷别名——便于在 `App` 里共享。
pub type SharedStrategyManager = Arc<StrategyRuleManager>;

/// 让 `TaskMemoryStore` 在这个模块里可见（供上层统一管理两个库）。
pub type SharedTaskMemoryStore = Arc<TaskMemoryStore>;
