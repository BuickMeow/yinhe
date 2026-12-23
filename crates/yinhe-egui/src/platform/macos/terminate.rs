//! macOS 应用终止请求拦截（Dock 右键退出、活动监视器退出、注销/关机）。
//!
//! 系统通过 `applicationShouldTerminate:` 询问应用能否退出。默认实现直接允许，
//! 会绕过未保存确认并在 `on_exit` 里清掉自动备份。这里给 winit 的代理类动态
//! 补上该方法：始终先返回 `NSTerminateLater`，把请求交给主循环走统一退出流程
//! （`App::request_exit`），由主循环结束后用 `reply_terminate` 告知系统：
//! 允许退出（已保存/用户选择不保存）或拒绝（用户取消确认）。

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use objc2::runtime::{AnyClass, AnyObject, Sel};

use super::{cls, cstr};

/// NSApplicationTerminateReply 枚举值。
const TERMINATE_LATER: isize = 2;
const TERMINATE_NOW: isize = 1;

/// 系统终止请求等待主循环处理。
static REQUESTED: AtomicBool = AtomicBool::new(false);
/// 已向系统回答 `NSTerminateLater`，仍欠一次 `replyToApplicationShouldTerminate:`。
static AWAITING_REPLY: AtomicBool = AtomicBool::new(false);
/// 唤醒主循环用的 egui 上下文（App 初始化时登记）。
static REPAINT_CTX: Mutex<Option<eframe::egui::Context>> = Mutex::new(None);

/// 登记主循环上下文：收到系统终止请求时用它请求重绘，保证主循环必然跑一帧。
pub(crate) fn set_terminate_notifier(ctx: &eframe::egui::Context) {
    if let Ok(mut slot) = REPAINT_CTX.lock() {
        *slot = Some(ctx.clone());
    }
}

/// 给 winit 的 NSApplicationDelegate 补 `applicationShouldTerminate:`。
pub(crate) fn install_terminate_handler() {
    let Some(ns_app_class) = cls(cstr!("NSApplication")) else {
        return;
    };
    unsafe {
        let app: *mut AnyObject = objc2::msg_send![ns_app_class, sharedApplication];
        let delegate: *mut AnyObject = objc2::msg_send![app, delegate];
        if delegate.is_null() {
            return;
        }
        let delegate_class: *mut AnyClass = objc2::msg_send![delegate, class];
        if delegate_class.is_null() {
            return;
        }
        let imp: objc2::runtime::Imp = std::mem::transmute(
            should_terminate as unsafe extern "C-unwind" fn(&AnyObject, Sel, &AnyObject) -> isize,
        );
        let added = objc2::ffi::class_addMethod(
            delegate_class,
            objc2::sel!(applicationShouldTerminate:),
            imp,
            c"q@:@".as_ptr(),
        );
        if !bool::from(added) {
            tracing::warn!("Failed to override applicationShouldTerminate: on app delegate");
        }
    }
}

extern "C-unwind" fn should_terminate(_this: &AnyObject, _sel: Sel, _sender: &AnyObject) -> isize {
    let delayed = std::panic::catch_unwind(|| {
        let Some(ctx) = REPAINT_CTX.lock().ok().and_then(|slot| slot.clone()) else {
            // 主循环还没初始化（启动最早期）：尚无任何未保存内容，直接放行。
            return false;
        };
        REQUESTED.store(true, Ordering::SeqCst);
        AWAITING_REPLY.store(true, Ordering::SeqCst);
        ctx.request_repaint();
        true
    })
    .unwrap_or(false);
    if delayed {
        TERMINATE_LATER
    } else {
        TERMINATE_NOW
    }
}

/// 主循环每帧调用：是否有待处理的系统终止请求。
pub(crate) fn take_terminate_request() -> bool {
    REQUESTED.swap(false, Ordering::SeqCst)
}

/// 回答待处理的系统终止请求。没有待答请求时为空操作。
pub(crate) fn reply_terminate(allow: bool) {
    if !AWAITING_REPLY.swap(false, Ordering::SeqCst) {
        return;
    }
    let Some(app) = super::window::ns_app() else {
        return;
    };
    unsafe {
        let _: () = objc2::msg_send![app, replyToApplicationShouldTerminate: allow];
    }
}
