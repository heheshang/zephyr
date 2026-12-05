use anyhow::Context;
use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};

use crate::constant::REFLECTION_TOOL_NAME;
use crate::{agent::context::ExecutionContext, tool::Tool};

pub struct ReflectionTool;

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ReflectionArgs {
    /// Your assessment of the current situation and next direction.
    pub analysis: String,

    /// Set to true if the current plan needs modification.
    #[serde(default)]
    pub need_replan: bool,
}

#[async_trait::async_trait]
impl Tool for ReflectionTool {
    fn name(&self) -> &str {
        REFLECTION_TOOL_NAME
    }

    fn description(&self) -> &str {
        r#"Pause and analyze progress before continuing.

WHEN TO USE:
1. PROGRESS REVIEW - After completing a meaningful step
   "Kipchoge's record found: 2:01:09. Moving to moon distance research."
2. ERROR ANALYSIS - When a tool fails or returns unexpected results
   "Wikipedia tool failed. Cause: service unavailable. Alternative: use web search."
3. RESULT SYNTHESIS - When combining information from multiple sources
   "Two different moon distances found. Problem asks for closest approach, so using perigee: 356,500km."
4. SELF CHECK - Before providing final answer
   "Have all required data: marathon pace 20.81km/h, moon distance 356,500km. Ready to calculate."

WHEN NOT TO USE:
- After every single tool call (excessive overhead)
- During simple, straightforward operations
- When everything is proceeding as expected"#
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::to_value(schema_for!(ReflectionArgs))
            .expect("Failed to serialize reflection parameters schema")
    }

    async fn execute(
        &self,
        args_json: &str,
        _context: &ExecutionContext,
    ) -> anyhow::Result<String> {
        let args = ReflectionArgs::parse(args_json)?;
        Ok(reflection(&args.analysis, args.need_replan))
    }
}

impl ReflectionArgs {
    /// 解析反思参数。
    ///
    /// # 为什么要有这个方法
    ///
    /// 运行时要读 `need_replan` 来决定**是否重规划**，
    /// 工具本身要读 `analysis` 来生成文案。
    /// 两处都解析同一份 JSON——解析规则必须只有一份，
    /// 否则将来加了字段就会两边不一致。
    pub fn parse(args_json: &str) -> anyhow::Result<Self> {
        serde_json::from_str(args_json).context("invalid reflection arguments")
    }

    /// 反思的分析文本。
    ///
    /// 解析失败时返回占位符——失败不该让整条消息消失。
    pub fn analysis_or_placeholder(args_json: &str) -> String {
        Self::parse(args_json)
            .map(|args| args.analysis)
            .unwrap_or_else(|_| "(no analysis provided)".to_owned())
    }

    /// 这份参数是否请求了重新规划。
    ///
    /// 解析失败时返回 `false`——**一个坏参数不该触发控制流突变**。
    /// 那会让一次格式错误变成一次行为改写。
    pub fn needs_replan(args_json: &str) -> bool {
        Self::parse(args_json)
            .map(|args| args.need_replan)
            .unwrap_or(false)
    }
}

pub fn reflection(analysis: &str, need_replan: bool) -> String {
    if need_replan {
        format!("Reflection recorded (REPLAN NEEDED): {analysis}")
    } else {
        format!("Reflection recorded: {analysis}")
    }
}

#[cfg(test)]
mod reflection_tool_tests {
    use super::*;

    #[test]
    fn need_replan_defaults_to_false() {
        let args: ReflectionArgs = serde_json::from_str(r#"{"analysis":"ok"}"#).unwrap();
        assert!(!args.need_replan);
    }

    #[test]
    fn schema_does_not_require_need_replan() {
        let schema = ReflectionTool.parameters();
        let required = schema["required"].as_array().unwrap();
        assert!(required.iter().all(|v| v != "need_replan"));
    }
}
