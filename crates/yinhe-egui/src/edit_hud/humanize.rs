//! 非模态类人化任务：HUD 内联参数、锁定启动目标、固定种子与可清理预览。
//!
//! 任务启动时解析并冻结目标音符快照与数据版本；调参只刷新纯预览，
//! 不写工程历史/不置脏。应用前再次校验文档身份、版本与逐音符身份，
//! 通过后以同一 `(params, seed)` 走既有 `humanize_selected_with_seed` 一次提交。

use eframe::egui::{self, Sense};
use rust_i18n::t;
use yinhe_core::YinModel;
use yinhe_editor_core::batch_ops::for_each_selected;
use yinhe_editor_core::document::Document;
use yinhe_editor_core::edit_state::SelRectState;
use yinhe_editor_core::{
    HumanizeDistribution, HumanizeGateUnit, HumanizeParams, HumanizeTimingUnit,
    humanize_preview_notes,
};
use yinhe_types::{HiddenNoteEntry, HiddenNotes, Note, NoteSource};

use crate::piano_view::{NotePreview, PreviewReq};
use crate::ui_kit::controls::{self, ButtonKind, ButtonSize};
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

const MAX_TIMING_MS: u32 = 100;
const MAX_TIMING_TICKS: u32 = 120;
const MAX_GATE_PERCENT: u32 = 100;
const MAX_GATE_TICKS: u32 = 120;

/// HUD 任务面板发出的显式动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HumanizeTaskAction {
    Apply,
    Cancel,
}

#[derive(Default)]
struct GhostBucket {
    /// `(start_tick, end_tick, track, velocity)`，按起点升序。
    notes: Vec<(u32, u32, u16, u8)>,
    max_len: u32,
}

/// 一次锁定的类人化任务。
pub(crate) struct HumanizeTask {
    pub doc_id: u64,
    /// 启动时的数据修订号；任何模型编辑/撤销推进修订后任务自动失效。
    pub revision: u64,
    /// 任务归属窗口（HUD 所在视口）。
    pub owner: egui::ViewportId,
    /// 显式锁定启动目标的选区（应用时临时覆盖当前选区，完成即恢复）。
    selection: yinhe_core::Selection,
    sel_rect: SelRectState,
    /// 启动时冻结的目标原始音符（按 key/start/id 排序）。
    originals: Vec<(Note, u8)>,
    /// 原始音符身份隐藏表；预览时隐藏原件，显示预览 ghost。
    hidden: HiddenNotes,
    ghost_buckets: Vec<GhostBucket>,
    pub timing_ms: u32,
    pub timing_ticks: u32,
    pub timing_unit: HumanizeTimingUnit,
    pub gate_percent: u32,
    pub gate_ticks: u32,
    pub gate_unit: HumanizeGateUnit,
    pub velocity: u8,
    pub chord_sync: u8,
    pub distribution: HumanizeDistribution,
    pub seed: u64,
    /// 当前参数/种子下的预览后音符（与 originals 同序）。
    pub preview: Vec<(Note, u8)>,
    pub preview_dirty: bool,
    pub preview_version: u64,
    pub changed_count: usize,
    /// 原始对比按住状态：显示/试听原始音符，松开恢复预览。
    pub original_compare: bool,
    /// 试听开关（开启后调参/重随机自动替换试听组）。
    pub audio_live: bool,
    /// 最近一次发给试听会话的原始对比状态。
    pub audio_compare_state: bool,
}

fn new_seed() -> u64 {
    uuid::Uuid::new_v4().as_u128() as u64
}

/// 用新任务替换槽位并返回旧任务；调用方负责结束旧任务的试听会话。
pub(crate) fn replace_humanize_task(
    host: &mut crate::edit_hud::EditHudHost,
    task: HumanizeTask,
) -> Option<HumanizeTask> {
    host.humanize_task.replace(task)
}

/// 任务归属校验：归属窗口、当前活动文档与数据修订必须同时一致。
pub(crate) fn task_valid_for(
    task: &HumanizeTask,
    doc: Option<&Document>,
    active: bool,
    viewport: egui::ViewportId,
) -> bool {
    active && task.owner == viewport && doc.is_some_and(|doc| task.matches_revision(doc))
}

/// 面板返回后的试听会话指令（纯决策，便于验证重复通知与取消清理）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TaskAudioEffect {
    pub stop: bool,
    pub play_original: Option<bool>,
}

