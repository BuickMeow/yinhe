//! 精确编辑任务公共容器：Riff 重复、时间渐变、选中量化、参数化切分。
//!
//! 每个任务启动时冻结文档身份/修订号与显式成员快照；调参只刷新纯预览与统计，
//! 不改工程/历史/选区；应用前再次校验身份与修订，通过后一次提交一次撤销。

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::document::Document;
use yinhe_editor_core::edit_state::SelRectState;
use yinhe_types::{HiddenNoteEntry, HiddenNotes, Note, NoteSource, RegionId};

use crate::ui_kit::controls::{self, ButtonKind, ButtonSize};
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

pub(crate) mod task_quantize;
pub(crate) mod task_riff;
pub(crate) mod task_split;
pub(crate) mod task_warp;

pub(crate) use task_quantize::QuantizeTask;
pub(crate) use task_riff::RiffTask;
pub(crate) use task_split::SplitTask;
pub(crate) use task_warp::WarpTask;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrecisionKind {
    Riff,
    Warp,
    Quantize,
    Split,
}

impl PrecisionKind {
    pub(crate) const fn title_key(self) -> &'static str {
        match self {
            Self::Riff => "edit_hud.task.riff",
            Self::Warp => "edit_hud.task.warp",
            Self::Quantize => "edit_hud.task.quantize",
            Self::Split => "edit_hud.task.split",
        }
    }

    pub(crate) const fn width(self) -> f32 {
        match self {
            Self::Riff => 330.0,
            Self::Warp => 314.0,
            Self::Quantize => 300.0,
            Self::Split => 300.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrecisionTaskAction {
    Apply,
    Cancel,
}

/// 精确任务公共快照与锁定选区。
pub(crate) struct PrecisionBase {
    pub(crate) doc_id: u64,
    pub(crate) revision: u64,
    pub(crate) owner: egui::ViewportId,
    /// 显式锁定的启动成员选区（音符按 id 位图、区域按 RegionId 集合）。
    pub(crate) selection: yinhe_core::Selection,
    pub(crate) sel_rect: SelRectState,
    /// 按 `(key, start, id)` 排序的目标原始音符。
    pub(crate) originals: Vec<(Note, u8)>,
    key_offsets: Vec<usize>,
    pub(crate) max_len: u32,
    pub(crate) hidden: HiddenNotes,
    pub(crate) original_compare: bool,
}

impl PrecisionBase {
    pub(crate) fn new(
        doc: &Document,
        owner: egui::ViewportId,
        sel_rect: SelRectState,
        mut originals: Vec<(Note, u8)>,
        region_ids: &[RegionId],
        hide_originals: bool,
    ) -> Option<Self> {
        originals.sort_by_key(|(note, key)| (*key, note.start_tick, note.id));
        if originals.is_empty() && region_ids.is_empty() {
            return None;
        }
        let mut selection = yinhe_core::Selection::default();
        if let Some(((first_note, first_key), rest)) = originals.split_first() {
            let mut min_start = first_note.start_tick;
            let mut max_end = first_note.end_tick;
            let mut min_key = *first_key;
            let mut max_key = *first_key;
            let mut min_track = first_note.track;
            let mut max_track = first_note.track;
            for (note, key) in rest {
                min_start = min_start.min(note.start_tick);
                max_end = max_end.max(note.end_tick);
                min_key = min_key.min(*key);
                max_key = max_key.max(*key);
                min_track = min_track.min(note.track);
                max_track = max_track.max(note.track);
            }
            let end = max_end.saturating_add(1).max(min_start.saturating_add(1));
            selection.add_rect_track(min_start, end, min_key, max_key, min_track, max_track);
            selection.set_members(originals.iter().map(|(note, _)| note.id));
        }
        if !region_ids.is_empty() {
            selection.set_region_members(region_ids.iter().copied());
        }
        let mut hidden = HiddenNotes::default();
        if hide_originals {
            for (note, key) in &originals {
                hidden.insert_entry(HiddenNoteEntry::from_note(
                    note.id,
                    *key,
                    note.start_tick,
                    note.end_tick,
                    note.track,
                    note.velocity,
                ));
            }
        }
        let max_len = originals
            .iter()
            .map(|(note, _)| note.end_tick.saturating_sub(note.start_tick).max(1))
            .max()
            .unwrap_or(1);
        let mut key_offsets = vec![0usize; yinhe_types::KEY_COUNT + 1];
        let mut cursor = 0usize;
        for key in 0..yinhe_types::KEY_COUNT {
            while cursor < originals.len() && originals[cursor].1 as usize == key {
                cursor += 1;
            }
            key_offsets[key + 1] = cursor;
        }
        key_offsets[yinhe_types::KEY_COUNT] = originals.len();
        Some(Self {
            doc_id: doc.doc_id,
            revision: doc.data.revision,
            owner,
            selection,
            sel_rect,
            originals,
            key_offsets,
            max_len,
            hidden,
            original_compare: false,
        })
    }

    pub(crate) fn matches_revision(&self, doc: &Document) -> bool {
        doc.doc_id == self.doc_id && doc.data.revision == self.revision
    }

    /// 应用前逐音符身份校验：目标必须以启动时相同内容存在。
    pub(crate) fn verify_note_targets(&self, doc: &Document) -> bool {
        if !self.matches_revision(doc) {
            return false;
        }
        self.originals.iter().all(|(original, key)| {
            doc.data
                .model
                .key_notes_in_range(
                    *key,
                    original.start_tick,
                    original.start_tick.saturating_add(1),
                )
                .any(|note| note == original)
        })
    }

    pub(crate) fn shows_preview(&self) -> bool {
        !self.original_compare
    }

    /// 遍历 key 范围内、原始 start 落在 `[tick_lo, tick_hi)` 的目标（i128 边界防溢出）。
    pub(crate) fn for_each_in_tick_range(
        &self,
        key_lo: u8,
        key_hi: u8,
        tick_lo: i128,
        tick_hi: i128,
        mut visit: impl FnMut(Note, u8),
    ) {
        if key_lo > key_hi || tick_lo >= tick_hi {
            return;
        }
        for key in key_lo..=key_hi {
            let start = self.key_offsets[key as usize];
            let end = self.key_offsets[key as usize + 1];
            if start >= end {
                continue;
            }
            let slice = &self.originals[start..end];
            let lo = slice.partition_point(|(note, _)| i128::from(note.start_tick) < tick_lo);
            let hi = slice.partition_point(|(note, _)| i128::from(note.start_tick) < tick_hi);
            for (note, k) in &slice[lo..hi] {
                visit(*note, *k);
            }
        }
    }

    /// 视口窗口候选：原始音符与窗口相交（含最大长度外扩与可选左右位移余量）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn for_each_in_window(
        &self,
        key_lo: u8,
        key_hi: u8,
        tick_lo: u32,
        tick_hi: u32,
        pad_before: u32,
        pad_after: u32,
        visit: impl FnMut(Note, u8),
    ) {
        if tick_lo >= tick_hi || key_lo > key_hi {
            return;
        }
        let lower = i128::from(tick_lo) - i128::from(pad_before) - i128::from(self.max_len);
        let upper = i128::from(tick_hi) + i128::from(pad_after);
        self.for_each_in_tick_range(key_lo, key_hi, lower, upper, visit);
    }
}

pub(crate) enum PrecisionTask {
    Riff(RiffTask),
    Warp(WarpTask),
    Quantize(QuantizeTask),
    Split(SplitTask),
}

impl PrecisionTask {
    pub(crate) fn kind(&self) -> PrecisionKind {
        match self {
            Self::Riff(_) => PrecisionKind::Riff,
            Self::Warp(_) => PrecisionKind::Warp,
            Self::Quantize(_) => PrecisionKind::Quantize,
            Self::Split(_) => PrecisionKind::Split,
        }
    }

    pub(crate) fn base(&self) -> &PrecisionBase {
        match self {
            Self::Riff(task) => &task.base,
            Self::Warp(task) => &task.base,
            Self::Quantize(task) => &task.base,
            Self::Split(task) => &task.base,
        }
    }

    pub(crate) fn base_mut(&mut self) -> &mut PrecisionBase {
        match self {
            Self::Riff(task) => &mut task.base,
            Self::Warp(task) => &mut task.base,
            Self::Quantize(task) => &mut task.base,
            Self::Split(task) => &mut task.base,
        }
    }

    pub(crate) fn target_count(&self) -> usize {
        match self {
            Self::Riff(task) => task.target_count(),
            Self::Warp(task) => task.base.originals.len(),
            Self::Quantize(task) => task.base.originals.len(),
            Self::Split(task) => task.base.originals.len(),
        }
    }

    pub(crate) fn shows_preview(&self) -> bool {
        self.base().shows_preview()
    }

    pub(crate) fn hidden_originals(&self) -> &HiddenNotes {
        &self.base().hidden
    }

    pub(crate) fn matches_revision(&self, doc: &Document) -> bool {
        self.base().matches_revision(doc)
    }

    pub(crate) fn verify_targets(&self, doc: &Document) -> bool {
        match self {
            Self::Riff(task) => task.verify_targets(doc),
            Self::Warp(task) => task.base.verify_note_targets(doc),
            Self::Quantize(task) => task.base.verify_note_targets(doc),
            Self::Split(task) => task.base.verify_note_targets(doc),
        }
    }

    pub(crate) fn preview_dirty(&self) -> bool {
        match self {
            Self::Riff(task) => task.preview_dirty,
            Self::Warp(task) => task.preview_dirty,
            Self::Quantize(task) => task.preview_dirty,
            Self::Split(task) => task.preview_dirty,
        }
    }

    pub(crate) fn has_changes(&self) -> bool {
        match self {
            Self::Riff(task) => task.has_changes,
            Self::Warp(task) => task.has_changes,
            Self::Quantize(task) => task.has_changes,
            Self::Split(task) => task.has_changes,
        }
    }

    pub(crate) fn apply_allowed(&self) -> bool {
        !self.preview_dirty()
            && self.has_changes()
            && match self {
                Self::Split(task) => task.error.is_none(),
                _ => true,
            }
    }

    /// 刷新纯预览/统计/可应用状态；不写工程、历史或选区。
    pub(crate) fn refresh_preview(&mut self, doc: &Document) {
        match self {
            Self::Riff(task) => task.refresh(doc),
            Self::Warp(task) => task.refresh(),
            Self::Quantize(task) => task.refresh(),
            Self::Split(task) => task.refresh(),
        }
    }

    /// 当前视口内的预览 ghost（与提交共用映射/过滤规则）。
    pub(crate) fn ghost_notes_in_window(
        &self,
        key_lo: u8,
        key_hi: u8,
        tick_lo: u32,
        tick_hi: u32,
        model: Option<&yinhe_core::YinModel>,
    ) -> Vec<(u32, u32, u8, u16, u8)> {
        match self {
            Self::Riff(task) => task.ghost_notes_in_window(key_lo, key_hi, tick_lo, tick_hi, model),
            Self::Warp(task) => task.ghost_notes_in_window(key_lo, key_hi, tick_lo, tick_hi),
            Self::Quantize(task) => task.ghost_notes_in_window(key_lo, key_hi, tick_lo, tick_hi),
            Self::Split(task) => task.ghost_notes_in_window(key_lo, key_hi, tick_lo, tick_hi),
        }
    }

    /// 在当前文档选区（调用方已用锁定选区覆盖）上执行一次应用，返回待入栈撤销。
    pub(crate) fn apply_with_current_selection(
        &self,
        doc: &mut Document,
    ) -> Option<yinhe_editor_core::history::UndoAction> {
        if !self.verify_targets(doc) {
            return None;
        }
        match self {
            Self::Riff(task) => {
                doc.repeat_selected_keys_extent_with_overlap(task.params(), task.allow_overlap)
            }
            Self::Warp(task) => doc.warp_selected_time(task.t0, task.t1, task.bend),
            Self::Quantize(task) => {
                doc.quantize_notes_in_selection(&task.base.selection, &task.params())
            }
            Self::Split(task) => {
                if task.error.is_some() {
                    return None;
                }
                doc.split_notes_in_selection(&task.base.selection, &task.params())
                    .ok()
                    .flatten()
            }
        }
    }

    pub(crate) fn show_body(&mut self, ui: &mut egui::Ui, tokens: &Tokens) -> bool {
        match self {
            Self::Riff(task) => task.show_body(ui, tokens),
            Self::Warp(task) => task.show_body(ui, tokens),
            Self::Quantize(task) => task.show_body(ui, tokens),
            Self::Split(task) => task.show_body(ui, tokens),
        }
    }
}

/// 任务控件标题行（小号文字标签），复用统一排版。
pub(crate) fn row_labeled(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    label: &str,
    add_control: impl FnOnce(&mut egui::Ui, &Tokens),
) {
    let row_h = tokens.px(26.0);
    let label_w = tokens.px(84.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = tokens.px(6.0);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(label_w, row_h), egui::Sense::hover());
        let _ = typography::paint_line(
            ui.painter(),
            tokens,
            TypeStyle::Label,
            tokens.palette.text_2,
            label,
            rect,
            false,
        );
        add_control(ui, tokens);
    });
}

