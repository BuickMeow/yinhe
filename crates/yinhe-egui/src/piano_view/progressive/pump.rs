//! 后台渲染推进器：把「音符渲染工作继续推进」与「前台 UI 呈现节奏」解耦。
//!
//! UI 帧仍负责上传数据、决定显示计划与发起首批提交；当 GPU 完成提交时，
//! 本推进器在下一 UI 帧到来前的剩余时间片内继续提交后续原子区域/切片，
//! 并主动唤醒 UI 重绘。始终最多一个提交在途，不积压 GPU 队列。

use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use eframe::egui;

use super::ProgressiveState;
use crate::piano_view::ghost_handoff::GhostHandoff;
use crate::render_context::UiWake;

/// PR 渲染器与渐进状态放在同一个锁内：UI 帧与后台推进器互斥访问。
pub(crate) struct PrRender {
    pub renderer: yinhe_wgpu::InstanceRenderer,
    pub progressive: ProgressiveState,
    pub ghost_handoff: GhostHandoff,
}

struct PumpShared {
    seq: u64,
    quit: bool,
}

struct PumpChannel {
    shared: Mutex<PumpShared>,
    cv: Condvar,
}

impl PumpChannel {
    fn lock(&self) -> std::sync::MutexGuard<'_, PumpShared> {
        match self.shared.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

/// 唤醒后台推进器的轻量句柄（存入 `RenderHost`）。
pub(crate) struct PrPumpHandle {
    channel: Arc<PumpChannel>,
}

impl PrPumpHandle {
    /// 启动后台推进线程（只持有 `PrRender` 的弱引用，App 释放后自动退出）。
    pub(crate) fn spawn(pr: &Arc<Mutex<PrRender>>, ctx: egui::Context) -> Self {
        let channel = Arc::new(PumpChannel {
            shared: Mutex::new(PumpShared {
                seq: 0,
                quit: false,
            }),
            cv: Condvar::new(),
        });
        let thread_channel = Arc::clone(&channel);
        let weak = Arc::downgrade(pr);
        let wake = UiWake::from_ctx(&ctx);
        let _ = std::thread::Builder::new()
            .name("yinhe-pr-pump".to_string())
            .spawn(move || pump_thread(weak, thread_channel, wake));
        Self { channel }
    }

    /// UI 帧结束后通知推进器：GPU 空闲时可在本帧剩余时间窗继续工作。
    pub(crate) fn notify(&self) {
        let mut g = self.channel.lock();
        g.seq = g.seq.wrapping_add(1);
        self.channel.cv.notify_all();
    }
}

impl Drop for PrPumpHandle {
    fn drop(&mut self) {
        let mut g = self.channel.lock();
        g.quit = true;
        self.channel.cv.notify_all();
    }
}

fn lock_pr(pr: &Arc<Mutex<PrRender>>) -> std::sync::MutexGuard<'_, PrRender> {
    match pr.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn pump_thread(weak: Weak<Mutex<PrRender>>, channel: Arc<PumpChannel>, wake: UiWake) {
    let mut seen_seq = 0u64;
    loop {
        {
            let mut guard = channel.lock();
            if guard.quit {
                return;
            }
            if guard.seq == seen_seq {
                let (next, _) = match channel.cv.wait_timeout(guard, Duration::from_millis(50)) {
                    Ok(v) => v,
                    Err(poisoned) => poisoned.into_inner(),
                };
                guard = next;
                if guard.quit {
                    return;
                }
            }
            seen_seq = guard.seq;
        }
        let Some(pr_arc) = weak.upgrade() else {
            return;
        };
        loop {
            let (submitted, wait) = {
                #[cfg(feature = "tracy")]
                let wait_lock_span = tracy_client::span!("Pump::WaitLock");
                let mut pr = lock_pr(&pr_arc);
                #[cfg(feature = "tracy")]
                drop(wait_lock_span);
                let PrRender {
                    renderer,
                    progressive,
                    ghost_handoff: _,
                } = &mut *pr;
                #[cfg(feature = "tracy")]
                let pump_work_span = tracy_client::span!("Pump::Work");
                let submitted = progressive.pump_worker(renderer, Instant::now());
                #[cfg(feature = "tracy")]
                drop(pump_work_span);
                let wait = if progressive.has_in_flight() {
                    progressive.submission_wait()
                } else {
                    None
                };
                (submitted, wait)
            };
            if submitted {
                wake.notify();
            }
            let Some((device, done)) = wait else {
                break;
            };
            // 只等待本次提交完成；不持有 PrRender 锁，UI 帧可随时抢占。
            #[cfg(feature = "tracy")]
            let _pump_poll_span = tracy_client::span!("Pump::WaitGpu");
            let deadline = Instant::now() + Duration::from_millis(34);
            while !done.load(Ordering::Acquire) {
                {
                    #[cfg(feature = "tracy")]
                    let _poll_span = tracy_client::span!("Pump::Poll");
                    let _ = device.poll(wgpu::PollType::Poll);
                }
                if done.load(Ordering::Acquire) {
                    break;
                }
                if Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(Duration::from_micros(250));
            }
            if !done.load(Ordering::Acquire) {
                break;
            }
            // 提交完成：主动唤醒 UI 重绘，并回到循环顶评估是否继续推进。
            wake.notify();
        }
    }
}
