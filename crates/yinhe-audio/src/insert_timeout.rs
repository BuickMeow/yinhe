//! 运行期插件超时熔断。
//!
//! 插件与宿主同进程：一次 `process` 卡死会拖住整个渲染线程（音频欠载、
//! UI 卡顿），但直接杀线程会丢未保存工程。这里的策略是「标记 → 宿主旁通」：
//! 渲染线程只记录超时标志（无锁），UI/管理线程轮询到后把槽位旁通并提示，
//! 音频继续走，工程里的 InsertRef 原样保留。
//!
//! 预算是安全熔断值，不是性能分档：单个音频块明显超出实时预算即视为卡死。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// 单块处理预算：明显超过实时预算（例如 48 kHz / 512 帧 ≈ 10.7 ms）即判定卡死。
pub const INSERT_TIMEOUT_BUDGET: Duration = Duration::from_millis(100);

/// 一个 insert 槽位的超时标志（渲染线程写、宿主线程读并复位）。
pub struct InsertWatchdog {
    budget: Duration,
    tripped: AtomicBool,
}

impl InsertWatchdog {
    pub fn new(budget: Duration) -> Arc<Self> {
        Arc::new(Self {
            budget,
            tripped: AtomicBool::new(false),
        })
    }

    /// 记录一次 `process` 耗时；超过预算置位（只置位，不自行旁通）。
    pub fn measure(&self, elapsed: Duration) {
        if elapsed > self.budget {
            self.tripped.store(true, Ordering::Relaxed);
        }
    }

    /// 宿主侧取走「已超时」标志（一次性上报，避免每帧刷屏）。
    pub fn take_tripped(&self) -> bool {
        self.tripped.swap(false, Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn under_budget_does_not_trip() {
        let w = InsertWatchdog::new(Duration::from_millis(50));
        w.measure(Duration::from_millis(10));
        assert!(!w.take_tripped());
    }

    #[test]
    fn over_budget_trips_once() {
        let w = InsertWatchdog::new(Duration::from_millis(50));
        w.measure(Duration::from_millis(60));
        assert!(w.take_tripped(), "首次轮询应拿到超时");
        assert!(!w.take_tripped(), "一次性上报，取走后复位");
        // 再次超时会重新置位。
        w.measure(Duration::from_millis(80));
        assert!(w.take_tripped());
    }
}
