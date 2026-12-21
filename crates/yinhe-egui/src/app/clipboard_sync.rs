//! 系统剪贴板同步（跨 yinhe 实例剪贴板）。
//!
//! 复制：内部保留 O(1) 快照，同时后台把数据流式写入临时文件；写完后
//! 把引用文本 `yinhe-clip/1/<id>` 写入系统剪贴板。其他 yinhe 实例读
//! 到引用后从同一临时文件加载数据。
//!
//! 粘贴：引用属于本实例（`active_id`）就用内部剪贴板；属于其他实例
//! 则加载文件；外部非本格式内容使内部剪贴板失效（与成熟软件一致：
//! 系统剪贴板是剪贴板内容的唯一真相）。

use std::sync::{Arc, mpsc};

use yinhe_editor_core::ClipboardContent;
use yinhe_editor_core::clipboard_file;

use crate::app::App;
use crate::widgets::toast::model::toast_text;

/// 后台导出完成事件。
struct ClipExportDone {
    id: String,
    error: Option<String>,
}

/// 需要 App 层提示/处理的同步事件。
enum ClipboardSyncEvent {
    /// 数据已写入系统剪贴板（跨实例可用）。
    Exported,
    /// 导出失败（toast 提示用）。
    ExportFailed(String),
}

/// 编辑器剪贴板。粘贴和后台导出共享只读内容，避免复制跨实例载入的音符数组。
pub(super) struct EditorClipboard {
    content: Arc<ClipboardContent>,
    chain: Option<PasteChain>,
    /// 系统剪贴板句柄；创建失败（无剪贴板环境）时降级为纯内部剪贴板。
    clipboard: Option<arboard::Clipboard>,
    tx: mpsc::Sender<ClipExportDone>,
    rx: mpsc::Receiver<ClipExportDone>,
    /// 正在后台导出的 id（最新一次复制）。
    pending_id: Option<String>,
    /// 内部剪贴板对应的系统引用 id（自己写的或已加载的外部数据）。
    active_id: Option<String>,
    /// 内部剪贴板比系统剪贴板新（复制后导出尚未成功/已失败）。
    local_newer: bool,
}

/// 连续粘贴位置属于目标文档；切换工程后即使光标 tick 相同也要从头开始。
#[derive(Clone, Copy)]
struct PasteChain {
    doc_id: u64,
    cursor: f64,
    offset: u32,
}

impl EditorClipboard {
    pub fn new() -> Self {
        Self::with_system(arboard::Clipboard::new().ok())
    }

