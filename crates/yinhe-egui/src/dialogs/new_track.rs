//! 新建音轨对话框（标准 viewport 形式）。
//!
//! AR 走带面板「+」按钮触发：arrange.rs 点击后把 OPEN_REQUEST_ID 写进 ctx
//! memory，dialog_dispatch 每帧检测并打开本对话框。通道分配规则全部走
//! yinhe_editor_core::channel_alloc 的纯函数（这里只做 UI 与预览）；确认后由
//! dialog_dispatch 调 Document::add_tracks_batch 落地并 teardown 音频引擎。

use std::sync::Arc;

use eframe::egui;
use egui_material_icons::icons::{ICON_GRAPHIC_EQ, ICON_PIANO};
use rust_i18n::t;

use crate::ui_kit::components;
use crate::ui_kit::controls;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};
use yinhe_editor_core::NewTrackSpec;
use yinhe_editor_core::channel_alloc;

/// 打开请求标志：arrange.rs「+」按钮写入，dialog_dispatch 读取后清除。
pub(crate) const OPEN_REQUEST_ID: &str = "new_track_dialog_open";

/// 一次最多创建的音轨数。
const MAX_COUNT: usize = 64;

/// 对话框内的音轨种类选择。
#[derive(Clone, Copy, PartialEq, Eq)]
enum KindChoice {
    Midi,
    Audio,
}

/// 通道分配方式：自动（顺延既有最大通道）或指定起点向后顺延。
#[derive(Clone, Copy, PartialEq, Eq)]
enum AssignMode {
    Auto,
    Manual,
}

/// 对话框持久状态（挂在 App 上，跨帧保留；每次打开时重置为默认）。
pub(crate) struct NewTrackDialogState {
    pub open: bool,
    kind: KindChoice,
    /// 一次创建的条数（1..=MAX_COUNT）。
    count: usize,
    mode: AssignMode,
    /// 手动起点 port（0 起，UI 显示 A..P）。
    manual_port: u8,
    /// 手动起点 channel（0 起，UI 显示 1..16）。
    manual_channel: u8,
    /// 手动起始音频通道（UI 显示 1 起，这里存的也是显示值）。
    manual_audio: usize,
    /// 新建 MIDI 轨同时挂载的乐器插件 id（None = 跟随 MIDI/内置）。
    instrument_id: Option<String>,
}

impl Default for NewTrackDialogState {
    fn default() -> Self {
        Self {
            open: false,
            kind: KindChoice::Midi,
            count: 1,
            mode: AssignMode::Auto,
            manual_port: 0,
            manual_channel: 0,
            manual_audio: 1,
            instrument_id: None,
        }
    }
}

impl NewTrackDialogState {
    /// 打开对话框并重置为默认值（数量 1、自动分配），
    /// 避免残留上次的大数量误建。
    pub(crate) fn open(&mut self) {
        *self = Self {
            open: true,
            ..Self::default()
        };
    }
}

/// 用户操作结果。
pub(crate) enum NewTrackAction {
    /// 用户还没做出选择（窗口仍打开）。
    None,
    /// 确认：按 specs 批量创建，并可选给 MIDI 通道挂载乐器插件。
    Confirm {
        specs: Vec<NewTrackSpec>,
        instrument: Option<crate::mix::plugin_instance::PluginEntry>,
    },
    /// 取消（含点窗口关闭按钮）。
    Cancel,
}

/// 轨道种类卡片：图标块 + 名称/说明两行；选中用强调色图标与柔色底，
/// 无边框（hover 只变背景）。
const CARD_HEIGHT: f32 = 76.;

