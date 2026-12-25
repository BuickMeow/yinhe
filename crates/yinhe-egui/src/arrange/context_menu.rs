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

use crate::context_menu_target::{MenuDocIdentity, NoteTarget};
use yinhe_editor_core::document::mirinae_edit::RegionVelocityPreset;
use yinhe_types::AutomationTarget;
use yinhe_types::{RegionGrid, RegionGridAlign};

/// 时间线右键菜单动作：携带打开菜单时的文档身份，执行前复核。
#[derive(Clone)]
pub(crate) struct TimelineMenuAction {
    pub doc: MenuDocIdentity,
    pub command: TimelineCommand,
}

impl TimelineMenuAction {
    pub(crate) fn new(doc: MenuDocIdentity, command: TimelineCommand) -> Self {
        Self { doc, command }
    }
}

/// 时间线右键菜单命令（菜单只产出命令，由 App 统一落地）。
#[derive(Clone)]
pub(crate) enum TimelineCommand {
    /// 复用编辑动作分发（AR / AM 的通用选区编辑）。
    Edit { action: EditAction, tick: f64 },
    /// 复用上下文动作分发（编组 / 添加自动化 / 轨道属性…）。
    Context { id: &'static str, tick: f64 },
    /// 插入菜单动作（依赖光标 tick）。
    Insert { action: InsertAction, tick: f64 },
    /// 打开右侧批处理面板。
    Batch,
    /// 在点击轨道的点击位置新建一个空 MIDI Clip。
    NewMidiClip { track: u16, tick: f64 },
    /// 清空各视图选框。
    Deselect,
    /// PR 选区编辑（直接作用于 PR 音符选区，不按其它视图残留状态改道）。
    PrEditSelection { action: EditAction, tick: f64 },
    /// PR 单音符编辑（按音符 id 精确作用，旁观选区保持不变）。
    PrEditNote {
        target: NoteTarget,
        action: EditAction,
        tick: f64,
    },
    /// PR 空白处插入新音符。
    PrInsertNote {
        track: u16,
        tick: f64,
        key: u8,
        gate: u32,
    },
    /// PR 钢琴键：选择该音高在此轨的全部音符。
    PrSelectKey { track: u16, key: u8 },
    /// AM 锚点选区编辑（明确按自动化锚点路由，不落到音符命令）。
    AmEditSelection { action: EditAction, tick: f64 },
    /// AM 空白处按当前自动化显示目标插入新锚点（target 为面板当前选中的 lane）。
    AmInsertPoint {
        track: u16,
        target: AutomationTarget,
        tick: u32,
        value: f32,
    },
    /// 在右键命中的轨道上打开添加自动化选择器。
    PrAddAutomation { track: u16 },
    /// AR MIDI Clip：在指定 tick 处分割。
    SplitMidiClip { track: u16, clip_id: u32, tick: u32 },
    /// AR MIDI Clip：与下一个相邻 Clip 合并。
    MergeMidiClip { track: u16, clip_id: u32 },
    /// AR MIDI Clip：切到 PR 的 CLIP 模式编辑该轨该 Clip。
    OpenClipInPr { track: u16, clip_start: u32 },
    /// 区域对象：设置/清除非破坏性网格。
    RegionSetGrid { grid: Option<RegionGrid> },
    /// 区域对象：应用力度渐变预设。
    RegionSetVelocityPreset { preset: RegionVelocityPreset },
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
    /// 菜单打开时的文档身份与数据版本。
    pub doc: MenuDocIdentity,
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
    /// AM 空白处右键时记录的新建锚点位置；锚点 popup 或其它菜单为 None。
    pub am_insert: Option<AmInsertPoint>,
    /// 当前 AR 量化网格步长（区域网格参数菜单使用）。
    pub grid_step: u32,
}

/// AM 右键空白处要插入的新锚点：绑定当前面板 target 与点击值。
#[derive(Clone)]
pub(crate) struct AmInsertPoint {
    pub track: u16,
    pub target: AutomationTarget,
    pub tick: u32,
    pub value: f32,
}

impl TimelineMenuCtx {
    fn menu_tick(&self) -> f64 {
        self.tick.max(0.0)
    }
}

fn push_edit(
    menu: &mut crate::widgets::context_menu::Menu<TimelineMenuAction>,
    doc: MenuDocIdentity,
    label: impl Into<String>,
    action: EditAction,
    tick: f64,
) {
    menu.item(
        crate::widgets::context_menu::MenuItem::new(
            label,
            TimelineMenuAction::new(doc, TimelineCommand::Edit { action, tick }),
        )
        .action_id(action.action_id()),
    );
}

fn push_context(
    menu: &mut crate::widgets::context_menu::Menu<TimelineMenuAction>,
    doc: MenuDocIdentity,
    label: impl Into<String>,
    id: &'static str,
    tick: f64,
) {
    menu.item(
        crate::widgets::context_menu::MenuItem::new(
            label,
            TimelineMenuAction::new(doc, TimelineCommand::Context { id, tick }),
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
        push_edit(&mut menu, ctx.doc, t!("menu.cut"), EditAction::Cut, tick);
        push_edit(&mut menu, ctx.doc, t!("menu.copy"), EditAction::Copy, tick);
        push_edit(
            &mut menu,
            ctx.doc,
            t!("menu.paste"),
            EditAction::Paste,
            tick,
        );
        push_edit(
            &mut menu,
            ctx.doc,
            t!("menu.paste_at_original"),
            EditAction::PasteAtOriginal,
            tick,
        );
        menu.separator();
        push_edit(
            &mut menu,
            ctx.doc,
            t!("menu.delete"),
            EditAction::Delete,
            tick,
        );
        push_edit(
            &mut menu,
            ctx.doc,
            t!("menu.duplicate"),
            EditAction::Duplicate,
            tick,
        );
        menu.separator();
        push_edit(
            &mut menu,
            ctx.doc,
            t!("menu.octave_up"),
            EditAction::TransposeUp,
            tick,
        );
        push_edit(
            &mut menu,
            ctx.doc,
            t!("menu.octave_down"),
            EditAction::TransposeDown,
            tick,
        );
        push_edit(
            &mut menu,
            ctx.doc,
            t!("menu.length_double"),
            EditAction::LengthDouble,
            tick,
        );
        push_edit(
            &mut menu,
            ctx.doc,
            t!("menu.length_half"),
            EditAction::LengthHalf,
            tick,
        );
        push_edit(
            &mut menu,
            ctx.doc,
            t!("sel.flip_horizontal"),
            EditAction::FlipHorizontal,
            tick,
        );
        push_edit(
            &mut menu,
            ctx.doc,
            t!("sel.flip_vertical"),
            EditAction::FlipVertical,
            tick,
        );
        push_edit(
            &mut menu,
            ctx.doc,
            t!("sel.mirror_copy_horizontal"),
            EditAction::MirrorCopyHorizontal,
            tick,
        );
        push_edit(
            &mut menu,
            ctx.doc,
            t!("sel.mirror_copy_vertical"),
            EditAction::MirrorCopyVertical,
            tick,
        );
        menu.separator();
        push_edit(
            &mut menu,
            ctx.doc,
            t!("menu.humanize"),
            EditAction::Humanize,
            tick,
        );
        push_edit(
            &mut menu,
            ctx.doc,
            t!("menu.fill_gaps"),
            EditAction::FillGaps,
            tick,
        );
        push_edit(
            &mut menu,
            ctx.doc,
            t!("menu.merge_notes"),
            EditAction::MergeNotes,
            tick,
        );
        push_edit(
            &mut menu,
            ctx.doc,
            t!("menu.grid_split"),
            EditAction::GridSplit,
            tick,
        );
        push_edit(
            &mut menu,
            ctx.doc,
            t!("menu.rasterize_regions"),
            EditAction::RasterizeRegions,
            tick,
        );
        push_region_generation_menu(&mut menu, ctx.doc, ctx.grid_step);
        menu.separator();
        menu.item(MenuItem::new(
            t!("panel.tab.batch"),
            TimelineMenuAction::new(ctx.doc, TimelineCommand::Batch),
        ));
        menu.item(
            MenuItem::new(
                t!("menu.select_none"),
                TimelineMenuAction::new(ctx.doc, TimelineCommand::Deselect),
            )
            .action_id(yinhe_editor_core::shortcuts::ACTION_DESELECT),
        );
        return menu;
    }

    push_edit(
        &mut menu,
        ctx.doc,
        t!("menu.paste"),
        EditAction::Paste,
        tick,
    );
    push_edit(
        &mut menu,
        ctx.doc,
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
                TimelineMenuAction::new(ctx.doc, TimelineCommand::Insert { action, tick }),
            )
            .icon(action.icon()),
        );
    }
    menu.submenu(Submenu::new(t!("menu.insert").as_ref(), insert));

