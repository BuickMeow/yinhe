//! SysEx 事件浏览器请求落地与编辑窗口确认（统一撤销/音频失效入口）。

use eframe::egui;
use rust_i18n::t;

use super::App;

impl App {
    /// 处理事件浏览器中的 SysEx 新增/编辑/复制/粘贴/删除请求。
    ///
    /// 浏览器只收集参数和目标 id；实际写入复用 Document 事务与统一 undo +
    /// 音频模型失效链路。目标失效/切文档时整批不写。
    pub(crate) fn handle_sysex_requests_from_event_browser(&mut self, ctx: &egui::Context) {
        let Some(req) = self.event_browser_state.sysex_request.take() else {
            return;
        };
        match req {
            crate::right_panel::event_browser::SysexRequest::Add { tick, track } => {
                let Some(idx) = self.docs.workspace().active_doc else {
                    return;
                };
                let doc = &self.docs.workspace().documents[idx];
                let doc_id = doc.doc_id;
                let options = crate::dialogs::sysex_editor::track_options(doc);
                let track = options
                    .iter()
                    .find(|(id, _)| *id == track)
                    .map(|(id, _)| *id)
                    .unwrap_or_else(|| options.first().map(|(id, _)| *id).unwrap_or(0));
                self.dialogs
                    .sysex_editor
                    .open_add(ctx.viewport_id(), doc_id, tick, track, options);
            }
            crate::right_panel::event_browser::SysexRequest::Edit { id } => {
                let Some(idx) = self.docs.workspace().active_doc else {
                    return;
                };
                let doc = &self.docs.workspace().documents[idx];
                let Some(event) = doc.sysex_event(id).cloned() else {
                    return;
                };
                let doc_id = doc.doc_id;
                let options = crate::dialogs::sysex_editor::track_options(doc);
                self.dialogs
                    .sysex_editor
                    .open_edit(ctx.viewport_id(), doc_id, &event, options);
            }
            crate::right_panel::event_browser::SysexRequest::Copy { ids } => {
                let Some(idx) = self.docs.workspace().active_doc else {
                    return;
                };
                let doc = &self.docs.workspace().documents[idx];
                let clipboard: Vec<yinhe_core::SysexEvent> = doc
                    .data
                    .model
                    .sysex_events
                    .iter()
                    .filter(|e| ids.contains(&e.id))
                    .cloned()
                    .collect();
                if !clipboard.is_empty() {
                    self.event_browser_state.sysex_clipboard = clipboard;
                }
            }
            crate::right_panel::event_browser::SysexRequest::Delete { ids } => {
                let label = t!("undo.sysex_delete").to_string();
                let deleted = self
                    .with_undo_result(&label, |doc| {
                        doc.delete_sysex_events(&ids).map(|action| (action, true))
                    })
                    .unwrap_or(false);
                if deleted {
                    self.event_browser_state
                        .selected_sysex
                        .retain(|id| !ids.contains(id));
                }
            }
            crate::right_panel::event_browser::SysexRequest::Paste { tick, target_track } => {
                let clipboard = self.event_browser_state.sysex_clipboard.clone();
                if clipboard.is_empty() {
                    return;
                }
                let label = t!("undo.sysex_paste").to_string();
                self.with_undo(&label, |doc| {
                    doc.paste_sysex_events(&clipboard, tick, target_track)
                });
            }
        }
    }

    /// SysEx 编辑窗口确认：校验已在窗口草稿完成；写入前再次核对绑定文档与目标。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn confirm_sysex_editor(
        &mut self,
        doc_id: u64,
        id: Option<u32>,
        tick: u32,
        track: u16,
        status: u8,
        data: Vec<u8>,
    ) {
        let Some(idx) = self.docs.workspace().index_of_doc(doc_id) else {
            return;
        };
        if self.docs.workspace().active_doc != Some(idx) {
            return;
        }
        let label = if id.is_some() {
            t!("undo.sysex_edit").to_string()
        } else {
            t!("undo.sysex_add").to_string()
        };
        match id {
            Some(id) => {
                self.with_undo(&label, |doc| {
                    doc.update_sysex_event(id, tick, track, status, data)
                });
            }
            None => {
                self.with_undo(&label, |doc| doc.add_sysex_event(tick, track, status, data));
            }
        }
    }
}