#[allow(clippy::too_many_arguments)]
fn kind_card(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    icon: &str,
    family: egui::FontFamily,
    label: &str,
    desc: &str,
    selected: bool,
    width: f32,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(width, tokens.px(CARD_HEIGHT)),
        egui::Sense::click(),
    );
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, selected, label.to_owned())
    });
    if ui.is_rect_visible(rect) {
        let bg = if selected {
            tokens.palette.accent_soft
        } else if resp.hovered() {
            tokens.palette.surface_hover
        } else {
            tokens.palette.surface
        };
        ui.painter().rect_filled(rect, tokens.px(10.0), bg);
        let block_side = tokens.px(36.0);
        let block_rect = egui::Rect::from_min_size(
            egui::pos2(
                rect.min.x + tokens.px(14.0),
                rect.center().y - block_side * 0.5,
            ),
            egui::vec2(block_side, block_side),
        );
        let block_bg = if selected {
            tokens.palette.accent
        } else {
            tokens.palette.surface_3
        };
        ui.painter()
            .rect_filled(block_rect, tokens.px(9.0), block_bg);
        let icon_color = if selected {
            tokens.palette.on_accent
        } else {
            tokens.palette.text_2
        };
        ui.painter().text(
            block_rect.center(),
            egui::Align2::CENTER_CENTER,
            icon,
            egui::FontId::new(tokens.px(21.0), family),
            icon_color,
        );
        let text_left = block_rect.max.x + tokens.px(12.0);
        let max_w = (rect.max.x - tokens.px(30.0) - text_left).max(1.0);
        let name_color = tokens.palette.text;
        let name_galley = typography::layout_truncated(
            ui.painter(),
            tokens,
            TypeStyle::Button,
            name_color,
            label,
            max_w,
        );
        ui.painter().galley(
            egui::pos2(
                text_left,
                rect.center().y - tokens.px(8.0) - name_galley.size().y * 0.5,
            ),
            name_galley,
            name_color,
        );
        let desc_color = if selected {
            tokens.palette.text_2
        } else {
            tokens.palette.text_3
        };
        let desc_galley = typography::layout_truncated(
            ui.painter(),
            tokens,
            TypeStyle::Micro,
            desc_color,
            desc,
            max_w,
        );
        ui.painter().galley(
            egui::pos2(
                text_left,
                rect.center().y + tokens.px(8.0) - desc_galley.size().y * 0.5,
            ),
            desc_galley,
            desc_color,
        );
        if selected {
            let check = egui_material_icons::icons::ICON_CHECK;
            ui.painter().text(
                egui::pos2(rect.max.x - tokens.px(14.0), rect.center().y),
                egui::Align2::RIGHT_CENTER,
                check.codepoint,
                egui::FontId::new(tokens.px(16.0), check.font_family()),
                tokens.palette.accent,
            );
        }
    }
    resp.clicked()
}

/// 分配方案：将创建的 specs + 错误提示（有值且 specs 为空 = 禁止确认）。
struct Plan {
    specs: Vec<NewTrackSpec>,
    error: Option<String>,
}

/// 根据当前状态计算分配方案（预览/提示/确认共用同一规则）。
fn plan(state: &NewTrackDialogState, tracks: &[Arc<yinhe_core::TrackData>]) -> Plan {
    match state.kind {
        KindChoice::Midi => {
            let start = match state.mode {
                AssignMode::Auto => channel_alloc::auto_midi_channel_start(tracks),
                AssignMode::Manual => {
                    Some(u16::from(state.manual_port) * 16 + u16::from(state.manual_channel))
                }
            };
            let Some(start) = start else {
                // 256 通道（A1..P16）全满：禁止确认。
                return Plan {
                    specs: Vec::new(),
                    error: Some(t!("dialog.new_track.full").to_string()),
                };
            };
            // 方案 C：Auto 只在 Port A 内分配/回绕（独立 Track 暂不跨 port）。
            let alloc = if matches!(state.mode, AssignMode::Auto) {
                channel_alloc::alloc_channels_in_port(0, start as u8, state.count)
            } else {
                channel_alloc::alloc_channels_from(start, state.count)
            };
            let specs = alloc
                .iter()
                .map(|&(port, channel)| NewTrackSpec {
                    kind: yinhe_core::TrackKind::Midi,
                    port,
                    channel,
                    audio_channel: None,
                })
                .collect::<Vec<_>>();
            // 超出 P16 截断：提示实际创建数量（截断后仍可确认）。
            let error = if alloc.len() < state.count {
                Some(t!("dialog.new_track.truncated", n = alloc.len()).to_string())
            } else {
                None
            };
            Plan { specs, error }
        }
        KindChoice::Audio => {
            let start = match state.mode {
                AssignMode::Auto => match channel_alloc::auto_audio_channel_start(tracks) {
                    Some(start) => start,
                    None => {
                        return Plan {
                            specs: Vec::new(),
                            error: Some(t!("dialog.new_track.audio_full").to_string()),
                        };
                    }
                },
                AssignMode::Manual => state.manual_audio.saturating_sub(1) as u16,
            };
            let specs = (0..state.count)
                .filter_map(|i| {
                    let audio_channel = start.checked_add(i as u16)?;
                    Some(NewTrackSpec {
                        kind: yinhe_core::TrackKind::Audio,
                        port: 0,
                        channel: 0,
                        audio_channel: Some(audio_channel),
                    })
                })
                .collect::<Vec<_>>();
            let error = if specs.len() < state.count {
                Some(t!("dialog.new_track.truncated", n = specs.len()).to_string())
            } else {
                None
            };
            Plan { specs, error }
        }
    }
}

