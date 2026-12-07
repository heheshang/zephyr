pub mod delete;
pub mod list;
pub mod policy;
pub mod read;
pub mod read_media;
pub mod unzip;

/// 文件工具共享的测试夹具。
///
/// # 为什么需要它
///
/// `read_file` / `list_files` / `delete_file` / `unzip` 都通过
/// `Workspace::from_env()` 读 `ZEPHYR_WORKSPACE_ROOT`，而
/// **环境变量是进程级的**：并行测试会互相覆盖，导致
/// "这个用例明明把根设成临时目录，却读到了别的目录"这类
/// 幽灵失败，且这种失败在 CI 上会随机复现、极难定位。
///
/// 因此：
///
/// - 所有会改写该环境变量的测试共用 [`ENV_LOCK`]，串行执行；
/// - 用 [`ScopedRoot`] 守卫，析构时把变量恢复成原值——测试失败
///   提前 `panic` 时也不会污染后续用例。
#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::{Mutex, MutexGuard};

    use crate::constant::WORKSPACE_ROOT_ENV;

    /// 进程级环境变量锁。
    ///
    /// 与 `crate::eval::OTEL_TEST_LOCK` 同思路：有些全局状态
    /// （OTel provider、环境变量）不是线程安全的，只能靠一把
    /// 锁把相关用例串起来。
    pub(crate) static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// 把工作区根临时指向一个目录，并在析构时恢复原值。
    pub(crate) struct ScopedRoot {
        _guard: MutexGuard<'static, ()>,
        previous: Option<String>,
    }

    impl ScopedRoot {
        /// 取得锁并把 `ZEPHYR_WORKSPACE_ROOT` 设为 `root`。
        ///
        /// `root` 会被 `canonicalize`，与 `Workspace::new` 的语义一致——
        /// 否则 macOS 上 `/var` 与 `/private/var` 的差异会让
        /// "路径在根内"的断言莫名失败。
        pub(crate) fn set(root: &std::path::Path) -> Self {
            let guard = ENV_LOCK.lock().unwrap_or_else(|poisoned| {
                // 上一把锁的持有者 panic 了，但环境变量已被它复原，
                // 状态是干净的，继续用即可。
                poisoned.into_inner()
            });
            let canonical = root.canonicalize().expect("root must exist");
            let previous = std::env::var(WORKSPACE_ROOT_ENV).ok();
            // SAFETY: 持有进程级 ENV_LOCK，所有写该变量的测试都走这里。
            unsafe { std::env::set_var(WORKSPACE_ROOT_ENV, &canonical) };
            Self {
                _guard: guard,
                previous,
            }
        }
    }

    impl Drop for ScopedRoot {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(value) => unsafe { std::env::set_var(WORKSPACE_ROOT_ENV, value) },
                None => unsafe { std::env::remove_var(WORKSPACE_ROOT_ENV) },
            }
        }
    }
}
