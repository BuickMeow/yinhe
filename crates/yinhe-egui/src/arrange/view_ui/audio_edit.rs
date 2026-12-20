//! AR 音频片段交互：选择、拖动移动、边缘裁剪、淡入淡出手柄、右键菜单。
//!
//! 本模块只产出 [`AudioEditCmd`]（out-param），由 arrange.rs 在 GPU scope
//! 之外用 `Document` 统一应用并生成 undo——与 AM/音符交互同一条路径。
//! 拖拽过程只画 ghost，不改模型；松手才提交命令。
//!
//! 坐标约定：所有 `tick_to_x`/`x_to_tick` 使用视图本地 x（`pos.x - rect.min.x`），
//! 与 view_ui 其它交互一致。

use eframe::egui;
use yinhe_core::{AudioClip, TrackKind};
use yinhe_types::{ArRowLayout, ArrangementView};

use super::super::{ArrangeData, ArrangeEdit};

/// 片段边缘命中区宽度（px）。
const EDGE_W: f32 = 6.0;
/// 淡入淡出手柄尺寸（px）。
const FADE_HANDLE: f32 = 9.0;
/// 拖动 ghost 填充色 alpha。
const GHOST_ALPHA: u8 = 70;

/// 音频片段交互所需的行几何（轨道 AR / 通道 AR 共用）。
///
/// y 均为音乐坐标（未减 scroll_y）；只有「轨道音符行」参与命中，
/// 通道合并行 / 自动化行 / Conductor 行返回 None（音频片段只画在轨道行上）。
pub(crate) trait TrackRowGeom {
    /// 音乐坐标 y 命中的音符行所属轨道。
    fn track_at_music_y(&self, music_y: f32) -> Option<u16>;
    /// 轨道音符行的 (y_top, height)（音乐坐标）。
    fn track_row_yh(&self, track: u16) -> Option<(f32, f32)>;
}

/// 轨道 AR 的行几何适配器。
pub(crate) struct ArTrackGeom<'a> {
    pub layout: &'a ArRowLayout,
    pub lane_height: f32,
}

impl TrackRowGeom for ArTrackGeom<'_> {
    fn track_at_music_y(&self, music_y: f32) -> Option<u16> {
        match self.layout.hit_at_music_y(music_y, self.lane_height) {
            Some(yinhe_types::ArRow::Track(t)) => u16::try_from(t).ok(),
            _ => None,
        }
    }

    fn track_row_yh(&self, track: u16) -> Option<(f32, f32)> {
        let t = track as usize;
        (t < self.layout.total_rows()).then(|| {
            (
                self.layout.track_y(t, self.lane_height),
                self.layout.track_height(t, self.lane_height),
            )
        })
    }
}

/// 音频片段编辑命令（arrange.rs 应用 + undo）。
#[derive(Clone, Debug)]
pub(crate) enum AudioEditCmd {
    /// 时间平移（秒）。
    Move {
        track: usize,
        ids: Vec<u32>,
        delta_seconds: f64,
    },
    /// 裁剪左边缘到指定时刻（秒）。
    TrimStart {
        track: usize,
        id: u32,
        new_start_seconds: f64,
    },
    /// 裁剪右边缘到指定时刻（秒）。
    TrimEnd {
        track: usize,
        id: u32,
        new_end_seconds: f64,
    },
    /// 设置淡入/淡出（秒）。
    SetFades {
        track: usize,
        id: u32,
        fade_in_seconds: f64,
        fade_out_seconds: f64,
    },
    /// 在指定时刻（秒）分割。
    Split {
        track: usize,
        id: u32,
        at_seconds: f64,
    },
    /// 复制并平移（秒）。
    Duplicate {
        track: usize,
        ids: Vec<u32>,
        delta_seconds: f64,
    },
    /// 删除。
    Delete { track: usize, ids: Vec<u32> },
    /// 反向。
    Reverse { track: usize, ids: Vec<u32> },
    /// 按素材峰值归一化到 0 dB。
    Normalize { track: usize, id: u32 },
    /// 增益增减（dB）。
    GainDelta {
        track: usize,
        id: u32,
        delta_db: f32,
    },
    /// 重置增益为 1.0。
    GainReset { track: usize, id: u32 },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DragMode {
    Move,
    TrimStart,
    TrimEnd,
    FadeIn,
    FadeOut,
}

#[derive(Clone)]
struct DragState {
    track: usize,
    id: u32,
    mode: DragMode,
    start_clip: AudioClip,
    alt_copy: bool,
}

/// 命中区域。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum HitZone {
    Body,
    LeftEdge,
    RightEdge,
    FadeInHandle,
    FadeOutHandle,
}

