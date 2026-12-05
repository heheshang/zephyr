//! 进化评估的隔离边界（工具白名单）的集成测试。
//!
//! # 为什么需要这个文件
//!
//! 单元测试（`src/evolution/isolation.rs`）锁的是「白名单怎么推导」；
//! 这里锁的是**整条链路**：
//!
//! ```text
//! 用例的 expected_tools → 白名单 → 评估期工具箱
//!      → 危险工具（删文件 / 跑代码 / 传文件）**不在**工具箱里
//! ```
//!
//! 链路上任何一环没接上，单元测试照样全绿——
//! 但评估期 agent 照样挂着 `bash_tool`，一次「进化」= 一次不受限的代码执行。

use std::collections::BTreeSet;
use std::sync::Arc;

use zephyr::agent::model::Agent;
use zephyr::evolution::{
    case::EvolutionCase,
    isolation::{allowed_tools, fallback_allowed_tools, is_dangerous},
};
use zephyr::tool::Tool;
use zephyr::tool::final_answer::FinalAnswerTool;

/// 一个只有名字、没有实际行为的工具（只用于占位危险工具）。
struct NamedTool {
    name: String,
}

impl NamedTool {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
        }
    }
}

#[async_trait::async_trait]
impl Tool for NamedTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        "占位工具"
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({"type": "object", "properties": {}})
    }

    async fn execute(
        &self,
        _args_json: &str,
        _context: &zephyr::agent::context::ExecutionContext,
    ) -> anyhow::Result<String> {
        Ok("ok".to_owned())
    }
}

fn case(case_id: &str, tools: &[&str]) -> EvolutionCase {
    EvolutionCase {
        case_id: case_id.to_owned(),
        agent_name: "assistant".to_owned(),
        input: format!("输入 {case_id}"),
        expected_tools: tools.iter().map(|tool| (*tool).to_owned()).collect(),
        expected_tool_arguments: Default::default(),
        expected_outcome_facts: Default::default(),
        success_criteria: None,
        tier: "regression".to_owned(),
    }
}

/// 造一个带工具箱的基线 agent。
///
/// 工具箱里刻意塞进危险工具——基线 agent 在生产环境是有这些工具的，
/// 隔离是**评估期**的事，不能靠「基线本来就没有」蒙混过关。
fn baseline_with_dangerous_tools() -> (String, Arc<Agent>) {
    let mut toolbox = zephyr::tool::ToolBox::new();
    toolbox.insert(Box::new(zephyr::tool::calculator::CalculatorTool));
    toolbox.insert(Box::new(FinalAnswerTool::<String>::new()));
    // `search_knowledge` 用占位工具代替——这里只验证**可用性判定**，
    // 不真的检索。
    toolbox.insert(Box::new(NamedTool::new("search_knowledge")));
    for name in ["bash_tool", "execute_python", "delete_file", "upload_file"] {
        toolbox.insert(Box::new(NamedTool::new(name)));
    }
    let agent = Agent::new(
        "qwen-plus".to_owned(),
        vec!["基础。".to_owned()],
        Arc::new(toolbox),
    );
    // 基因组里的 agent 名必须与基线一致——这里用基线的真实名字。
    let name = agent.name().to_owned();
    (name, Arc::new(agent))
}

/// 造一个与基线对齐的基因组（`enabled_tools` = None，即「未限制」）。
fn genome_for(baseline_name: &str) -> zephyr::evolution::genome::Genome {
    zephyr::evolution::genome::Genome {
        id: "g".to_owned(),
        parent_id: None,
        generation: 0,
        created_at: String::new(),
        rationale: String::new(),
        evidence: Vec::new(),
        cost: Default::default(),
        agents: [(
            baseline_name.to_owned(),
            zephyr::evolution::genome::AgentGenome {
                agent: baseline_name.to_owned(),
                instructions: vec!["基础。".to_owned()],
                model: "qwen-plus".to_owned(),
                max_steps: 6,
                max_tokens: 2048,
                temperature: None,
                available_tools: BTreeSet::new(),
                // `None` = 未限制：基线 agent 的工具箱里**全部**工具都能用。
                // 隔离必须在这里生效，否则危险工具会漏过去。
                enabled_tools: None,
                tool_chain: Vec::new(),
                evolved_hints: Vec::new(),
            },
        )]
        .into_iter()
        .collect(),
    }
}

const DANGEROUS: [&str; 4] = ["bash_tool", "execute_python", "delete_file", "upload_file"];

#[tokio::test]
async fn the_baseline_agent_really_has_the_dangerous_tools() -> anyhow::Result<()> {
    // 前置断言：隔离必须发生在**评估期**——
    // 如果基线本来就没有危险工具，这个测试就毫无意义。
    let (_name, baseline) = baseline_with_dangerous_tools();

    for tool in DANGEROUS {
        assert!(
            baseline.tool_enabled(tool),
            "基线 agent 应当带 {tool}（否则隔离测试是空转）"
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_dangerous_tools_are_not_available_during_evaluation() -> anyhow::Result<()> {
    let (name, baseline) = baseline_with_dangerous_tools();
    let cases = vec![case("regression:calc", &["calculator"])];

    // 走真实的隔离路径：Genome → 派生树。
    let allowed = allowed_tools(&cases);
    let genome = genome_for(&name);
    let root = genome.apply_isolation(&baseline, &allowed, None)?;

    for tool in DANGEROUS {
        assert!(!root.tool_enabled(tool), "评估期不该能调用 {tool}");
    }
    // 需要的工具仍然可用。
    assert!(root.tool_enabled("calculator"));
    Ok(())
}

#[tokio::test]
async fn the_evaluation_keeps_the_tools_the_cases_need() -> anyhow::Result<()> {
    let (name, baseline) = baseline_with_dangerous_tools();
    let cases = vec![
        case("regression:calc", &["calculator"]),
        case("regression:search", &["search_knowledge"]),
    ];
    let allowlist = allowed_tools(&cases);

    assert!(allowlist.contains("calculator"));
    assert!(allowlist.contains("search_knowledge"));

    // 白名单不包含危险工具。
    for tool in DANGEROUS {
        assert!(!allowlist.contains(tool), "白名单不该包含危险工具 {tool}");
        assert!(is_dangerous(tool));
    }

    // 真实链路下这些工具仍然可用。
    let genome = genome_for(&name);
    let root = genome.apply_isolation(&baseline, &allowlist, None)?;
    assert!(root.tool_enabled("calculator"));
    assert!(root.tool_enabled("search_knowledge"));
    Ok(())
}

#[test]
fn the_fallback_keeps_the_evaluation_usable() {
    // 用例集为空 → 推导不出能力工具 → 兜底必须给只读工具，
    // 但危险工具永远不给。
    let all: BTreeSet<String> = [
        "calculator",
        "search_knowledge",
        "reflection",
        "bash_tool",
        "delete_file",
        "upload_file",
        "execute_python",
    ]
    .iter()
    .map(|name| (*name).to_owned())
    .collect();

    let fallback = fallback_allowed_tools(&all);

    assert!(fallback.contains("calculator"));
    assert!(fallback.contains("search_knowledge"));
    for tool in DANGEROUS {
        assert!(!fallback.contains(tool), "兜底也不能给危险工具 {tool}");
    }
}
