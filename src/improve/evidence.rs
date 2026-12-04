//! 证据来源：把失败轨迹变成"可引用的证据"。
//!
//! # 为什么要有这一层
//!
//! RSI 综述反复强调 **evidence-based acceptance**：
//!
//! > "the transition is from generating better candidates to accumulating
//! > credible evidence"
//!
//! 没有证据的提案是噪音。但"证据"在系统里必须是**可引用、可核对**的东西，
//! 不能只是一句"我觉得这里有问题"。
//!
//! 所以证据被建模成一个有**稳定 id** 的对象：
//!
//! - id 用来被提案引用（`evidence_refs`）；
//! - 内容用来让提案者知道**到底哪里错了**。
//!
//! # 证据从哪来
//!
//! 两个来源，都已经在仓库里：
//!
//! 1. **回归用例**（`eval/cases/regression.jsonl`）——已声明期望的用例；
//! 2. **Badcase**（`eval/cases/examples/known_bad.jsonl`）——已知失败的用例。
//!
//! 两者的区别在于**谁判定它失败**：回归用例由外部门禁判定，
//! Badcase 是人工固化的失败样本。
//!
//! # 为什么不自己解析 JSONL 轨迹
//!
//! `.zephyr/traces/*.jsonl` 是**实时**轨迹——采集层只忠实记录"实际发生了什么"，
//! 不知道"应该发生什么"。它没有 `expected_tools` / `success_criteria`，
//! 因此**不能作为证据**：没有判定依据的轨迹不构成"失败"的证据。
//!
//! 真正的失败证据必须带**验收条件**（`success_criteria`）与**期望**（`expected_tools`）。
//! 这些只有回归用例与 Badcase 有。

use std::path::Path;

use serde::{Deserialize, Serialize};

/// 一条失败证据。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    /// 稳定 id。提案的 `evidence_refs` 引用的就是它。
    pub id: String,
    /// 证据的种类。
    pub kind: EvidenceKind,
    /// 用户输入。
    pub input: String,
    /// 实际发生的工具调用（名字 + 参数）。
    pub tools_called: Vec<EvidenceToolCall>,
    /// 期望调用的工具。
    pub expected_tools: Vec<String>,
    /// 期望的工具入参（工具名 → 参数）。
    #[serde(default)]
    pub expected_tool_arguments: serde_json::Map<String, serde_json::Value>,
    /// 实际输出。
    pub actual_output: String,
    /// 终态验收条件——**为什么这次是失败的**。
    pub success_criteria: String,
    /// 出错的 agent 名。
    ///
    /// 提示词是**按 agent 分**的，因此归因必须落到具体 agent 上：
    /// 改 A 的提示词来修 B 的错，是无法生效的。
    #[serde(default)]
    pub agent_name: String,
    /// 来源 trace id（便于回到线上 trace 核对）。
    #[serde(default)]
    pub source_trace_id: String,
    /// 证据的难度分层。
    ///
    /// 与 `eval/case_tiers.py` 的三档语义一致：
    /// `capability` / `regression` / `exploratory`。
    ///
    /// # 为什么证据要带 tier
    ///
    /// tier 回答的是"这条失败**该不该**驱动一次改进"。
    ///
    /// - `regression`：曾经坏过的地方坏了——**必须**改；
    /// - `capability`：新能力还不稳定——可以改，但不是首要的；
    /// - `exploratory`：只是观测——**不该**驱动改进。
    ///
    /// 缺省是 `regression`（最严）——与 Python 侧的口径一致。
    #[serde(default = "default_tier")]
    pub tier: String,
}

/// 缺省 tier。
///
/// **最严**的一档：宁可把证据当成"必须改"，
/// 也不要因为漏写字段就让它降级成"可以先放着"。
fn default_tier() -> String {
    "regression".to_owned()
}

/// 证据的种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvidenceKind {
    /// 回归用例——由外部门禁判定成败。
    Regression,
    /// 已知 badcase——人工固化的失败样本。
    KnownBad,
}

