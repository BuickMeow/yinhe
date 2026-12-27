//! 自动化曲线快照管理：当前快照、同步构建与后台预取。

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use super::build::{AutomationCurveSnapshot, build_snapshot};
use super::input::AutomationCurveInput;
use super::plan::{AutomationCurvePlan, AutomationCurveWindow};

/// 单在途后台构建 + 当前快照管理。
///
/// - 首次/身份变化/旧快照不覆盖当前视口：UI 线程同步构建，保证首帧与编辑响应；
/// - 身份相同且旧快照覆盖当前视口：仅分页窗口变化时后台预取，旧快照继续使用，
///   完成后由下一次 poll 采纳并上传；预取结果必须仍覆盖当前视口。
#[derive(Default)]
pub struct AutomationCurveManager {
    current: Option<Arc<AutomationCurveSnapshot>>,
    pending: Option<(Receiver<Arc<AutomationCurveSnapshot>>, u64)>,
    generation: u64,
    pub last_build_sync: bool,
    pub last_accepted_prefetch: bool,
    pub last_requested_window: Option<AutomationCurveWindow>,
}

/// 后台预取完成时唤醒 UI 重绘的回调。
pub type AutomationCurveWake = Box<dyn Fn() + Send + Sync>;

type AutomationCurveJob = Box<dyn FnOnce() + Send + 'static>;

/// 全应用唯一的 AM 世界曲线后台 worker（按提交顺序串行构建，避免每个
/// PR 面板/AR 各自常驻构建线程）。任务内捕获异常，保证单次构建失败不会杀死 worker。
fn submit_curve_job(job: AutomationCurveJob) -> bool {
    use std::sync::OnceLock;
    static TX: OnceLock<Option<mpsc::Sender<AutomationCurveJob>>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<AutomationCurveJob>();
        let spawned = std::thread::Builder::new()
            .name("yinhe-am-curve".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                }
            });
        spawned.ok().map(|_| tx)
    });
    tx.as_ref().is_some_and(|tx| tx.send(job).is_ok())
}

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
        self.current = None;
        self.pending = None;
        self.generation = self.generation.wrapping_add(1);
        self.last_requested_window = None;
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
        if let Some((rx, pending_identity)) = &self.pending {
            match rx.try_recv() {
                Ok(snapshot) => {
                    let pending_identity = *pending_identity;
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
            self.pending = None; // 丢弃旧在途结果接收端
            let mut input = build_input(plan.window);
            // 保留调用方设置的窗口；构建器从 input.window 读取。
            input.window = plan.window;
            let mut snap = build_snapshot(plan.identity, &input);
            snap.key = snap.layer_key(0);
            self.current = Some(Arc::new(snap));
            self.generation = self.generation.wrapping_add(1);
            self.last_build_sync = true;
            self.last_requested_window = Some(plan.window);
            return AutomationCurveUpdate {
                sync_built: true,
                accepted_prefetch: false,
                snapshot: self.current.clone(),
            };
        }
        // 3) 旧快照覆盖当前视口：窗口不同则单在途预取。
        let need_window = self
            .current
            .as_ref()
            .is_some_and(|snap| snap.window != plan.window);
        if need_window && self.pending.is_none() {
            let identity = plan.identity;
            let window = plan.window;
            let input = build_input(window);
            let (tx, rx) = mpsc::channel();
            let submitted = submit_curve_job(Box::new(move || {
                let mut snap = build_snapshot(identity, &input);
                snap.key = snap.layer_key(0);
                let sent = tx.send(Arc::new(snap)).is_ok();
                if sent && let Some(wake) = wake {
                    wake();
                }
            }));
            if submitted {
                self.pending = Some((rx, identity));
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
