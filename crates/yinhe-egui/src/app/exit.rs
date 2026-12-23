//! 退出协调：所有普通退出入口共用的确认与收尾流程。
//!
//! 入口包括：窗口关闭按钮 / `close_requested`、菜单栏与快捷键退出、
//! 标题栏退出、macOS Dock 与系统的应用终止请求（`applicationShouldTerminate:`）、
//! 音频设备切换弹窗的「退出程序」、启动页与欢迎页的退出。
//!
//! 原则：只有用户已明确授权退出（确认框里选了「不保存」，或全部脏文档保存完成），
//! 或所有文档本来就没有未保存修改，才允许清理自动保存备份。GPU 设备丢失自动重启、
//! 崩溃等异常路径不走这里，备份必须留给新进程恢复。

use crate::app::{App, PendingFileAction};

/// 退出时是否允许清理自动保存备份。
///
/// - `exit_authorized`：用户已明确同意退出（不保存），或退出队列把脏文档全部保存完；
/// - `any_dirty`：退出时仍有未保存修改的文档；
/// - `lost_recovery`：设备丢失自动重启 / 手动重启路径（备份要留给新进程）；
/// - `recovery_pending`：启动残留的恢复询问还没处理（备份是唯一副本）。
pub(crate) fn should_clear_autosave_on_exit(
    exit_authorized: bool,
    any_dirty: bool,
    lost_recovery: bool,
    recovery_pending: bool,
) -> bool {
    if lost_recovery || recovery_pending {
        return false;
    }
    exit_authorized || !any_dirty
}

impl App {
    /// 是否存在未保存修改的文档（任一标签页即可，不只看当前活动文档）。
    pub(crate) fn has_dirty_documents(&self) -> bool {
        self.docs.workspace().documents.iter().any(|d| d.is_dirty())
    }

    /// 普通退出的统一入口。
    ///
    /// 有未保存修改且尚未弹出确认框：转去未保存确认（`pending_unsaved = Exit`），
    /// 等用户选择保存 / 不保存 / 取消；否则直接完成退出。
    pub(crate) fn request_exit(&mut self) {
        if self.jobs.should_exit {
            return;
        }
        // 确认框已经挂着退出请求：重复的关闭/退出请求不再叠加。
        if matches!(self.jobs.pending_unsaved, Some(PendingFileAction::Exit)) {
            return;
        }
        if self.has_dirty_documents() {
            // 正在确认关闭某个文档时又收到退出请求（如 Dock 退出）：改为退出确认，
            // 保证系统终止请求一定会得到应答（保存 / 不保存 / 取消）。
            self.jobs.pending_unsaved = Some(PendingFileAction::Exit);
            // Dock 图标跳动提醒用户切回来处理确认框。
            crate::platform::request_user_attention();
            return;
        }
        self.finish_exit();
    }

    /// 退出已获授权：所有脏文档已保存完成，或用户明确选择不保存。
    /// 允许清理自动保存备份，并请求关闭窗口（若是系统终止请求则同时应答系统）。
    pub(crate) fn finish_exit(&mut self) {
        self.jobs.exit_authorized = true;
        self.jobs.should_exit = true;
        crate::platform::reply_terminate(true);
    }

    /// 取消退出（未保存确认框取消 / 退出流程中的另存为对话框取消）。
    ///
    /// 如果这次退出来自 macOS 系统终止请求（Dock 右键退出、活动监视器退出、
    /// 注销/关机），必须回复拒绝，否则系统会一直等待本应用答复。
    pub(crate) fn cancel_exit(&mut self) {
        crate::platform::reply_terminate(false);
    }
}

#[cfg(test)]
mod tests {
    use super::should_clear_autosave_on_exit;

    /// 有未保存修改且未获授权时必须保留备份（Dock 直接终止等未接管路径）。
    #[test]
    fn keeps_autosave_when_dirty_and_unauthorized() {
        assert!(!should_clear_autosave_on_exit(false, true, false, false));
    }

    /// 用户明确不保存或全部保存完成后才清理备份。
    #[test]
    fn clears_autosave_when_authorized_or_clean() {
        assert!(should_clear_autosave_on_exit(true, true, false, false));
        assert!(should_clear_autosave_on_exit(false, false, false, false));
        assert!(should_clear_autosave_on_exit(true, false, false, false));
    }

    /// 设备丢失重启、恢复询问未处理时绝不清理备份。
    #[test]
    fn never_clears_autosave_on_recovery_paths() {
        assert!(!should_clear_autosave_on_exit(true, false, true, false));
        assert!(!should_clear_autosave_on_exit(true, false, false, true));
    }
}
