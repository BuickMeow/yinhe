//! 非模态类人化任务：HUD 内联参数、锁定启动目标、固定种子与可清理预览。
//!
//! 任务启动时解析并冻结目标音符快照与数据版本；调参只刷新纯预览，
//! 不写工程历史/不置脏。应用前再次校验文档身份、版本与逐音符身份，
//! 通过后以同一 `(params, seed)` 走既有 `humanize_selected_with_seed` 一次提交。

use std::cell::Cell;
use std::sync::Arc;

use eframe::egui::{self, Sense};
use rust_i18n::t;
use yinhe_editor_core::batch_ops::for_each_selected;
use yinhe_editor_core::document::Document;
use yinhe_editor_core::edit_state::SelRectState;
use yinhe_editor_core::{
    HumanizeDistribution, HumanizeGateUnit, HumanizeParams, HumanizeTimingUnit,
    humanize_preview_note_with_tempo,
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

/// 一次锁定的类人化任务。
///
/// 预览不再物化全量结果：保留冻结的原始音符快照与按 key/start 排序索引，
/// 视口窗口 ghost/试听按当前参数与种子对候选音符现场计算（与提交逐字段一致）。
pub(crate) struct HumanizeTask {
    pub doc_id: u64,
    /// 启动时的数据修订号；任何模型编辑/撤销推进修订后任务自动失效。
    pub revision: u64,
    /// 任务归属窗口（HUD 所在视口）。
    pub owner: egui::ViewportId,
    /// 启动时冻结的轻量速度表快照（与 originals 同修订，用于毫秒换算/预览计算）；
    /// 不持有整模型 Arc，避免应用时触发全模型写时复制克隆。
    tempo_map: Arc<yinhe_core::TempoMap>,
    /// 显式锁定启动目标的选区（应用时临时覆盖当前选区，完成即恢复）。
    selection: yinhe_core::Selection,
    sel_rect: SelRectState,
    /// 启动时冻结的目标原始音符（按 key/start/id 排序）。
    originals: Vec<(Note, u8)>,
    /// originals 中每个音高键的切片起点（长度 KEY_COUNT + 1）。
    key_offsets: Vec<usize>,
    /// 选中目标的最大原始长度（用于窗口候选的精确保守外扩）。
    max_len: u32,
    /// 模型速度最大值（毫秒→tick 候选外扩的保守上界）。
    max_bpm: f32,
    /// 原始音符身份隐藏表；预览时隐藏原件，显示预览 ghost。
    hidden: HiddenNotes,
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
    pub preview_dirty: bool,
    pub preview_version: u64,
    /// 当前参数/种子是否会产生至少一处有效修改（无变化时禁用应用）。
    pub has_changes: bool,
    /// 原始对比按住状态：显示/试听原始音符，松开恢复预览。
    pub original_compare: bool,
    /// 试听开关（开启后调参/重随机自动替换试听组）。
    pub audio_live: bool,
    /// 最近一次发给试听会话的原始对比状态。
    pub audio_compare_state: bool,
    /// 最近一帧 PR 视口可见窗口，用于视口试听；滚动/缩放后随渲染更新。
    visible_window: Cell<Option<(u8, u8, u32, u32)>>,
    #[cfg(test)]
    preview_probe_notes: Cell<usize>,
    #[cfg(test)]
    window_candidate_notes: Cell<usize>,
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
    /// 走带正在播放且需要发出任务预览：先暂停走带，避免原音符与预览叠响。
    pub pause_transport: bool,
    pub play_original: Option<bool>,
}

/// 根据本帧变化决定是否需要替换/结束 PR 试听会话；无变化时保持静默。
/// 走带播放与任务试听互斥：要播放预览而走带仍活动时，先请求暂停走带。
pub(crate) fn plan_task_audio(
    audio_live: bool,
    compare_changed: bool,
    refreshed: bool,
    audition_toggled: bool,
    original_compare: bool,
    transport_active: bool,
) -> TaskAudioEffect {
    let mut effect = if audition_toggled {
        if audio_live {
            TaskAudioEffect {
                play_original: Some(original_compare),
                ..Default::default()
            }
        } else {
            TaskAudioEffect {
                stop: true,
                ..Default::default()
            }
        }
    } else if audio_live && (refreshed || compare_changed) {
        TaskAudioEffect {
            play_original: Some(original_compare),
            ..Default::default()
        }
    } else {
        TaskAudioEffect::default()
    };
    if effect.play_original.is_some() && transport_active {
        effect.pause_transport = true;
    }
    effect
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

fn compute_max_bpm(tempo_map: &yinhe_core::TempoMap) -> f32 {
    let mut max_bpm = yinhe_core::DEFAULT_BPM as f32;
    for seg in &tempo_map.tempo_segments {
        if seg.micros_per_quarter > 0 {
            let bpm = 60_000_000.0 / seg.micros_per_quarter as f64;
            if bpm.is_finite() && bpm > f64::from(max_bpm) {
                max_bpm = bpm as f32;
            }
        }
    }
    max_bpm
}

#[derive(Clone, Copy)]
struct WindowRange {
    key_lo: u8,
    key_hi: u8,
    tick_lo: u32,
    tick_hi: u32,
}

impl HumanizeTask {
    /// 启动任务：目标为空返回 None；冻结目标身份/原始值与数据修订。
    pub(crate) fn start(
        doc: &Document,
        owner: egui::ViewportId,
        selection: yinhe_core::Selection,
        sel_rect: SelRectState,
    ) -> Option<Self> {
        let tempo_map = doc.data.model.tempo_map.clone();
        let mut originals = Vec::new();
        for_each_selected(&doc.data.model, &selection, |note, key| {
            originals.push((*note, key));
        });
        if originals.is_empty() {
            return None;
        }
        originals.sort_by_key(|(note, key)| (*key, note.start_tick, note.id));
        let locked = locked_selection(&originals)?;
        let mut key_offsets = vec![0usize; yinhe_types::KEY_COUNT + 1];
        let mut cursor = 0usize;
        for key in 0..yinhe_types::KEY_COUNT {
            while cursor < originals.len() && originals[cursor].1 as usize == key {
                cursor += 1;
            }
            key_offsets[key + 1] = cursor;
        }
        // 若存在超出 KEY_COUNT 的键（理论上不应发生），尾部仍归入最后一键范围。
        key_offsets[yinhe_types::KEY_COUNT] = originals.len();
        // 与 humanize_note 的 original_len = (end - start).max(1) 一致，
        // 零长度音符也按 1 tick 计算窗口保守上界。
        let max_len = originals
            .iter()
            .map(|(note, _)| note.end_tick.saturating_sub(note.start_tick).max(1))
            .max()
            .unwrap_or(1);
        let max_bpm = compute_max_bpm(&tempo_map);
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
            tempo_map,
            selection: locked,
            sel_rect,
            originals,
            key_offsets,
            max_len,
            max_bpm,
            hidden,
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
            preview_dirty: true,
            preview_version: 0,
            has_changes: false,
            original_compare: false,
            audio_live: false,
            audio_compare_state: false,
            visible_window: Cell::new(None),
            #[cfg(test)]
            preview_probe_notes: Cell::new(0),
            #[cfg(test)]
            window_candidate_notes: Cell::new(0),
        };
        task.refresh_preview();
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

    /// 刷新预览派生状态：只做精确的无变化探测（遇到首个变化即停），
    /// 不物化全量预览、不重建/排序 ghost 桶。
    pub(crate) fn refresh_preview(&mut self) {
        let params = self.params();
        self.has_changes = if params.is_noop() {
            false
        } else {
            let mut changed = false;
            for (note, key) in &self.originals {
                #[cfg(test)]
                self.preview_probe_notes
                    .set(self.preview_probe_notes.get().saturating_add(1));
                let after = humanize_preview_note_with_tempo(
                    &self.tempo_map,
                    *note,
                    *key,
                    params,
                    self.seed,
                );
                if after.start_tick != note.start_tick
                    || after.end_tick != note.end_tick
                    || after.velocity != note.velocity
                {
                    changed = true;
                    break;
                }
            }
            changed
        };
        self.preview_dirty = false;
        self.preview_version = self.preview_version.wrapping_add(1);
    }

    /// 测试/基准用全量预览结果（生产渲染只取视口窗口）。
    #[cfg(test)]
    pub(crate) fn preview_notes(&self) -> Vec<(Note, u8)> {
        let params = self.params();
        self.originals
            .iter()
            .map(|(note, key)| {
                (
                    humanize_preview_note_with_tempo(
                        &self.tempo_map,
                        *note,
                        *key,
                        params,
                        self.seed,
                    ),
                    *key,
                )
            })
            .collect()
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

    /// 记录当前 PR 视口可见窗口（滚动/缩放每帧更新，用于窗口 ghost 与视口试听）。
    pub(crate) fn record_visible_window(&self, window: (u8, u8, u32, u32)) {
        if self.visible_window.get() != Some(window) {
            self.visible_window.set(Some(window));
        }
    }

    #[cfg(test)]
    pub(crate) fn clear_visible_window(&self) {
        self.visible_window.set(None);
    }

    #[cfg(test)]
    pub(crate) fn reset_probe_counts(&self) {
        self.preview_probe_notes.set(0);
        self.window_candidate_notes.set(0);
    }

    #[cfg(test)]
    pub(crate) fn probe_counts(&self) -> (usize, usize) {
        (
            self.preview_probe_notes.get(),
            self.window_candidate_notes.get(),
        )
    }

    /// 当前参数下的最大正向时间偏移（tick）与最大推进长度（tick）上界。
    fn amp_bounds(&self, params: &HumanizeParams) -> (u32, u32) {
        let timing = match params.timing_unit {
            HumanizeTimingUnit::Ticks => params.timing,
            HumanizeTimingUnit::Milliseconds => {
                if params.timing == 0 {
                    0
                } else {
                    let ppq = self.tempo_map.ticks_per_beat.max(1) as f64;
                    let raw = f64::from(params.timing) * ppq * f64::from(self.max_bpm) / 60_000.0;
                    raw.ceil().clamp(0.0, f64::from(u32::MAX)) as u32
                }
            }
        };
        let gate = match params.gate_unit {
            HumanizeGateUnit::Ticks => params.gate,
            HumanizeGateUnit::Percent => {
                if params.gate == 0 {
                    0
                } else {
                    let raw = f64::from(self.max_len) * f64::from(params.gate) / 100.0;
                    raw.ceil().clamp(0.0, f64::from(u32::MAX)) as u32
                }
            }
        };
        (timing, gate)
    }

    /// 遍历可能在窗口内产生幽灵（或原始音符落在窗口内）的候选切片。
    /// `timing_amp`/`gate_amp` 为参数允许的最大正向位移；外扩是精确保守上界，
    /// 不按数量阈值裁剪，最终由调用方对计算后的音符做精确窗口过滤。
    fn for_each_candidate(
        &self,
        window: WindowRange,
        timing_amp: u32,
        gate_amp: u32,
        mut visit: impl FnMut(Note, u8),
    ) {
        let WindowRange {
            key_lo,
            key_hi,
            tick_lo,
            tick_hi,
        } = window;
        if tick_lo >= tick_hi || key_lo > key_hi {
            return;
        }
        let last_key = (yinhe_types::KEY_COUNT - 1) as u8;
        let key_lo = key_lo.min(last_key);
        let key_hi = key_hi.min(last_key);
        let lower_threshold = i128::from(tick_lo)
            - i128::from(timing_amp)
            - i128::from(gate_amp)
            - i128::from(self.max_len);
        let upper_exclusive = u128::from(tick_hi) + u128::from(timing_amp);
        for key in key_lo..=key_hi {
            let start = self.key_offsets[key as usize];
            let end = self.key_offsets[key as usize + 1];
            if start >= end {
                continue;
            }
            let slice = &self.originals[start..end];
            let lo =
                slice.partition_point(|(note, _)| i128::from(note.start_tick) <= lower_threshold);
            let hi =
                slice.partition_point(|(note, _)| u128::from(note.start_tick) < upper_exclusive);
            if lo >= hi {
                continue;
            }
            for (note, _) in &slice[lo..hi] {
                #[cfg(test)]
                self.window_candidate_notes
                    .set(self.window_candidate_notes.get().saturating_add(1));
                visit(*note, key);
            }
        }
    }

    /// 对窗口候选按当前参数现场计算预览结果（与提交同一纯函数），精确过滤重叠。
    fn for_each_preview_in_window(
        &self,
        key_lo: u8,
        key_hi: u8,
        tick_lo: u32,
        tick_hi: u32,
        mut visit: impl FnMut(Note, u8),
    ) {
        let params = self.params();
        let (timing_amp, gate_amp) = self.amp_bounds(&params);
        self.for_each_candidate(
            WindowRange {
                key_lo,
                key_hi,
                tick_lo,
                tick_hi,
            },
            timing_amp,
            gate_amp,
            |note, key| {
                let after =
                    humanize_preview_note_with_tempo(&self.tempo_map, note, key, params, self.seed);
                if after.start_tick < tick_hi && after.end_tick > tick_lo {
                    visit(after, key);
                }
            },
        );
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
        self.for_each_preview_in_window(key_lo, key_hi, tick_lo, tick_hi, |note, key| {
            out.push((
                note.start_tick,
                note.end_tick,
                key,
                note.track,
                note.velocity,
            ));
        });
        out
    }

    /// 预览隐藏的原始音符集合（按身份）。
    pub(crate) fn hidden_originals(&self) -> &HiddenNotes {
        &self.hidden
    }

    fn note_preview(note: &Note, key: u8) -> PreviewReq {
        PreviewReq::Note(NotePreview {
            track: note.track,
            key,
            velocity: Some(note.velocity),
            target_tick: note.start_tick,
            duration_ticks: note.end_tick.saturating_sub(note.start_tick).max(1),
        })
    }

    /// 生成试听请求：默认播放视口内预览结果，原始对比时播放启动时原样。
    /// 视口窗口尚未记录（例如直接 API/单元测试）时退回全量，保证语义完整。
    pub(crate) fn audition_requests(&self, original: bool) -> Vec<PreviewReq> {
        let mut out = Vec::new();
        if let Some((key_lo, key_hi, tick_lo, tick_hi)) = self.visible_window.get() {
            if original {
                self.for_each_candidate(
                    WindowRange {
                        key_lo,
                        key_hi,
                        tick_lo,
                        tick_hi,
                    },
                    0,
                    0,
                    |note, key| {
                        if note.start_tick < tick_hi && note.end_tick > tick_lo {
                            out.push(Self::note_preview(&note, key));
                        }
                    },
                );
            } else {
                self.for_each_preview_in_window(key_lo, key_hi, tick_lo, tick_hi, |note, key| {
                    out.push(Self::note_preview(&note, key));
                });
            }
        } else if original {
            out.extend(
                self.originals
                    .iter()
                    .map(|(note, key)| Self::note_preview(note, *key)),
            );
        } else {
            let params = self.params();
            out.extend(self.originals.iter().map(|(note, key)| {
                let after = humanize_preview_note_with_tempo(
                    &self.tempo_map,
                    *note,
                    *key,
                    params,
                    self.seed,
                );
                Self::note_preview(&after, *key)
            }));
        }
        out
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
    let value_w = slider_value_column_width(ui, tokens);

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
    let timing_format = if timing_ticks {
        SliderValueFormat::SignedTicks
    } else {
        SliderValueFormat::SignedMilliseconds
    };
    if slider_row(
        ui,
        tokens,
        timing_label.as_ref(),
        &mut timing_value,
        timing_max,
        timing_format,
        value_w,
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
    let gate_format = if gate_ticks {
        SliderValueFormat::SignedTicks
    } else {
        SliderValueFormat::SignedPercent
    };
    if slider_row(
        ui,
        tokens,
        gate_label.as_ref(),
        &mut gate_value,
        gate_max,
        gate_format,
        value_w,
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
        SliderValueFormat::Signed,
        value_w,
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
    if slider_row(
        ui,
        tokens,
        sync_label.as_ref(),
        &mut sync,
        100,
        SliderValueFormat::Percent,
        value_w,
    ) {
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
        let apply_enabled = task.has_changes && !task.preview_dirty;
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

/// 滑条数值格式：显式区分偏移量的符号、百分比与单位，避免用布尔参数猜单位。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SliderValueFormat {
    /// 无单位的有符号偏移（力度）：`± N`
    Signed,
    /// 有符号百分比（音符长度百分比）：`± N%`
    SignedPercent,
    /// 有符号毫秒（起始时间毫秒）：`± N 毫秒`
    SignedMilliseconds,
    /// 有符号 tick（起始时间/音符长度 tick）：`± N tick`
    SignedTicks,
    /// 无符号百分比（和弦同步度）：`N%`
    Percent,
}

impl SliderValueFormat {
    fn format(self, value: u32) -> String {
        match self {
            Self::Signed => format!("± {value}"),
            Self::SignedPercent => format!("± {value}%"),
            Self::SignedMilliseconds => {
                format!("± {value} {}", t!("dialog.humanize.unit.ms"))
            }
            Self::SignedTicks => format!("± {value} {}", t!("dialog.humanize.unit.tick")),
            Self::Percent => format!("{value}%"),
        }
    }
}

/// 为整个任务面板统一计算数值列宽度，按各滑条最大可能值测量，避免长单位被截断。
fn slider_value_column_width(ui: &egui::Ui, tokens: &Tokens) -> f32 {
    let samples = [
        SliderValueFormat::Signed.format(127),
        SliderValueFormat::Percent.format(100),
        SliderValueFormat::SignedPercent.format(MAX_GATE_PERCENT),
        SliderValueFormat::SignedMilliseconds.format(MAX_TIMING_MS),
        SliderValueFormat::SignedTicks.format(MAX_TIMING_TICKS.max(MAX_GATE_TICKS)),
    ];
    let max_w = samples
        .iter()
        .map(|sample| {
            typography::layout_no_wrap(
                ui.painter(),
                tokens,
                TypeStyle::Label,
                tokens.palette.text,
                sample,
            )
            .size()
            .x
        })
        .fold(0.0f32, f32::max);
    (max_w / tokens.factor + 2.0).max(40.0) * tokens.factor
}

/// 单行滑条：格式由显式枚举给出，数值列等宽右对齐。
fn slider_row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    label: &str,
    value: &mut u32,
    max: u32,
    format: SliderValueFormat,
    value_w: f32,
) -> bool {
    let mut changed = false;
    row_labeled(ui, tokens, label, |ui, tokens| {
        let value_text = format.format(*value);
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

    /// 以预先解析的显式目标启动任务（选区/右键单音符入口共用；默认 HUD 宿主）。
    pub(crate) fn start_humanize_task_with_selection(
        &mut self,
        ctx: &egui::Context,
        selection: yinhe_core::Selection,
        sel_rect: SelRectState,
    ) {
        self.layout.edit_hud.task_host =
            yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud;
        self.start_humanize_task_with_selection_current_host(ctx, selection, sel_rect);
    }

    /// 在调用方已设置的宿主容器上启动类人化任务（侧栏启动页用）。
    pub(crate) fn start_humanize_task_with_selection_current_host(
        &mut self,
        ctx: &egui::Context,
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
        let task = {
            let doc = &self.docs.workspace().documents[idx];
            HumanizeTask::start(doc, ctx.viewport_id(), selection, sel_rect)
        };
        if let Some(task) = task {
            self.install_humanize_task(ctx, task);
        }
    }

    fn install_humanize_task(&mut self, ctx: &egui::Context, task: HumanizeTask) {
        let on_hud = self.layout.edit_hud.task_host
            == yinhe_editor_core::audio_settings::ui_session::PanelContainer::Hud;
        if on_hud {
            self.reveal_edit_hud_for_task();
            self.layout.edit_hud.nav.temp_task_active = true;
        } else {
            self.layout.edit_hud.nav.temp_task_active = false;
        }
        self.cancel_precision_task(ctx);
        let previous = replace_humanize_task(&mut self.layout.edit_hud, task);
        if previous.is_some() {
            self.send_note_previews(&[PreviewReq::Stop]);
        }
        ctx.request_repaint();
    }

    /// 走带开始/停止/恢复时与任务试听互斥：关闭任务试听态并结束 PR 试听会话，
    /// 避免引擎停掉预览后 UI 仍显示试听中，或后续调参把预览叠到走带上。
    pub(crate) fn suspend_humanize_audition_for_transport(&mut self) {
        if let Some(task) = self.layout.edit_hud.humanize_task.as_mut() {
            task.yield_audio_to_other_preview();
        }
        self.send_note_previews(&[PreviewReq::Stop]);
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
        if dirty {
            if let Some(task) = self.layout.edit_hud.humanize_task.as_mut() {
                task.refresh_preview();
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
            if let Some(task) = self.layout.edit_hud.humanize_task.as_mut()
                && task.preview_dirty
            {
                task.refresh_preview();
                true
            } else {
                false
            }
        };
        let transport_active = self.transport_active();
        let (compare_changed, effect, reqs, original_compare) = {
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
                transport_active,
            );
            let reqs = effect
                .play_original
                .map(|original| task.audition_requests(original));
            (compare_changed, effect, reqs, task.original_compare)
        };
        if effect.pause_transport {
            // 走带与试听互斥：先暂停走带再发预览；Pause 会先停掉引擎侧旧预览，
            // 紧随其后的 PreviewNotes 只播放当前任务试听组。
            self.handle_playback(false, true, false);
        }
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
#[path = "humanize_bench.rs"]
mod bench;
#[cfg(test)]
#[path = "humanize_tests.rs"]
mod tests;