/// 任务字段行：绘制后登记本帧矩形供首页字段结果滚动定位。
pub(crate) fn row_labeled_field(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    field: crate::panel_catalog::FieldId,
    label: &str,
    add_control: impl FnOnce(&mut egui::Ui, &Tokens),
) {
    let start = ui.cursor().min;
    row_labeled(ui, tokens, label, add_control);
    let end = egui::pos2(ui.max_rect().right(), ui.cursor().min.y.max(start.y + 1.0));
    crate::panel_catalog::publish_field_rect(ui.ctx(), field, egui::Rect::from_min_max(start, end));
}

/// 只读数据/统计行，自动换行。
pub(crate) fn body_text(ui: &mut egui::Ui, tokens: &Tokens, text: &str) {
    let width = ui.available_width();
    let _ = typography::text_wrapped(
        ui,
        tokens,
        TypeStyle::Caption,
        tokens.palette.text_2,
        text,
        width,
    );
}

/// 原始对比按住按钮：按住隐藏预览显示原件，释放/失焦回预览。
pub(crate) fn compare_hold(ui: &mut egui::Ui, tokens: &Tokens, base: &mut PrecisionBase) {
    let focused = ui.input(|i| i.focused);
    let any_down = ui.input(|i| i.pointer.any_down());
    if !focused || !any_down {
        base.original_compare = false;
    }
    let label = t!("edit_hud.task.compare_original");
    let kind = if base.original_compare {
        ButtonKind::Secondary
    } else {
        ButtonKind::Ghost
    };
    let resp = controls::button_ex(
        ui,
        tokens,
        label.as_ref(),
        kind,
        ButtonSize::Small,
        None,
        true,
    );
    let held = resp.is_pointer_button_down_on() && focused && any_down;
    base.original_compare = held;
}

