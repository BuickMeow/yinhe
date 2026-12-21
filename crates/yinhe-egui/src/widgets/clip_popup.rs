//! AR MIDI Clip / 音频片段右键编辑弹层：属性字段 + 原有专用菜单。
//!
//! 与音符/锚点/事件弹层共用 `object_popup::show_shell`；字段提交直接产生
//! 一条 undo，底部原菜单动作交给 App 层原有命令通道落地。

use eframe::egui;
use rust_i18n::t;

use yinhe_core::AudioClip;
use yinhe_editor_core::document::Document;

use crate::arrange::context_menu::{MidiClipMenuCtx, TimelineMenuAction, build_midi_clip};
use crate::arrange::view_ui::AudioEditCmd;
use crate::arrange::view_ui::audio_edit::{AudioMenuCtx, build_audio_menu};
use crate::context_menu_target::MenuDocIdentity;

#[derive(Clone, Debug)]
pub(crate) enum ClipPopupKind {
    Midi {
        track: u16,
        clip_id: u32,
        tick: f64,
    },
    Audio {
        track: u16,
        clip_id: u32,
        split_at: f64,
        can_split: bool,
        duplicate_delta: f64,
        selected_ids: Vec<u32>,
    },
}

#[derive(Clone)]
pub(crate) struct ClipPopupRequest {
    pub doc_id: u64,
    pub pos: egui::Pos2,
    pub opened_frame: u64,
    pub kind: ClipPopupKind,
    pub inputs: [String; 5],
    pub initialized: bool,
}

#[derive(Default)]
pub(crate) struct ClipPopupOutcome {
    pub audio_changed: bool,
    pub timeline_action: Option<TimelineMenuAction>,
    pub audio_command: Option<AudioEditCmd>,
}

impl ClipPopupRequest {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn midi(doc_id: u64, pos: egui::Pos2, track: u16, clip_id: u32, tick: f64) -> Self {
        Self {
            doc_id,
            pos,
            opened_frame: 0,
            kind: ClipPopupKind::Midi {
                track,
                clip_id,
                tick,
            },
            inputs: Default::default(),
            initialized: false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn audio(
        doc_id: u64,
        pos: egui::Pos2,
        track: u16,
        clip_id: u32,
        split_at: f64,
        can_split: bool,
        duplicate_delta: f64,
        selected_ids: Vec<u32>,
    ) -> Self {
        Self {
            doc_id,
            pos,
            opened_frame: 0,
            kind: ClipPopupKind::Audio {
                track,
                clip_id,
                split_at,
                can_split,
                duplicate_delta,
                selected_ids,
            },
            inputs: Default::default(),
            initialized: false,
        }
    }
}

fn request_id() -> egui::Id {
    egui::Id::unique("yinhe_clip_edit_popup")
}

pub(crate) fn request(ctx: &egui::Context, mut req: ClipPopupRequest) {
    req.opened_frame = ctx.cumulative_frame_nr();
    ctx.data_mut(|d| d.insert_temp(request_id(), req));
}

fn field_row(ui: &mut egui::Ui, label: &str, field_w: f32, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [
                crate::scaling::scaled_font(ui.ctx(), 78.0),
                crate::widgets::control::h(ui.ctx()),
            ],
            egui::Label::new(label),
        );
        add(ui);
        let _ = field_w;
    });
}

fn text_field(ui: &mut egui::Ui, field: &mut String, width: f32) -> bool {
    let resp = ui.add(egui::TextEdit::singleline(field).desired_width(width));
    resp.lost_focus() || (resp.has_focus() && ui.input(|inp| inp.key_pressed(egui::Key::Enter)))
}

fn midi_clip(doc: &Document, track: u16, clip_id: u32) -> Option<&yinhe_core::Clip> {
    doc.data
        .model
        .tracks
        .get(track as usize)?
        .clips
        .iter()
        .find(|c| c.id == clip_id)
}

fn audio_clip(doc: &Document, track: u16, clip_id: u32) -> Option<&AudioClip> {
    doc.data
        .model
        .tracks
        .get(track as usize)?
        .audio_clips
        .iter()
        .find(|c| c.id == clip_id)
}

