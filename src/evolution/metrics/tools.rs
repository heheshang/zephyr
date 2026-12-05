//! 工具正确性：名称覆盖 + 入参匹配。

use super::model::ToolCall;
use crate::evolution::case::EvolutionCase;

/// 工具正确性：期望工具覆盖率 × 入参匹配度。
///
/// 不要求调用顺序——顺序由 `chain_score` 单独衡量。
pub fn tool_accuracy(case: &EvolutionCase, calls: &[ToolCall]) -> f64 {
    let expected = &case.expected_tools;
    if expected.is_empty() {
        return 1.0;
    }

    let actual: Vec<&str> = calls.iter().map(|call| call.name.as_str()).collect();
    let missing: Vec<&String> = expected
        .iter()
        .filter(|name| !actual.contains(&name.as_str()))
        .collect();
    let name_score = 1.0 - missing.len() as f64 / expected.len() as f64;

    let mut checked = 0usize;
    let mut issues = 0usize;
    for name in expected {
        let Some(declared) = case.expected_tool_arguments.get(name) else {
            continue;
        };
        let Some(call) = calls.iter().find(|call| &call.name == name) else {
            continue;
        };
        checked += 1;
        if let serde_json::Value::Object(declared) = declared {
            for (key, want) in declared {
                let got = call.arguments.get(key);
                if !argument_matches(got, want) {
                    issues += 1;
                }
            }
        }
    }
    let parameter_score = if checked == 0 {
        1.0
    } else {
        1.0 - issues as f64 / checked as f64
    };

    let mut score = name_score.min(parameter_score);
    if !missing.is_empty() && issues > 0 {
        score = score.min(0.0);
    }
    score.clamp(0.0, 1.0)
}

/// 判断一次工具调用的入参是否符合期望。
///
/// # 为什么自由文本不能按「完全相等」比
///
/// 真实进化记录里的 42 次失败说明了问题：`capability:multi-hop-retrieval`
/// 期望 `search_knowledge(query="向量索引 关键词召回")`，而 agent 实际传的是
/// `"向量索引构建方法 关键词召回技术"`——**语义更具体、答案完全正确**
/// （`answer_accuracy = 1.0`），却因为字符串不等被判 `tool_accuracy = 0.0`，
/// 于是这条用例从第 4 代起**永远过不了门槛**，进化被一条措辞差异锁死。
///
/// 自由文本（查询词、摘要）没有唯一正确答案，按完全相等判定等于
/// 要求 agent 逐字复述夹具——那是在测「记不记得原文」，不是「做没做对」。
///
/// 判定分两档：
///
/// - **结构化值**（数字、布尔、null、数组、对象）→ 仍然要求**完全相等**；
///   `{"first_number": 2}` 与 `{"first_number": 3}` 是不同的计算，不能放宽。
/// - **自由文本**（字符串）→ 要求**分词覆盖**：期望里的每个词都被实际
///   文本覆盖即算通过。实际文本可以更具体、可以有额外词，
///   但不能丢掉期望里的任何词。
///
/// 覆盖判定用**字符 bigram** 集合：中文没有空格分词，按空白切分会把
/// 整句当一个 token，期望串永远匹配不上。
pub fn argument_matches(got: Option<&serde_json::Value>, want: &serde_json::Value) -> bool {
    let Some(got) = got else {
        return false;
    };
    match (got, want) {
        // 结构化值：完全相等，没有商量余地。
        (serde_json::Value::Object(_), _)
        | (serde_json::Value::Array(_), _)
        | (serde_json::Value::Number(_), _)
        | (serde_json::Value::Bool(_), _)
        | (serde_json::Value::Null, _) => got == want,
        // 自由文本：分词覆盖。
        (serde_json::Value::String(got), serde_json::Value::String(want)) => text_covers(want, got),
        _ => got == want,
    }
}

/// 文本覆盖判定：期望文本的每个 bigram 都出现在实际文本里。
///
/// 允许实际文本**更长、更具体**（覆盖率的常见形态），
/// 但不允许**丢失**期望里的内容——那才是真的没做到。
fn text_covers(want: &str, got: &str) -> bool {
    if want.trim().is_empty() {
        return true;
    }
    if want == got {
        return true;
    }
    let want_grams = bigrams(want);
    if want_grams.is_empty() {
        return got.contains(want.trim());
    }
    let got_grams = bigrams(got);
    want_grams.iter().all(|gram| got_grams.contains(gram))
}

/// 字符 bigram 集合；单字符 token 退化为该字符本身。
///
/// **按空白切分后逐 token 取 bigram**，不跨 token 边界。
///
/// 这一点是必要的：期望串 `"向量索引 关键词召回"` 若整体取 bigram，
/// 会产生一个跨词边界的 `引关`——它在期望里是「索引」的尾字加「关键词」的首字，
/// 纯属切分产物。而实际串 `"向量索引构建方法 关键词召回技术"` 里 `索` 接的是 `构`，
/// 于是 `引关` 不存在，判定误判为「没覆盖」。
///
/// 跨词边界的 bigram 衡量的是**切分方式**，不是**内容**。
/// 逐 token 取 bigram 只比较真正的字符内容。
fn bigrams(text: &str) -> std::collections::BTreeSet<String> {
    let mut grams = std::collections::BTreeSet::new();
    for token in text.split_whitespace() {
        let chars: Vec<char> = token.chars().collect();
        match chars.len() {
            0 => continue,
            1 => {
                grams.insert(chars[0].to_string());
            }
            _ => {
                grams.extend(chars.windows(2).map(|pair| pair.iter().collect()));
            }
        }
    }
    grams
}