/// 小按钮：重置参数。
pub(crate) fn ghost_action_button(ui: &mut egui::Ui, tokens: &Tokens, label: &str) -> bool {
    controls::button_ex(
        ui,
        tokens,
        label,
        ButtonKind::Ghost,
        ButtonSize::Small,
        None,
        true,
    )
    .clicked()
}

/// 文字颜色表示错误/不可用提示。
pub(crate) fn warning_text(ui: &mut egui::Ui, tokens: &Tokens, text: &str) {
    let width = ui.available_width();
    let _ = typography::text_wrapped(
        ui,
        tokens,
        TypeStyle::Caption,
        tokens.palette.danger,
        text,
        width,
    );
}

/// 任务底栏：取消 / 应用（无变化、待计算、非法输入时禁用应用）。
pub(crate) fn show_task_footer(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    task: &PrecisionTask,
) -> Option<PrecisionTaskAction> {
    let mut action = None;
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = tokens.px(6.0);
        let apply_label = t!("edit_hud.task.apply");
        if controls::button_ex(
            ui,
            tokens,
            apply_label.as_ref(),
            ButtonKind::Primary,
            ButtonSize::Small,
            None,
            task.apply_allowed(),
        )
        .clicked()
        {
            action = Some(PrecisionTaskAction::Apply);
        }
        let cancel_label = t!("common.cancel");
        if controls::button_ex(
            ui,
            tokens,
            cancel_label.as_ref(),
            ButtonKind::Ghost,
            ButtonSize::Small,
            None,
            true,
        )
        .clicked()
        {
            action = Some(PrecisionTaskAction::Cancel);
        }
    });
    action
}