/// 根据本帧变化决定是否需要替换/结束 PR 试听会话；无变化时保持静默。
pub(crate) fn plan_task_audio(
    audio_live: bool,
    compare_changed: bool,
    refreshed: bool,
    audition_toggled: bool,
    original_compare: bool,
) -> TaskAudioEffect {
    if audition_toggled {
        if audio_live {
            TaskAudioEffect {
                stop: false,
                play_original: Some(original_compare),
            }
        } else {
            TaskAudioEffect {
                stop: true,
                play_original: None,
            }
        }
    } else if audio_live && (refreshed || compare_changed) {
        TaskAudioEffect {
            stop: false,
            play_original: Some(original_compare),
        }
    } else {
        TaskAudioEffect::default()
    }
}

/// 从冻结的目标音符构造只命中这些 ID 的显式选区。
fn locked_selection(originals: &[(Note, u8)]) -> Option<yinhe_core::Selection> {
    let first = originals.first()?;
    let mut min_start = first.0.start_tick;
    let mut max_end = first.0.end_tick;
    let mut min_key = first.1;
    let mut max_key = first.1;
    let mut min_track = first.0.track;
    let mut max_track = first.0.track;
    for (note, key) in originals {
        min_start = min_start.min(note.start_tick);
        max_end = max_end.max(note.end_tick);
        min_key = min_key.min(*key);
        max_key = max_key.max(*key);
        min_track = min_track.min(note.track);
        max_track = max_track.max(note.track);
    }
    let mut selection = yinhe_core::Selection::default();
    let end = max_end.saturating_add(1).max(min_start.saturating_add(1));
    selection.add_rect_track(
        min_start,
        end.max(1),
        min_key,
        max_key,
        min_track,
        max_track,
    );
    selection.set_members(originals.iter().map(|(note, _)| note.id));
    Some(selection)
}

impl HumanizeTask {
    /// 启动任务：目标为空返回 None；冻结目标身份/原始值与数据修订。
    pub(crate) fn start(
        doc: &Document,
        owner: egui::ViewportId,
        selection: yinhe_core::Selection,
        sel_rect: SelRectState,
    ) -> Option<Self> {
        let mut originals = Vec::new();
        for_each_selected(&doc.data.model, &selection, |note, key| {
            originals.push((*note, key));
        });
        if originals.is_empty() {
            return None;
        }
        originals.sort_by_key(|(note, key)| (*key, note.start_tick, note.id));
        let locked = locked_selection(&originals)?;
        let mut hidden = HiddenNotes::default();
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
        let mut task = Self {
            doc_id: doc.doc_id,
            revision: doc.data.revision,
            owner,
            selection: locked,
            sel_rect,
            originals,
            hidden,
            ghost_buckets: (0..yinhe_types::KEY_COUNT)
                .map(|_| GhostBucket::default())
                .collect(),
            timing_ms: 8,
            timing_ticks: 8,
            timing_unit: HumanizeTimingUnit::Milliseconds,
            gate_percent: 5,
            gate_ticks: 8,
            gate_unit: HumanizeGateUnit::Percent,
            velocity: 6,
            chord_sync: 80,
            distribution: HumanizeDistribution::Natural,
            seed: new_seed(),
            preview: Vec::new(),
            preview_dirty: true,
            preview_version: 0,
            changed_count: 0,
            original_compare: false,
            audio_live: false,
            audio_compare_state: false,
        };
        task.refresh_preview(&doc.data.model);
        Some(task)
    }

    pub(crate) fn target_count(&self) -> usize {
        self.originals.len()
    }

    /// 当前是否应显示预览 ghost（按住原始对比时只显示原件）。
    pub(crate) fn shows_preview(&self) -> bool {
        !self.original_compare
    }

    /// 其他 PR 手势接管试听会话时让出音频/对比状态，避免两份预览叠加。
    pub(crate) fn yield_audio_to_other_preview(&mut self) {
        self.audio_live = false;
        self.original_compare = false;
        self.audio_compare_state = false;
    }