    fn with_system(clipboard: Option<arboard::Clipboard>) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            content: Arc::default(),
            chain: None,
            clipboard,
            tx,
            rx,
            pending_id: None,
            active_id: None,
            local_newer: false,
        }
    }

    pub(super) fn snapshot(&self) -> Arc<ClipboardContent> {
        Arc::clone(&self.content)
    }

    pub(super) fn replace(&mut self, content: ClipboardContent) {
        self.content = Arc::new(content);
        self.chain = None;
    }

    pub(super) fn offset(&self, doc_id: u64, cursor: f64) -> u32 {
        self.chain
            .filter(|c| c.doc_id == doc_id && c.cursor == cursor)
            .map_or(0, |c| c.offset)
    }

    pub(super) fn advance(&mut self, doc_id: u64, cursor: f64, span: u32) {
        self.chain = Some(PasteChain {
            doc_id,
            cursor,
            offset: self.offset(doc_id, cursor).saturating_add(span.max(1)),
        });
    }

    /// 复制统一替换内部快照并导出，外来内容只替换快照，不回写系统。
    pub(super) fn publish(&mut self, content: ClipboardContent) {
        if content.is_empty() {
            return;
        }
        self.replace(content);
        let content = self.snapshot();
        let id = uuid::Uuid::new_v4().simple().to_string();
        self.pending_id = Some(id.clone());
        self.local_newer = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let path = clipboard_file::clip_file_path(&id);
            let result = match content.as_ref() {
                ClipboardContent::Notes(cb) => clipboard_file::write_notes(&path, cb),
                ClipboardContent::Automation(cb) => clipboard_file::write_automation(&path, cb),
                ClipboardContent::Empty => Ok(()),
            };
            let _ = tx.send(ClipExportDone {
                id,
                error: result.err().map(|e| e.to_string()),
            });
        });
    }

    /// 每帧轮询后台导出完成：主线程把引用文本写入系统剪贴板。
    fn poll(&mut self) -> Option<ClipboardSyncEvent> {
        let mut event = None;
        while let Ok(done) = self.rx.try_recv() {
            // 已被更新的复制取代的旧导出：丢弃，不覆盖系统剪贴板。
            if self.pending_id.as_deref() != Some(done.id.as_str()) {
                continue;
            }
            self.pending_id = None;
            match done.error {
                None => {
                    let written = self
                        .clipboard
                        .as_mut()
                        .is_some_and(|cb| cb.set_text(clipboard_file::clip_ref(&done.id)).is_ok());
                    if written {
                        self.active_id = Some(done.id);
                        self.local_newer = false;
                        event = Some(ClipboardSyncEvent::Exported);
                    } else {
                        event = Some(ClipboardSyncEvent::ExportFailed(
                            "无法写入系统剪贴板".to_string(),
                        ));
                    }
                }
                Some(err) => event = Some(ClipboardSyncEvent::ExportFailed(err)),
            }
        }
        event
    }

    /// 读取 Windows 剪贴板里的 Domino `MidiPortalSequence` 原始载荷。
    /// 非 Windows 平台没有该自定义格式，直接返回 None。
    #[cfg(windows)]
    pub fn domino_payload(&self) -> Option<Vec<u8>> {
        let fmt = clipboard_win::register_format("MidiPortalSequence")?;
        clipboard_win::get_clipboard::<Vec<u8>, _>(clipboard_win::formats::RawData(fmt.get())).ok()
    }

    #[cfg(not(windows))]
    pub fn domino_payload(&self) -> Option<Vec<u8>> {
        None
    }

    /// 粘贴前解析系统剪贴板；必要时把 `content` 更新为其他实例的数据。
    /// 返回 false 表示内部剪贴板已失效（外部内容或不兼容）。
    pub(super) fn resolve_paste(&mut self) -> bool {
        // 后台导出未完成：内部快照就是最新内容。
        if self.pending_id.is_some() {
            return true;
        }
        let Some(system) = self.clipboard.as_mut() else {
            return true; // 无系统剪贴板：退回纯内部
        };
        let Ok(text) = system.get_text() else {
            // 自定义格式（Domino）没有文本表示；有 Domino 数据时交给
            // `paste_clipboard_with_mode` 的 Domino 路径，不能保留旧内部剪贴板。
            if self.domino_payload().is_some() {
                self.replace(ClipboardContent::Empty);
                return false;
            }
            return true; // 读失败/为空：不破坏内部剪贴板
        };
        let Some(id) = clipboard_file::parse_clip_ref(&text) else {
            // 外部内容：内部剪贴板失效。除非本地复制尚未成功同步
            // （导出失败等），此时内部才是权威，保留它。
            if self.local_newer {
                return true;
            }
            self.replace(ClipboardContent::Empty);
            self.active_id = None;
            return false;
        };
        self.local_newer = false;
        if self.active_id.as_deref() == Some(id) {
            return !self.content.is_empty();
        }
        // 其他实例的引用：从临时文件加载。
        match clipboard_file::read(&clipboard_file::clip_file_path(id)) {
            Ok(loaded) => {
                self.replace(loaded);
                self.active_id = Some(id.to_string());
                true
            }
            Err(_) => {
                self.replace(ClipboardContent::Empty);
                self.active_id = None;
                false
            }
        }
    }
}

impl App {
    /// 每帧轮询系统剪贴板导出（在 `poll_async_operations` 之后调用）。
    pub(crate) fn poll_clipboard_sync(&mut self) {
        if let Some(event) = self.clipboard.poll() {
            match event {
                ClipboardSyncEvent::Exported => {}
                ClipboardSyncEvent::ExportFailed(err) => {
                    self.platform
                        .notifications
                        .error(toast_text!("toast.clipboard_sync_failed"), err);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_snapshot_shares_materialized_data_until_replaced() {
        let mut clipboard = EditorClipboard::with_system(None);
        clipboard.replace(ClipboardContent::Notes(
            yinhe_editor_core::NotesClipboard::from_materialized(
                vec![(Default::default(), 60)],
                None,
            ),
        ));
        let snapshot = clipboard.snapshot();
        assert!(Arc::ptr_eq(&snapshot, &clipboard.snapshot()));
        clipboard.replace(ClipboardContent::Empty);
        assert!(clipboard.snapshot().is_empty());
        assert!(!snapshot.is_empty());
    }

    #[test]
    fn paste_chain_is_local_to_destination_cursor_and_content() {
        let mut clipboard = EditorClipboard::with_system(None);
        clipboard.advance(10, 480.0, 120);
        clipboard.advance(10, 480.0, 240);
        assert_eq!(clipboard.offset(10, 480.0), 360);
        assert_eq!(clipboard.offset(10, 960.0), 0);
        assert_eq!(clipboard.offset(11, 480.0), 0);
        clipboard.advance(11, 480.0, 60);
        assert_eq!(clipboard.offset(11, 480.0), 60);
        assert_eq!(clipboard.offset(10, 480.0), 0);
        clipboard.replace(ClipboardContent::Empty);
        assert_eq!(clipboard.offset(11, 480.0), 0);
    }
}