fn drag_id() -> egui::Id {
    egui::Id::unique("arr_audio_clip_drag")
}

/// 处理一帧音频片段交互。返回 true = 本帧音频交互消费了指针事件
/// （调用方应跳过 AR 框选处理）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn frame(
    ui: &egui::Ui,
    rect: egui::Rect,
    music_rect: egui::Rect,
    view: &ArrangementView,
    geom: &dyn TrackRowGeom,
    data: &ArrangeData<'_>,
    edit: &mut ArrangeEdit<'_>,
) -> bool {
    // ── 拖动中：画 ghost / 松手提交 ──
    if let Some(state) = ui.data(|d| d.get_temp::<DragState>(drag_id())) {
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let down = ui.input(|i| i.pointer.primary_down());
        if down {
            if let Some(pos) = pointer {
                draw_drag_ghost(ui, rect, view, geom, data, &state, pos);
            }
            return true;
        }
        // 松手：按模式生成命令（需要指针最终位置）。
        if let Some(pos) = pointer
            && let Some(cmd) = finish_drag(&state, pos, rect, view, data)
        {
            edit.audio_commands.push(cmd);
        }
        ui.data_mut(|d| d.remove::<DragState>(drag_id()));
        return true;
    }

    // ── 右键菜单（不消费左键）──
    // 命中上下文只在右键时捕获；弹层打开期间即使指针离开片段也要继续绘制，
    // 否则菜单会因命中条件不再成立而闪退。
    let menu_ctx_id = ui.scope_id().with("arr_audio_menu_ctx");
    let hover_pos = ui.input(|i| i.pointer.hover_pos());
    let hover_hit = hover_pos
        .filter(|pos| music_rect.contains(*pos))
        .and_then(|pos| hit_test(view, geom, data, pos, rect).map(|hit| (pos, hit)));
    if let Some((pos, (track, clip))) = hover_hit.as_ref() {
        let pos = *pos;
        let track = *track;
        crate::widgets::hint::set(ui.ctx(), rust_i18n::t!("hint.arrange.audio_clip"));
        let secondary = ui.input(|i| i.pointer.secondary_clicked());
        if secondary && !crate::view_interaction::overlay_at(ui.ctx(), pos) {
            let selected_ids = selected_ids_for(edit, track, clip.id);
            let split_at =
                pointer_seconds(pos.x - rect.min.x, view, data).max(clip.start_seconds + 0.001);
            let can_split = split_at < clip.end_seconds() - 0.001;
            let duplicate_target = edit
                .cursor_tick
                .map(|t| data.tempo_map.tick_to_seconds(t.max(0.0) as u64))
                .unwrap_or(clip.start_seconds + clip.duration_seconds);
            let ctx = AudioMenuCtx {
                doc: crate::context_menu_target::active_doc_identity(ui.ctx()),
                track: track as u16,
                clip_id: clip.id,
                split_at,
                can_split,
                duplicate_delta: duplicate_target - clip.start_seconds,
                selected_ids,
            };
            ui.data_mut(|d| d.insert_temp(menu_ctx_id, ctx));
        }
    }
    let audio_ctx = ui.data(|d| d.get_temp::<AudioMenuCtx>(menu_ctx_id));
    if let Some(ctx) = audio_ctx {
        let resp_id = egui::Id::unique(("arr_audio_ctx", ctx.track, ctx.clip_id));
        let popup_open = egui::Popup::is_id_open(ui.ctx(), resp_id.with("popup"));
        let hovering_same_clip = hover_hit.as_ref().is_some_and(|(_, (track, clip))| {
            *track == ctx.track as usize && clip.id == ctx.clip_id
        });
        if hovering_same_clip || popup_open {
            let resp = ui.interact(rect, resp_id, egui::Sense::click());
            let command =
                crate::widgets::context_menu::show_for_response(&resp, || build_audio_menu(&ctx));
            if let Some(Some(cmd)) = command {
                let current = crate::context_menu_target::active_doc_identity(ui.ctx());
                if crate::context_menu_target::matches_active_doc(
                    current.doc_id,
                    current.revision,
                    ctx.doc,
                ) {
                    edit.audio_commands.push(cmd);
                }
            }
        } else {
            ui.data_mut(|d| d.remove::<AudioMenuCtx>(menu_ctx_id));
        }
    }

    // ── 左键按下：命中开始拖动 / 空白清除选择 ──
    let pressed = ui.input(|i| i.pointer.primary_pressed());
    if !pressed {
        return false;
    }
    let Some(pos) = ui.input(|i| i.pointer.interact_pos()) else {
        return false;
    };
    if !music_rect.contains(pos) {
        return false;
    }
    let alt_copy = ui.input(|i| i.modifiers.alt);

    if let Some((track, clip)) = hit_test(view, geom, data, pos, rect) {
        let zone = hit_zone(view, geom, data, pos, rect, track, &clip);
        // 选择：命中未选中片段时单选；已选中则保持多选（便于整体拖动）。
        let key = (track as u16, clip.id);
        if !edit.selected_audio_clips.contains(&key) {
            let add = ui.input(|i| i.modifiers.shift);
            if !add {
                edit.selected_audio_clips.clear();
            }
            edit.selected_audio_clips.insert(key);
        }
        let mode = match zone {
            HitZone::Body => DragMode::Move,
            HitZone::LeftEdge => DragMode::TrimStart,
            HitZone::RightEdge => DragMode::TrimEnd,
            HitZone::FadeInHandle => DragMode::FadeIn,
            HitZone::FadeOutHandle => DragMode::FadeOut,
        };
        ui.data_mut(|d| {
            d.insert_temp(
                drag_id(),
                DragState {
                    track,
                    id: clip.id,
                    mode,
                    start_clip: clip,
                    alt_copy,
                },
            )
        });
        true
    } else {
        // 点空白：清除音频选择（不消费，让框选正常开始）。
        edit.selected_audio_clips.clear();
        false
    }
}