    pub(crate) fn params(&self) -> HumanizeParams {
        HumanizeParams {
            timing: match self.timing_unit {
                HumanizeTimingUnit::Milliseconds => self.timing_ms,
                HumanizeTimingUnit::Ticks => self.timing_ticks,
            },
            timing_unit: self.timing_unit,
            velocity: self.velocity,
            gate: match self.gate_unit {
                HumanizeGateUnit::Percent => self.gate_percent,
                HumanizeGateUnit::Ticks => self.gate_ticks,
            },
            gate_unit: self.gate_unit,
            chord_sync: self.chord_sync,
            distribution: self.distribution,
        }
    }

    pub(crate) fn mark_params_changed(&mut self) {
        self.preview_dirty = true;
    }

    pub(crate) fn reroll_seed(&mut self) {
        self.seed = new_seed();
        self.preview_dirty = true;
    }

    /// 重新计算预览、生成量统计与可见 ghost 桶；不触碰文档。
    pub(crate) fn refresh_preview(&mut self, model: &YinModel) {
        self.preview = humanize_preview_notes(model, &self.originals, self.params(), self.seed);
        self.changed_count = self
            .preview
            .iter()
            .zip(&self.originals)
            .filter(|((after, _), (before, _))| {
                after.start_tick != before.start_tick
                    || after.end_tick != before.end_tick
                    || after.velocity != before.velocity
            })
            .count();
        for bucket in &mut self.ghost_buckets {
            bucket.notes.clear();
            bucket.max_len = 0;
        }
        for (note, key) in &self.preview {
            let bucket = &mut self.ghost_buckets[*key as usize];
            let len = note.end_tick.saturating_sub(note.start_tick);
            bucket
                .notes
                .push((note.start_tick, note.end_tick, note.track, note.velocity));
            bucket.max_len = bucket.max_len.max(len);
        }
        for bucket in &mut self.ghost_buckets {
            bucket.notes.sort_by_key(|n| n.0);
        }
        self.preview_dirty = false;
        self.preview_version = self.preview_version.wrapping_add(1);
    }

    /// O(1) 版本校验：文档身份/修订号仍与启动时一致。
    pub(crate) fn matches_revision(&self, doc: &Document) -> bool {
        doc.doc_id == self.doc_id && doc.data.revision == self.revision
    }

