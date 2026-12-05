//! 一次执行的取消信号。

use tokio::sync::watch;

/// 一次执行的取消信号。
///
/// # 为什么不用 `tokio_util::CancellationToken`
///
/// 只多一个依赖解决一个很小的问题。`watch` 已经能表达"一次性广播 +
/// 后来者仍能读到已取消状态"，且 `tokio` 已是必需依赖。
///
/// # 语义
///
/// - 取消是**单向且幂等**的：第一次 `cancel()` 之后，所有等待者都会被唤醒；
/// - `cancelled()` 在已取消时立即返回，不会漏掉"取消发生在等待之前"的竞态；
/// - 它只负责**通知**。真正中止 LLM/工具 future 由调用方用
///   `tokio::select!` 落实。
#[derive(Debug)]
pub struct Cancellation {
    sender: watch::Sender<bool>,
    receiver: watch::Receiver<bool>,
}

impl Cancellation {
    pub fn new() -> Self {
        let (sender, receiver) = watch::channel(false);
        Self { sender, receiver }
    }

    /// 发出取消信号（幂等）。
    pub fn cancel(&self) {
        // 没有接收者时 send 会失败；我们始终持有 receiver，因此忽略即可。
        let _ = self.sender.send(true);
    }

    /// 当前是否已取消。
    pub fn is_cancelled(&self) -> bool {
        *self.receiver.borrow()
    }

    /// 等待取消；若已经取消则立即返回。
    pub async fn cancelled(&self) {
        let mut receiver = self.receiver.clone();
        if *receiver.borrow() {
            return;
        }
        while receiver.changed().await.is_ok() {
            if *receiver.borrow() {
                return;
            }
        }
        // 发送端被丢弃等价于"不会再有人发取消信号"。
        // 调用方通常持有 Arc，因此这条路径实际上不会发生；
        // 真发生了就当作永远不取消。
        std::future::pending::<()>().await;
    }
}

impl Default for Cancellation {
    fn default() -> Self {
        Self::new()
    }
}

/// 取消错误的标准文案。
///
/// A2A 层用 `Cancellation::is_cancelled()` 区分"取消"与"真正失败"，
/// 不靠解析错误文本来判断。
pub const CANCELLED_MESSAGE: &str = "agent run cancelled";
