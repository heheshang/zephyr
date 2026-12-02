use std::{collections::HashMap, sync::Arc};

use async_openai::types::chat::{ChatCompletionTool, ChatCompletionTools, FunctionObjectArgs};

use crate::{
    agent::context::ExecutionContext,
    tool::{
        calculator::CalculatorTool,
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

/// 工具箱：一个 agent 可用的工具集合。
///
/// # 为什么不是 `HashMap<String, Box<dyn Tool>>`
///
/// 裸 `HashMap` 有三个问题：
///
/// 1. **双重包装噪音**：每个调用点都要写 `Box::new(...)` 与 `to_owned()`，
///    而"工具名从哪来"没有统一出口——手写字符串字面量与 `tool.name()`
///    混用时很容易写错。
/// 2. **多解一层引用**：`get()` 返回 `Option<&Box<dyn Tool>>`，
///    调用方还要再解一次 `&**`。
/// 3. **遍历顺序不确定**：`HashMap` 的迭代顺序随机，而 `/tools` 输出、
///    Agent Card 生成都依赖稳定的顺序——每个调用点各写一遍 `sort()`
///    既冗余又容易漏。
///
/// 这里用一个具名类型把这些事情收拢：插入时统一取工具自己的名字，
/// 读取时直接拿到 `&dyn Tool`，列出名字时**已排好序**。
///
/// # 命名冲突策略
///
/// [`ToolBox::insert`] 遵循 `HashMap` 语义——**后写覆盖先写**。
/// 但"远端 A2A agent 的工具名撞上本地工具名"这种场景，
/// 覆盖会让本地工具凭空消失，因此另提供
/// [`ToolBox::insert_if_absent`]：**已存在则不覆盖**。
pub struct ToolBox {
    tools: HashMap<String, Box<dyn Tool>>,
}

impl ToolBox {
    /// 新建一个空工具箱。
    pub fn new() -> Self {
        Self {
            tools: HashMap::new(),
        }
    }

    /// 插入一个工具，工具名取自 `tool.name()`。
    ///
    /// 同名工具会**被覆盖**（与 `HashMap::insert` 一致）。
    pub fn insert(&mut self, tool: Box<dyn Tool>) -> Option<Box<dyn Tool>> {
        self.tools.insert(tool.name().to_owned(), tool)
    }

    /// 插入一个工具，但**不覆盖**同名工具。
    ///
    /// 返回 `true` 表示插入成功，`false` 表示已有同名工具被保留。
    ///
    /// # 什么时候用
    ///
    /// 当工具名来自**外部**（远端 A2A agent 的 Agent Card）时，
    /// 覆盖本地工具是不可接受的：那个工具会凭空消失，
    /// 表现为"某个能力莫名失联"，很难排查。
    pub fn insert_if_absent(&mut self, tool: Box<dyn Tool>) -> bool {
        let name = tool.name().to_owned();
        if self.tools.contains_key(&name) {
            return false;
        }
        self.tools.insert(name, tool);
        true
    }

    /// 移除一个工具并返回它。
    ///
    /// # 什么时候用
    ///
    /// **把工具从一个工具箱挪到另一个工具箱**时（"搬运"而非"复制"）：
    /// 拿走之后原箱里就不再有它，避免同一个工具同时出现在两个 agent 的
    /// 工具箱里。
    ///
    /// 返回 `None` 表示工具箱里没有这个名字的工具——
    /// 这在"可选能力缺失"时是**正常情况**，调用方据此跳过即可。
    pub fn remove(&mut self, name: &str) -> Option<Box<dyn Tool>> {
        self.tools.remove(name)
    }

    /// 按名字取工具。
    pub fn get(&self, name: &str) -> Option<&dyn Tool> {
        self.tools.get(name).map(|tool| tool.as_ref())
    }

    /// 是否含有指定名字的工具。
    pub fn contains(&self, name: &str) -> bool {
        self.tools.contains_key(name)
    }

    /// 工具数量。
    pub fn len(&self) -> usize {
        self.tools.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// 列出全部工具名，**按字典序排列**。
    ///
    /// 排序收进类型里，`/tools` 输出与 Agent Card 生成就不必各写一遍。
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.tools.keys().cloned().collect();
        names.sort();
        names
    }

    /// 遍历工具（顺序不确定，仅供需要全部访问的场景）。
    pub fn iter(&self) -> impl Iterator<Item = (&String, &dyn Tool)> {
        self.tools.iter().map(|(name, tool)| (name, tool.as_ref()))
    }
}

impl Default for ToolBox {
    fn default() -> Self {
        Self::new()
    }
}

impl FromIterator<Box<dyn Tool>> for ToolBox {
    fn from_iter<T: IntoIterator<Item = Box<dyn Tool>>>(iter: T) -> Self {
        let mut toolbox = ToolBox::new();
        for tool in iter {
            toolbox.insert(tool);
        }
        toolbox
    }
}

/// 不依赖 MCP 的基础工具集。
///
/// 交互式入口在 MCP 启动失败时会回退到它，保证仍然可以对话和使用本地工具。
///
/// # 为什么这里没有"故意失败"的工具
///
/// 演示用的失败工具（[`crate::tool::failing_tools::AlwaysFailingWikipediaTool`]）
/// **不属于生产工具集**：它存在的意义是演示"工具失败后如何反思"，
/// 放进生产路径会让模型在真实对话里反复撞上一个必然失败的调用。
/// 需要它的示例显式插入即可。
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
    ];

    tools.into_iter().collect()
}