/// 轻量数字/滑块行公共逻辑：返回是否变化。
pub(crate) fn slider_u32_row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    label: &str,
    value: &mut u32,
    range: std::ops::RangeInclusive<u32>,
    name: &str,
    suffix: &str,
) -> bool {
    let mut changed = false;
    let value_text = format!("{value}{suffix}");
    row_labeled(ui, tokens, label, |ui, tokens| {
        let slider_w =
            ((ui.available_width() - tokens.px(64.0)) / tokens.factor).clamp(40.0, 150.0);
        if controls::slider(ui, tokens, value, range, slider_w, name, true, None).changed() {
            changed = true;
        }
        ui.allocate_ui_with_layout(
            egui::vec2(tokens.px(56.0), tokens.px(26.0)),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                let _ = typography::text(ui, tokens, TypeStyle::Label, &value_text);
            },
        );
    });
    changed
}

impl crate::app::App {
    /// 从当前选区启动精确任务（菜单/快捷键/右键入口共用）。
    pub(crate) fn start_precision_task_from_selection(
        &mut self,
        ctx: &egui::Context,
        kind: PrecisionKind,
    ) {
        let Some(idx) = self.docs.workspace().active_doc else {
            return;
        };
        let doc = &self.docs.workspace().documents[idx];
        let selection = doc.edit.selected.clone();
        let sel_rect = doc.edit.sel_rect.clone();
        self.start_precision_task_with_selection(ctx, kind, selection, sel_rect);
    }