#[derive(Clone)]
struct AudioMenuCtx {
    doc: crate::context_menu_target::MenuDocIdentity,
    track: u16,
    clip_id: u32,
    split_at: f64,
    can_split: bool,
    duplicate_delta: f64,
    selected_ids: Vec<u32>,
}

fn build_audio_menu(
    ctx: &AudioMenuCtx,
) -> crate::widgets::context_menu::Menu<Option<AudioEditCmd>> {
    use crate::widgets::context_menu::{Menu, MenuItem};
    let track = ctx.track as usize;
    let id = ctx.clip_id;
    let ids = &ctx.selected_ids;
    let mut menu = Menu::new();
    menu.item(
        MenuItem::new(
            rust_i18n::t!("arrange.audio_split"),
            ctx.can_split.then_some(AudioEditCmd::Split {
                track,
                id,
                at_seconds: ctx.split_at,
            }),
        )
        .action_id(yinhe_editor_core::shortcuts::ACTION_AUDIO_SPLIT)
        .enabled(ctx.can_split),
    );
    menu.item(
        MenuItem::new(
            rust_i18n::t!("arrange.audio_duplicate"),
            Some(AudioEditCmd::Duplicate {
                track,
                ids: ids.clone(),
                delta_seconds: ctx.duplicate_delta,
            }),
        )
        .action_id(yinhe_editor_core::shortcuts::ACTION_AUDIO_DUPLICATE),
    );
    menu.item(
        MenuItem::new(
            rust_i18n::t!("arrange.audio_reverse"),
            Some(AudioEditCmd::Reverse {
                track,
                ids: ids.clone(),
            }),
        )
        .action_id(yinhe_editor_core::shortcuts::ACTION_AUDIO_REVERSE),
    );
    menu.item(
        MenuItem::new(
            rust_i18n::t!("arrange.audio_normalize"),
            Some(AudioEditCmd::Normalize { track, id }),
        )
        .action_id(yinhe_editor_core::shortcuts::ACTION_AUDIO_NORMALIZE),
    );
    menu.separator();
    menu.item(
        MenuItem::new(
            rust_i18n::t!("arrange.audio_gain_up"),
            Some(AudioEditCmd::GainDelta {
                track,
                id,
                delta_db: 3.0,
            }),
        )
        .action_id(yinhe_editor_core::shortcuts::ACTION_AUDIO_GAIN_UP),
    );
    menu.item(
        MenuItem::new(
            rust_i18n::t!("arrange.audio_gain_down"),
            Some(AudioEditCmd::GainDelta {
                track,
                id,
                delta_db: -3.0,
            }),
        )
        .action_id(yinhe_editor_core::shortcuts::ACTION_AUDIO_GAIN_DOWN),
    );
    menu.item(
        MenuItem::new(
            rust_i18n::t!("arrange.audio_gain_reset"),
            Some(AudioEditCmd::GainReset { track, id }),
        )
        .action_id(yinhe_editor_core::shortcuts::ACTION_AUDIO_GAIN_RESET),
    );
    menu.separator();
    menu.item(
        MenuItem::new(
            rust_i18n::t!("arrange.audio_delete"),
            Some(AudioEditCmd::Delete {
                track,
                ids: ids.clone(),
            }),
        )
        .action_id(yinhe_editor_core::shortcuts::ACTION_AUDIO_DELETE),
    );
    menu
}

