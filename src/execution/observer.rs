//! 观测上下文：后端中立的父子 span 载体。

use std::any::Any;
use std::sync::Arc;

/// 观测上下文：承载父子 span 关系的**后端中立**载体。
///
/// # 为什么和执行上下文放在一起
///
/// 它是 `ExecutionContext.observer` 字段的类型。放在观测契约模块里会让
/// `execution → observation`、`observation → execution` 互相依赖；
/// 放在这里，依赖方向是单向的：观测契约（[`crate::observation`]）读取执行上下文，
/// 执行上下文不反向依赖观测契约。
///
/// 后端需要携带自己的父子上下文（OTel 是 `opentelemetry::Context`）。
/// 用 `Arc<dyn Any + Send + Sync>` 做 type erasure 是妥协，换来的是
/// 基础层对具体遥测后端零编译期依赖。
///
/// # 为什么是 `Arc` 而不是 `Box`
///
/// `ExecutionContext` 需要 `Clone`（转移给子 agent 时要克隆）。`Arc` 让克隆
/// 共享同一份父上下文，符合"子 agent 继承父 span 树"的语义。
#[derive(Clone)]
pub struct ObserverContext {
    /// 后端私有的父子上下文（OTel 的 `Context`、Datadog 的 payload……）。
    ///
    /// `None` 表示"没有后端上下文"，即把新 span 当作 trace 的根。
    inner: Option<Arc<dyn Any + Send + Sync>>,
}

impl ObserverContext {
    /// 空的观测上下文：没有父 span。
    pub fn empty() -> Self {
        Self { inner: None }
    }

    /// 放入后端私有的上下文，返回新的载体。
    pub fn with_inner<T: Any + Send + Sync>(inner: T) -> Self {
        Self {
            inner: Some(Arc::new(inner)),
        }
    }

    /// 取出后端私有的上下文。
    ///
    /// - `Some(&T)`：载体里恰好是类型 `T`；
    /// - `None`：载体为空，或装的是别的后端的类型（应视为"没有父 span"）。
    pub fn downcast_ref<T: Any>(&self) -> Option<&T> {
        self.inner.as_ref()?.downcast_ref::<T>()
    }

    /// 是否携带后端上下文。
    pub fn is_empty(&self) -> bool {
        self.inner.is_none()
    }
}

/// 默认 = 没有父 span。
impl Default for ObserverContext {
    fn default() -> Self {
        Self::empty()
    }
}

/// `dyn Any` 打不出来，只报告"有没有父上下文"。
impl std::fmt::Debug for ObserverContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObserverContext")
            .field("has_parent", &self.inner.is_some())
            .finish()
    }
}