/// 显示新建音轨对话框。返回 NewTrackAction::None 表示用户还没选择。
pub(crate) fn show_viewport(
    ctx: &egui::Context,
    state: &mut NewTrackDialogState,
    tracks: &[Arc<yinhe_core::TrackData>],
    plugins: &[crate::mix::plugin_instance::PluginEntry],
    daw: bool,
) -> NewTrackAction {
    let viewport_id = egui::ViewportId::from_hash_of("new_track_dialog");
    crate::chrome::dialog::raise_on_open(ctx, viewport_id);

    let action_rc: std::rc::Rc<std::cell::RefCell<Option<NewTrackAction>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let action_cb = action_rc.clone();
    let ctx_clone = ctx.clone();

    let midi = !daw || state.kind == KindChoice::Midi;
    let manual_rows = if state.mode == AssignMode::Manual {
        1 + usize::from(midi)
    } else {
        0
    };
    let rows = 2 + usize::from(daw && midi) + manual_rows;
    let mut size = crate::chrome::dialog::content_size(ctx, 440., &[], rows);
    size[1] += CARD_HEIGHT + crate::scaling::scaled_font(ctx, 72.0);
    ctx_clone.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(
            &ctx_clone,
            t!("dialog.new_track.title").as_ref(),
            [440.0, size[1]],
            false,
        ),
        move |vctx, _class| {
            let mut close = false;
            // 黑乐谱工作区：只允许 MIDI 轨、只用内置音源；清掉上次选的插件。
            if !daw {
                state.kind = KindChoice::Midi;
                state.instrument_id = None;
            }
            if vctx.input(|i| i.viewport().close_requested()) {
                *action_cb.borrow_mut() = Some(NewTrackAction::Cancel);
                close = true;
            }
            let tokens = Tokens::new(vctx.ctx(), crate::theme::dark_mode());
            let title = t!("dialog.new_track.title").to_string();
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(tokens.palette.bg)
                        .inner_margin(egui::Margin::same(0)),
                )
                .show(vctx, |ui| {
                    let window = ui.max_rect();
                    ui.painter().rect_filled(window, 0.0, tokens.palette.bg);
                    let mut title_close = false;
                    components::dialog_titlebar(
                        ui,
                        &tokens,
                        &title,
                        "new_track",
                        false,
                        &mut title_close,
                    );
                    if title_close {
                        *action_cb.borrow_mut() = Some(NewTrackAction::Cancel);
                        close = true;
                    }
                    let body = egui::Rect::from_min_max(
                        egui::pos2(
                            window.min.x + tokens.px(20.0),
                            window.min.y + tokens.px(crate::theme::TITLE_BAR_H + 14.0),
                        ),
                        egui::pos2(
                            window.max.x - tokens.px(20.0),
                            window.max.y - tokens.px(66.0),
                        ),
                    );
                    let plan_rc: std::rc::Rc<std::cell::RefCell<Option<Plan>>> =
                        std::rc::Rc::new(std::cell::RefCell::new(None));
                    let plan_cb = plan_rc.clone();
                    let instrument_rc: std::rc::Rc<std::cell::RefCell<Option<String>>> =
                        std::rc::Rc::new(std::cell::RefCell::new(state.instrument_id.clone()));
                    let instrument_cb = instrument_rc.clone();
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(body)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| {
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width().max(1.0));
                                    ui.spacing_mut().item_spacing.y = tokens.px(8.0);
                                    let _ = typography::text(
                                        ui,
                                        &tokens,
                                        TypeStyle::SectionKicker,
                                        t!("dialog.new_track.kind").as_ref(),
                                    );
                                    let gap = tokens.px(10.0);
                                    let card_w = if daw {
                                        ((ui.available_width() - gap) * 0.5).max(1.0)
                                    } else {
                                        ui.available_width()
                                    };
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(ui.available_width(), tokens.px(CARD_HEIGHT)),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.x = gap;
                                            if kind_card(
                                                ui,
                                                &tokens,
                                                ICON_PIANO.codepoint,
                                                ICON_PIANO.font_family(),
                                                t!("dialog.new_track.kind.midi").as_ref(),
                                                t!("dialog.new_track.kind.midi_desc").as_ref(),
                                                state.kind == KindChoice::Midi,
                                                card_w,
                                            ) {
                                                state.kind = KindChoice::Midi;
                                            }
                                            if daw
                                                && kind_card(
                                                    ui,
                                                    &tokens,
                                                    ICON_GRAPHIC_EQ.codepoint,
                                                    ICON_GRAPHIC_EQ.font_family(),
                                                    t!("dialog.new_track.kind.audio").as_ref(),
                                                    t!("dialog.new_track.kind.audio_desc").as_ref(),
                                                    state.kind == KindChoice::Audio,
                                                    card_w,
                                                )
                                            {
                                                state.kind = KindChoice::Audio;
                                            }
                                        },
                                    );
                                    ui.add_space(tokens.px(10.0));

                                    // 乐器：仅 MIDI 轨；DAW 工作区列出扫描到的乐器插件
                                    // （与插件选择器同源），黑乐谱工作区只用内置音源。
                                    if daw && state.kind == KindChoice::Midi {
                                        let mut options: Vec<(Option<String>, String)> = vec![(
                                            None,
                                            t!("track.instrument_follow_midi").to_string(),
                                        )];
                                        for p in plugins
                                            .iter()
                                            .filter(|p| p.is_instrument && p.error.is_none())
                                        {
                                            options.push((Some(p.id.clone()), p.display_name()));
                                        }
                                        let labels: Vec<String> = options
                                            .iter()
                                            .map(|(_, label)| label.clone())
                                            .collect();
                                        let label_refs: Vec<&str> =
                                            labels.iter().map(String::as_str).collect();
                                        let mut selected = state
                                            .instrument_id
                                            .as_ref()
                                            .and_then(|id| {
                                                options
                                                    .iter()
                                                    .position(|(pid, _)| pid.as_ref() == Some(id))
                                            })
                                            .unwrap_or(0);
                                        let mut changed = false;
                                        components::form_row(
                                            ui,
                                            &tokens,
                                            t!("track.default_instrument").as_ref(),
                                            |ui| {
                                                let full =
                                                    (ui.available_width() / tokens.factor).max(1.0);
                                                changed = controls::combo_box(
                                                    ui,
                                                    &tokens,
                                                    &mut selected,
                                                    &label_refs,
                                                    full,
                                                    "new_track_instrument",
                                                    true,
                                                );
                                            },
                                        );
                                        if changed {
                                            let next =
                                                options[selected.min(options.len() - 1)].0.clone();
                                            state.instrument_id = next.clone();
                                            *instrument_cb.borrow_mut() = next;
                                        }
                                    }

                                    // 数量：1..=64
                                    let mut count = state.count as i32;
                                    let mut count_changed = false;
                                    components::form_row(
                                        ui,
                                        &tokens,
                                        t!("dialog.new_track.count").as_ref(),
                                        |ui| {
                                            let full =
                                                (ui.available_width() / tokens.factor).max(1.0);
                                            count_changed = controls::number_field(
                                                ui,
                                                &tokens,
                                                &mut count,
                                                1..=MAX_COUNT as i32,
                                                1,
                                                full,
                                                t!("dialog.new_track.count").as_ref(),
                                                true,
                                            )
                                            .changed();
                                        },
                                    );
                                    if count_changed {
                                        state.count = count.clamp(1, MAX_COUNT as i32) as usize;
                                    }

                                    // 通道分配：自动 / 指定起点（互斥模式用分段切换）
                                    let auto = t!("dialog.new_track.assign.auto").to_string();
                                    let manual = t!("dialog.new_track.assign.manual").to_string();
                                    let seg_labels = [auto.as_str(), manual.as_str()];
                                    let mut active =
                                        usize::from(matches!(state.mode, AssignMode::Manual));
                                    components::form_row(
                                        ui,
                                        &tokens,
                                        t!("dialog.new_track.assign").as_ref(),
                                        |ui| {
                                            if controls::segmented_control(
                                                ui,
                                                &tokens,
                                                &seg_labels,
                                                &mut active,
                                                "new_track_assign_mode",
                                                true,
                                            ) {
                                                state.mode = if active == 0 {
                                                    AssignMode::Auto
                                                } else {
                                                    AssignMode::Manual
                                                };
                                            }
                                        },
                                    );

                                    // 手动起点输入
                                    if state.mode == AssignMode::Manual {
                                        match state.kind {
                                            KindChoice::Midi => {
                                                let ports: Vec<String> = (0..16u8)
                                                    .map(|p| ((b'A' + p) as char).to_string())
                                                    .collect();
                                                let port_refs: Vec<&str> =
                                                    ports.iter().map(String::as_str).collect();
                                                let mut port = state.manual_port as usize;
                                                let mut port_changed = false;
                                                components::form_row(
                                                    ui,
                                                    &tokens,
                                                    t!("dialog.new_track.port").as_ref(),
                                                    |ui| {
                                                        let full = (ui.available_width()
                                                            / tokens.factor)
                                                            .max(1.0);
                                                        port_changed = controls::combo_box(
                                                            ui,
                                                            &tokens,
                                                            &mut port,
                                                            &port_refs,
                                                            full,
                                                            "new_track_port",
                                                            true,
                                                        );
                                                    },
                                                );
                                                if port_changed {
                                                    state.manual_port = port.min(15) as u8;
                                                }
                                                let channels: Vec<String> =
                                                    (1..=16u8).map(|c| c.to_string()).collect();
                                                let channel_refs: Vec<&str> =
                                                    channels.iter().map(String::as_str).collect();
                                                let mut channel = state.manual_channel as usize;
                                                let mut channel_changed = false;
                                                components::form_row(
                                                    ui,
                                                    &tokens,
                                                    t!("dialog.new_track.channel").as_ref(),
                                                    |ui| {
                                                        let full = (ui.available_width()
                                                            / tokens.factor)
                                                            .max(1.0);
                                                        channel_changed = controls::combo_box(
                                                            ui,
                                                            &tokens,
                                                            &mut channel,
                                                            &channel_refs,
                                                            full,
                                                            "new_track_channel",
                                                            true,
                                                        );
                                                    },
                                                );
                                                if channel_changed {
                                                    state.manual_channel = channel.min(15) as u8;
                                                }
                                            }
                                            KindChoice::Audio => {
                                                let mut start =
                                                    state.manual_audio.clamp(1, 65536) as i32;
                                                let mut changed = false;
                                                components::form_row(
                                                    ui,
                                                    &tokens,
                                                    t!("dialog.new_track.audio_start").as_ref(),
                                                    |ui| {
                                                        let full = (ui.available_width()
                                                            / tokens.factor)
                                                            .max(1.0);
                                                        changed = controls::number_field(
                                                            ui,
                                                            &tokens,
                                                            &mut start,
                                                            1..=65536,
                                                            1,
                                                            full,
                                                            "Audio Start",
                                                            true,
                                                        )
                                                        .changed();
                                                    },
                                                );
                                                if changed {
                                                    state.manual_audio =
                                                        start.clamp(1, 65536) as usize;
                                                }
                                            }
                                        }
                                    }

                                    let plan = plan(state, tracks);
                                    if let Some(err) = &plan.error {
                                        let width = ui.available_width().max(1.0);
                                        let _ = typography::text_wrapped(
                                            ui,
                                            &tokens,
                                            TypeStyle::Body,
                                            tokens.palette.danger_text,
                                            err,
                                            width,
                                        );
                                    }
                                    *plan_cb.borrow_mut() = Some(plan);
                                });
                        },
                    );

                    let footer = egui::Rect::from_min_max(
                        egui::pos2(window.min.x, window.max.y - tokens.px(66.0)),
                        window.max,
                    );
                    let cancel = t!("common.cancel").to_string();
                    let confirm = t!("common.confirm").to_string();
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(footer)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| {
                            let mut plan_cell = plan_rc.borrow_mut();
                            let can_confirm =
                                plan_cell.as_ref().is_some_and(|p| !p.specs.is_empty());
                            let (cancel_clicked, confirm_clicked) = components::dialog_footer(
                                ui,
                                &tokens,
                                window.width() / tokens.factor,
                                None,
                                &confirm,
                                &cancel,
                                can_confirm,
                            );
                            if cancel_clicked {
                                *action_cb.borrow_mut() = Some(NewTrackAction::Cancel);
                                close = true;
                            } else if confirm_clicked && let Some(p) = plan_cell.take() {
                                let instrument = instrument_rc
                                    .borrow()
                                    .as_ref()
                                    .and_then(|id| {
                                        plugins.iter().find(|pl| {
                                            pl.id == *id && pl.is_instrument && pl.error.is_none()
                                        })
                                    })
                                    .cloned();
                                *action_cb.borrow_mut() = Some(NewTrackAction::Confirm {
                                    specs: p.specs,
                                    instrument,
                                });
                                close = true;
                            }
                        },
                    );
                });
            if close {
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        },
    );

    action_rc
        .borrow_mut()
        .take()
        .unwrap_or(NewTrackAction::None)
}