    /// 应用前逐音符身份校验：目标必须仍以启动时相同内容存在。
    pub(crate) fn verify_targets(&self, doc: &Document) -> bool {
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

    pub(crate) fn selection(&self) -> &yinhe_core::Selection {
        &self.selection
    }

    pub(crate) fn sel_rect(&self) -> &SelRectState {
        &self.sel_rect
    }

    /// 当前视口窗口内需要叠加的预览 ghost（只遍历可见键与窗口相交段）。
    pub(crate) fn ghost_notes_in_window(
        &self,
        key_lo: u8,
        key_hi: u8,
        tick_lo: u32,
        tick_hi: u32,
    ) -> Vec<(u32, u32, u8, u16, u8)> {
        let mut out = Vec::new();
        if tick_lo >= tick_hi || key_lo > key_hi {
            return out;
        }
        for key in key_lo..=key_hi {
            let bucket = &self.ghost_buckets[key as usize];
            if bucket.notes.is_empty() {
                continue;
            }
            let max_len = u64::from(bucket.max_len);
            let lo = bucket
                .notes
                .partition_point(|n| u64::from(n.0).saturating_add(max_len) <= u64::from(tick_lo));
            let hi = bucket.notes.partition_point(|n| n.0 < tick_hi);
            for &(start, end, track, velocity) in &bucket.notes[lo..hi] {
                if end > tick_lo {
                    out.push((start, end, key, track, velocity));
                }
            }
        }
        out
    }

    /// 预览隐藏的原始音符集合（按身份）。
    pub(crate) fn hidden_originals(&self) -> &HiddenNotes {
        &self.hidden
    }

    /// 生成试听请求：默认播放预览结果，原始对比时播放启动时原样。
    pub(crate) fn audition_requests(&self, original: bool) -> Vec<PreviewReq> {
        let notes = if original {
            &self.originals
        } else {
            &self.preview
        };
        notes
            .iter()
            .map(|(note, key)| {
                PreviewReq::Note(NotePreview {
                    track: note.track,
                    key: *key,
                    velocity: Some(note.velocity),
                    target_tick: note.start_tick,
                    duration_ticks: note.end_tick.saturating_sub(note.start_tick).max(1),
                })
            })
            .collect()
    }
}

/// 任务面板正文（滚动区）：参数控件、重随机、原始对比、试听。
/// 返回 (参数/种子变化, 试听开关被点击)。
pub(crate) fn show_task_body(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    task: &mut HumanizeTask,
) -> (bool, bool) {
    let mut params_changed = false;
    let mut audition_toggled = false;

    // 原始对比安全复位：窗口失焦或指针已松开时回到预览。
    let focused = ui.input(|i| i.focused);
    let any_down = ui.input(|i| i.pointer.any_down());
    if !focused || !any_down {
        task.original_compare = false;
    }

    // 操作按钮行。
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = tokens.px(4.0);
        let reroll_label = t!("dialog.humanize.reroll");
        if controls::button_ex(
            ui,
            tokens,
            reroll_label.as_ref(),
            ButtonKind::Ghost,
            ButtonSize::Small,
            None,
            true,
        )
        .clicked()
        {
            task.reroll_seed();
            params_changed = true;
        }
        let compare_label = t!("edit_hud.task.compare_original");
        let compare_kind = if task.original_compare {
            ButtonKind::Secondary
        } else {
            ButtonKind::Ghost
        };
        let compare_resp = controls::button_ex(
            ui,
            tokens,
            compare_label.as_ref(),
            compare_kind,
            ButtonSize::Small,
            None,
            true,
        );
        let held = compare_resp.is_pointer_button_down_on()
            && ui.input(|i| i.focused)
            && ui.input(|i| i.pointer.any_down());
        task.original_compare = held;
        let audition_label = if task.audio_live {
            t!("edit_hud.task.stop_audition")
        } else {
            t!("edit_hud.task.audition")
        };
        let audition_kind = if task.audio_live {
            ButtonKind::Secondary
        } else {
            ButtonKind::Ghost
        };
        if controls::button_ex(
            ui,
            tokens,
            audition_label.as_ref(),
            audition_kind,
            ButtonSize::Small,
            None,
            true,
        )
        .clicked()
        {
            task.audio_live = !task.audio_live;
            if !task.audio_live {
                task.original_compare = false;
            }
            audition_toggled = true;
        }
    });
    ui.add_space(tokens.px(2.0));

    // 起始时间：ms / tick 两套值分别保留。
    let timing_was_ticks = task.timing_unit == HumanizeTimingUnit::Ticks;
    let mut timing_ticks = timing_was_ticks;
    let mut timing_value = if timing_ticks {
        task.timing_ticks
    } else {
        task.timing_ms
    };
    let timing_max = if timing_ticks {
        MAX_TIMING_TICKS
    } else {
        MAX_TIMING_MS
    };
    let timing_label = t!("dialog.humanize.timing");
    let mut timing_changed = false;
    if slider_row(
        ui,
        tokens,
        timing_label.as_ref(),
        &mut timing_value,
        timing_max,
        timing_ticks,
    ) {
        timing_changed = true;
    }
    unit_row(ui, tokens, |ui, tokens| {
        let options = [
            t!("dialog.humanize.unit.ms").to_string(),
            t!("dialog.humanize.unit.tick").to_string(),
        ];
        let refs: Vec<&str> = options.iter().map(|s| s.as_str()).collect();
        let mut index = usize::from(timing_ticks);
        if controls::segmented_control(ui, tokens, &refs, &mut index, "humanize_timing_unit", true)
        {
            timing_ticks = index == 1;
            task.timing_unit = if timing_ticks {
                HumanizeTimingUnit::Ticks
            } else {
                HumanizeTimingUnit::Milliseconds
            };
            timing_changed = true;
        }
    });
    if timing_was_ticks {
        if task.timing_ticks != timing_value.min(MAX_TIMING_TICKS) {
            task.timing_ticks = timing_value.min(MAX_TIMING_TICKS);
            timing_changed = true;
        }
    } else if task.timing_ms != timing_value.min(MAX_TIMING_MS) {
        task.timing_ms = timing_value.min(MAX_TIMING_MS);
        timing_changed = true;
    }
    params_changed |= timing_changed;

    // 音符长度：百分比 / tick 两套值分别保留。
    let gate_was_ticks = task.gate_unit == HumanizeGateUnit::Ticks;
    let mut gate_ticks = gate_was_ticks;
    let mut gate_value = if gate_ticks {
        task.gate_ticks
    } else {
        task.gate_percent
    };
    let gate_max = if gate_ticks {
        MAX_GATE_TICKS
    } else {
        MAX_GATE_PERCENT
    };
    let gate_label = t!("dialog.humanize.gate");
    let mut gate_changed = false;
    if slider_row(
        ui,
        tokens,
        gate_label.as_ref(),
        &mut gate_value,
        gate_max,
        gate_ticks,
    ) {
        gate_changed = true;
    }
    unit_row(ui, tokens, |ui, tokens| {
        let options = [
            t!("dialog.humanize.unit.percent").to_string(),
            t!("dialog.humanize.unit.tick").to_string(),
        ];
        let refs: Vec<&str> = options.iter().map(|s| s.as_str()).collect();
        let mut index = usize::from(gate_ticks);
        if controls::segmented_control(ui, tokens, &refs, &mut index, "humanize_gate_unit", true) {
            gate_ticks = index == 1;
            task.gate_unit = if gate_ticks {
                HumanizeGateUnit::Ticks
            } else {
                HumanizeGateUnit::Percent
            };
            gate_changed = true;
        }
    });
    if gate_was_ticks {
        if task.gate_ticks != gate_value.min(MAX_GATE_TICKS) {
            task.gate_ticks = gate_value.min(MAX_GATE_TICKS);
            gate_changed = true;
        }
    } else if task.gate_percent != gate_value.min(MAX_GATE_PERCENT) {
        task.gate_percent = gate_value.min(MAX_GATE_PERCENT);
        gate_changed = true;
    }
    params_changed |= gate_changed;

    // 力度 0..=127。
    let velocity_label = t!("dialog.humanize.velocity");
    let mut velocity = u32::from(task.velocity);
    if slider_row(
        ui,
        tokens,
        velocity_label.as_ref(),
        &mut velocity,
        127,
        true,
    ) {
        let next = velocity.min(127) as u8;
        if next != task.velocity {
            task.velocity = next;
            params_changed = true;
        }
    }

    // 和弦同步度 0..=100%。
    let sync_label = t!("dialog.humanize.chord_sync");
    let mut sync = u32::from(task.chord_sync);
    if slider_row(ui, tokens, sync_label.as_ref(), &mut sync, 100, false) {
        let next = sync.min(100) as u8;
        if next != task.chord_sync {
            task.chord_sync = next;
            params_changed = true;
        }
    }

    // 随机分布：自然 / 均匀。
    let dist_label = t!("dialog.humanize.distribution");
    row_labeled(ui, tokens, dist_label.as_ref(), |ui, tokens| {
        let options = [
            t!("dialog.humanize.dist.natural").to_string(),
            t!("dialog.humanize.dist.uniform").to_string(),
        ];
        let refs: Vec<&str> = options.iter().map(|s| s.as_str()).collect();
        let mut index = usize::from(task.distribution == HumanizeDistribution::Uniform);
        if controls::segmented_control(ui, tokens, &refs, &mut index, "humanize_distribution", true)
        {
            let next = if index == 1 {
                HumanizeDistribution::Uniform
            } else {
                HumanizeDistribution::Natural
            };
            if next != task.distribution {
                task.distribution = next;
                params_changed = true;
            }
        }
    });

    if params_changed {
        task.mark_params_changed();
    }
    (params_changed, audition_toggled)
}

