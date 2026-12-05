//! 进化评估的隔离边界：评估期能挂哪些工具。
//!
//! # 为什么需要
//!
//! 文章第 4 条（实证演化要「隔离沙箱」）与第 8 条（RAND：把评估集和
//! 执行环境隔离已是硬规定）都指向同一件事：**评估不该有能力搞破坏**。
//!
//! Zephyr 原状用**黑名单**（`blocked_tools` 默认只挡 `add_knowledge`），
//! 于是评估期 agent 的工具箱里挂着 `bash_tool` / `execute_python` /
//! `delete_file` / `upload_file`——一次「进化」= 一次不受限的代码执行。
//!
//! # 为什么是白名单而不是容器沙箱
//!
//! 当前全部评估用例用到的工具只有 `calculator` / `search_knowledge` /
//! `reflection`——**没有一条需要跑代码、删文件或上传文件**。
//! 危险工具之所以在评估期可用，只是因为「agent 有这个工具箱」，
//! 它们是**被顺带挂上去的**，不是被**需要的**。
//!
//! 而且危险工具真正的风险是**对外部状态的副作用**：
//! `delete_file` 删的是宿主工作区的真实文件，`upload_file` 读的是宿主任意文件。
//! 容器化解决不了这两个——文件工具走宿主路径。
//!
//! 所以正确的解法不是「在笼子里跑危险工具」，而是「**不给它危险工具**」：
//! 副作用**物理上不可能发生**，复杂度几乎为零（`enabled_tools` 是既有机制）。
//!
//! # 白名单从哪来
//!
//! **从评估用例自己推导**，不硬编码清单：
//!
//! ```text
//! 用例的 expected_tools ∪ 控制流工具
//! ```
//!
//! 这样加一条新用例要用 `web_search`，白名单自动加上，不用改代码。
//!
//! 设计取舍详见 [`docs/design/evolution-isolation.md`](../../../docs/design/evolution-isolation.md)。

use std::collections::BTreeSet;

use super::case::EvolutionCase;
use crate::constant::{
    BASH_TOOL_NAME, DELETE_FILE_TOOL_NAME, EXECUTE_PYTHON_TOOL_NAME, FINAL_ANSWER_TOOL_NAME,
    REFLECTION_TOOL_NAME, TRANSFER_TOOL_NAME, UPLOAD_FILE_TOOL_NAME,
};

/// 控制流工具：不在用例的 `expected_tools` 里，但评估必须能用。
///
/// 没有它们，agent 连「怎么结束」都做不到，评估测的就不是真实能力了。
pub const CONTROL_FLOW_TOOLS: [&str; 3] = [
    TRANSFER_TOOL_NAME,
    REFLECTION_TOOL_NAME,
    FINAL_ANSWER_TOOL_NAME,
];

/// 会改变外部状态的工具（副作用）。
///
/// 与仓库既有约定一致：`Tool::requires_confirmation()` 默认 `false`，
/// 只有这 4 个覆写为 `true`（`delete_file` / `bash_tool` /
/// `execute_python` / `upload_file`）。
///
/// 这里是**按名字**列的，因为 `ExperimentConfig` 在基因层面工作，
/// 拿不到 `Tool` 实例（工具箱是运行时组装的）。
pub const DANGEROUS_TOOLS: [&str; 4] = [
    DELETE_FILE_TOOL_NAME,
    BASH_TOOL_NAME,
    EXECUTE_PYTHON_TOOL_NAME,
    UPLOAD_FILE_TOOL_NAME,
];

/// 该工具是否改变外部状态。
pub fn is_dangerous(tool_name: &str) -> bool {
    DANGEROUS_TOOLS.contains(&tool_name)
}

/// 评估期允许使用的工具集合。
///
/// = 用例 `expected_tools` 的并集 ∪ 控制流工具。
///
/// # 空集怎么办
///
/// 用例集为空或全部没有 `expected_tools` 时，推导结果是空的——
/// 那时 agent 一个工具都没有，评估测不出任何东西。
/// 此时退回到「**非危险工具**」兜底：宁可多给几个只读工具，
/// 也不能让评估失去意义。
pub fn allowed_tools(cases: &[EvolutionCase]) -> BTreeSet<String> {
    let mut allowed: BTreeSet<String> = CONTROL_FLOW_TOOLS
        .iter()
        .map(|name| (*name).to_owned())
        .collect();

    for case in cases {
        for tool in &case.expected_tools {
            allowed.insert(tool.clone());
        }
    }

    if allowed.len() <= CONTROL_FLOW_TOOLS.len() {
        // 只有控制流工具 = 推导不出任何能力相关的工具 → 兜底。
        return BTreeSet::new();
    }
    allowed
}