/// 已选片段 id 列表（命中片段不在选中集时只返回它自己）。
fn selected_ids_for(edit: &ArrangeEdit<'_>, track: usize, hit_id: u32) -> Vec<u32> {
    let ids: Vec<u32> = edit
        .selected_audio_clips
        .iter()
        .filter(|(t, _)| *t as usize == track)
        .map(|(_, id)| *id)
        .collect();
    if ids.is_empty() { vec![hit_id] } else { ids }
}

/// 拖动松手：把 ghost 位置换算成命令。
fn finish_drag(
    state: &DragState,
    pos: egui::Pos2,
    rect: egui::Rect,
    view: &ArrangementView,
    data: &ArrangeData<'_>,
) -> Option<AudioEditCmd> {
    let c = &state.start_clip;
    match state.mode {
        DragMode::Move => {
            let delta = pointer_seconds(pos.x - rect.min.x, view, data) - c.start_seconds;
            if delta.abs() < 1e-9 {
                return None;
            }
            if state.alt_copy {
                Some(AudioEditCmd::Duplicate {
                    track: state.track,
                    ids: vec![state.id],
                    delta_seconds: delta,
                })
            } else {
                Some(AudioEditCmd::Move {
                    track: state.track,
                    ids: vec![state.id],
                    delta_seconds: delta,
                })
            }
        }
        DragMode::TrimStart => Some(AudioEditCmd::TrimStart {
            track: state.track,
            id: state.id,
            new_start_seconds: pointer_seconds(pos.x - rect.min.x, view, data),
        }),
        DragMode::TrimEnd => Some(AudioEditCmd::TrimEnd {
            track: state.track,
            id: state.id,
            new_end_seconds: pointer_seconds(pos.x - rect.min.x, view, data),
        }),
        DragMode::FadeIn | DragMode::FadeOut => {
            let (fi, fo) = fade_from_pointer(state, pos, rect, view, data)?;
            Some(AudioEditCmd::SetFades {
                track: state.track,
                id: state.id,
                fade_in_seconds: fi,
                fade_out_seconds: fo,
            })
        }
    }
}

/// 视图本地 x → 时间线秒（吸附网格）。
fn pointer_seconds(local_x: f32, view: &ArrangementView, data: &ArrangeData<'_>) -> f64 {
    let tick = view.x_to_tick(local_x).max(0.0);
    let snapped =
        crate::view_interaction::snap_tick(tick, data.quantize, data.ppq, data.bar_line_data);
    data.tempo_map.tick_to_seconds(snapped.max(0.0) as u64)
}

/// 淡入/淡出拖动：返回新的 (fade_in, fade_out)。
fn fade_from_pointer(
    state: &DragState,
    pos: egui::Pos2,
    rect: egui::Rect,
    view: &ArrangementView,
    data: &ArrangeData<'_>,
) -> Option<(f64, f64)> {
    let c = &state.start_clip;
    let local_x = pos.x - rect.min.x;
    let x0 = view.tick_to_x(data.tempo_map.tick_at_time(c.start_seconds.max(0.0)));
    let x1 = view.tick_to_x(data.tempo_map.tick_at_time(c.end_seconds().max(0.0)));
    let width = (x1 - x0).max(1.0);
    match state.mode {
        DragMode::FadeIn => {
            let frac = ((local_x - x0) / width).clamp(0.0, 1.0) as f64;
            Some((frac * c.duration_seconds, c.fade_out_seconds))
        }
        DragMode::FadeOut => {
            let frac = ((x1 - local_x) / width).clamp(0.0, 1.0) as f64;
            Some((c.fade_in_seconds, frac * c.duration_seconds))
        }
        _ => None,
    }
}