fn gain_db(gain: f32) -> f64 {
    20.0 * f64::from(gain.max(1e-6)).log10()
}

fn apply_audio_fields(
    doc: &mut Document,
    track: u16,
    clip_id: u32,
    req: &ClipPopupRequest,
) -> bool {
    let Some(old) = audio_clip(doc, track, clip_id).cloned() else {
        return false;
    };
    let parse = |idx: usize| req.inputs[idx].trim().parse::<f64>().ok();
    let Some(start) = parse(0) else { return false };
    let Some(end) = parse(1) else { return false };
    let Some(gdb) = parse(2) else { return false };
    let Some(fi) = parse(3) else { return false };
    let Some(fo) = parse(4) else { return false };
    if !start.is_finite()
        || !end.is_finite()
        || !gdb.is_finite()
        || !fi.is_finite()
        || !fo.is_finite()
        || start < 0.0
        || end <= start
    {
        return false;
    }
    let before = doc.capture_snapshot();
    let mut actions = Vec::new();
    let delta = start - old.start_seconds;
    if delta.abs() > 1e-9
        && let Some(action) = doc.move_audio_clips(track as usize, &[clip_id], delta)
    {
        actions.push(action);
    }
    if (end - old.end_seconds()).abs() > 1e-9
        && let Some(action) = doc.trim_audio_clip_end(track as usize, clip_id, end)
    {
        actions.push(action);
    }
    let gain = 10f64.powf(gdb / 20.0) as f32;
    let params_changed = (gain - old.gain).abs() > 1e-6
        || (fi - old.fade_in_seconds).abs() > 1e-9
        || (fo - old.fade_out_seconds).abs() > 1e-9;
    if params_changed
        && let Some(action) = doc.set_audio_clip_params(track as usize, clip_id, gain, fi, fo)
    {
        actions.push(action);
    }
    if actions.is_empty() {
        return false;
    }
    let undo = if actions.len() == 1 {
        actions.into_iter().next()
    } else {
        Some(yinhe_editor_core::history::UndoAction::Composite(actions))
    };
    if let Some(undo) = undo {
        doc.push_undo(undo, &t!("undo.edit_audio"), before);
        doc.data.bump_revision();
        true
    } else {
        false
    }
}

