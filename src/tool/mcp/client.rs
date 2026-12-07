use rmcp::{
    RoleClient, ServiceExt,
    model::{CallToolRequestParams, Tool},
    service::RunningService,
    transport::{ConfigureCommandExt, TokioChildProcess},
};
use tokio::process::Command;

pub struct McpClient {
    service: RunningService<RoleClient, ()>,
}

impl McpClient {
    /// 启动项目自带的 Wikipedia MCP 子进程并接入。
    pub async fn connect() -> anyhow::Result<Self> {
        Self::connect_command(Command::new("cargo").configure(|cmd| {
            cmd.args(["run", "--quiet", "--bin", "wikipedia_mcp_server"]);
        }))
        .await
    }

    /// 用给定的子进程命令接入 MCP 服务。
    ///
    /// 抽出来是为了让测试能直接启动**已构建**的二进制
    /// （`CARGO_BIN_EXE_wikipedia_mcp_server`），而不是在测试里再嵌一层
    /// `cargo run`——那会和正在运行的测试共享构建锁，容易死锁。
    pub async fn connect_command(command: Command) -> anyhow::Result<Self> {
        let service = ().serve(TokioChildProcess::new(command)?).await?;
        Ok(Self { service })
    }

    pub async fn list_tools(&self) -> anyhow::Result<Vec<Tool>> {
        let result = self.service.list_tools(Default::default()).await?;
        Ok(result.tools)
    }

    pub async fn call_tool(
        &self,
        name: &str,
        arguments: serde_json::Value,
    ) -> anyhow::Result<String> {
        let params = CallToolRequestParams::new(name.to_string())
            .with_arguments(arguments.as_object().cloned().unwrap_or_default());
        let result = self.service.call_tool(params).await?;

        let text = result
            .content
            .iter()
            .filter_map(|block| block.as_text().map(|t| t.text.clone()))
            .collect::<Vec<_>>()
            .join("\n");

        // MCP 用 `isError: true` 表达"工具执行失败"（例如参数校验失败）。
        // 若把它当成功文本返回，模型会把错误消息当成正常结果继续推理。
        if result.is_error == Some(true) {
            anyhow::bail!("MCP tool '{name}' failed: {text}");
        }

        Ok(text)
    }
}