/// 固定底栏：取消 / 应用。应用在无变化时禁用。
pub(crate) fn show_task_footer(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    task: &HumanizeTask,
) -> Option<HumanizeTaskAction> {
    let mut action = None;
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = tokens.px(6.0);
        let apply_label = t!("edit_hud.task.apply");
        let apply_enabled = task.changed_count > 0 && !task.preview_dirty;
        if controls::button_ex(
            ui,
            tokens,
            apply_label.as_ref(),
            ButtonKind::Primary,
            ButtonSize::Small,
            None,
            apply_enabled,
        )
        .clicked()
        {
            action = Some(HumanizeTaskAction::Apply);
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
            action = Some(HumanizeTaskAction::Cancel);
        }
    });
    action
}

fn row_labeled(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    label: &str,
    add_control: impl FnOnce(&mut egui::Ui, &Tokens),
) {
    let row_h = tokens.px(26.0);
    let label_w = tokens.px(72.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = tokens.px(6.0);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(label_w, row_h), Sense::hover());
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

/// 单行滑条；`is_symmetric` 为 true 时显示 `± N`，否则显示 `N%`。
fn slider_row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    label: &str,
    value: &mut u32,
    max: u32,
    is_symmetric: bool,
) -> bool {
    let mut changed = false;
    row_labeled(ui, tokens, label, |ui, tokens| {
        let value_text = if is_symmetric {
            format!("± {}", *value)
        } else {
            format!("{}%", *value)
        };
        let value_w = tokens.px(40.0);
        let slider_w =
            ((ui.available_width() - value_w - tokens.px(6.0)) / tokens.factor).clamp(24.0, 140.0);
        let resp = controls::slider(ui, tokens, value, 0..=max, slider_w, label, true, None);
        if resp.changed() {
            changed = true;
        }
        ui.allocate_ui_with_layout(
            egui::vec2(value_w, tokens.px(26.0)),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                let _ = typography::text(ui, tokens, TypeStyle::Label, &value_text);
            },
        );
    });
    changed
}