/// 画拖动 ghost（目标位置轮廓 + 淡入淡出示意）。
fn draw_drag_ghost(
    ui: &egui::Ui,
    rect: egui::Rect,
    view: &ArrangementView,
    geom: &dyn TrackRowGeom,
    data: &ArrangeData<'_>,
    state: &DragState,
    pos: egui::Pos2,
) {
    let painter = ui.painter();
    let scroll_y = view.base.scroll_y;
    let c = &state.start_clip;
    let Some((geom_y, geom_h)) = geom.track_row_yh(state.track as u16) else {
        return;
    };
    let y_top = rect.min.y + geom_y - scroll_y;
    let h = geom_h;
    let track_color = data
        .track_colors
        .get(state.track)
        .copied()
        .unwrap_or(yinhe_core::DEFAULT_TRACK_COLOR);
    let color = egui::Color32::from_rgba_unmultiplied(
        (track_color[0].clamp(0.0, 1.0) * 255.0) as u8,
        (track_color[1].clamp(0.0, 1.0) * 255.0) as u8,
        (track_color[2].clamp(0.0, 1.0) * 255.0) as u8,
        GHOST_ALPHA,
    );
    let stroke = egui::Stroke::new(1.5, crate::theme::contrast_fg());
    let local_x = pos.x - rect.min.x;
    let x0 = view.tick_to_x(data.tempo_map.tick_at_time(c.start_seconds.max(0.0)));
    let x1 = view.tick_to_x(data.tempo_map.tick_at_time(c.end_seconds().max(0.0)));

    match state.mode {
        DragMode::Move => {
            let delta = pointer_seconds(local_x, view, data) - c.start_seconds;
            let new_start = (c.start_seconds + delta).max(0.0);
            let new_end = new_start + c.duration_seconds;
            let nx0 = view.tick_to_x(data.tempo_map.tick_at_time(new_start));
            let nx1 = view.tick_to_x(data.tempo_map.tick_at_time(new_end));
            let r = egui::Rect::from_min_max(
                egui::pos2(rect.min.x + nx0, y_top + 1.0),
                egui::pos2(rect.min.x + nx1.max(nx0 + 2.0), y_top + h - 1.0),
            );
            painter.rect_filled(r, 2.0, color);
            painter.rect_stroke(r, 2.0, stroke, egui::StrokeKind::Inside);
        }
        DragMode::TrimStart => {
            let new_start = pointer_seconds(local_x, view, data)
                .clamp(c.start_seconds - c.offset_seconds, c.end_seconds() - 0.001);
            let x = rect.min.x + view.tick_to_x(data.tempo_map.tick_at_time(new_start.max(0.0)));
            painter.line_segment([egui::pos2(x, y_top), egui::pos2(x, y_top + h)], stroke);
        }
        DragMode::TrimEnd => {
            let new_end = pointer_seconds(local_x, view, data).max(c.start_seconds + 0.001);
            let x = rect.min.x + view.tick_to_x(data.tempo_map.tick_at_time(new_end.max(0.0)));
            painter.line_segment([egui::pos2(x, y_top), egui::pos2(x, y_top + h)], stroke);
        }
        DragMode::FadeIn | DragMode::FadeOut => {
            if let Some((fi, fo)) = fade_from_pointer(state, pos, rect, view, data) {
                let w = (x1 - x0).max(1.0);
                if fi > 0.0 {
                    let fx = rect.min.x + x0 + (fi / c.duration_seconds) as f32 * w;
                    painter.line_segment(
                        [
                            egui::pos2(rect.min.x + x0, y_top + h),
                            egui::pos2(fx, y_top),
                        ],
                        stroke,
                    );
                }
                if fo > 0.0 {
                    let fx = rect.min.x + x1 - (fo / c.duration_seconds) as f32 * w;
                    painter.line_segment(
                        [
                            egui::pos2(fx, y_top),
                            egui::pos2(rect.min.x + x1, y_top + h),
                        ],
                        stroke,
                    );
                }
            }
        }
    }
}