    if ctx.track.is_some() {
        push_context(
            &mut menu,
            ctx.doc,
            t!("arrange.add_automation"),
            yinhe_editor_core::shortcuts::ACTION_ADD_AUTOMATION,
            tick,
        );
    }
    if ctx.can_new_clip {
        menu.item(MenuItem::new(
            t!("menu.new_clip"),
            TimelineMenuAction::new(
                ctx.doc,
                TimelineCommand::NewMidiClip {
                    track: ctx.track.unwrap_or(0),
                    tick,
                },
            ),
        ));
    }
    menu.separator();
    push_edit(
        &mut menu,
        ctx.doc,
        t!("menu.select_all"),
        EditAction::SelectAll,
        tick,
    );
    push_context(
        &mut menu,
        ctx.doc,
        t!("arrange.group_tracks"),
        yinhe_editor_core::shortcuts::ACTION_TRACK_GROUP,
        tick,
    );
    push_context(
        &mut menu,
        ctx.doc,
        t!("arrange.track_properties"),
        yinhe_editor_core::shortcuts::ACTION_TRACK_PROPERTIES,
        tick,
    );
    if ctx.has_selection {
        menu.separator();
        menu.item(
            MenuItem::new(
                t!("menu.select_none"),
                TimelineMenuAction::new(ctx.doc, TimelineCommand::Deselect),
            )
            .action_id(yinhe_editor_core::shortcuts::ACTION_DESELECT),
        );
    }
    menu
}

