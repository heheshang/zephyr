use std::{collections::HashMap, sync::Arc};

use async_openai::types::chat::{ChatCompletionTool, ChatCompletionTools, FunctionObjectArgs};

use crate::{
    agent::context::ExecutionContext,
    tool::{
        calculator::CalculatorTool,
        failing_tools::AlwaysFailingWikipediaTool,
        file::{
            delete::DeleteFileTool, list::ListFileTool, read::ReadFileTool,
            read_media::ReadMediaTool, unzip::UnzipFileTool,
        },
        mcp::{client::McpClient, mcp_tool::McpTool},
        planning::CreateTasksTool,
        reflection::ReflectionTool,
        web_search::WebSearchTool,
    },
};
pub mod agent_tool;
pub mod calculator;
pub mod code;
pub mod failing_tools;
pub mod file;
pub mod final_answer;
pub mod github_stars;
pub mod knowledge_tool;
pub mod mcp;
pub mod memory_tool;
pub mod planning;
pub mod reflection;
pub mod transfer;
pub mod web_search;

pub use agent_tool::AgentTool;
pub use github_stars::GithubStarsTool;
pub use transfer::TransferTool;

#[async_trait::async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn parameters(&self) -> serde_json::Value;
    async fn execute(&self, args_json: &str, context: &ExecutionContext) -> anyhow::Result<String>;

    /// 这个工具执行前是否需要用户点头。
    ///
    /// 默认 `false`——绝大多数工具是只读或无副作用的，让用户为每次调用
    /// 点确认会把终端变成点不完的弹窗。只有**会改变外部状态**的工具
    /// （删文件、跑代码、传文件）才该覆写为 `true`。
    fn requires_confirmation(&self) -> bool {
        false
    }

    fn confirmation_message_template(&self) -> &str {
        "The agent wants to execute '{name}' with arguments: {arguments}. Do you approve?"
    }

    fn get_confirmation_message(&self, arguments: &serde_json::Value) -> String {
        self.confirmation_message_template()
            .replace("{name}", self.name())
            .replace("{arguments}", &arguments.to_string())
    }

    fn definition(&self) -> anyhow::Result<ChatCompletionTools> {
        let function = FunctionObjectArgs::default()
            .name(self.name())
            .description(self.description())
            .parameters(self.parameters())
            .build()
            .map_err(|e| {
                anyhow::anyhow!("Failed to build tool definition for {}: {e}", self.name())
            })?;

        Ok(ChatCompletionTools::Function(ChatCompletionTool {
            function,
        }))
    }
}

pub type ToolBox = HashMap<String, Box<dyn Tool>>;

/// 不依赖 MCP 的基础工具集。
///
/// 交互式入口在 MCP 启动失败时会回退到它，保证仍然可以对话和使用本地工具。
pub fn build_basic_toolbox() -> ToolBox {
    let tools: Vec<Box<dyn Tool>> = vec![
        Box::new(CalculatorTool),
        Box::new(WebSearchTool),
        Box::new(UnzipFileTool),
        Box::new(ListFileTool),
        Box::new(DeleteFileTool),
        Box::new(ReadFileTool),
        Box::new(ReadMediaTool),
        Box::new(CreateTasksTool),
        Box::new(ReflectionTool),
        Box::new(AlwaysFailingWikipediaTool),
    ];

    tools
        .into_iter()
        .map(|tool| (tool.name().to_owned(), tool))
        .collect()
}

pub async fn build_toolbox() -> anyhow::Result<ToolBox> {
    let mut toolbox = build_basic_toolbox();

    let mcp_client = Arc::new(McpClient::connect().await?);
    for tool in mcp_client.list_tools().await? {
        let mcp_tool = McpTool::new(mcp_client.clone(), tool);
        toolbox.insert(mcp_tool.name().to_owned(), Box::new(mcp_tool));
    }

    Ok(toolbox)
}