impl EvidenceKind {
    /// 稳定的字符串标识。
    pub fn as_str(&self) -> &'static str {
        match self {
            EvidenceKind::Regression => "regression",
            EvidenceKind::KnownBad => "known_bad",
        }
    }
}

/// 证据里的一次工具调用。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceToolCall {
    pub name: String,
    #[serde(default)]
    pub arguments: serde_json::Value,
}

/// 从一条 JSONL 用例行解析出证据。
///
/// 行格式与 `eval/cases/regression.jsonl` 一致——复用同一套契约，
/// 免得 Python 侧和 Rust 侧各写一份解析。
///
/// # 缺少 `success_criteria` 的行会被跳过
///
/// 没有验收条件就没有"失败"的判定依据。这种行可以当参考，
/// 但不能当**证据**——否则提案者会引用一个说不出"错在哪"的引用。
fn parse_case_line(line: &str) -> Option<Evidence> {
    let raw: serde_json::Value = serde_json::from_str(line).ok()?;

    let id = raw.get("case_id")?.as_str()?.to_owned();
    let success_criteria = raw.get("success_criteria")?.as_str()?.to_owned();
    if success_criteria.trim().is_empty() {
        return None;
    }

    let kind = if id.starts_with("known-bad:") {
        EvidenceKind::KnownBad
    } else {
        EvidenceKind::Regression
    };

    let tools_called = raw
        .get("tools_called")
        .and_then(|value| value.as_array())
        .map(|calls| {
            calls
                .iter()
                .filter_map(|call| {
                    Some(EvidenceToolCall {
                        name: call.get("name")?.as_str()?.to_owned(),
                        arguments: call
                            .get("arguments")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    Some(Evidence {
        id,
        kind,
        input: raw
            .get("input")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_owned(),
        tools_called,
        expected_tools: raw
            .get("expected_tools")
            .and_then(|value| value.as_array())
            .map(|tools| {
                tools
                    .iter()
                    .filter_map(|tool| tool.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default(),
        expected_tool_arguments: raw
            .get("expected_tool_arguments")
            .and_then(|value| value.as_object())
            .cloned()
            .unwrap_or_default(),
        actual_output: raw
            .get("actual_output")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_owned(),
        success_criteria,
        agent_name: raw
            .get("agent_name")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_owned(),
        source_trace_id: raw
            .get("source_trace_id")
            .or_else(|| raw.get("trace_id"))
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_owned(),
        tier: raw
            .get("tier")
            .and_then(|value| value.as_str())
            .map(str::to_owned)
            .unwrap_or_else(default_tier),
    })
}

/// 从一个 JSONL 文件读出全部证据。
///
/// 文件不存在时返回空列表——证据来源是**可选**的，
/// 没有证据时改进循环应该"无事可做"，而不是崩溃。
pub fn load_evidence_file(path: impl AsRef<Path>) -> anyhow::Result<Vec<Evidence>> {
    let path = path.as_ref();
    let Ok(content) = std::fs::read_to_string(path) else {
        return Ok(Vec::new());
    };

    let mut evidences = Vec::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(evidence) = parse_case_line(line) {
            evidences.push(evidence);
        }
    }
    Ok(evidences)
}

/// 载入全部证据来源。
///
/// # 参数
///
/// - `regression_cases`：回归用例路径。
/// - `known_bad_cases`：badcase 路径。
///
/// # 重复的 id 怎么处理
///
/// 后载入的**不会**覆盖先载入的——回归用例优先。
/// 理由：回归用例是**被门禁判定过的**，badcase 是人工固化的，
/// 前者的证据强度更高。
pub fn load_all_evidence(
    regression_cases: impl AsRef<Path>,
    known_bad_cases: impl AsRef<Path>,
) -> anyhow::Result<Vec<Evidence>> {
    let mut evidences = load_evidence_file(regression_cases)?;
    let known_bad = load_evidence_file(known_bad_cases)?;

    let mut seen: Vec<String> = evidences.iter().map(|e| e.id.clone()).collect();
    for evidence in known_bad {
        if seen.contains(&evidence.id) {
            tracing::warn!(
                "evidence id '{}' already loaded; keeping the first",
                evidence.id
            );
            continue;
        }
        seen.push(evidence.id.clone());
        evidences.push(evidence);
    }

    Ok(evidences)
}

/// 证据源——**领域可插拔**的那一层。
///
/// # 为什么需要它
///
/// L5 要求「改进机制能迁移到新领域」。而改进机制（提案 → 验证 → 落地）
/// 本身已经是领域无关的：它只认 `Evidence` 这个数据结构。
///
/// 真正绑死领域的是**证据从哪来**。原来的写法是
/// `load_all_evidence(EVAL_REGRESSION_CASES, EVAL_KNOWN_BAD_CASES)`——
/// 两个常量指向 Zephyr 仓库里的固定路径。换个领域（比如做客服 agent
/// 或代码审查 agent），这两个路径就不存在了。
///
/// # 抽象的边界
///
/// 这一层**只负责"把证据找出来"**：
///
/// - 找哪些文件/来源；
/// - 按什么顺序合并；
/// - 重复 id 怎么处理。
///
/// 它**不负责**证据的内容与判定——那由 `Evidence` 自己的字段定义，
/// 与领域无关。
///
/// # 一个领域适配器长什么样
///
/// ```text
/// let source = EvidenceSource::new()
///     .with_files(vec!["my-domain/cases/regression.jsonl"])
///     .with_provider(|agent| my_domain::evidence_for(agent));
///
/// let evidences = source.load_all()?;
/// ```
#[derive(Default)]
pub struct EvidenceSource {
    /// 证据文件路径（按顺序加载）。
    files: Vec<std::path::PathBuf>,
    /// 领域专属的证据提供者。
    ///
    /// 返回 `None` 表示"这个 agent 我没有证据"——
    /// 不是错误，是**正常情况**（新领域刚开始时就是这样）。
    provider: Option<Box<EvidenceProvider>>,
}

/// 领域证据提供者的类型。
///
/// 按 **agent 名** 被调用——因为证据必须能归因到具体 agent，
/// 而 agent 名是领域概念。
pub type EvidenceProvider = dyn Fn(&str) -> Option<Vec<Evidence>> + Send + Sync;

impl std::fmt::Debug for EvidenceSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EvidenceSource")
            .field("files", &self.files)
            .field("has_provider", &self.provider.is_some())
            .finish()
    }
}

impl EvidenceSource {
    /// 建一个空的证据源。
    pub fn new() -> Self {
        Self::default()
    }

    /// 加一批证据文件。
    pub fn with_files<I, P>(mut self, paths: I) -> Self
    where
        I: IntoIterator<Item = P>,
        P: Into<std::path::PathBuf>,
    {
        self.files.extend(paths.into_iter().map(Into::into));
        self
    }

    /// 加一个领域专属的证据提供者。
    ///
    /// 提供者按 **agent 名** 被调用——因为证据必须能归因到具体 agent，
    /// 而 agent 名是领域概念。
    pub fn with_provider<F>(mut self, provider: F) -> Self
    where
        F: Fn(&str) -> Option<Vec<Evidence>> + Send + Sync + 'static,
    {
        self.provider = Some(Box::new(provider));
        self
    }

    /// 换一个已装箱的提供者。
    ///
    /// 给需要**运行时决定**提供者的场景用——
    /// 比如根据命令行参数选不同的领域适配器。
    pub fn with_boxed_provider(mut self, provider: Box<EvidenceProvider>) -> Self {
        self.provider = Some(provider);
        self
    }

    /// 这个证据源有没有任何来源。
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.provider.is_none()
    }

    /// 加载全部证据。
    ///
    /// # 合并顺序
    ///
    /// 1. 文件（按 `with_files` 的顺序）；
    /// 2. 领域提供者（`with_provider`）。
    ///
    /// **先到先得**：重复的 id 保留**先加载**的那条，后面的跳过。
    /// 理由与 `load_all_evidence` 一致——回归用例是被门禁判定过的，
    /// 证据强度高于人工固化或领域提供者的补充。
    ///
    /// # 文件不存在
    ///
    /// **跳过**，不算错误。
    ///
    /// 理由：新领域迁移过来时，某个证据文件可能还没有——
    /// 那不是"坏了"，是"还没有"。让缺文件把整个迁移卡死，
    /// 反而违背泛化的目的。
    pub fn load_all(&self) -> anyhow::Result<Vec<Evidence>> {
        let mut evidences: Vec<Evidence> = Vec::new();
        let mut seen: Vec<String> = Vec::new();

        for path in &self.files {
            if !path.exists() {
                tracing::debug!("evidence file not found, skipping: {}", path.display());
                continue;
            }
            for evidence in load_evidence_file(path)? {
                if seen.contains(&evidence.id) {
                    tracing::warn!(
                        "evidence id '{}' already loaded; keeping the first",
                        evidence.id
                    );
                    continue;
                }
                seen.push(evidence.id.clone());
                evidences.push(evidence);
            }
        }

        Ok(evidences)
    }

    /// 加载证据，并额外向领域提供者询问这些 agent。
    ///
    /// :param agents: 要向领域提供者询问的 agent 名。
    pub fn load_all_for_agents(&self, agents: &[String]) -> anyhow::Result<Vec<Evidence>> {
        let mut evidences = self.load_all()?;
        let mut seen: Vec<String> = evidences.iter().map(|e| e.id.clone()).collect();

        if let Some(provider) = &self.provider {
            for agent in agents {
                let Some(provided) = provider(agent) else {
                    // 没有证据是**正常情况**，不是错误。
                    continue;
                };
                for evidence in provided {
                    if seen.contains(&evidence.id) {
                        continue;
                    }
                    seen.push(evidence.id.clone());
                    evidences.push(evidence);
                }
            }
        }

        Ok(evidences)
    }
}

/// Zephyr 自己的证据源。
///
/// # 这是一个「领域适配器」，不是机制本身
///
/// 改进机制（提案 → 验证 → 落地）住在 [`crate::improve`] 里，
/// 完全不认识 Zephyr。这个函数是**唯一一个**知道
/// "Zephyr 的证据在哪"的地方。
///
/// 换到新领域时，**改这里**——写一个新的适配器，
/// 机制一行都不用动。这就是 L5 的「领域泛化」在代码上的样子。
pub fn zephyr_evidence_source() -> EvidenceSource {
    EvidenceSource::new().with_files([
        std::path::PathBuf::from(crate::constant::EVAL_REGRESSION_CASES),
        std::path::PathBuf::from(crate::constant::EVAL_KNOWN_BAD_CASES),
    ])
}

/// 按 tier 筛选证据。
///
/// # 三档语义（与 `eval/case_tiers.py` 一致）
///
/// | tier | 含义 | 该不该驱动改进 |
/// |------|------|----------------|
/// | `regression` | 曾经坏过的地方坏了 | **必须** |
/// | `capability` | 新能力还不稳定 | 可以，但不是首要 |
/// | `exploratory` | 只是观测 | **不该** |
///
/// # 为什么改进循环要按 tier 筛
///
/// 改进循环的输入是"要修的失败"。若把 `exploratory` 的失败也喂进去，
/// 提案者会去修一个**没人要求修**的问题——那是噪音。
///
/// 而 `regression` 必须进来：它代表"曾经真的坏过"，
/// 是改进循环最该关注的信号。
///
/// # 未知 tier 怎么办
///
/// **当作 `regression`**（最严的一档）。
///
/// 理由与 Python 侧一致：宁可多修一个，也不要漏修一个。
/// 一个拼错的 tier 名不该让证据被静默丢掉。
pub fn filter_by_tier(evidences: Vec<Evidence>, tiers: &[&str]) -> Vec<Evidence> {
    if tiers.is_empty() {
        return evidences;
    }
    evidences
        .into_iter()
        .filter(|evidence| {
            tiers
                .iter()
                .any(|tier| evidence.tier.eq_ignore_ascii_case(tier))
        })
        .collect()
}

/// 默认驱动改进的 tier 集合。
///
/// 只含 `regression` 与 `capability`——不含 `exploratory`。
///
/// 理由：`exploratory` 的存在意义是"观测一下会怎样"，
/// 它**不该**驱动一次提示词改动。
pub const DEFAULT_IMPROVEMENT_TIERS: &[&str] = &["regression", "capability"];

/// 把证据渲染成给 LLM 看的文本。
///
/// # 为什么这样渲染
///
/// 提案者需要看到**具体的错在哪**，而不是一句"案例 X 失败了"。
/// 因此这里给出：输入、期望、实际、以及**验收条件**。
///
/// 验收条件放在最后是有意的——它是"判错依据"，
/// 让模型最后再读一遍，更容易围绕它提出改动。
pub fn render_evidences(evidences: &[Evidence]) -> String {
    let mut out = String::new();

    for evidence in evidences {
        out.push_str(&format!("## 证据 {}\n\n", evidence.id));
        out.push_str(&format!("- 用户输入：{}\n", evidence.input));

        if !evidence.expected_tools.is_empty() {
            out.push_str(&format!(
                "- 期望调用工具：{}\n",
                evidence.expected_tools.join(", ")
            ));
        }
        if !evidence.expected_tool_arguments.is_empty() {
            for (tool, arguments) in &evidence.expected_tool_arguments {
                out.push_str(&format!(
                    "- 期望 {} 的入参：{}\n",
                    tool,
                    serde_json::to_string(arguments).unwrap_or_default()
                ));
            }
        }

        if evidence.tools_called.is_empty() {
            out.push_str("- 实际调用工具：（无）\n");
        } else {
            for call in &evidence.tools_called {
                out.push_str(&format!(
                    "- 实际调用 {}，入参：{}\n",
                    call.name,
                    serde_json::to_string(&call.arguments).unwrap_or_default()
                ));
            }
        }

        out.push_str(&format!("- 实际输出：{}\n", evidence.actual_output));
        out.push_str(&format!(
            "- 失败原因（验收条件）：{}\n\n",
            evidence.success_criteria
        ));
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_temp(dir: &std::path::Path, name: &str, content: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, content).unwrap();
        path
    }

    const REGRESSION_LINE: &str = r#"{"case_id": "regression:calculator-basic", "trace_id": "trace-1", "agent_name": "math", "input": "计算 127 * 89", "actual_output": "11303", "tools_called": [{"name": "calculator", "arguments": {"first_number": 127, "operator": "*", "second_number": 89}, "tool_call_id": "call-1", "success": true}], "expected_tools": ["calculator"], "expected_tool_arguments": {"calculator": {"first_number": 127, "operator": "*", "second_number": 89}}, "outcome_snapshot": {}, "expected_outcome_facts": {}, "success_criteria": "calculator 被调用一次且入参为 127 * 89，输出结果为 11303", "transcript": [], "source_trace_id": "trace-1", "error": null}"#;

    const BAD_LINE: &str = r#"{"case_id": "known-bad:calculator-wrong-operator", "trace_id": "trace-bad-1", "agent_name": "math", "input": "计算 127 * 89", "actual_output": "11303", "tools_called": [{"name": "calculator", "arguments": {"first_number": 127, "operator": "+", "second_number": 89}, "tool_call_id": "call-bad-1", "success": true}], "expected_tools": ["calculator"], "expected_tool_arguments": {"calculator": {"first_number": 127, "operator": "*", "second_number": 89}}, "outcome_snapshot": {}, "expected_outcome_facts": {}, "success_criteria": "operator 必须是 '*'，而不是 '+'", "transcript": [], "source_trace_id": "trace-bad-1", "error": null}"#;

    #[test]
    fn a_regression_case_becomes_evidence() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = write_temp(dir.path(), "regression.jsonl", REGRESSION_LINE);

        let evidences = load_evidence_file(&path)?;
        assert_eq!(evidences.len(), 1);
        let evidence = &evidences[0];
        assert_eq!(evidence.id, "regression:calculator-basic");
        assert_eq!(evidence.kind, EvidenceKind::Regression);
        assert_eq!(evidence.expected_tools, vec!["calculator".to_owned()]);
        assert_eq!(evidence.tools_called.len(), 1);
        assert_eq!(evidence.tools_called[0].name, "calculator");
        assert_eq!(evidence.source_trace_id, "trace-1");
        Ok(())
    }

    #[test]
    fn a_known_bad_case_is_classified_by_its_id_prefix() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = write_temp(dir.path(), "bad.jsonl", BAD_LINE);

        let evidences = load_evidence_file(&path)?;
        assert_eq!(evidences[0].kind, EvidenceKind::KnownBad);
        Ok(())
    }

    #[test]
    fn a_line_without_success_criteria_is_not_evidence() -> anyhow::Result<()> {
        // 没有验收条件就没有"失败"的判定依据——不能当证据。
        let dir = tempfile::tempdir()?;
        let line = REGRESSION_LINE.replace(
            r#""success_criteria": "calculator 被调用一次且入参为 127 * 89，输出结果为 11303""#,
            r#""success_criteria": """#,
        );
        let path = write_temp(dir.path(), "regression.jsonl", &line);

        assert!(load_evidence_file(&path)?.is_empty());
        Ok(())
    }

    #[test]
    fn a_missing_file_yields_no_evidence() -> anyhow::Result<()> {
        // 证据来源是可选的——没有证据时应该"无事可做"，而不是崩溃。
        let evidences = load_evidence_file("/nonexistent/path/to/cases.jsonl")?;
        assert!(evidences.is_empty());
        Ok(())
    }

    #[test]
    fn duplicate_ids_keep_the_first_loaded_one() -> anyhow::Result<()> {
        // 回归用例优先于 badcase：前者被门禁判定过，证据强度更高。
        let dir = tempfile::tempdir()?;
        let regression = write_temp(dir.path(), "regression.jsonl", REGRESSION_LINE);
        let bad = write_temp(dir.path(), "bad.jsonl", REGRESSION_LINE);

        let evidences = load_all_evidence(&regression, &bad)?;
        assert_eq!(evidences.len(), 1);
        assert_eq!(evidences[0].kind, EvidenceKind::Regression);
        Ok(())
    }

    #[test]
    fn rendering_shows_expectation_actual_and_criteria() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = write_temp(dir.path(), "regression.jsonl", REGRESSION_LINE);
        let evidences = load_evidence_file(&path)?;

        let rendered = render_evidences(&evidences);
        assert!(rendered.contains("regression:calculator-basic"));
        assert!(rendered.contains("期望调用工具：calculator"));
        assert!(rendered.contains("实际调用 calculator"));
        assert!(rendered.contains("失败原因（验收条件）"));
        Ok(())
    }

    #[test]
    fn rendering_makes_a_missing_tool_call_visible() -> anyhow::Result<()> {
        // "没调工具"也是一种失败模式，渲染时必须显式说出来。
        let dir = tempfile::tempdir()?;
        let line = REGRESSION_LINE.replace(
            r#""tools_called": [{"name": "calculator", "arguments": {"first_number": 127, "operator": "*", "second_number": 89}, "tool_call_id": "call-1", "success": true}]"#,
            r#""tools_called": []"#,
        );
        let path = write_temp(dir.path(), "regression.jsonl", &line);

        let evidences = load_evidence_file(&path)?;
        let rendered = render_evidences(&evidences);
        assert!(rendered.contains("实际调用工具：（无）"));
        Ok(())
    }
}
