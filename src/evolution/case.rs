//! 进化用例：从 JSONL 回归集加载可复现的评测样本。
//!
//! 用例必须携带 **输入** 与 **期望**；没有期望的样本不构成进化证据。
//! `success_criteria` 是自然语言验收条件，交给 Judge 或确定性终态断言。

use std::{collections::BTreeMap, fs, path::PathBuf};

use serde::Deserialize;

/// 一条用于进化评估的用例。
#[derive(Clone, Debug, Deserialize)]
pub struct EvolutionCase {
    pub case_id: String,
    #[serde(default)]
    pub agent_name: String,
    pub input: String,
    #[serde(default)]
    pub expected_tools: Vec<String>,
    #[serde(default)]
    pub expected_tool_arguments: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub expected_outcome_facts: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub success_criteria: Option<String>,
    #[serde(default = "default_tier")]
    pub tier: String,
}

fn default_tier() -> String {
    "regression".to_owned()
}

impl EvolutionCase {
    pub fn is_regression(&self) -> bool {
        self.tier == "regression"
    }
}

/// 从多个 JSONL 文件加载用例；空行与 `#` 注释被跳过。
pub fn load_cases(paths: &[PathBuf]) -> anyhow::Result<Vec<EvolutionCase>> {
    let mut cases = Vec::new();
    for path in paths {
        if !path.exists() {
            continue;
        }
        let content = fs::read_to_string(path)?;
        for (line_no, line) in content.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let case: EvolutionCase = serde_json::from_str(line).map_err(|error| {
                anyhow::anyhow!(
                    "failed to parse case at {}:{}: {error}",
                    path.display(),
                    line_no + 1
                )
            })?;
            cases.push(case);
        }
    }
    Ok(cases)
}

/// 默认用例路径：回归集 + 已知坏例。
pub fn default_case_paths() -> Vec<PathBuf> {
    vec![
        PathBuf::from(crate::constant::EVAL_CAPABILITY_CASES),
        PathBuf::from(crate::constant::EVAL_REGRESSION_CASES),
        PathBuf::from(crate::constant::EVAL_KNOWN_BAD_CASES),
    ]
}

pub fn load_default_cases() -> anyhow::Result<Vec<EvolutionCase>> {
    load_cases(&default_case_paths())
}
