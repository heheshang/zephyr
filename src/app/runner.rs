//! 在**指定提示词版本**下跑一次 agent 树。
//!
//! # 这个模块解决什么
//!
//! 建议 5 原本设想了一个通用入口：
//!
//! ```text
//!   run_with_instructions(base, overrides, input)
//! ```
//!
//! 其中 `overrides` 是 `agent 名 → 新 instructions`。
//! 本模块把它落成实。
//!
//! # 为什么它与 `ReplayRunner` 不重复
//!
//! 两者都做「换提示词再跑」，但用途不同：
//!
//! | | `ReplayRunner` | 本模块 |
//! |---|---|---|
//! | 换几个 agent | **一个** | **任意多个** |
//! | 输入来源 | `Evidence.input` | 任意字符串 |
//! | 输出 | `ReplayResult`（判定器形状） | `AgentResult`（原始结果） |
//! | 用途 | 判定候选提示词好坏 | **多 agent 的整体对比** |
//!
//! `ReplayRunner` 是**判定专用**的窄接口——它只服务"这个候选比基线好吗"
//! 这个问题。本模块是**通用**的：想用候选提示词跑一次看看会怎样，
//! 不想引入判定语义时用它。
//!
//! # 变量隔离
//!
//! 派生出的树与基线树**共享**：
//!
//! - 工具箱（`Arc<ToolBox>`）
//! - 观察器
//! - callbacks
//!
//! 只有 **instructions** 不同。
//!
//! 这一点是评估有效性的前提：若候选树与基线树在别处也不同，
//! "差异来自 prompt"这个归因就不成立了。
//! [`crate::agent::tree::derive_tree`] 保证了这一点。

use std::collections::HashMap;
use std::sync::Arc;

use crate::{
    agent::{
        context::ExecutionContext, model::Agent, runtime::push_user_message, tree::derive_tree,
    },
    session::model::Session,
};

/// 在指定提示词版本下跑一次 agent 树的结果。
#[derive(Debug)]
pub struct RunOutcome {
    /// 跑出来的最终输出。
    pub output: String,
    /// 实际调用的工具（名字 + 参数）。
    pub tools_called: Vec<(String, serde_json::Value)>,
    /// 完整轨迹（与采集层同格式）。
    pub transcript: Vec<serde_json::Value>,
    /// 运行是否正常结束。
    ///
    /// 候选提示词导致 agent 报错**也是有效结果**——
    /// 那本身就是"这个候选不好"的证据。
    pub success: bool,
    /// 错误信息。
    pub error: Option<String>,
}

/// 在指定提示词版本下跑一次 agent 树。
///
/// # 参数
///
/// - `base`：基线 agent 树（根节点）。
/// - `overrides`：agent 名 → 新 instructions。
///   **可以同时替换多个 agent**——这是本模块与 `ReplayRunner` 的关键差别。
/// - `input`：用户输入。
///
/// # 为什么必须整树一起派生
///
/// `src/agent/tree.rs` 用 `Weak<Agent>` + `OnceLock` 表达父子关系。
/// 只派生一个节点会得到一棵**断链的树**——转移能力静默失效。
/// [`derive_tree`] 递归派生整棵树，正确处理了这一点。
///
/// # 会话隔离
///
/// 每次调用用**独立会话**（`run-<uuid>`）：
///
/// - 不污染基线会话；
/// - 不受历史事件影响——否则候选跑的是"接在基线后续上"的对话，
///   而基线跑的是"从零开始"的对话，两者不可比。
///
/// # 返回
///
/// 运行结果。**失败也是有效结果**——见 [`RunOutcome::success`]。
pub async fn run_with_instructions(
    base: &Arc<Agent>,
    overrides: &HashMap<String, Vec<String>>,
    input: &str,
) -> anyhow::Result<RunOutcome> {
    let candidate_root = derive_tree(base, overrides)?;

    let session_id = format!("run-{}", uuid::Uuid::new_v4());
    let mut context = ExecutionContext::new(Session::new(session_id, None));
    push_user_message(&mut context, input);

    match candidate_root.run_in_context(context.clone()).await {
        Ok(agent_result) => {
            let transcript = crate::eval::transcript::TranscriptBuilder::from_events(
                &agent_result.context.session.events,
            );

            let tools_called = transcript.tool_calls();

            let output = transcript.final_output().unwrap_or_default();

            Ok(RunOutcome {
                output,
                tools_called,
                transcript: transcript
                    .messages
                    .into_iter()
                    .map(|message| serde_json::to_value(message).unwrap_or(serde_json::Value::Null))
                    .collect(),
                success: true,
                error: None,
            })
        }
        Err(error) => Ok(RunOutcome {
            output: String::new(),
            tools_called: Vec::new(),
            transcript: Vec::new(),
            success: false,
            error: Some(format!("{error:#}")),
        }),
    }
}

/// 用**基线**提示词跑一次——与 [`run_with_instructions`] 的对照基准。
///
/// # 为什么要单独一个函数
///
/// 对照实验要求基线与候选**除了 instructions 以外完全一致**。
/// 若基线走的是"直接用原树"，而候选走的是"派生树"，
/// 两者在 callbacks 的注册顺序等细节上可能有差异——
/// 那会让差异里混入"非 prompt 因素"。
///
/// 所以基线也走一遍派生（只是 overrides 为空），
/// 保证两条路径**只有 instructions 不同**。
pub async fn run_baseline(base: &Arc<Agent>, input: &str) -> anyhow::Result<RunOutcome> {
    run_with_instructions(base, &HashMap::new(), input).await
}