pub async fn build_toolbox() -> anyhow::Result<ToolBox> {
    let mut toolbox = build_basic_toolbox();

    let mcp_client = Arc::new(McpClient::connect().await?);
    for tool in mcp_client.list_tools().await? {
        let mcp_tool = McpTool::new(mcp_client.clone(), tool);
        toolbox.insert(Box::new(mcp_tool));
    }

    Ok(toolbox)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::context::ExecutionContext;
    use crate::tool::calculator::CalculatorTool;
    use crate::tool::failing_tools::AlwaysFailingWikipediaTool;

    /// 只关心**名字**的测试工具。
    ///
    /// `ToolBox` 以工具自己的名字为键，所以要构造"两个同名工具"
    /// 就需要一个能指定名字的壳。
    struct NamedTool(&'static str);

    #[async_trait::async_trait]
    impl Tool for NamedTool {
        fn name(&self) -> &str {
            self.0
        }

        fn description(&self) -> &str {
            "a test tool"
        }

        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({"type": "object", "properties": {}})
        }

        async fn execute(
            &self,
            _args: &str,
            _ctx: &ExecutionContext,
        ) -> anyhow::Result<String> {
            Ok(String::new())
        }
    }

    #[test]
    fn insert_keys_tools_by_their_own_name() {
        let mut toolbox = ToolBox::new();
        toolbox.insert(Box::new(CalculatorTool));

        // 键必须来自 `tool.name()`，而不是调用点手写的字符串——
        // 否则名字写错时工具会"插进去但找不到"。
        assert!(toolbox.contains("calculator"));
        assert_eq!(
            toolbox.get("calculator").map(|t| t.name()),
            Some("calculator")
        );
    }

    #[test]
    fn insert_overwrites_a_same_named_tool() {
        let mut toolbox = ToolBox::new();
        toolbox.insert(Box::new(NamedTool("dup")));
        toolbox.insert(Box::new(NamedTool("dup")));

        // `insert` 遵循 HashMap 语义：后写覆盖先写。
        assert_eq!(toolbox.len(), 1);
        assert!(toolbox.contains("dup"));
    }

    #[test]
    fn insert_if_absent_keeps_the_existing_tool() {
        let mut toolbox = ToolBox::new();
        toolbox.insert(Box::new(NamedTool("dup")));

        // 远端 A2A agent 的工具名可能撞上本地工具名——
        // 覆盖会让本地工具凭空消失，所以这条路径必须"不覆盖"。
        let inserted = toolbox.insert_if_absent(Box::new(NamedTool("other")));
        assert!(inserted);
        assert_eq!(toolbox.len(), 2);

        // 同名工具：应当被拒绝。
        let inserted = toolbox.insert_if_absent(Box::new(NamedTool("dup")));
        assert!(!inserted);
        assert_eq!(toolbox.len(), 2);
    }

    #[test]
    fn remove_takes_the_tool_out_of_the_box() {
        let mut toolbox = ToolBox::new();
        toolbox.insert(Box::new(CalculatorTool));

        // 搬运场景：把工具从一个箱挪到另一个箱，原箱里不该再有。
        let moved = toolbox.remove("calculator").expect("应当能取出工具");
        assert_eq!(moved.name(), "calculator");
        assert!(!toolbox.contains("calculator"));
        assert!(toolbox.is_empty());

        // 取不存在的工具返回 None——这是"可选能力缺失"的正常情况。
        assert!(toolbox.remove("calculator").is_none());
    }

    #[test]
    fn names_are_sorted_for_stable_output() {
        let mut toolbox = ToolBox::new();
        toolbox.insert(Box::new(AlwaysFailingWikipediaTool));
        toolbox.insert(Box::new(CalculatorTool));

        // `HashMap` 的遍历顺序是随机的；`names()` 必须给出稳定顺序，
        // 否则 `/tools` 输出与 Agent Card 每次都不一样。
        assert_eq!(toolbox.names(), vec!["calculator", "get_wikipedia_page"]);
    }

    #[test]
    fn basic_toolbox_excludes_the_demo_failure_tool() {
        let toolbox = build_basic_toolbox();

        // 生产工具集里不该有那个必然失败的演示工具——
        // 真实对话里模型会反复撞上它。
        assert!(!toolbox.contains("get_wikipedia_page"));
        assert!(toolbox.contains("calculator"));
    }
}
