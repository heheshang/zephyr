use std::sync::Arc;

use crate::{
    agent::{callback::before_llm_callback::BeforeLlmCallback, event::ContentItem},
    llm::llm_request::LlmRequest,
    memory::strategy_manager::StrategyRuleManager,
    session::model::Session,
};

/// 策略规则注入回调。
///
/// # 与 `MemoryInjectionCallback` 的分工
///
/// | | `MemoryInjectionCallback` | `StrategyInjectionCallback` |
/// |---|---|---|
/// | 注入什么 | 任务事实 | 策略规则 |
/// | 形态 | `<PAST_EXPERIENCES>` 参考片段 | instructions 行为指引 |
/// | 语义 | 「上次是这样」 | 「下次应该这样」 |
///
/// # 为什么规则不包在标签里
///
/// 事实包在 `<PAST_EXPERIENCES>` 里是**对的**——它是"参考"，
/// 模型自行判断要不要采纳。
///
/// 规则包进去就**错了**：模型会把它当成"别人的做法"，
/// 而不是"我要遵守的规则"。那 Expel 想要的
/// "蒸馏成通用指引"就落空了——它需要规则以**指令**的身份出现。
///
/// # 缓存
///
/// 规则**不随查询词变化**——它按 agent 分桶，与当前问题无关。
/// 所以加载一次就够，不需要像事实那样按查询词缓存。
///
/// 但规则**会变**（新增、覆盖、过期），
/// 所以缓存带一个 TTL，避免规则更新后长期不生效。
pub struct StrategyInjectionCallback {
    strategy_manager: Arc<StrategyRuleManager>,
    agent_name: String,
    cache: std::sync::Mutex<Option<CachedRules>>,
}

/// 缓存的规则文本。
struct CachedRules {
    /// 缓存时刻（epoch 秒）。
    at: i64,
    /// 渲染好的 instructions 片段。
    text: Option<String>,
}

/// 规则缓存的有效期（秒）。
///
/// 规则不会每轮都变，但也不能永久缓存——
/// 规则更新（新增/覆盖/淘汰）后应该 reasonably 快生效。
const CACHE_TTL_SECONDS: i64 = 60;

impl StrategyInjectionCallback {
    /// 建一个回调。
    pub fn new(strategy_manager: Arc<StrategyRuleManager>, agent_name: impl Into<String>) -> Self {
        Self {
            strategy_manager,
            agent_name: agent_name.into(),
            cache: std::sync::Mutex::new(None),
        }
    }

    /// 取当前 agent 的规则文本。
    fn rules(&self) -> Option<String> {
        // 先看缓存。
        if let Ok(guard) = self.cache.lock()
            && let Some(cached) = guard.as_ref()
        {
            let age = chrono::Utc::now().timestamp() - cached.at;
            if age < CACHE_TTL_SECONDS {
                return cached.text.clone();
            }
        }

        // 缓存过期或没有——重新加载。
        //
        // 加载失败时**不缓存**：失败不该被固化，
        // 下一步还会重试（跟事实记忆一样的策略）。
        let text = match self.strategy_manager.instructions_for(&self.agent_name) {
            Ok(text) => text,
            Err(err) => {
                tracing::warn!("strategy injection load failed: {err}");
                return None;
            }
        };

        if let Ok(mut guard) = self.cache.lock() {
            *guard = Some(CachedRules {
                at: chrono::Utc::now().timestamp(),
                text: text.clone(),
            });
        }

        text
    }

    /// 从请求里取出 agent 名。
    ///
    /// 优先用请求里的（不同 agent 走不同提示词），
    /// 找不到时用构造时指定的。
    fn resolve_agent(&self, request: &LlmRequest) -> String {
        request
            .contents
            .iter()
            .rev()
            .find_map(|item| match item {
                ContentItem::Message(msg) if msg.role == "system" => {
                    // 系统消息里带 "[agent: xxx]" 标记时才用。
                    msg.content
                        .split("[agent:")
                        .nth(1)
                        .and_then(|rest| rest.split(']').next())
                        .map(|name| name.trim().to_owned())
                }
                _ => None,
            })
            .unwrap_or_else(|| self.agent_name.clone())
    }
}

#[async_trait::async_trait]
impl BeforeLlmCallback for StrategyInjectionCallback {
    async fn before_llm_call(&self, _session: &mut Session, request: &mut LlmRequest) {
        let agent = self.resolve_agent(request);

        // 规则按 agent 分桶——当前 agent 没有规则就不注入。
        let Some(text) = self.rules() else {
            return;
        };

        if agent != self.agent_name {
            // 规则是按 agent 分桶的，取到别的 agent 的规则就**不注入**——
            // 数学 agent 的经验不该进 coder 的提示词。
            tracing::debug!(
                "skipping strategy injection: cached rules are for '{}' but request is for '{}'",
                self.agent_name,
                agent
            );
            return;
        }

        tracing::info!("injected strategy rules:\n{text}");
        request.append_instruction(text);
    }
}
