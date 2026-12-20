//! 右键菜单打开时绑定的文档身份、数据版本与命中目标。
//!
//! 菜单从打开到点击跨多帧：期间可能切文档、撤销、刷新或对象被删。
//! 执行前用打开时的 `doc_id + revision` 与当前活动文档复核，目标失效就取消，
//! 避免把命令落到另一份文档或另一批对象上。

use eframe::egui;

/// 活动文档身份 + 模型数据版本。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MenuDocIdentity {
    pub doc_id: u64,
    pub revision: u64,
}

/// 菜单打开时命中的具体音符（按全局唯一 id 区分重叠音符）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NoteTarget {
    pub id: u32,
    pub track: u16,
    pub start_tick: u32,
    pub end_tick: u32,
    pub key: u8,
    pub velocity: u8,
}

impl NoteTarget {
    pub(crate) fn new(note: &yinhe_types::Note, key: u8) -> Self {
        Self {
            id: note.id,
            track: note.track,
            start_tick: note.start_tick,
            end_tick: note.end_tick,
            key,
            velocity: note.velocity,
        }
    }
}

fn active_doc_id() -> egui::Id {
    egui::Id::unique("yinhe_menu_active_doc_identity")
}

/// 在渲染主内容前发布当前活动文档身份（每帧刷新）。
pub(crate) fn publish_active_doc(ctx: &egui::Context, identity: Option<MenuDocIdentity>) {
    ctx.data_mut(|d| {
        if let Some(identity) = identity {
            d.insert_temp(active_doc_id(), identity);
        } else {
            d.remove::<MenuDocIdentity>(active_doc_id());
        }
    });
}

/// 当前活动文档是否仍是菜单打开时的那一份（会话内唯一 id + 数据版本）。
pub(crate) fn matches_active_doc(
    current_doc_id: u64,
    current_revision: u64,
    opened: MenuDocIdentity,
) -> bool {
    current_doc_id == opened.doc_id && current_revision == opened.revision
}

/// 当前帧活动文档身份；无文档视为无效身份（校验必失败）。
pub(crate) fn active_doc_identity(ctx: &egui::Context) -> MenuDocIdentity {
    ctx.data(|d| d.get_temp::<MenuDocIdentity>(active_doc_id()))
        .unwrap_or_default()
}
