//! 环境变量读取helper。
//!
//! # 为什么单独成模块
//!
//! 布尔型开关在项目里有好几处（OTel 导出、JSONL 落盘、内容录制……），
//! 每一处都要读同一个环境变量。如果各写一份 `env_flag`，
//! 就会有两套"哪些字面量算 true"的定义——迟早有一处漏掉 `on`，
//! 于是同一个变量在两个模块里的行为不一致。
//!
//! 这里给出**唯一**一份实现，其余模块一律调用它。

/// 读取布尔型环境变量。
///
/// # 接受的字面量
///
/// - 真：`1` / `true` / `yes` / `on`（大小写不敏感）；
/// - 假：`0` / `false` / `no` / `off`；
/// - 其它值或未设置：一律返回 `default`。
///
/// # 为什么"无法识别"要回退默认值
///
/// 环境变量常常由部署脚本拼装，拼错了不应该让进程起不来。
/// 回退到默认值（通常是"关闭"）是最保守的选择。
pub fn env_flag(name: &str, default: bool) -> bool {
    match std::env::var(name) {
        Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => true,
            "0" | "false" | "no" | "off" => false,
            _ => default,
        },
        Err(_) => default,
    }
}

/// 读取字符串型环境变量，trim 后非空才返回。
///
/// 用于"可选但一旦给出就不该是空白"的配置（例如 Bearer Token）：
/// `FOO="  "` 与 `FOO` 未设置是同一回事。
pub fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_variable_falls_back_to_the_default() {
        // 用一个肯定不存在的名字，避免受进程环境影响。
        assert!(!env_flag("ZEPHYR_TEST_FLAG_THAT_DOES_NOT_EXIST", false));
        assert!(env_flag("ZEPHYR_TEST_FLAG_THAT_DOES_NOT_EXIST", true));
    }

    #[test]
    fn missing_string_variable_is_none() {
        assert_eq!(
            env_non_empty("ZEPHYR_TEST_STRING_THAT_DOES_NOT_EXIST"),
            None
        );
    }
}
