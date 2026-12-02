use std::path::PathBuf;

/// Enables code execution. Unset or `off` disables it.
///
/// # 可选值
///
/// - `podman`：用 Podman 跑沙箱（默认推荐）；
/// - `docker`：用 Docker 跑沙箱。**底层已支持**——`build_run_args` 会对
///   非 Podman 的二进制跳过 `--timeout` 这类 Podman 专属 flag。
///
/// 历史上这里只接受 `podman`，导致 Docker 用户必须改代码才能用；
/// 现在把配置面与底层能力对齐。
pub const CODE_EXECUTION_ENV: &str = "CODE_EXECUTION";
/// Host directory mounted as /workspace in the sandbox (default `./workspace`).
pub const SANDBOX_WORKSPACE_ENV: &str = "SANDBOX_WORKSPACE";
/// Only files under this host directory may be uploaded. Unset means no upload tool.
pub const UPLOAD_ROOT_ENV: &str = "UPLOAD_ROOT";
/// Host folder of skills, mounted read-only at /skills in the sandbox. Optional.
pub const SKILLS_DIR_ENV: &str = "SKILLS_DIR";

/// 容器运行时。
///
/// # 为什么要枚举而不是裸字符串
///
/// 运行时名字要同时用在两处：拼 `podman run` 命令行，以及决定
/// 要不要加 Podman 专属 flag（`--timeout`）。裸字符串容易写错，
/// 而写错的表现是"命令跑不起来"或"参数被忽略"——都不报错。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerRuntime {
    Podman,
    Docker,
}

impl ContainerRuntime {
    /// 容器二进制名。
    pub fn binary(&self) -> &'static str {
        match self {
            ContainerRuntime::Podman => "podman",
            ContainerRuntime::Docker => "docker",
        }
    }

    /// 解析 `CODE_EXECUTION` 的值。
    ///
    /// 返回 `None` 表示该值不是受支持的运行时（调用方应报"不支持"）。
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "podman" => Some(ContainerRuntime::Podman),
            "docker" => Some(ContainerRuntime::Docker),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CodeExecutionSettings {
    pub workspace: PathBuf,
    pub upload_root: Option<PathBuf>,
    pub skills_dir: Option<PathBuf>,
    /// 用哪个容器运行时。
    pub runtime: ContainerRuntime,
}

/// Reads the settings through `get` (so tests need no real environment).
///
/// `Ok(None)` means code execution is disabled.
pub fn settings_from(
    get: impl Fn(&str) -> Option<String>,
) -> Result<Option<CodeExecutionSettings>, String> {
    match get(CODE_EXECUTION_ENV).as_deref().map(str::trim) {
        None | Some("") | Some("off") | Some("disabled") => Ok(None),
        Some(value) => {
            let Some(runtime) = ContainerRuntime::parse(value) else {
                return Err(format!(
                    "unsupported {CODE_EXECUTION_ENV} value: {value} (expected podman, docker or off)"
                ));
            };
            Ok(Some(CodeExecutionSettings {
                workspace: PathBuf::from(
                    get(SANDBOX_WORKSPACE_ENV).unwrap_or_else(|| "./workspace".to_string()),
                ),
                upload_root: get(UPLOAD_ROOT_ENV).map(PathBuf::from),
                skills_dir: get(SKILLS_DIR_ENV).map(PathBuf::from),
                runtime,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn disabled_when_unset() {
        assert_eq!(settings_from(lookup(&[])).unwrap(), None);
    }

    #[test]
    fn explicit_off_values_are_disabled() {
        for v in ["", "off", "disabled"] {
            assert_eq!(
                settings_from(lookup(&[(CODE_EXECUTION_ENV, v)])).unwrap(),
                None,
                "value {v:?}"
            );
        }
    }

    #[test]
    fn podman_enables_with_default_workspace_and_no_upload_root() {
        let s = settings_from(lookup(&[(CODE_EXECUTION_ENV, "podman")]))
            .unwrap()
            .unwrap();
        assert_eq!(s.workspace, PathBuf::from("./workspace"));
        assert_eq!(s.upload_root, None);
        assert_eq!(s.runtime, ContainerRuntime::Podman);
    }

    /// Docker 是受支持的运行时——底层的 `build_run_args` 已经会对
    /// 非 Podman 二进制跳过 Podman 专属 flag。
    #[test]
    fn docker_is_a_supported_runtime() {
        let s = settings_from(lookup(&[(CODE_EXECUTION_ENV, "docker")]))
            .unwrap()
            .unwrap();
        assert_eq!(s.runtime, ContainerRuntime::Docker);
        assert_eq!(s.runtime.binary(), "docker");
    }

    /// 运行时名字大小写不敏感，且允许首尾空白。
    #[test]
    fn runtime_name_is_case_insensitive_and_trimmed() {
        let s = settings_from(lookup(&[(CODE_EXECUTION_ENV, " Docker ")]))
            .unwrap()
            .unwrap();
        assert_eq!(s.runtime, ContainerRuntime::Docker);
    }

    #[test]
    fn custom_workspace_and_upload_root_are_honoured() {
        let s = settings_from(lookup(&[
            (CODE_EXECUTION_ENV, "podman"),
            (SANDBOX_WORKSPACE_ENV, "/data/ws"),
            (UPLOAD_ROOT_ENV, "/data/inputs"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(s.workspace, PathBuf::from("/data/ws"));
        assert_eq!(s.upload_root, Some(PathBuf::from("/data/inputs")));
    }

    #[test]
    fn skills_dir_is_optional_and_mounted_when_set() {
        let none = settings_from(lookup(&[(CODE_EXECUTION_ENV, "podman")]))
            .unwrap()
            .unwrap();
        assert_eq!(none.skills_dir, None);
        let some = settings_from(lookup(&[
            (CODE_EXECUTION_ENV, "podman"),
            (SKILLS_DIR_ENV, "/data/skills"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(some.skills_dir, Some(PathBuf::from("/data/skills")));
    }

    #[test]
    fn unknown_backend_is_a_clear_error() {
        let err = settings_from(lookup(&[(CODE_EXECUTION_ENV, "e2b")])).unwrap_err();
        assert!(err.contains("unsupported"), "{err}");
        assert!(err.contains("docker"), "错误信息应当列出受支持的值：{err}");
    }
}
