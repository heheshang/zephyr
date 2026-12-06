//! f32 ↔ 小端 blob 编解码，以及 FTS5 token 生成。

use crate::knowledge::tokenizer::tokenize;

/// 把 sqlite-vec 存的小端 f32 blob 转回 Vec<f32>。
pub fn bytes_to_f32(bytes: &[u8]) -> Vec<f32> {
    let (chunks, _) = bytes.as_chunks::<4>();
    chunks
        .iter()
        .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect()
}

/// 把 f32 数组转成 sqlite-vec 需要的小端 blob。
pub fn f32_to_bytes(values: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(values.len() * 4);
    for value in values {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

/// 为切片生成 FTS5 索引用的 token 串。
pub fn fts_tokens(text: &str) -> String {
    tokenize(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn float_bytes_roundtrip() {
        let values = vec![0.5_f32, -1.25, 3.0];
        let bytes = f32_to_bytes(&values);
        assert_eq!(bytes.len(), values.len() * 4);
        assert_eq!(bytes_to_f32(&bytes), values);
    }

    #[test]
    fn fts_tokens_are_quoted() {
        // token 串会被拼进 FTS5 的 INSERT 语句，
        // 引号缺失会让含标点的文本破坏 SQL。
        let tokens = fts_tokens("hello world");
        assert!(tokens.contains('"'), "实际是 {tokens}");
    }
}