/// 命中测试：返回 (轨道索引, 片段克隆)。
pub(crate) fn hit_test(
    view: &ArrangementView,
    geom: &dyn TrackRowGeom,
    data: &ArrangeData<'_>,
    pos: egui::Pos2,
    rect: egui::Rect,
) -> Option<(usize, AudioClip)> {
    let scroll_y = view.base.scroll_y;
    let my = pos.y - rect.min.y + scroll_y;
    let track = geom.track_at_music_y(my)? as usize;
    let track_data = data.tracks.get(track)?;
    if track_data.kind != TrackKind::Audio {
        return None;
    }
    let (gy, gh) = geom.track_row_yh(track as u16)?;
    let y_top = rect.min.y + gy - scroll_y;
    let h = gh;
    if pos.y < y_top || pos.y > y_top + h {
        return None;
    }
    let local_x = pos.x - rect.min.x;
    for clip in &track_data.audio_clips {
        let x0 = view.tick_to_x(data.tempo_map.tick_at_time(clip.start_seconds.max(0.0)));
        let x1 = view.tick_to_x(data.tempo_map.tick_at_time(clip.end_seconds().max(0.0)));
        if local_x >= x0 - EDGE_W && local_x <= x1 + EDGE_W {
            return Some((track, clip.clone()));
        }
    }
    None
}

