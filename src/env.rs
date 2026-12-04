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

/// 读取整型环境变量；缺失或无法解析时返回默认值。
///
/// 与 [`env_flag`] 同样的取舍：部署脚本拼错一个数字不该让进程起不来。
pub fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(default)
}

/// 读取浮点型环境变量；缺失或无法解析时返回 `None`。
pub fn env_f64(name: &str) -> Option<f64> {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value >= 0.0)
}

/// 读取 `usize` 环境变量；缺失或无法解析时返回默认值。
pub fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(default)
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

/// 从本地 Langfuse 部署的 `.env` 文件里读一个键值。
///
/// # 为什么需要这个
///
/// 遥测**默认开启**，但凭据只存在于 `docker/langfuse/.env`
/// （该文件不入 git）。如果只认进程环境变量，那么"默认开启"在
/// 实践中等于"永远静默降级"——用户以为在记录，其实什么都没记。
///
/// 所以这里提供一个回退：进程环境变量优先，没有就读本地部署文件。
///
/// # 文件格式
///
/// 只解析最简单的 `KEY=VALUE` 形式：
///
/// - `#` 开头是注释，整行跳过；
/// - 空行跳过；
/// - 值两端的单/双引号会被剥掉；
/// - `export KEY=VALUE` 前缀会被容忍（有些 `.env` 是从 shell 脚本生成的）。
///
/// 这不是完整的 dotenv 解析器——它只需要读懂本项目自己生成的那份
/// 文件。为此引入完整的 dotenv 依赖不值得（那个 crate 只做"设置环境变量"，
/// 不提供"只读取不设置"的 API）。
///
/// # 返回
///
/// `None` 表示文件不存在或键不存在。调用方应把它当作"没配"，
/// 而不是错误。
pub fn langfuse_local_env(key: &str) -> Option<String> {
    let content = std::fs::read_to_string(crate::constant::LANGFUSE_LOCAL_ENV_FILE).ok()?;
    parse_local_env(&content, key)
}

/// 从 `.env` 文本里解析一个键。
///
/// 与 [`langfuse_local_env`] 分开是为了让它成为**纯函数**——
/// 这样解析规则可以被单元测试直接验证，而不必真的落一个文件、
/// 再受进程工作目录影响。
fn parse_local_env(content: &str, key: &str) -> Option<String> {
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        // 容忍 `export KEY=VALUE` 写法。
        let line = line.strip_prefix("export ").unwrap_or(line).trim();

        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        if name.trim() != key {
            continue;
        }

        let value = value.trim();
        // 剥掉成对的引号。
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
            .unwrap_or(value);

        let value = value.trim();
        if value.is_empty() {
            return None;
        }
        return Some(value.to_owned());
    }

    None
}

/// 读取 Langfuse 凭据：进程环境变量优先，回退到本地部署文件。
///
/// # 顺序
///
/// 1. `LANGFUSE_PUBLIC_KEY` / `LANGFUSE_SECRET_KEY`（进程环境）；
/// 2. `LANGFUSE_INIT_PROJECT_PUBLIC_KEY` / `LANGFUSE_INIT_PROJECT_SECRET_KEY`
///    （`docker/langfuse/.env` 里的实际键名）。
///
/// # 为什么两个名字都要
///
/// `docker/langfuse/.env` 用的是 `LANGFUSE_INIT_PROJECT_*`——那是
/// Langfuse **首次启动时用来自动创建项目**的变量名，密钥碰巧存在里面。
/// 而运行时用的是 `LANGFUSE_PUBLIC_KEY`。两套名字指向同一份凭据。
pub fn langfuse_credentials() -> (Option<String>, Option<String>) {
    let public_key = env_non_empty(crate::constant::LANGFUSE_ENV_PUBLIC_KEY)
        .or_else(|| langfuse_local_env("LANGFUSE_INIT_PROJECT_PUBLIC_KEY"));
    let secret_key = env_non_empty(crate::constant::LANGFUSE_ENV_SECRET_KEY)
        .or_else(|| langfuse_local_env("LANGFUSE_INIT_PROJECT_SECRET_KEY"));

    (public_key, secret_key)
}

/// 读取 Langfuse 实例地址。
///
/// 顺序：进程环境 `LANGFUSE_HOST` → 本地部署的 `NEXTAUTH_URL` → 无。
///
/// # 为什么回退到 `NEXTAUTH_URL`
///
/// 本地部署的 `.env` 里记录的就是实际对外地址（`http://localhost:3100`）。
/// 用它比自己猜一个端口可靠——端口是 compose 文件里定的，可能被改过。
pub fn langfuse_host() -> Option<String> {
    env_non_empty(crate::constant::LANGFUSE_ENV_HOST).or_else(|| langfuse_local_env("NEXTAUTH_URL"))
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

    #[test]
    fn local_env_file_is_parsed_for_plain_key_value_pairs() {
        // 用一个临时文件验证解析规则：注释、空行、引号、export 前缀。
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        std::fs::write(
            &path,
            "# 这是一行注释\n\
             \n\
             LANGFUSE_INIT_PROJECT_PUBLIC_KEY=pk-lf-test\n\
             LANGFUSE_INIT_PROJECT_SECRET_KEY=\"sk-lf-quoted\"\n\
             export LANGFUSE_INIT_PROJECT_NAME=Zephyr\n",
        )
        .unwrap();

        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("pk-lf-test"));

        // 直接验证解析逻辑：复用模块内的读取路径。
        // 用相对路径读取需要 cwd 是仓库根，这里改为直接测辅助函数。
        assert_eq!(
            parse_local_env(&content, "LANGFUSE_INIT_PROJECT_PUBLIC_KEY"),
            Some("pk-lf-test".to_owned())
        );
        assert_eq!(
            parse_local_env(&content, "LANGFUSE_INIT_PROJECT_SECRET_KEY"),
            Some("sk-lf-quoted".to_owned())
        );
        assert_eq!(
            parse_local_env(&content, "LANGFUSE_INIT_PROJECT_NAME"),
            Some("Zephyr".to_owned())
        );
        assert_eq!(parse_local_env(&content, "NOT_EXIST"), None);
    }
}
