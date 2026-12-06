//! 未启用遥测时的本地 trace id。

/// 从会话 id 派生一个本地 trace id。
///
/// # 什么时候用
///
/// 未启用 OTel 导出时，global tracer 是 no-op，它的 trace id 是全零的
/// 无效值。把它写进 JSONL 会让 `trace_id` 看起来像真的，却永远对不上
/// 任何上游 trace——**对账时反而更误导**。
///
/// 所以这时退回到一个由会话 id 派生的本地 id：它同样能唯一标识一次运行，
/// 只是不再声称"这是 OTel 的 trace id"。
///
/// 派生方式用 FNV-1a 而不是哈希库——它只需要稳定、不需要抗碰撞，
/// 而依赖越少越好。
pub fn local_trace_id(session_id: &str) -> String {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

    let mut hash = FNV_OFFSET;
    for byte in session_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }

    format!("local-{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_trace_id_is_stable_for_the_same_session() {
        // 稳定性：同一个会话 id 每次派生出的 id 必须一样，
        // 否则 JSONL 里同一次运行的多行会看起来是不同的事。
        assert_eq!(local_trace_id("chat-abc"), local_trace_id("chat-abc"));
    }

    #[test]
    fn local_trace_id_differs_between_sessions() {
        assert_ne!(local_trace_id("chat-abc"), local_trace_id("chat-xyz"));
    }

    #[test]
    fn local_trace_id_is_marked_as_local() {
        // 前缀是刻意的：读 JSONL 的人一眼能看出
        // "这不是 OTel 的 trace id"，不会拿去跟 Langfuse 对账。
        let id = local_trace_id("chat-abc");
        assert!(id.starts_with("local-"), "实际是 {id}");
        assert_eq!(id.len(), "local-".len() + 16);
    }
}