/// 白名单的兜底：全部**非危险**工具。
///
/// 用例集为空或推导失败时使用——宁可多给几个只读工具，
/// 也不能让评估失去意义；但危险工具**永远不给**。
pub fn fallback_allowed_tools(all_tools: &BTreeSet<String>) -> BTreeSet<String> {
    all_tools
        .iter()
        .filter(|name| !is_dangerous(name))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(case_id: &str, tools: &[&str]) -> EvolutionCase {
        EvolutionCase {
            case_id: case_id.to_owned(),
            agent_name: "assistant".to_owned(),
            input: "输入".to_owned(),
            expected_tools: tools.iter().map(|tool| (*tool).to_owned()).collect(),
            expected_tool_arguments: Default::default(),
            expected_outcome_facts: Default::default(),
            success_criteria: None,
            tier: "regression".to_owned(),
        }
    }

    #[test]
    fn the_allowlist_is_derived_from_the_cases() {
        let cases = vec![
            case("c1", &["calculator"]),
            case("c2", &["search_knowledge", "web_search"]),
        ];
        let allowed = allowed_tools(&cases);

        assert!(allowed.contains("calculator"));
        assert!(allowed.contains("search_knowledge"));
        assert!(allowed.contains("web_search"));
    }

    #[test]
    fn the_control_flow_tools_are_always_available() {
        // 没有它们，agent 连「怎么结束」都做不到。
        let cases = vec![case("c1", &["calculator"])];
        let allowed = allowed_tools(&cases);

        for tool in CONTROL_FLOW_TOOLS {
            assert!(allowed.contains(tool), "控制流工具 {tool} 必须保留");
        }
    }

    #[test]
    fn dangerous_tools_are_not_granted_by_the_fallback() {
        // 兜底路径也不能给危险工具——那是兜底的底线。
        let all: BTreeSet<String> = ["calculator", BASH_TOOL_NAME, DELETE_FILE_TOOL_NAME]
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        let allowed = fallback_allowed_tools(&all);

        assert!(allowed.contains("calculator"));
        assert!(!allowed.contains(BASH_TOOL_NAME));
        assert!(!allowed.contains(DELETE_FILE_TOOL_NAME));
    }

    #[test]
    fn an_empty_case_set_falls_back_instead_of_granting_nothing() {
        // 用例集为空 → 推导结果是空 → 必须兜底，
        // 否则 agent 一个工具都没有，评估测不出任何东西。
        let all: BTreeSet<String> = ["calculator", "search_knowledge", BASH_TOOL_NAME]
            .iter()
            .map(|name| (*name).to_owned())
            .collect();

        let derived = allowed_tools(&[]);
        assert!(derived.is_empty(), "没有用例时推导不出能力工具");
        // 调用方据此走兜底。
        let effective = if derived.is_empty() {
            fallback_allowed_tools(&all)
        } else {
            derived
        };
        assert!(effective.contains("calculator"));
        assert!(!effective.contains(BASH_TOOL_NAME));
    }

    #[test]
    fn cases_without_expected_tools_fall_back() {
        // 全都没有 expected_tools → 与空集同义 → 兜底。
        let cases = vec![case("c1", &[])];
        assert!(allowed_tools(&cases).is_empty());
    }

    #[test]
    fn the_dangerous_list_matches_the_confirmation_convention() {
        // 与仓库约定一致：正好是 4 个
        // `requires_confirmation() == true` 的工具。
        assert_eq!(DANGEROUS_TOOLS.len(), 4);
        for tool in DANGEROUS_TOOLS {
            assert!(is_dangerous(tool));
        }
        assert!(!is_dangerous("calculator"));
        assert!(!is_dangerous("search_knowledge"));
    }
}