pub(crate) fn show(ctx: &egui::Context, doc: &mut Document) -> ClipPopupOutcome {
    let mut outcome = ClipPopupOutcome::default();
    let Some(mut req) = ctx.data(|d| d.get_temp::<ClipPopupRequest>(request_id())) else {
        return outcome;
    };
    if req.doc_id != doc.doc_id {
        ctx.data_mut(|d| d.remove::<ClipPopupRequest>(request_id()));
        return outcome;
    }
    match &req.kind {
        ClipPopupKind::Midi { track, clip_id, .. } => {
            if midi_clip(doc, *track, *clip_id).is_none() {
                ctx.data_mut(|d| d.remove::<ClipPopupRequest>(request_id()));
                return outcome;
            }
        }
        ClipPopupKind::Audio { track, clip_id, .. } => {
            if audio_clip(doc, *track, *clip_id).is_none() {
                ctx.data_mut(|d| d.remove::<ClipPopupRequest>(request_id()));
                return outcome;
            }
        }
    }
    if !req.initialized {
        match &req.kind {
            ClipPopupKind::Midi { track, clip_id, .. } => {
                if let Some(c) = midi_clip(doc, *track, *clip_id) {
                    req.inputs = [
                        c.start_tick.to_string(),
                        c.end_tick.to_string(),
                        String::new(),
                        String::new(),
                        String::new(),
                    ];
                }
            }
            ClipPopupKind::Audio { track, clip_id, .. } => {
                if let Some(c) = audio_clip(doc, *track, *clip_id) {
                    req.inputs = [
                        format!("{:.3}", c.start_seconds),
                        format!("{:.3}", c.end_seconds()),
                        format!("{:.2}", gain_db(c.gain)),
                        format!("{:.3}", c.fade_in_seconds),
                        format!("{:.3}", c.fade_out_seconds),
                    ];
                }
            }
        }
        req.initialized = true;
    }

    let label_w = crate::scaling::scaled_font(ctx, 78.0);
    let field_w = crate::scaling::scaled_font(ctx, 112.0);
    let width = label_w + field_w + crate::scaling::scaled_font(ctx, 48.0);
    let mut changed = false;
    let mut action: Option<TimelineMenuAction> = None;
    let mut audio_cmd: Option<AudioEditCmd> = None;
    let close = crate::widgets::object_popup::show_shell(
        ctx,
        egui::Id::unique("yinhe_clip_edit_popup_area"),
        req.pos,
        req.opened_frame,
        width,
        |ui| {
            let body_top = ui.cursor().min.y;
            match &req.kind {
                ClipPopupKind::Midi {
                    track,
                    clip_id,
                    tick,
                } => {
                    ui.label(
                        egui::RichText::new(format!("Clip #{}", *clip_id))
                            .color(crate::theme::text_secondary()),
                    );
                    ui.add_space(crate::scaling::scaled_font(ui.ctx(), 4.0));
                    let mut submits = [false, false];
                    field_row(
                        ui,
                        t!("event_browser.header.tick").as_ref(),
                        field_w,
                        |ui| {
                            submits[0] = text_field(ui, &mut req.inputs[0], field_w);
                        },
                    );
                    field_row(
                        ui,
                        t!("event_browser.header.end_tick").as_ref(),
                        field_w,
                        |ui| {
                            submits[1] = text_field(ui, &mut req.inputs[1], field_w);
                        },
                    );
                    if submits[0] || submits[1] {
                        let start = req.inputs[0].trim().parse::<u32>().ok();
                        let end = req.inputs[1].trim().parse::<u32>().ok();
                        if let (Some(start), Some(end)) = (start, end)
                            && end > start
                        {
                            let before = doc.capture_snapshot();
                            if let Some(undo) = doc.resize_clip(*track, *clip_id, start, end) {
                                doc.push_undo(undo, &t!("undo.edit_clip"), before);
                                doc.data.bump_revision();
                                changed = true;
                            }
                        }
                        if let Some(c) = midi_clip(doc, *track, *clip_id) {
                            req.inputs[0] = c.start_tick.to_string();
                            req.inputs[1] = c.end_tick.to_string();
                        }
                    }
                    ui.separator();
                    let can_merge = doc
                        .data
                        .model
                        .tracks
                        .get(*track as usize)
                        .is_some_and(|td| {
                            td.clips
                                .iter()
                                .position(|c| c.id == *clip_id)
                                .is_some_and(|idx| idx + 1 < td.clips.len())
                        });
                    let clip = midi_clip(doc, *track, *clip_id);
                    let Some(clip) = clip else { return };
                    let menu_ctx = MidiClipMenuCtx {
                        doc: MenuDocIdentity {
                            doc_id: doc.doc_id,
                            revision: doc.data.revision,
                        },
                        track: *track,
                        clip_id: *clip_id,
                        clip_start: clip.start_tick,
                        clip_end: clip.end_tick,
                        tick: *tick,
                        can_merge,
                    };
                    let mut menu = build_midi_clip(&menu_ctx);
                    action = crate::widgets::menu::popup_scroll_remaining(
                        ui,
                        ("clip_popup_menu_scroll", egui::Id::unique("clip_menu")),
                        body_top,
                        |ui| crate::widgets::context_menu::render_menu(ui, &mut menu),
                    );
                }
                ClipPopupKind::Audio {
                    track,
                    clip_id,
                    split_at,
                    can_split,
                    duplicate_delta,
                    selected_ids,
                } => {
                    ui.label(
                        egui::RichText::new(t!("hint.arrange.audio_clip").as_ref())
                            .color(crate::theme::text_secondary()),
                    );
                    ui.add_space(crate::scaling::scaled_font(ui.ctx(), 4.0));
                    let labels = [
                        "Start (s)".to_string(),
                        "End (s)".to_string(),
                        t!("mix.gain").to_string(),
                        "Fade In".to_string(),
                        "Fade Out".to_string(),
                    ];
                    let mut submits = [false; 5];
                    for i in 0..5 {
                        field_row(ui, &labels[i], field_w, |ui| {
                            submits[i] = text_field(ui, &mut req.inputs[i], field_w);
                        });
                    }
                    if submits.iter().any(|s| *s) {
                        if apply_audio_fields(doc, *track, *clip_id, &req) {
                            changed = true;
                        }
                        if let Some(c) = audio_clip(doc, *track, *clip_id) {
                            req.inputs = [
                                format!("{:.3}", c.start_seconds),
                                format!("{:.3}", c.end_seconds()),
                                format!("{:.2}", gain_db(c.gain)),
                                format!("{:.3}", c.fade_in_seconds),
                                format!("{:.3}", c.fade_out_seconds),
                            ];
                        }
                    }
                    ui.separator();
                    let menu_ctx = AudioMenuCtx {
                        track: *track,
                        clip_id: *clip_id,
                        split_at: *split_at,
                        can_split: *can_split,
                        duplicate_delta: *duplicate_delta,
                        selected_ids: selected_ids.clone(),
                    };
                    let mut menu = build_audio_menu(&menu_ctx);
                    audio_cmd = crate::widgets::menu::popup_scroll_remaining(
                        ui,
                        ("audio_popup_menu_scroll", egui::Id::unique("audio_menu")),
                        body_top,
                        |ui| crate::widgets::context_menu::render_menu(ui, &mut menu),
                    )
                    .flatten();
                }
            }
        },
    );

    if close {
        ctx.data_mut(|d| d.remove::<ClipPopupRequest>(request_id()));
    } else {
        ctx.data_mut(|d| d.insert_temp(request_id(), req));
    }
    outcome.audio_changed = changed;
    outcome.timeline_action = action;
    outcome.audio_command = audio_cmd;
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn audio_doc() -> (Document, u32) {
        let mut doc = Document::empty();
        {
            let model = Arc::make_mut(&mut doc.data.model);
            let track = Arc::make_mut(&mut model.tracks[1]);
            track.kind = yinhe_core::TrackKind::Audio;
            track.audio_channel = Some(0);
        }
        let source = doc.add_audio_source(yinhe_core::AudioSource {
            uuid: "src-1".into(),
            name: "test.wav".into(),
            data: Arc::new(vec![0u8; 16]),
            duration_seconds: 10.0,
        });
        doc.add_audio_clip(1, &source.uuid, 0.0, 0.0, 4.0)
            .expect("添加音频片段");
        let id = doc.data.model.tracks[1].audio_clips[0].id;
        (doc, id)
    }

    #[test]
    fn audio_clip_fields_commit_single_undo() {
        let (mut doc, id) = audio_doc();
        let req = ClipPopupRequest {
            doc_id: doc.doc_id,
            pos: egui::Pos2::ZERO,
            opened_frame: 0,
            kind: ClipPopupKind::Audio {
                track: 1,
                clip_id: id,
                split_at: 1.0,
                can_split: true,
                duplicate_delta: 0.0,
                selected_ids: vec![id],
            },
            inputs: [
                "1.000".into(),
                "5.000".into(),
                "3.00".into(),
                "0.500".into(),
                "0.250".into(),
            ],
            initialized: true,
        };
        assert!(apply_audio_fields(&mut doc, 1, id, &req));
        let clip = &doc.data.model.tracks[1].audio_clips[0];
        assert!((clip.start_seconds - 1.0).abs() < 1e-9);
        assert!((clip.end_seconds() - 5.0).abs() < 1e-6);
        assert!((clip.gain - 10f32.powf(3.0 / 20.0)).abs() < 1e-5);
        assert!((clip.fade_in_seconds - 0.5).abs() < 1e-9);
        assert!((clip.fade_out_seconds - 0.25).abs() < 1e-9);
        assert!(doc.undo(), "字段提交应可一次撤销");
        let restored = &doc.data.model.tracks[1].audio_clips[0];
        assert!((restored.start_seconds).abs() < 1e-9);
        assert!((restored.end_seconds() - 4.0).abs() < 1e-6);
    }
}