/// 与滑条标签列对齐的单位/选项控件行。
fn unit_row(ui: &mut egui::Ui, tokens: &Tokens, add_control: impl FnOnce(&mut egui::Ui, &Tokens)) {
    ui.horizontal(|ui| {
        ui.add_space(tokens.px(72.0 + 6.0));
        add_control(ui, tokens);
    });
}

impl crate::app::App {
    /// 启动当前选区类人化任务（菜单/快捷键入口）。
    pub(crate) fn start_humanize_task_from_selection(&mut self, ctx: &egui::Context) {
        let Some(idx) = self.docs.workspace().active_doc else {
            return;
        };
        let doc = &self.docs.workspace().documents[idx];
        if !yinhe_editor_core::batch_ops::any_selected(&doc.data.model, &doc.edit.selected) {
            return;
        }
        let selection = doc.edit.selected.clone();
        let sel_rect = doc.edit.sel_rect.clone();
        self.start_humanize_task_with_selection(ctx, selection, sel_rect);
    }

    /// 以预先解析的显式目标启动任务（选区/右键单音符入口共用）。
    pub(crate) fn start_humanize_task_with_selection(
        &mut self,
        ctx: &egui::Context,
        selection: yinhe_core::Selection,
        sel_rect: SelRectState,
    ) {
        let Some(idx) = self.docs.workspace().active_doc else {
            return;
        };
        let task = {
            let doc = &self.docs.workspace().documents[idx];
            HumanizeTask::start(doc, ctx.viewport_id(), selection, sel_rect)
        };
        if let Some(task) = task {
            self.install_humanize_task(ctx, task);
        }
    }

    fn install_humanize_task(&mut self, ctx: &egui::Context, task: HumanizeTask) {
        let previous = replace_humanize_task(&mut self.layout.edit_hud, task);
        if previous.is_some() {
            self.send_note_previews(&[PreviewReq::Stop]);
        }
        ctx.request_repaint();
    }

    /// 取消任务（切文档/关窗/隐藏/取消按钮）：清理预览音频会话与 ghost。
    pub(crate) fn cancel_humanize_task(&mut self, ctx: &egui::Context) {
        if self.layout.edit_hud.humanize_task.take().is_some() {
            self.send_note_previews(&[PreviewReq::Stop]);
            ctx.request_repaint();
        }
    }

    pub(crate) fn cancel_humanize_task_for_owner(
        &mut self,
        ctx: &egui::Context,
        owner: egui::ViewportId,
    ) {
        if self
            .layout
            .edit_hud
            .humanize_task
            .as_ref()
            .is_some_and(|task| task.owner == owner)
        {
            self.cancel_humanize_task(ctx);
        }
    }

    pub(crate) fn cancel_humanize_task_for_doc(&mut self, doc_id: u64) {
        if self
            .layout
            .edit_hud
            .humanize_task
            .as_ref()
            .is_some_and(|task| task.doc_id == doc_id)
            && let Some(task) = self.layout.edit_hud.humanize_task.take()
        {
            let _ = task;
            self.send_note_previews(&[PreviewReq::Stop]);
        }
    }

