//! 跨线程 UI 唤醒钩子。
//!
//! 后台线程在发布完成状态后调用 [`WakeNotifier::notify`]，让界面立即处理结果，
//! 不必等下一次轮询帧。UI 层负责安装具体唤醒方式（例如窗口重绘唤醒）；未安装时
//! 为空操作，方便测试与无界面路径复用。

use std::fmt;
use std::sync::{Arc, OnceLock};

type WakeFn = Arc<dyn Fn() + Send + Sync>;

/// 可克隆的唤醒句柄：所有克隆共享同一个安装槽。
#[derive(Clone, Default)]
pub struct WakeNotifier {
    inner: Arc<OnceLock<WakeFn>>,
}

impl WakeNotifier {
    pub fn new() -> Self {
        Self::default()
    }

    /// 安装唤醒回调（只生效一次，重复安装忽略）。
    pub fn install<F>(&self, wake: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        let _ = self.inner.set(Arc::new(wake));
    }

    /// 状态已发布后唤醒界面；未安装回调时为空操作。
    pub fn notify(&self) {
        if let Some(wake) = self.inner.get() {
            wake();
        }
    }
}

impl fmt::Debug for WakeNotifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WakeNotifier")
            .field("installed", &self.inner.get().is_some())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn notify_calls_installed_callback_from_other_threads() {
        let wake = WakeNotifier::new();
        wake.notify();
        let calls = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&calls);
        wake.install(move || {
            count.fetch_add(1, Ordering::Relaxed);
        });
        let worker = wake.clone();
        std::thread::spawn(move || worker.notify()).join().unwrap();
        wake.notify();
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }
}