    /// 以预先解析的显式目标启动精确任务（选区/右键单对象入口共用；默认 HUD 宿主）。
    pub(crate) fn start_precision_task_with_selection(
        &mut self,
        ctx: &egui::Context,
        kind: PrecisionKind,
        selection: yinhe_core::Selection,
        sel_rect: SelRectState,
    ) {
        self.layout.edit_hud.task_host =
            yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud;
        self.start_precision_task_with_selection_current_host(ctx, kind, selection, sel_rect);
    }

    /// 在调用方已设置的宿主容器上启动精确任务（侧栏启动页用）。
    pub(crate) fn start_precision_task_with_selection_current_host(
        &mut self,
        ctx: &egui::Context,
        kind: PrecisionKind,
        selection: yinhe_core::Selection,
        sel_rect: SelRectState,
    ) {
        // 已有活动预览时必须先明确应用或取消，禁止直接覆盖另一个任务。
        if self.layout.edit_hud.humanize_task.is_some()
            || self.layout.edit_hud.precision_task.is_some()
        {
            if self.layout.edit_hud.task_host
                == yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud
            {
                self.layout.edit_hud.nav.temp_task_active = true;
            }
            return;
        }
        let Some(idx) = self.docs.workspace().active_doc else {
            return;
        };
        let owner = ctx.viewport_id();
        let task = {
            let doc = &self.docs.workspace().documents[idx];
            match kind {
                PrecisionKind::Riff => {
                    RiffTask::start(doc, owner, &selection, sel_rect).map(PrecisionTask::Riff)
                }
                PrecisionKind::Warp => {
                    WarpTask::start(doc, owner, &selection, sel_rect).map(PrecisionTask::Warp)
                }
                PrecisionKind::Quantize => QuantizeTask::start(doc, owner, &selection, sel_rect)
                    .map(PrecisionTask::Quantize),
                PrecisionKind::Split => {
                    SplitTask::start(doc, owner, &selection, sel_rect).map(PrecisionTask::Split)
                }
            }
        };
        if let Some(task) = task {
            self.install_precision_task(ctx, task);
        }
    }

    fn install_precision_task(&mut self, ctx: &egui::Context, task: PrecisionTask) {
        let on_hud = self.layout.edit_hud.task_host
            == yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud;
        if on_hud {
            self.reveal_edit_hud_for_task();
            self.layout.edit_hud.nav.temp_task_active = true;
        } else {
            self.layout.edit_hud.nav.temp_task_active = false;
        }
        if self.layout.edit_hud.humanize_task.take().is_some() {
            self.send_note_previews(&[crate::piano_view::PreviewReq::Stop]);
        }
        self.layout.edit_hud.precision_task = Some(task);
        ctx.request_repaint();
    }

    /// 取消精确任务：清预览/统计，不写工程。
    pub(crate) fn cancel_precision_task(&mut self, ctx: &egui::Context) {
        if self.layout.edit_hud.precision_task.take().is_some() {
            ctx.request_repaint();
        }
    }

