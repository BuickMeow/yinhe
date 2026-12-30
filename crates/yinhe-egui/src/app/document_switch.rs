//! 活动文档切换时的统一失效收尾：取消旧文档手势/弹层、清空跨文档 GPU 状态并校正焦点。

use crate::app::App;
use eframe::egui;

impl App {
    /// 若活动文档发生变化，执行一次性的失效清理与机架补齐。
    pub(crate) fn handle_document_switch(&mut self, ctx: &egui::Context) {
        // ── Detect document switch → invalidate GPU caches ──
        if self.docs.workspace().active_doc != self.docs.workspace().prev_active_doc {
            let prev_doc = self.docs.workspace().prev_active_doc;
            if let Some(prev) = prev_doc
                && let Some(doc) = self.docs.workspace_mut().documents.get_mut(prev)
            {
                doc.cancel_region_gesture();
            }
            if let Some(doc) = self.docs.workspace_mut().active_doc_mut() {
                doc.cancel_region_gesture();
                doc.edit.arrange_view.base.dirty = true;
                doc.edit.pianoroll_view.base.dirty = true;
            }
            // 筛选弹窗绑定当前文档的选区，切换文档时关闭避免作用错对象。
            self.dialogs.filter.open = false;
            // 拖动中的相对手势绑定旧文档，切换后异常结束，不把指针拉回。
            crate::widgets::relative_drag::cancel_all(ctx);
            // 文档绑定的编辑弹窗全部取消；旧草稿不得写入新文档。
            self.cancel_doc_bound_modals(ctx);
            // 旧文档上打开的弹层/右键菜单立即关闭，避免点击执行到新文档。
            egui::Popup::close_all(ctx);
            // 全局 GPU cull buffer 是跨文档共享的，切换后必须清空 + 重置跟踪键，
            // 否则下一个文档首帧可能因 revision/track_visible 巧合相等而跳过
            // upload，渲染出上一个文档的音符（见 close_document 同根修复）。
            self.invalidate_cull_state();
            self.docs.workspace_mut().prev_active_doc = self.docs.workspace_mut().active_doc;
            // 编辑器焦点绑定上一份文档：切文档后不能沿用旧目标把命令落到新文档。
            self.view_focus = crate::input_focus::ViewFocus::None;
            self.automation_focus = None;
            // 三视图选框互斥：切换文档后把 prev 计数对齐到新文档当前状态，
            // 避免把"已有选框"误判为"新创建的选框"而清除其他视图。
            // 选框本身都存于 doc.edit，切文档后状态自然随文档走。
            self.prev_sel = match self.docs.workspace_mut().active_doc {
                Some(i) => crate::app::view_state::PrevSelection::capture(
                    &self.docs.workspace_mut().documents[i],
                ),
                None => Default::default(),
            };
            // 切到某文档时，若该文档在其它工作区被加载过而机架为空，
            // 从工程配置补齐（只补当前文档，避免切换时批量实例化插件）。
            if let Some(i) = self.docs.workspace_mut().active_doc {
                self.ensure_active_profile_racks(i);
            }
        }
    }
}
