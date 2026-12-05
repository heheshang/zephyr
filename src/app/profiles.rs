//! Agent 装配策略：名字、描述、步数预算、模型与工具归属。
//!
//! # 为什么从 builder 里抽出来
//!
//! 之前 `build_app` 里散落着：
//!
//! ```text
//!  if let Some(calculator) = available_tools.remove("calculator") { ... }
//!  if let Some(web_search) = available_tools.remove("web_search") { ... }
//!  researcher_tools.insert(Box::new(GithubStarsTool));
//!  coder_tools.insert(Box::new(ReadFileTool));
//!  ```
//!
//! 以及每个 `make_agent(...)` 都写死模型常量。结果是：
//!
//! - "谁拥有哪些工具"没有一个可读的来源；
//! - 想给某个 agent 换模型必须改代码；
//! - 新增一个 agent 时容易漏掉工具搬运。
//!
//! 这里把每个 agent 的**静态装配意图**收敛成 [`AgentProfile`]。
//! 工具仍然从共享池里"搬运"而不是复制，保持原有的所有权语义。
//!
//! # 为什么不用 JSON 配置
//!
//! 当前工具集合与 agent 树是编译期固定的；引入 JSON 只会多一层
//! 解析与校验，却换不来动态扩展（工具本身还是得在代码里注册）。
//! 模型覆盖已经可以通过环境变量完成；等真的需要运行时增删 agent 时，
//! 再把 [`PROFILES`] 换成可加载的配置。

use crate::{
    constant::{
        CALCULATOR_TOOL_NAME, GITHUB_STARS_TOOL_NAME, GPT_6_LUNA_PRO_MODEL, LIST_FILES_TOOL_NAME,
        MODEL_ASSISTANT_ENV, MODEL_CODER_ENV, MODEL_MATH_ENV, MODEL_RESEARCHER_ENV,
        READ_FILE_TOOL_NAME, WEB_SEARCH_TOOL_NAME,
    },
    env::env_non_empty,
    tool::ToolBox,
};

/// 一个 agent 的静态装配描述。
#[derive(Debug, Clone, Copy)]
pub struct AgentProfile {
    /// agent 名（也是会话/提示词/策略规则的归因键）。
    pub name: &'static str,
    /// 给协调员看的职责描述。
    pub description: &'static str,
    /// 默认模型。
    pub default_model: &'static str,
    /// 覆盖模型名的环境变量。
    pub model_env: &'static str,
    /// 单个 agent 的步数预算。
    pub max_steps: usize,
    /// 从共享工具箱里**搬走**的工具名。
    ///
    /// 根助手不列出工具，它拿到的是所有未被专家搬走的部分。
    pub tools: &'static [&'static str],
}

impl AgentProfile {
    /// 当前生效的模型名：环境变量覆盖 > 默认值。
    pub fn model(&self) -> String {
        env_non_empty(self.model_env).unwrap_or_else(|| self.default_model.to_owned())
    }

    /// 从共享池里搬走本 agent 声明的工具。
    ///
    /// 不存在的工具会被静默跳过——它们可能是可选能力（MCP 未连上、
    /// 沙箱未启用），这不该阻止 agent 启动。
    pub fn take_tools(&self, pool: &mut ToolBox) -> ToolBox {
        let mut toolbox = ToolBox::new();
        for name in self.tools {
            if let Some(tool) = pool.remove(name) {
                toolbox.insert(tool);
            }
        }
        toolbox
    }
}

/// 根助手：接收所有未被专家搬走的工具。
pub const ASSISTANT: AgentProfile = AgentProfile {
    name: "assistant",
    description: "通用助手，负责理解任务并分派专家",
    default_model: GPT_6_LUNA_PRO_MODEL,
    model_env: MODEL_ASSISTANT_ENV,
    max_steps: 24,
    tools: &[],
};

/// 联网检索与 GitHub 数据专家。
pub const RESEARCHER: AgentProfile = AgentProfile {
    name: "researcher",
    description: "联网检索与 GitHub 数据专家",
    default_model: GPT_6_LUNA_PRO_MODEL,
    model_env: MODEL_RESEARCHER_ENV,
    max_steps: 12,
    tools: &[WEB_SEARCH_TOOL_NAME, GITHUB_STARS_TOOL_NAME],
};

/// 数学计算专家。
pub const MATH: AgentProfile = AgentProfile {
    name: "math",
    description: "数学计算专家",
    default_model: GPT_6_LUNA_PRO_MODEL,
    model_env: MODEL_MATH_ENV,
    max_steps: 6,
    tools: &[CALCULATOR_TOOL_NAME],
};

/// 代码执行与沙箱专家。
///
/// `execute_python` / `bash_tool` 由沙箱注册器直接放进 coder 工具箱，
/// 不从共享池搬运，因此不列在这里。
pub const CODER: AgentProfile = AgentProfile {
    name: "coder",
    description: "代码执行与沙箱专家",
    default_model: GPT_6_LUNA_PRO_MODEL,
    model_env: MODEL_CODER_ENV,
    max_steps: 12,
    tools: &[READ_FILE_TOOL_NAME, LIST_FILES_TOOL_NAME],
};

/// 全部 agent 的静态装配表。
pub const PROFILES: &[AgentProfile] = &[ASSISTANT, RESEARCHER, MATH, CODER];

/// 按名字查 profile。
pub fn profile(name: &str) -> Option<&'static AgentProfile> {
    PROFILES.iter().find(|profile| profile.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_names_are_unique() {
        let mut names: Vec<&str> = PROFILES.iter().map(|profile| profile.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), PROFILES.len());
    }

    #[test]
    fn take_tools_moves_only_the_declared_tools() {
        let mut pool = crate::tool::build_basic_toolbox();
        assert!(pool.contains(CALCULATOR_TOOL_NAME));
        assert!(pool.contains(WEB_SEARCH_TOOL_NAME));

        let math_tools = MATH.take_tools(&mut pool);

        assert!(math_tools.contains(CALCULATOR_TOOL_NAME));
        assert!(!pool.contains(CALCULATOR_TOOL_NAME));
        assert!(
            pool.contains(WEB_SEARCH_TOOL_NAME),
            "未声明的工具必须留在池里"
        );
    }

    #[test]
    fn a_missing_tool_is_skipped() {
        let mut pool = ToolBox::new();
        let tools = CODER.take_tools(&mut pool);
        assert!(tools.is_empty());
    }
}