    pub(crate) fn cancel_precision_task_for_owner(
        &mut self,
        ctx: &egui::Context,
        owner: egui::ViewportId,
    ) {
        if self
            .layout
            .edit_hud
            .precision_task
            .as_ref()
            .is_some_and(|task| task.base().owner == owner)
        {
            self.cancel_precision_task(ctx);
        }
    }

    pub(crate) fn cancel_precision_task_for_doc(&mut self, doc_id: u64) {
        if self
            .layout
            .edit_hud
            .precision_task
            .as_ref()
            .is_some_and(|task| task.base().doc_id == doc_id)
        {
            self.layout.edit_hud.precision_task = None;
        }
    }

    /// PR 每帧入口：O(1) 校验归属窗口/文档/修订号；失效立即取消。
    pub(crate) fn sync_precision_task_before_pr(&mut self, ctx: &egui::Context, idx: usize) {
        let Some(task) = self.layout.edit_hud.precision_task.as_ref() else {
            return;
        };
        let doc = self.docs.workspace().documents.get(idx);
        let active = self.docs.workspace().active_doc == Some(idx);
        let valid = active
            && task.base().owner == ctx.viewport_id()
            && doc.is_some_and(|doc| task.matches_revision(doc));
        if !valid {
            self.cancel_precision_task(ctx);
            return;
        }
        let dirty = task.preview_dirty();
        if dirty {
            let Some(doc) = self.docs.workspace().documents.get(idx) else {
                return;
            };
            if let Some(task) = self.layout.edit_hud.precision_task.as_mut() {
                task.refresh_preview(doc);
            }
            ctx.request_repaint();
        }
    }

    /// 处理 HUD 精确任务结果：取消/应用/参数变化后刷新纯预览。
    pub(crate) fn handle_precision_task_result(
        &mut self,
        ctx: &egui::Context,
        action: Option<PrecisionTaskAction>,
        params_changed: bool,
    ) {
        if self.layout.edit_hud.precision_task.is_none() {
            return;
        }
        let viewport = ctx.viewport_id();
        let Some(idx) = self.docs.workspace().active_doc else {
            self.cancel_precision_task(ctx);
            return;
        };
        let valid = self
            .layout
            .edit_hud
            .precision_task
            .as_ref()
            .is_some_and(|task| {
                let doc = self.docs.workspace().documents.get(idx);
                task.base().owner == viewport
                    && task.matches_revision(doc.expect("active doc exists"))
            });
        if !valid {
            self.cancel_precision_task(ctx);
            return;
        }
        if matches!(action, Some(PrecisionTaskAction::Cancel)) {
            self.cancel_precision_task(ctx);
            return;
        }
        if matches!(action, Some(PrecisionTaskAction::Apply)) {
            self.apply_precision_task(ctx);
            return;
        }
        if params_changed
            || self
                .layout
                .edit_hud
                .precision_task
                .as_ref()
                .is_some_and(|t| t.preview_dirty())
        {
            let doc = &self.docs.workspace().documents[idx];
            if let Some(task) = self.layout.edit_hud.precision_task.as_mut() {
                task.refresh_preview(doc);
            }
            ctx.request_repaint();
        }
    }

    fn apply_precision_task(&mut self, ctx: &egui::Context) {
        let Some(task) = self.layout.edit_hud.precision_task.take() else {
            return;
        };
        ctx.request_repaint();
        let Some(idx) = self.docs.workspace().index_of_doc(task.base().doc_id) else {
            return;
        };
        if self.docs.workspace().active_doc != Some(idx) {
            return;
        }
        if !task.verify_targets(&self.docs.workspace().documents[idx]) {
            return;
        }
        let selection = task.base().selection.clone();
        let sel_rect = task.base().sel_rect.clone();
        let label = match task.kind() {
            PrecisionKind::Riff => t!("undo.riff_task"),
            PrecisionKind::Warp => t!("undo.time_warp"),
            PrecisionKind::Quantize => t!("undo.quantize_notes"),
            PrecisionKind::Split => t!("undo.split_notes"),
        };
        let _ = self.with_note_target_undo(label.as_ref(), selection, sel_rect, |doc| {
            task.apply_with_current_selection(doc)
                .map(|action| (action, ()))
        });
    }
}

#[cfg(test)]
#[path = "precision_tests.rs"]
mod precision_tests;

#[cfg(test)]
#[path = "followup_bench.rs"]
mod followup_bench;