/// 区域对象的非破坏性网格与力度渐变预设子菜单（PR/AR 共用）。
fn push_region_generation_menu(
    menu: &mut crate::widgets::context_menu::Menu<TimelineMenuAction>,
    doc: MenuDocIdentity,
    grid_step: u32,
) {
    use crate::widgets::context_menu::{Menu, MenuItem, Submenu};
    let step = grid_step.max(1);
    let mut region = Menu::new();
    region.item(MenuItem::new(
        t!("menu.region.grid_none"),
        TimelineMenuAction::new(doc, TimelineCommand::RegionSetGrid { grid: None }),
    ));
    region.separator();
    region.item(MenuItem::new(
        t!("menu.region.grid_global"),
        TimelineMenuAction::new(
            doc,
            TimelineCommand::RegionSetGrid {
                grid: Some(RegionGrid::new(step, RegionGridAlign::Grid, 1.0)),
            },
        ),
    ));
    region.item(MenuItem::new(
        t!("menu.region.grid_row"),
        TimelineMenuAction::new(
            doc,
            TimelineCommand::RegionSetGrid {
                grid: Some(RegionGrid::new(step, RegionGridAlign::RowStart, 1.0)),
            },
        ),
    ));
    region.item(MenuItem::new(
        t!("menu.region.grid_global_half"),
        TimelineMenuAction::new(
            doc,
            TimelineCommand::RegionSetGrid {
                grid: Some(RegionGrid::new(step, RegionGridAlign::Grid, 0.5)),
            },
        ),
    ));
    region.item(MenuItem::new(
        t!("menu.region.grid_row_half"),
        TimelineMenuAction::new(
            doc,
            TimelineCommand::RegionSetGrid {
                grid: Some(RegionGrid::new(step, RegionGridAlign::RowStart, 0.5)),
            },
        ),
    ));
    region.separator();
    for (label, preset) in [
        ("menu.region.velocity_fixed", RegionVelocityPreset::Fixed),
        ("menu.region.velocity_linear", RegionVelocityPreset::Linear),
        ("menu.region.velocity_row", RegionVelocityPreset::Row),
    ] {
        region.item(MenuItem::new(
            t!(label),
            TimelineMenuAction::new(doc, TimelineCommand::RegionSetVelocityPreset { preset }),
        ));
    }
    menu.submenu(Submenu::new(t!("menu.region.group").as_ref(), region));
}

