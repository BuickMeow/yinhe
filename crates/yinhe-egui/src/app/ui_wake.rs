//! 后台任务完成后立即唤醒 UI。
//!
//! 隐藏启动窗口期间，eframe 会把 `request_repaint` 节流到约 100ms；仅调用
//! `ctx.request_repaint()` 无法消除解析/音频就绪后的等待。这里在首次 `ui()`
//! 捕获 root 原生窗口，并通过独立通知线程调用 `Window::request_redraw()`
//! 直达 eframe 的 `RedrawRequested` Full pass（不阻塞解析/音频渲染线程）。
//! 其他平台或拿不到窗口时退化为普通 `ctx.request_repaint()`。

use eframe::egui;

use super::App;

impl App {
    pub(crate) fn ensure_ui_wake(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        if self.wake_installed {
            return;
        }
        let ctx = ctx.clone();

        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        if let Some(window) = frame.winit_window().cloned() {
            let (tx, rx) = std::sync::mpsc::sync_channel::<()>(1);
            let spawned = std::thread::Builder::new()
                .name("yinhe-ui-wake".into())
                .spawn(move || {
                    while rx.recv().is_ok() {
                        // 跨线程调用在 macOS 上会同步派发到主线程；独立线程避免
                        // 解析/渲染线程被主循环阻塞。
                        window.request_redraw();
                    }
                });
            match spawned {
                Ok(_) => {
                    self.wake.install(move || {
                        ctx.request_repaint();
                        let _ = tx.try_send(());
                    });
                    self.wake_installed = true;
                    return;
                }
                Err(_) => drop(tx),
            }
        }

        self.wake.install(move || ctx.request_repaint());
        self.wake_installed = true;
    }
}