    /// PR 每帧入口：O(1) 校验归属文档/版本/窗口；失效立即取消并清理预览。
    pub(crate) fn sync_humanize_task_before_pr(&mut self, ctx: &egui::Context, idx: usize) {
        let Some(task) = self.layout.edit_hud.humanize_task.as_ref() else {
            return;
        };
        let doc = self.docs.workspace().documents.get(idx);
        let active = self.docs.workspace().active_doc == Some(idx);
        let valid = task_valid_for(task, doc, active, ctx.viewport_id());
        if !valid {
            self.cancel_humanize_task(ctx);
            return;
        }
        let dirty = self
            .layout
            .edit_hud
            .humanize_task
            .as_ref()
            .is_some_and(|t| t.preview_dirty);
        if dirty && let Some(doc) = doc {
            if let Some(task) = self.layout.edit_hud.humanize_task.as_mut() {
                task.refresh_preview(&doc.data.model);
            }
            ctx.request_repaint();
        }
    }

    /// 直接处理 HUD 返回的任务动作/开关/参数变化。
    pub(crate) fn handle_humanize_task_result(
        &mut self,
        ctx: &egui::Context,
        action: Option<HumanizeTaskAction>,
        audition_toggled: bool,
    ) {
        if self.layout.edit_hud.humanize_task.is_none() {
            return;
        }
        let viewport = ctx.viewport_id();
        let Some(idx) = self.docs.workspace().active_doc else {
            self.cancel_humanize_task(ctx);
            return;
        };
        let valid = self
            .layout
            .edit_hud
            .humanize_task
            .as_ref()
            .is_some_and(|task| {
                task_valid_for(
                    task,
                    self.docs.workspace().documents.get(idx),
                    true,
                    viewport,
                )
            });
        if !valid {
            self.cancel_humanize_task(ctx);
            return;
        }
        if matches!(action, Some(HumanizeTaskAction::Cancel)) {
            self.cancel_humanize_task(ctx);
            return;
        }
        if matches!(action, Some(HumanizeTaskAction::Apply)) {
            self.apply_humanize_task(ctx);
            return;
        }

        // 参数/种子变化时刷新纯预览；只刷新一次，不写工程。
        let refreshed = {
            let Some(doc) = self.docs.workspace().documents.get(idx) else {
                return;
            };
            if let Some(task) = self.layout.edit_hud.humanize_task.as_mut()
                && task.preview_dirty
            {
                task.refresh_preview(&doc.data.model);
                true
            } else {
                false
            }
        };
        let Some(task) = self.layout.edit_hud.humanize_task.as_ref() else {
            return;
        };
        let compare_changed = task.audio_compare_state != task.original_compare;
        let effect = plan_task_audio(
            task.audio_live,
            compare_changed,
            refreshed,
            audition_toggled,
            task.original_compare,
        );
        let reqs = effect
            .play_original
            .map(|original| task.audition_requests(original));
        let original_compare = task.original_compare;
        if effect.stop {
            self.send_note_previews(&[PreviewReq::Stop]);
        }
        if let Some(reqs) = reqs {
            self.send_note_previews(&reqs);
        }
        if let Some(task) = self.layout.edit_hud.humanize_task.as_mut()
            && (effect.play_original.is_some() || !task.audio_live || compare_changed)
        {
            task.audio_compare_state = original_compare;
        }
        if refreshed || audition_toggled || compare_changed {
            ctx.request_repaint();
        }
    }

    fn apply_humanize_task(&mut self, ctx: &egui::Context) {
        let Some(task) = self.layout.edit_hud.humanize_task.take() else {
            return;
        };
        self.send_note_previews(&[PreviewReq::Stop]);
        ctx.request_repaint();
        let Some(idx) = self.docs.workspace().index_of_doc(task.doc_id) else {
            return;
        };
        if self.docs.workspace().active_doc != Some(idx) {
            return;
        }
        let current_valid = self.docs.workspace().documents[idx].doc_id == task.doc_id
            && task.selection().has_explicit_members();
        if !current_valid {
            return;
        }
        let label = t!("undo.humanize");
        let _ = self.with_note_target_undo(
            label.as_ref(),
            task.selection().clone(),
            task.sel_rect().clone(),
            |doc| {
                // 应用前再次逐音符核对身份与版本，过期目标不写。
                if !task.verify_targets(doc) {
                    return None;
                }
                doc.humanize_selected_with_seed(task.params(), task.seed)
                    .map(|action| (action, ()))
            },
        );
    }
}

#[cfg(test)]
#[path = "humanize_tests.rs"]
mod tests;
