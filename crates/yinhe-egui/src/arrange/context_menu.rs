//! AR / 通道 AR 的音乐区右键菜单。
//!
//! 两个视图共用同一套菜单项（动作由 `App` 统一落地）：选框内提供编辑动作，
//! 选框外提供粘贴 / 插入 / 自动化等背景动作。菜单只产出命令，不直接改
//! `Document`，避免在渲染借用期内制造第二套 undo/音频同步路径。

use eframe::egui;
use rust_i18n::t;

use crate::chrome::action_bar::EditAction;
use crate::chrome::insert_actions::InsertAction;
use crate::widgets::action_menu::PopupRow;

/// 时间线右键菜单动作。
#[derive(Clone, Copy)]
pub(crate) enum TimelineMenuAction {
    /// 复用编辑动作分发（复制/粘贴/删除/变速…）。
    Edit { action: EditAction, tick: f64 },
    /// 复用上下文动作分发（编组 / 添加自动化 / 轨道属性…）。
    Context { id: &'static str, tick: f64 },
    /// 插入菜单动作（依赖光标 tick）。
    Insert { action: InsertAction, tick: f64 },
    /// 打开右侧批处理面板。
    Batch,
    /// 在点击轨道的点击位置新建一个空 MIDI Clip。
    NewMidiClip { track: u16, tick: f64 },
    /// 清空 AR / 通道 AR 选框。
    Deselect,
}

/// PR / AM 右键菜单产生的动作队列（egui 临时数据，由 App 在视图渲染后统一取走落地）。
fn queue_id() -> egui::Id {
    egui::Id::unique("yinhe_pending_timeline_menu_actions")
}

pub(crate) fn queue_actions(
    ctx: &egui::Context,
    actions: impl IntoIterator<Item = TimelineMenuAction>,
) {
    let mut it = actions.into_iter().peekable();
    if it.peek().is_none() {
        return;
    }
    ctx.data_mut(|d| {
        d.get_temp_mut_or_insert_with(queue_id(), Vec::new)
            .extend(it);
    });
}

pub(crate) fn take_queued_actions(ctx: &egui::Context) -> Vec<TimelineMenuAction> {
    ctx.data_mut(|d| {
        d.remove_temp::<Vec<TimelineMenuAction>>(queue_id())
            .unwrap_or_default()
    })
}

/// 菜单打开时的上下文（右键落点）。
#[derive(Clone)]
pub(crate) struct TimelineMenuCtx {
    /// 指针是否落在已有选框内。
    pub inside_selection: bool,
    /// 当前是否有选区内容。
    pub has_selection: bool,
    /// 右键命中轨（Conductor / Master 行可能为 None）。
    pub track: Option<u16>,
    /// 该轨是否允许新建 MIDI Clip。
    pub can_new_clip: bool,
    /// 右键位置的 tick（已吸附）。
    pub tick: f64,
}

impl TimelineMenuCtx {
    fn menu_tick(&self) -> f64 {
        self.tick.max(0.0)
    }
}

fn push_edit(
    menu: &mut crate::widgets::context_menu::Menu<TimelineMenuAction>,
    label: impl Into<String>,
    action: EditAction,
    tick: f64,
) {
    menu.item(
        crate::widgets::context_menu::MenuItem::new(
            label,
            TimelineMenuAction::Edit { action, tick },
        )
        .action_id(action.action_id()),
    );
}

fn push_context(
    menu: &mut crate::widgets::context_menu::Menu<TimelineMenuAction>,
    label: impl Into<String>,
    id: &'static str,
    tick: f64,
) {
    menu.item(
        crate::widgets::context_menu::MenuItem::new(
            label,
            TimelineMenuAction::Context { id, tick },
        )
        .action_id(id),
    );
}

/// 构建时间线右键菜单（菜单只声明命令，不直接改文档）。
pub(crate) fn build(
    ctx: &TimelineMenuCtx,
) -> crate::widgets::context_menu::Menu<TimelineMenuAction> {
    use crate::widgets::context_menu::{Menu, MenuItem, Submenu};
    let mut menu = Menu::new();
    let tick = ctx.menu_tick();
    if ctx.inside_selection && ctx.has_selection {
        push_edit(&mut menu, t!("menu.cut"), EditAction::Cut, tick);
        push_edit(&mut menu, t!("menu.copy"), EditAction::Copy, tick);
        push_edit(&mut menu, t!("menu.paste"), EditAction::Paste, tick);
        push_edit(
            &mut menu,
            t!("menu.paste_at_original"),
            EditAction::PasteAtOriginal,
            tick,
        );
        menu.separator();
        push_edit(&mut menu, t!("menu.delete"), EditAction::Delete, tick);
        push_edit(&mut menu, t!("menu.duplicate"), EditAction::Duplicate, tick);
        menu.separator();
        push_edit(
            &mut menu,
            t!("menu.octave_up"),
            EditAction::TransposeUp,
            tick,
        );
        push_edit(
            &mut menu,
            t!("menu.octave_down"),
            EditAction::TransposeDown,
            tick,
        );
        push_edit(
            &mut menu,
            t!("menu.length_double"),
            EditAction::LengthDouble,
            tick,
        );
        push_edit(
            &mut menu,
            t!("menu.length_half"),
            EditAction::LengthHalf,
            tick,
        );
        push_edit(
            &mut menu,
            t!("sel.flip_horizontal"),
            EditAction::FlipHorizontal,
            tick,
        );
        push_edit(
            &mut menu,
            t!("sel.flip_vertical"),
            EditAction::FlipVertical,
            tick,
        );
        menu.separator();
        push_edit(&mut menu, t!("menu.humanize"), EditAction::Humanize, tick);
        push_edit(&mut menu, t!("menu.fill_gaps"), EditAction::FillGaps, tick);
        push_edit(
            &mut menu,
            t!("menu.merge_notes"),
            EditAction::MergeNotes,
            tick,
        );
        push_edit(
            &mut menu,
            t!("menu.grid_split"),
            EditAction::GridSplit,
            tick,
        );
        menu.separator();
        menu.item(MenuItem::new(
            t!("panel.tab.batch"),
            TimelineMenuAction::Batch,
        ));
        menu.item(MenuItem::new(
            t!("menu.select_none"),
            TimelineMenuAction::Deselect,
        ));
        return menu;
    }

    push_edit(&mut menu, t!("menu.paste"), EditAction::Paste, tick);
    push_edit(
        &mut menu,
        t!("menu.paste_at_original"),
        EditAction::PasteAtOriginal,
        tick,
    );
    menu.separator();

    let mut insert = Menu::new();
    for action in InsertAction::ALL {
        insert.item(
            MenuItem::new(
                t!(action.label_key()).as_ref(),
                TimelineMenuAction::Insert { action, tick },
            )
            .icon(action.icon()),
        );
    }
    menu.submenu(Submenu::new(t!("menu.insert").as_ref(), insert));

    if ctx.track.is_some() {
        push_context(
            &mut menu,
            t!("arrange.add_automation"),
            yinhe_editor_core::shortcuts::ACTION_ADD_AUTOMATION,
            tick,
        );
    }
    if ctx.can_new_clip {
        menu.item(MenuItem::new(
            t!("menu.new_clip"),
            TimelineMenuAction::NewMidiClip {
                track: ctx.track.unwrap_or(0),
                tick,
            },
        ));
    }
    menu.separator();
    push_edit(
        &mut menu,
        t!("menu.select_all"),
        EditAction::SelectAll,
        tick,
    );
    push_context(
        &mut menu,
        t!("arrange.group_tracks"),
        yinhe_editor_core::shortcuts::ACTION_TRACK_GROUP,
        tick,
    );
    push_context(
        &mut menu,
        t!("arrange.track_properties"),
        yinhe_editor_core::shortcuts::ACTION_TRACK_PROPERTIES,
        tick,
    );
    if ctx.has_selection {
        menu.separator();
        menu.item(MenuItem::new(
            t!("menu.select_none"),
            TimelineMenuAction::Deselect,
        ));
    }
    menu
}
