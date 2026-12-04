//! 遥测内容的轻量脱敏。
//!
//! # 为什么只做"轻量"
//!
//! 采集层默认录制完整对话（LLM-as-Judge 的前提），但对话里可能
//! 包含 API Key、Bearer Token、`.env` 内容。把这类值原样送进
//! Langfuse，等于把密钥复制到一个额外的外部系统。
//!
//! 这里不追求完备的 DLP（那需要专门的扫描器与规则库），只覆盖
//! **最常见的几种形态**：
//!
//! - `sk-...` 形式的 API Key；
//! - `Authorization: Bearer ...`；
//! - JSON / env 里的 `api_key` / `token` / `secret` / `password`。
//!
//! 脱敏只作用于**遥测导出**（OTel span 属性），不改变本地 JSONL
//! 轨迹与模型实际看到的上下文——判定用的证据必须保持原样。

/// 对一段文本做轻量脱敏。
pub fn redact(text: &str) -> String {
    let text = redact_sk_keys(text);
    let text = redact_bearer(&text);
    redact_named_values(&text)
}

/// `sk-...` 形式的 API Key。
fn redact_sk_keys(text: &str) -> String {
    // marker 本身（`sk-`）已经写入输出，这里只替换后面的密钥主体。
    redact_after_marker(text, "sk-", false, 8, "***")
}

/// `Bearer <token>`（大小写不敏感）。
fn redact_bearer(text: &str) -> String {
    redact_after_marker(text, "bearer ", true, 4, "***")
}

/// JSON / env 里常见敏感键的值。
fn redact_named_values(text: &str) -> String {
    const MARKERS: &[&str] = &[
        "\"api_key\"",
        "\"api-key\"",
        "\"authorization\"",
        "\"access_token\"",
        "\"refresh_token\"",
        "\"token\"",
        "\"secret\"",
        "\"password\"",
        "OPENAI_API_KEY=",
        "TAVILY_API_KEY=",
        "HF_TOKEN=",
        "API_KEY=",
        "SECRET=",
        "TOKEN=",
        "PASSWORD=",
    ];

    let mut out = text.to_owned();
    for marker in MARKERS {
        out = redact_value_after_marker(&out, marker);
    }
    out
}

/// 找到 `marker`，把紧跟其后的 token 替换成固定文本。
///
/// `min_len` 用于避免把普通单词（例如文本里恰好出现 "token"）误伤。
fn redact_after_marker(
    text: &str,
    marker: &str,
    case_insensitive: bool,
    min_len: usize,
    replacement: &str,
) -> String {
    let lower = case_insensitive.then(|| text.to_ascii_lowercase());
    let haystack = lower.as_deref().unwrap_or(text);

    let mut out = String::with_capacity(text.len());
    let mut start = 0;
    while let Some(relative) = haystack[start..].find(marker) {
        let absolute = start + relative;
        let marker_end = absolute + marker.len();

        // 只认 token 边界，避免把 "risk-assessment" 里的 "sk-" 误判成密钥。
        if absolute > 0 {
            let previous = text.as_bytes()[absolute - 1];
            if previous.is_ascii_alphanumeric() || matches!(previous, b'-' | b'_') {
                out.push_str(&text[start..marker_end]);
                start = marker_end;
                continue;
            }
        }

        out.push_str(&text[start..marker_end]);

        let rest = &text[marker_end..];
        let len = rest
            .bytes()
            .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            .count();

        if len >= min_len {
            out.push_str(replacement);
        } else {
            out.push_str(&rest[..len]);
        }
        start = marker_end + len;
    }
    out.push_str(&text[start..]);
    out
}

/// 找到 `marker`，跳过空白与 `:` / `=` / 引号，替换后面的值。
fn redact_value_after_marker(text: &str, marker: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let marker_lower = marker.to_ascii_lowercase();

    let mut out = String::with_capacity(text.len());
    let mut start = 0;
    while let Some(relative) = lower[start..].find(&marker_lower) {
        let marker_end = start + relative + marker.len();
        out.push_str(&text[start..marker_end]);

        let rest = &text[marker_end..];
        let prefix_len = rest
            .bytes()
            .take_while(|byte| byte.is_ascii_whitespace() || matches!(byte, b':' | b'=' | b'"'))
            .count();
        out.push_str(&rest[..prefix_len]);

        let value = &rest[prefix_len..];
        let value_len = value
            .bytes()
            .take_while(|byte| {
                !byte.is_ascii_whitespace()
                    && !matches!(byte, b'"' | b',' | b'}' | b']' | b'&' | b'#')
            })
            .count();

        if value_len > 0 {
            out.push_str("***");
        }
        start = marker_end + prefix_len + value_len;
    }
    out.push_str(&text[start..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sk_keys_are_redacted() {
        assert_eq!(redact("key=sk-abcdefghijklmnopqrstuvwxyz"), "key=sk-***");
    }

    #[test]
    fn bearer_tokens_are_redacted() {
        let redacted = redact("Authorization: Bearer abcdefghijklmnop");
        assert!(!redacted.contains("abcdefghijklmnop"));
        assert!(redacted.contains("***"));
    }

    #[test]
    fn json_and_env_secrets_are_redacted() {
        let redacted = redact(r#"{"api_key":"secret-value","token":"abc123"}"#);
        assert!(!redacted.contains("secret-value"));
        assert!(!redacted.contains("abc123"));

        let redacted = redact("OPENAI_API_KEY=sk-should-not-leak");
        assert!(!redacted.contains("sk-should-not-leak"));
    }

    #[test]
    fn ordinary_text_is_unchanged() {
        let text = "The user asked about the weather in Beijing.";
        assert_eq!(redact(text), text);

        // `sk-` 必须是 token 边界，不能误伤普通单词。
        assert_eq!(redact("risk-assessment"), "risk-assessment");
    }
}