fn push_am_edit(
    menu: &mut crate::widgets::context_menu::Menu<TimelineMenuAction>,
    doc: MenuDocIdentity,
    label: impl Into<String>,
    action: EditAction,
    tick: f64,
) {
    menu.item(
        crate::widgets::context_menu::MenuItem::new(
            label,
            TimelineMenuAction::new(doc, TimelineCommand::AmEditSelection { action, tick }),
        )
        .action_id(action.action_id()),
    );
}

/// 锚点右键 popup 内融合的原右键菜单类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AnchorMenuKind {
    /// AR 时间线通用菜单（build）。
    Timeline,
    /// PR 底部 AM 面板自动化菜单（build_am）。
    Automation,
}

/// 按锚点所在视图构建原右键菜单内容。
pub(crate) fn build_anchor_menu(
    kind: AnchorMenuKind,
    ctx: &TimelineMenuCtx,
) -> crate::widgets::context_menu::Menu<TimelineMenuAction> {
    match kind {
        AnchorMenuKind::Timeline => build(ctx),
        AnchorMenuKind::Automation => build_am(ctx),
    }
}

/// 构建 AM 自动化右键菜单：只包含自动化锚点可执行的命令。
pub(crate) fn build_am(
    ctx: &TimelineMenuCtx,
) -> crate::widgets::context_menu::Menu<TimelineMenuAction> {
    use crate::widgets::context_menu::{Menu, MenuItem, Submenu};
    let doc = ctx.doc;
    let tick = ctx.menu_tick();
    let mut menu = Menu::new();
    let push_insert_point = |menu: &mut Menu<TimelineMenuAction>| {
        if let Some(ins) = ctx.am_insert.clone() {
            menu.item(MenuItem::new(
                t!("automation.insert_point"),
                TimelineMenuAction::new(
                    doc,
                    TimelineCommand::AmInsertPoint {
                        track: ins.track,
                        target: ins.target,
                        tick: ins.tick,
                        value: ins.value,
                    },
                ),
            ));
            menu.separator();
        }
    };
    if ctx.inside_selection && ctx.has_selection {
        push_insert_point(&mut menu);
        push_am_edit(&mut menu, doc, t!("menu.cut"), EditAction::Cut, tick);
        push_am_edit(&mut menu, doc, t!("menu.copy"), EditAction::Copy, tick);
        push_am_edit(&mut menu, doc, t!("menu.paste"), EditAction::Paste, tick);
        push_am_edit(
            &mut menu,
            doc,
            t!("menu.paste_at_original"),
            EditAction::PasteAtOriginal,
            tick,
        );
        menu.separator();
        push_am_edit(&mut menu, doc, t!("menu.delete"), EditAction::Delete, tick);
        push_am_edit(
            &mut menu,
            doc,
            t!("menu.duplicate"),
            EditAction::Duplicate,
            tick,
        );
        menu.separator();
        push_am_edit(
            &mut menu,
            doc,
            t!("menu.length_double"),
            EditAction::LengthDouble,
            tick,
        );
        push_am_edit(
            &mut menu,
            doc,
            t!("menu.length_half"),
            EditAction::LengthHalf,
            tick,
        );
        push_am_edit(
            &mut menu,
            doc,
            t!("sel.flip_horizontal"),
            EditAction::FlipHorizontal,
            tick,
        );
        menu.separator();
        menu.item(
            MenuItem::new(
                t!("menu.select_none"),
                TimelineMenuAction::new(doc, TimelineCommand::Deselect),
            )
            .action_id(yinhe_editor_core::shortcuts::ACTION_DESELECT),
        );
        return menu;
    }

    push_insert_point(&mut menu);
    push_am_edit(&mut menu, doc, t!("menu.paste"), EditAction::Paste, tick);
    push_am_edit(
        &mut menu,
        doc,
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
                TimelineMenuAction::new(doc, TimelineCommand::Insert { action, tick }),
            )
            .icon(action.icon()),
        );
    }
    menu.submenu(Submenu::new(t!("menu.insert").as_ref(), insert));
    if ctx.has_selection {
        menu.separator();
        menu.item(
            MenuItem::new(
                t!("menu.select_none"),
                TimelineMenuAction::new(doc, TimelineCommand::Deselect),
            )
            .action_id(yinhe_editor_core::shortcuts::ACTION_DESELECT),
        );
    }
    menu
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn am_menu_only_contains_automation_commands() {
        let selected = TimelineMenuCtx {
            doc: MenuDocIdentity::default(),
            inside_selection: true,
            has_selection: true,
            track: Some(0),
            can_new_clip: false,
            tick: 0.0,
            am_insert: None,
            grid_step: 120,
        };
        let menu = build_am(&selected);
        let labels = menu.item_labels();
        assert!(labels.iter().any(|l| *l == t!("menu.delete").as_ref()));
        for key in [
            "menu.octave_up",
            "menu.octave_down",
            "menu.humanize",
            "menu.fill_gaps",
            "menu.merge_notes",
            "menu.grid_split",
            "menu.select_all",
        ] {
            assert!(
                !labels.iter().any(|l| *l == t!(key).as_ref()),
                "AM 选区菜单不应出现音符命令 {key}"
            );
        }

        let background = TimelineMenuCtx {
            inside_selection: false,
            has_selection: false,
            ..selected
        };
        let menu = build_am(&background);
        let labels = menu.item_labels();
        assert!(labels.iter().any(|l| *l == t!("menu.paste").as_ref()));
        assert!(!labels.iter().any(|l| *l == t!("menu.delete").as_ref()));
    }

    #[test]
    fn midi_clip_menu_exposes_split_merge_and_open_in_pr() {
        let ctx = MidiClipMenuCtx {
            doc: MenuDocIdentity::default(),
            track: 0,
            clip_id: 5,
            clip_start: 0,
            clip_end: 1920,
            tick: 480.0,
            can_merge: true,
        };
        let menu = build_midi_clip(&ctx);
        let labels = menu.item_labels();
        for key in [
            "arrange.midi_clip_split",
            "arrange.midi_clip_merge",
            "arrange.midi_clip_open_pr",
        ] {
            assert!(labels.iter().any(|l| *l == t!(key).as_ref()), "缺少 {key}");
        }
    }
}

