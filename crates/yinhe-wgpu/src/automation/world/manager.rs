//! 自动化曲线快照管理：当前快照、同步构建与后台预取。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use super::build::{AutomationCurveSnapshot, build_snapshot};
use super::input::AutomationCurveInput;
use super::plan::{AutomationCurvePlan, AutomationCurveWindow};
use super::worker::{can_submit_curve_job, submit_curve_job};

struct PendingPrefetch {
    rx: Receiver<Arc<AutomationCurveSnapshot>>,
    identity: u64,
    cancel: Arc<AtomicBool>,
}

/// 单在途后台构建 + 当前快照管理。
///
/// - 首次/身份变化/旧快照不覆盖当前视口：UI 线程同步构建，保证首帧与编辑响应；
/// - 身份相同且旧快照覆盖当前视口：仅分页窗口变化时后台预取，旧快照继续使用，
///   完成后由下一次 poll 采纳并上传；预取结果必须仍覆盖当前视口。
#[derive(Default)]
pub struct AutomationCurveManager {
    current: Option<Arc<AutomationCurveSnapshot>>,
    pending: Option<PendingPrefetch>,
    generation: u64,
    #[cfg(test)]
    sync_only: bool,
    pub last_build_sync: bool,
    pub last_accepted_prefetch: bool,
    pub last_requested_window: Option<AutomationCurveWindow>,
}

/// 后台预取完成时唤醒 UI 重绘的回调。
pub type AutomationCurveWake = Box<dyn Fn() + Send + Sync>;

/// 一次 manager 更新后的可见结果。
#[derive(Clone)]
pub struct AutomationCurveUpdate {
    pub sync_built: bool,
    pub accepted_prefetch: bool,
    pub snapshot: Option<Arc<AutomationCurveSnapshot>>,
}

impl AutomationCurveManager {
    pub fn current(&self) -> Option<Arc<AutomationCurveSnapshot>> {
        self.current.clone()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// 清空当前/在途快照（文档切换/关闭时用）。
    pub fn reset(&mut self) {
        self.cancel_pending();
        self.current = None;
        self.generation = self.generation.wrapping_add(1);
        self.last_requested_window = None;
    }

    /// A/B 基准用：关闭后台预取，改为分页窗口变化时同步构建新快照。
    #[cfg(test)]
    pub(crate) fn set_prefetch_enabled(&mut self, enabled: bool) {
        self.sync_only = !enabled;
    }

    /// 丢弃在途预取并通知 worker 跳过尚未开始的排队任务。
    fn cancel_pending(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.cancel.store(true, Ordering::Release);
        }
    }

    fn install_sync_snapshot(
        &mut self,
        identity: u64,
        window: AutomationCurveWindow,
        input: AutomationCurveInput,
    ) -> AutomationCurveUpdate {
        let mut input = input;
        // 保留调用方设置的窗口；构建器从 input.window 读取。
        input.window = window;
        let mut snap = build_snapshot(identity, &input);
        snap.key = snap.layer_key(0);
        self.current = Some(Arc::new(snap));
        self.generation = self.generation.wrapping_add(1);
        self.last_build_sync = true;
        self.last_requested_window = Some(window);
        AutomationCurveUpdate {
            sync_built: true,
            accepted_prefetch: false,
            snapshot: self.current.clone(),
        }
    }

    /// 推进快照状态；`build_input` 只在需要同步构建/发起后台预取时调用。
    pub fn update<F>(
        &mut self,
        plan: AutomationCurvePlan,
        build_input: F,
        wake: Option<AutomationCurveWake>,
    ) -> AutomationCurveUpdate
    where
        F: FnOnce(AutomationCurveWindow) -> AutomationCurveInput,
    {
        self.last_build_sync = false;
        self.last_accepted_prefetch = false;
        // 1) 接收后台结果（仅一个在途；身份必须仍匹配）。
        let recv_result = self.pending.as_ref().map(|p| (p.identity, p.rx.try_recv()));
        if let Some((pending_identity, result)) = recv_result {
            match result {
                Ok(snapshot) => {
                    self.pending = None;
                    if pending_identity == plan.identity
                        && snapshot.identity == plan.identity
                        && plan.covers_visible(&snapshot.window)
                    {
                        self.current = Some(snapshot);
                        self.generation = self.generation.wrapping_add(1);
                        self.last_accepted_prefetch = true;
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.pending = None;
                }
            }
        }
        // 2) 当前快照覆盖且身份匹配？否则同步构建当前窗口。
        let current_covers = self.current.as_ref().is_some_and(|snap| {
            snap.identity == plan.identity && plan.covers_visible(&snap.window)
        });
        if !current_covers {
            self.cancel_pending();
            let input = build_input(plan.window);
            return self.install_sync_snapshot(plan.identity, plan.window, input);
        }
        // 3) 旧快照覆盖当前视口：窗口不同则单在途预取。
        let need_window = self
            .current
            .as_ref()
            .is_some_and(|snap| snap.window != plan.window);
        if need_window && self.pending.is_none() {
            let identity = plan.identity;
            let window = plan.window;
            #[cfg(test)]
            if self.sync_only {
                let input = build_input(window);
                return self.install_sync_snapshot(identity, window, input);
            }
            if !can_submit_curve_job() {
                // 队列已满：保留旧快照，下一帧再试，避免复制窗口事件后立即丢弃。
                return AutomationCurveUpdate {
                    sync_built: false,
                    accepted_prefetch: false,
                    snapshot: self.current.clone(),
                };
            }
            let input = build_input(window);
            let cancel = Arc::new(AtomicBool::new(false));
            let (tx, rx) = mpsc::channel();
            let submitted = submit_curve_job(
                Arc::clone(&cancel),
                Box::new(move || {
                    let mut snap = build_snapshot(identity, &input);
                    snap.key = snap.layer_key(0);
                    let sent = tx.send(Arc::new(snap)).is_ok();
                    if sent && let Some(wake) = wake {
                        wake();
                    }
                }),
            );
            if submitted {
                self.pending = Some(PendingPrefetch {
                    rx,
                    identity,
                    cancel,
                });
                self.last_requested_window = Some(window);
            }
        }
        AutomationCurveUpdate {
            sync_built: false,
            accepted_prefetch: self.last_accepted_prefetch,
            snapshot: self.current.clone(),
        }
    }
}
