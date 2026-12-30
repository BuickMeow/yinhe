//! 文件对话框统一入口：按类别套用设置里的默认起始目录，并统一走 rfd 异步 API。
//!
//! macOS 上同步 `runModal` 阻塞在 egui 帧内时，拖拽保存面板的垂直/水平尺寸会
//! 驱动 AppKit 手势 runloop 执行 winit 排队的 default-mode block，重入
//! `egui::Context::run_ui` 触发 `root_ui` 借用 panic；panic 越过 ObjC block 的
//! FFI 边界无法 unwind，进程直接 abort。
//!
//! 因此所有文件对话框都改为非阻塞的 sheet 模式：发起后立刻返回 future，
//! 由主循环 `poll_file_dialogs` 轮询并把结果交给回调/控件。
//!
//! - App 业务侧用 `app::jobs` 的 `App::begin_file_dialog` 注册带回调的对话框；
//! - 拿不到 `App` 的弹窗控件（设置页、工程信息、合成器、音色库）用
//!   [`request_ui`] 发起、[`take_ui_result`] 在下一帧取结果。

use eframe::egui;
use std::cell::RefCell;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use yinhe_editor_core::audio_settings::{AudioSettings, FileDialogKind};

/// 一次文件对话框的结果。
#[derive(Clone)]
pub(crate) enum DialogAnswer {
    Single(Option<PathBuf>),
    Multiple(Option<Vec<PathBuf>>),
}

impl DialogAnswer {
    /// 取单选结果；调用点与对话框类型不匹配时返回 `None`。
    pub(crate) fn into_single(self) -> Option<PathBuf> {
        match self {
            Self::Single(path) => path,
            Self::Multiple(_) => None,
        }
    }

    /// 取多选结果；调用点与对话框类型不匹配时返回 `None`。
    pub(crate) fn into_multiple(self) -> Option<Vec<PathBuf>> {
        match self {
            Self::Multiple(paths) => paths,
            Self::Single(_) => None,
        }
    }
}

pub(crate) type DialogFuture = Pin<Box<dyn Future<Output = DialogAnswer>>>;

/// 把 rfd 单选 future 转成统一结果。
pub(crate) fn single<F>(future: F) -> DialogFuture
where
    F: Future<Output = Option<rfd::FileHandle>> + 'static,
{
    Box::pin(
        async move { DialogAnswer::Single(future.await.map(|handle| handle.path().to_path_buf())) },
    )
}

/// 把 rfd 多选 future 转成统一结果。
pub(crate) fn multiple<F>(future: F) -> DialogFuture
where
    F: Future<Output = Option<Vec<rfd::FileHandle>>> + 'static,
{
    Box::pin(async move {
        DialogAnswer::Multiple(future.await.map(|handles| {
            handles
                .into_iter()
                .map(|h| h.path().to_path_buf())
                .collect()
        }))
    })
}

/// 按类别创建对话框。
pub(crate) fn dialog(settings: &AudioSettings, kind: FileDialogKind) -> rfd::AsyncFileDialog {
    with_dir(settings.dialog_dir(kind))
}

/// 视口闭包里拿不到整份设置时，直接传入已解析的目录。
///
/// 目录不存在（移动硬盘拔掉 / 文件夹被删）时忽略，避免对话框卡在无效路径。
pub(crate) fn with_dir(dir: Option<&str>) -> rfd::AsyncFileDialog {
    let mut dialog = rfd::AsyncFileDialog::new();
    if let Some(path) = dir.map(Path::new).filter(|p| p.is_dir()) {
        dialog = dialog.set_directory(path);
    }
    dialog
}

/// 控件发起的对话框请求（在 UI 渲染期间入队，下一帧主循环接收）。
pub(crate) struct UiDialogRequest {
    pub(crate) id: egui::Id,
    pub(crate) future: DialogFuture,
}

thread_local! {
    static UI_DIALOG_REQUESTS: RefCell<Vec<UiDialogRequest>> = const { RefCell::new(Vec::new()) };
}

fn ui_busy_key(id: egui::Id) -> egui::Id {
    id.with("busy")
}

fn ui_result_key(id: egui::Id) -> egui::Id {
    id.with("result")
}

/// 控件点击时发起异步对话框；同一 `id` 在结果回来前不会重复发起。
pub(crate) fn request_ui(ctx: &egui::Context, id: egui::Id, future: DialogFuture) {
    if ctx.data(|d| d.get_temp::<bool>(ui_busy_key(id)).unwrap_or(false)) {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(ui_busy_key(id), true));
    UI_DIALOG_REQUESTS.with(|queue| queue.borrow_mut().push(UiDialogRequest { id, future }));
    ctx.request_repaint();
}

/// 每帧由控件检查：对话框完成后取走结果并解除 busy。
pub(crate) fn take_ui_result(ctx: &egui::Context, id: egui::Id) -> Option<DialogAnswer> {
    if !ctx.data(|d| d.get_temp::<bool>(ui_busy_key(id)).unwrap_or(false)) {
        return None;
    }
    let result = ctx.data(|d| d.get_temp::<DialogAnswer>(ui_result_key(id)));
    if result.is_some() {
        ctx.data_mut(|d| {
            d.remove::<DialogAnswer>(ui_result_key(id));
            d.remove::<bool>(ui_busy_key(id));
        });
    }
    result
}

pub(crate) fn take_ui_requests() -> Vec<UiDialogRequest> {
    UI_DIALOG_REQUESTS.with(|queue| std::mem::take(&mut *queue.borrow_mut()))
}

/// 交付控件发起的对话框结果，并解除其等待状态。
pub(crate) fn complete_ui_request(ctx: &egui::Context, id: egui::Id, answer: DialogAnswer) {
    ctx.data_mut(|d| d.insert_temp(ui_result_key(id), answer));
    ctx.request_repaint();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_dialog_request_only_settles_once() {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("test_ui_dialog");
        request_ui(&ctx, id, Box::pin(async { DialogAnswer::Single(None) }));
        request_ui(&ctx, id, Box::pin(async { DialogAnswer::Single(None) }));
        // 同一 id 在等待期间只排一次。
        assert_eq!(take_ui_requests().len(), 1);
        // 尚未收到结果时 busy 保持，结果为 None。
        assert!(take_ui_result(&ctx, id).is_none());
        // 模拟主循环交付结果。
        ctx.data_mut(|d| {
            d.insert_temp(
                ui_result_key(id),
                DialogAnswer::Single(Some(PathBuf::from("/tmp/x"))),
            )
        });
        match take_ui_result(&ctx, id) {
            Some(DialogAnswer::Single(Some(path))) => assert_eq!(path, PathBuf::from("/tmp/x")),
            _ => panic!("应取到已完成的结果"),
        }
        // 取走后 busy 解除，可以再次发起。
        assert!(take_ui_result(&ctx, id).is_none());
        request_ui(&ctx, id, Box::pin(async { DialogAnswer::Single(None) }));
        assert_eq!(take_ui_requests().len(), 1);
    }
}