/// 细分命中区（边缘/淡入淡出手柄/主体）。
fn hit_zone(
    view: &ArrangementView,
    geom: &dyn TrackRowGeom,
    data: &ArrangeData<'_>,
    pos: egui::Pos2,
    rect: egui::Rect,
    track: usize,
    clip: &AudioClip,
) -> HitZone {
    let local_x = pos.x - rect.min.x;
    let x0 = view.tick_to_x(data.tempo_map.tick_at_time(clip.start_seconds.max(0.0)));
    let x1 = view.tick_to_x(data.tempo_map.tick_at_time(clip.end_seconds().max(0.0)));
    // 上角手柄优先（淡入/淡出）。
    let y_top = geom
        .track_row_yh(track as u16)
        .map(|(gy, _)| rect.min.y + gy - view.base.scroll_y)
        .unwrap_or(0.0);
    if pos.y < y_top + FADE_HANDLE + 2.0 {
        if (local_x - x0).abs() <= FADE_HANDLE {
            return HitZone::FadeInHandle;
        }
        if (local_x - x1).abs() <= FADE_HANDLE {
            return HitZone::FadeOutHandle;
        }
    }
    if (local_x - x0).abs() <= EDGE_W {
        HitZone::LeftEdge
    } else if (local_x - x1).abs() <= EDGE_W {
        HitZone::RightEdge
    } else {
        HitZone::Body
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_editor_core::quantize::QuantizePreset;

    fn test_view() -> ArrangementView {
        ArrangementView::with_base(yinhe_types::TimelineViewBase {
            pixels_per_tick: 1.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
            left_panel_width: 0.0,
            dirty: false,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        })
    }

    fn clip(id: u32, start_seconds: f64, duration_seconds: f64) -> AudioClip {
        AudioClip {
            id,
            source: "src".into(),
            start_seconds,
            offset_seconds: 0.0,
            duration_seconds,
            gain: 1.0,
            fade_in_seconds: 0.0,
            fade_out_seconds: 0.3,
            reversed: false,
            start_beat: None,
            warp: None,
        }
    }

    fn audio_track(clips: Vec<AudioClip>) -> yinhe_core::TrackData {
        let mut t = yinhe_core::TrackData::new(0, 0);
        t.kind = TrackKind::Audio;
        t.audio_clips = clips;
        t
    }

    fn drag_state(mode: DragMode, start_clip: AudioClip) -> DragState {
        DragState {
            track: 0,
            id: start_clip.id,
            mode,
            start_clip,
            alt_copy: false,
        }
    }

    /// 持有 ArrangeData 的全部借用数据，供纯函数测试构造只读视图。
    struct Harness {
        tracks: Vec<std::sync::Arc<yinhe_core::TrackData>>,
        visible: Vec<bool>,
        colors: Vec<[f32; 4]>,
        tempo_lane: yinhe_types::AutomationLane,
        tempo_map: yinhe_core::TempoMap,
        library: crate::app::audio_library::AudioLibrary,
    }

    impl Harness {
        fn new(tracks: Vec<yinhe_core::TrackData>) -> Self {
            let tracks: Vec<_> = tracks.into_iter().map(std::sync::Arc::new).collect();
            let visible = tracks.iter().map(|_| true).collect();
            let colors = tracks.iter().map(|t| t.color).collect();
            Self {
                tracks,
                visible,
                colors,
                tempo_lane: yinhe_types::AutomationLane {
                    target: yinhe_types::AutomationTarget::CC { controller: 1 },
                    track: 0,
                    events: Vec::new(),
                },
                tempo_map: yinhe_core::TempoMap::default(),
                library: crate::app::audio_library::AudioLibrary::new(),
            }
        }

        fn data(&self) -> ArrangeData<'_> {
            ArrangeData {
                midi: None,
                track_visible: &self.visible,
                track_colors: &self.colors,
                track_info: &[],
                quantize: QuantizePreset::Fraction(1, 4),
                ppq: 480,
                bar_line_data: None,
                total_ticks: 100_000.0,
                num_tracks: self.tracks.len(),
                tracks: &self.tracks,
                tempo_lane: &self.tempo_lane,
                track_mixer_lanes: &[],
                conductor_track_idx: None,
                tempo_map: &self.tempo_map,
                audio_library: &self.library,
                audio_sources: &[],
                clip_enabled: true,
            }
        }
    }

    fn frame() -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(4000.0, 300.0))
    }

    /// 淡入/淡出拖动：指针在片段宽度上的比例 → 时长；另一侧保持原值；越界 clamp。
    #[test]
    fn fade_from_pointer_maps_position_to_fraction_and_clamps() {
        let h = Harness::new(vec![audio_track(vec![clip(7, 1.0, 2.0)])]);
        let view = test_view();
        let data = h.data();
        let rect = frame();
        let c = clip(7, 1.0, 2.0);
        let x0 = view.tick_to_x(data.tempo_map.tick_at_time(c.start_seconds));
        let x1 = view.tick_to_x(data.tempo_map.tick_at_time(c.end_seconds()));
        let width = x1 - x0;

        // 淡入拖到宽度中点 → fade_in = 50% × 2s = 1.0，fade_out 保持 0.3。
        let state = drag_state(DragMode::FadeIn, c.clone());
        let (fi, fo) = fade_from_pointer(
            &state,
            egui::pos2(x0 + width * 0.5, 10.0),
            rect,
            &view,
            &data,
        )
        .expect("FadeIn 应返回新淡入淡出");
        assert!((fi - 1.0).abs() < 1e-6, "淡入应为 1.0s，实际 {fi}");
        assert!((fo - 0.3).abs() < 1e-6, "淡出应保持原值 0.3s，实际 {fo}");

        // 淡出拖到右侧 1/4 → fade_out = 25% × 2s = 0.5，fade_in 保持 0。
        let state = DragState {
            mode: DragMode::FadeOut,
            ..state
        };
        let (fi, fo) = fade_from_pointer(
            &state,
            egui::pos2(x1 - width * 0.25, 10.0),
            rect,
            &view,
            &data,
        )
        .expect("FadeOut 应返回新淡入淡出");
        assert!((fo - 0.5).abs() < 1e-6, "淡出应为 0.5s，实际 {fo}");
        assert_eq!(fi, 0.0, "淡入应保持原值 0");

        // 指针在片段左侧越界 → frac clamp 到 0。
        let (fi, _) = fade_from_pointer(&state, egui::pos2(x0 - 100.0, 10.0), rect, &view, &data)
            .expect("越界仍应返回（clamp）");
        assert_eq!(fi, 0.0, "越界应 clamp 到 0");
    }

    /// 松手换算：Move 产生位移命令，Alt 变 Duplicate，零位移不产生命令。
    #[test]
    fn finish_drag_move_emits_delta_and_alt_duplicates() {
        let h = Harness::new(vec![audio_track(vec![clip(7, 1.0, 2.0)])]);
        let view = test_view();
        let data = h.data();
        let rect = frame();
        let c = clip(7, 1.0, 2.0);
        let state = drag_state(DragMode::Move, c.clone());
        // 指针落在时间线 2.0s（吸附后），相对起点 1.0s 位移 1.0s。
        let pos = egui::pos2(view.tick_to_x(data.tempo_map.tick_at_time(2.0)), 10.0);

        match finish_drag(&state, pos, rect, &view, &data) {
            Some(AudioEditCmd::Move {
                track,
                ids,
                delta_seconds,
            }) => {
                assert_eq!(track, 0);
                assert_eq!(ids, vec![7]);
                assert!(
                    (delta_seconds - 1.0).abs() < 1e-9,
                    "位移应为 1.0s（2.0 - 1.0），实际 {delta_seconds}"
                );
            }
            other => panic!("应产生 Move 命令，实际 {other:?}"),
        }

        let alt = DragState {
            alt_copy: true,
            ..state.clone()
        };
        match finish_drag(&alt, pos, rect, &view, &data) {
            Some(AudioEditCmd::Duplicate { delta_seconds, .. }) => {
                assert!((delta_seconds - 1.0).abs() < 1e-9);
            }
            other => panic!("Alt 拖动应产生 Duplicate 命令，实际 {other:?}"),
        }

        // 指针仍在起点（1.0s）→ 零位移，不产生命令。
        let pos0 = egui::pos2(view.tick_to_x(data.tempo_map.tick_at_time(1.0)), 10.0);
        assert!(
            finish_drag(&state, pos0, rect, &view, &data).is_none(),
            "零位移不应产生命令"
        );
    }

    /// 命中分区：上角淡入/淡出手柄优先于左右边缘，其余为片段主体。
    #[test]
    fn hit_zone_prioritizes_fade_handles_over_edges() {
        let h = Harness::new(vec![audio_track(vec![clip(7, 1.0, 2.0)])]);
        let view = test_view();
        let data = h.data();
        let layout = ArRowLayout::new([0]);
        let geom = ArTrackGeom {
            layout: &layout,
            lane_height: view.lane_height(),
        };
        let rect = frame();
        let c = clip(7, 1.0, 2.0);
        let x0 = view.tick_to_x(data.tempo_map.tick_at_time(1.0));
        let x1 = view.tick_to_x(data.tempo_map.tick_at_time(3.0));

        assert_eq!(
            hit_zone(&view, &geom, &data, egui::pos2(x0 + 2.0, 5.0), rect, 0, &c),
            HitZone::FadeInHandle,
            "上角左端为淡入手柄"
        );
        assert_eq!(
            hit_zone(&view, &geom, &data, egui::pos2(x1 - 2.0, 5.0), rect, 0, &c),
            HitZone::FadeOutHandle,
            "上角右端为淡出手柄"
        );
        assert_eq!(
            hit_zone(&view, &geom, &data, egui::pos2(x0 + 2.0, 20.0), rect, 0, &c),
            HitZone::LeftEdge,
            "行中部的左端为左边缘"
        );
        assert_eq!(
            hit_zone(&view, &geom, &data, egui::pos2(x1 - 2.0, 20.0), rect, 0, &c),
            HitZone::RightEdge,
            "行中部的右端为右边缘"
        );
        assert_eq!(
            hit_zone(
                &view,
                &geom,
                &data,
                egui::pos2((x0 + x1) * 0.5, 20.0),
                rect,
                0,
                &c
            ),
            HitZone::Body,
            "中间区域为主体"
        );
    }

    /// 命中测试只认音频轨：MIDI 轨即使挂着片段数据也不参与命中。
    #[test]
    fn hit_test_only_returns_audio_tracks() {
        let mut midi = yinhe_core::TrackData::new(0, 0);
        midi.audio_clips = vec![clip(9, 1.0, 2.0)];
        let h = Harness::new(vec![audio_track(vec![clip(7, 1.0, 2.0)]), midi]);
        let view = test_view();
        let data = h.data();
        let layout = ArRowLayout::new([0, 0]);
        let geom = ArTrackGeom {
            layout: &layout,
            lane_height: view.lane_height(),
        };
        let rect = frame();
        let x = view.tick_to_x(data.tempo_map.tick_at_time(1.0)) + 10.0;

        let (track, hit) =
            hit_test(&view, &geom, &data, egui::pos2(x, 20.0), rect).expect("音频轨上的片段应命中");
        assert_eq!(track, 0);
        assert_eq!(hit.id, 7);

        assert!(
            hit_test(&view, &geom, &data, egui::pos2(x, 60.0), rect).is_none(),
            "MIDI 轨不参与音频命中"
        );
    }
}