/// AR MIDI Clip 右键菜单上下文。
#[derive(Clone)]
pub(crate) struct MidiClipMenuCtx {
    pub doc: MenuDocIdentity,
    pub track: u16,
    pub clip_id: u32,
    pub clip_start: u32,
    pub clip_end: u32,
    pub tick: f64,
    pub can_merge: bool,
}

/// 构建 AR MIDI Clip 专属菜单：分割、合并、在 PR 中编辑。
pub(crate) fn build_midi_clip(
    ctx: &MidiClipMenuCtx,
) -> crate::widgets::context_menu::Menu<TimelineMenuAction> {
    use crate::widgets::context_menu::{Menu, MenuItem};
    let mut menu = Menu::new();
    let tick = ctx.tick.max(0.0) as u32;
    let can_split = ctx.clip_start < tick && tick < ctx.clip_end;
    menu.item(
        MenuItem::new(
            t!("arrange.midi_clip_split"),
            TimelineMenuAction::new(
                ctx.doc,
                TimelineCommand::SplitMidiClip {
                    track: ctx.track,
                    clip_id: ctx.clip_id,
                    tick,
                },
            ),
        )
        .icon(egui_material_icons::icons::ICON_CONTENT_CUT)
        .enabled(can_split),
    );
    menu.item(
        MenuItem::new(
            t!("arrange.midi_clip_merge"),
            TimelineMenuAction::new(
                ctx.doc,
                TimelineCommand::MergeMidiClip {
                    track: ctx.track,
                    clip_id: ctx.clip_id,
                },
            ),
        )
        .icon(egui_material_icons::icons::ICON_MERGE_TYPE)
        .enabled(ctx.can_merge),
    );
    menu.separator();
    menu.item(
        MenuItem::new(
            t!("arrange.midi_clip_open_pr"),
            TimelineMenuAction::new(
                ctx.doc,
                TimelineCommand::OpenClipInPr {
                    track: ctx.track,
                    clip_start: ctx.clip_start,
                },
            ),
        )
        .icon(egui_material_icons::icons::ICON_PIANO),
    );
    menu
}
