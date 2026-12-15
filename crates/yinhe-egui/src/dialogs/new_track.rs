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

fn kind_card(
    ui: &mut egui::Ui,
    icon: &str,
    family: egui::FontFamily,
    label: &str,
    desc: &str,
    selected: bool,
    width: f32,
) -> bool {
    let ctx = ui.ctx().clone();
    let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(width, scale(CARD_HEIGHT)), egui::Sense::click());
    let accent = crate::theme::accent_active();
    let bg = if selected {
        yinhe_theme::egui_colors::mix(crate::theme::control_bg(), accent, 0.14)
    } else if resp.hovered() {
        crate::theme::hover_color(crate::theme::control_bg())
    } else {
        crate::theme::control_bg()
    };
    let painter = ui.painter();
    let radius = scale(10.0);
    painter.rect_filled(rect, radius, bg);
    let block_side = scale(36.0);
    let block_rect = egui::Rect::from_min_size(
        egui::pos2(rect.min.x + scale(14.0), rect.center().y - block_side * 0.5),
        egui::vec2(block_side, block_side),
    );
    if selected {
        painter.rect_filled(block_rect, scale(9.0), accent);
    } else {
        painter.rect_filled(block_rect, scale(9.0), crate::theme::control_selected_bg());
    }
    let icon_color = if selected {
        crate::theme::contrast_text(accent)
    } else {
        crate::theme::text_secondary()
    };
    painter.text(
        block_rect.center(),
        egui::Align2::CENTER_CENTER,
        icon,
        egui::FontId::new(scale(21.0), family),
        icon_color,
    );
    let text_left = block_rect.max.x + scale(12.0);
    painter.text(
        egui::pos2(text_left, rect.center().y - scale(8.0)),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(scale(crate::theme::SUB_TITLE_FONT)),
        crate::theme::text_primary(),
    );
    painter.text(
        egui::pos2(text_left, rect.center().y + scale(8.0)),
        egui::Align2::LEFT_CENTER,
        desc,
        egui::FontId::proportional(scale(crate::theme::SMALL_FONT)),
        crate::theme::text_label(),
    );
    if selected {
        let check = egui_material_icons::icons::ICON_CHECK;
        painter.text(
            egui::pos2(rect.max.x - scale(14.0), rect.center().y),
            egui::Align2::RIGHT_CENTER,
            check.codepoint,
            egui::FontId::new(scale(16.0), check.font_family()),
            accent,
        );
    }
    let resp = if resp.hovered() {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    };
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
    // 类型标题 + 卡片、卡片到表单的间距。切换分配方式当帧由滚动区兜住新增行。
    size[1] += CARD_HEIGHT + crate::scaling::scaled_font(ctx, 72.0);
    ctx_clone.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(&ctx_clone,
            t!("dialog.new_track.title").as_ref(),
            size,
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
            egui::CentralPanel::default()
                .frame(egui::Frame {
                    fill: crate::theme::app_bg(),
                    ..Default::default()
                })
                .show(vctx, |ui| {
                    crate::chrome::dialog::title_bar_left(
                        ui,
                        t!("dialog.new_track.title").as_ref(),
                        &mut close,
                        false,
                    );
                    crate::chrome::dialog::body_frame()
                        .show(ui, |ui| {
                            // 分配方案：内容区算好后经 Rc cell 传给底部按钮区
                            // （两个闭包不能同时借 state，按钮区只读方案不读 state）。
                            let plan_rc: std::rc::Rc<std::cell::RefCell<Option<Plan>>> =
                                std::rc::Rc::new(std::cell::RefCell::new(None));
                            let plan_cb = plan_rc.clone();
                            let instrument_rc: std::rc::Rc<std::cell::RefCell<Option<String>>> =
                                std::rc::Rc::new(std::cell::RefCell::new(
                                    state.instrument_id.clone(),
                                ));
                            let instrument_cb = instrument_rc.clone();
                            let btn_zone_h = crate::chrome::dialog_buttons::btn_zone_h(ui.ctx());
                            crate::chrome::dialog::content_with_bottom_buttons(
                                ui,
                                btn_zone_h,
                                |ui| {
                                    egui::ScrollArea::vertical().auto_shrink([false,true]).show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.y = 8.0;
                                    let ctx = ui.ctx().clone();
                                    let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
                                    ui.add_space(2.0);
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(ui.available_width(), scale(18.0)),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                egui::RichText::new(t!("dialog.new_track.kind").as_ref())
                                                    .size(scale(crate::theme::BODY_FONT))
                                                    .color(crate::theme::text_secondary()),
                                            );
                                        },
                                    );
                                    let gap = scale(10.0);
                                    let card_w = if daw {
                                        ((ui.available_width() - gap) * 0.5).max(1.0)
                                    } else {
                                        ui.available_width()
                                    };
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = gap;
                                        if kind_card(
                                            ui,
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
                                    });
                                    ui.add_space(10.0);

                                    // 乐器：仅 MIDI 轨；DAW 工作区列出扫描到的乐器插件
                                    // （与插件选择器同源），黑乐谱工作区只用内置音源。
                                    if daw && state.kind == KindChoice::Midi {
                                        let mut options: Vec<(Option<String>, String)> =
                                            vec![(
                                                None,
                                                t!("track.instrument_follow_midi").to_string(),
                                            )];
                                        for p in plugins.iter().filter(|p| {
                                            p.is_instrument && p.error.is_none()
                                        }) {
                                            options.push((
                                                Some(p.id.clone()),
                                                p.display_name(),
                                            ));
                                        }
                                        crate::widgets::rows::form_row(
                                            ui,
                                            t!("track.default_instrument").as_ref(),
                                            |ui| {
                                                let mut sel = state.instrument_id.clone();
                                                let w = ui.available_width().max(1.0);
                                                if crate::widgets::combo::combo_select(
                                                    ui,
                                                    "new_track_instrument",
                                                    &mut sel,
                                                    w,
                                                    &options,
                                                ) {
                                                    state.instrument_id = sel.clone();
                                                    *instrument_cb.borrow_mut() = sel;
                                                }
                                            },
                                        );
                                    }

                                    // 数量：1..=64
                                    crate::widgets::rows::form_row(
                                        ui,
                                        t!("dialog.new_track.count").as_ref(),
                                        |ui| {
                                            let w = ui.available_width();
                                            crate::widgets::stepper::stepper(&mut state.count)
                                                .range(1..=MAX_COUNT)
                                                .step(1.0)
                                                .width(w)
                                                .show(ui);
                                        },
                                    );

                                    // 通道分配：自动 / 指定起点（互斥模式用分段切换）
                                    crate::widgets::rows::form_row(
                                        ui,
                                        t!("dialog.new_track.assign").as_ref(),
                                        |ui| {
                                            let auto = t!("dialog.new_track.assign.auto").to_string();
                                            let manual =
                                                t!("dialog.new_track.assign.manual").to_string();
                                            let labels = [auto.as_str(), manual.as_str()];
                                            let active = usize::from(matches!(
                                                state.mode,
                                                AssignMode::Manual
                                            ));
                                            let ctx = ui.ctx().clone();
                                            let seg_w = (ui.available_width()
                                                - crate::scaling::scaled_font(&ctx, 4.0))
                                                * 0.5;
                                            if let Some(idx) = crate::widgets::segmented::segmented_pill(
                                                ui,
                                                &labels,
                                                Some(active),
                                                seg_w,
                                                crate::widgets::control::h(&ctx),
                                                crate::scaling::scaled_font(
                                                    &ctx,
                                                    crate::theme::BODY_FONT,
                                                ),
                                                "new_track_assign_mode",
                                            ) {
                                                state.mode = if idx == 0 {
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
                                                crate::widgets::rows::form_row(
                                                    ui,
                                                    t!("dialog.new_track.port").as_ref(),
                                                    |ui| {
                                                        let w = ui.available_width();
                                                        crate::widgets::combo::combo_box(
                                                            ui,
                                                            "new_track_port",
                                                            ((b'A'
                                                                + state.manual_port.min(15))
                                                                as char)
                                                                .to_string(),
                                                            w,
                                                            |ui| {
                                                                for p in 0..16u8 {
                                                                    if crate::widgets::combo::combo_item(
                                                                        ui,
                                                                        state.manual_port == p,
                                                                        ((b'A' + p) as char)
                                                                            .to_string(),
                                                                    )
                                                                    .clicked()
                                                                    {
                                                                        state.manual_port = p;
                                                                    }
                                                                }
                                                            },
                                                        );
                                                    },
                                                );
                                                crate::widgets::rows::form_row(
                                                    ui,
                                                    t!("dialog.new_track.channel").as_ref(),
                                                    |ui| {
                                                        let w = ui.available_width();
                                                        crate::widgets::combo::combo_box(
                                                            ui,
                                                            "new_track_channel",
                                                            format!(
                                                                "{}",
                                                                state.manual_channel + 1
                                                            ),
                                                            w,
                                                            |ui| {
                                                                for c in 0..16u8 {
                                                                    if crate::widgets::combo::combo_item(
                                                                        ui,
                                                                        state.manual_channel == c,
                                                                        format!("{}", c + 1),
                                                                    )
                                                                    .clicked()
                                                                    {
                                                                        state.manual_channel = c;
                                                                    }
                                                                }
                                                            },
                                                        );
                                                    },
                                                );
                                            }
                                            KindChoice::Audio => {
                                                crate::widgets::rows::form_row(
                                                    ui,
                                                    t!("dialog.new_track.audio_start").as_ref(),
                                                    |ui| {
                                                        let w = ui.available_width();
                                                        ui.add(
                                                            crate::widgets::numeric_input::decimal_drag_value(
                                                                &mut state.manual_audio,
                                                            )
                                                            .range(1..=u16::MAX as usize + 1)
                                                            .width(w),
                                                        );
                                                    },
                                                );
                                            }
                                        }
                                    }

                                    let plan = plan(state, tracks);
                                    if let Some(err) = &plan.error {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(err)
                                                    .color(crate::theme::text_primary())
                                                    .size(crate::scaling::scaled_font(
                                                        ui.ctx(),
                                                        crate::theme::SUB_TITLE_FONT,
                                                    )),
                                            )
                                            .wrap(),
                                        );
                                    }
                                    *plan_cb.borrow_mut() = Some(plan);
                                    });
                                },
                                |ui| {
                                    use crate::chrome::dialog_buttons::{DialogButton, dialog_button_row};
                                    // 内容区同帧已算好方案，直接取用（不碰 state）。
                                    let mut plan_cell = plan_rc.borrow_mut();
                                    let can_confirm = plan_cell
                                        .as_ref()
                                        .is_some_and(|p| !p.specs.is_empty());
                                    let cancel = t!("common.cancel");
                                    let confirm = t!("common.confirm");
                                    if let Some(idx) = dialog_button_row(
                                        ui,
                                        &[
                                            DialogButton::ghost(cancel.as_ref()),
                                            DialogButton::primary(confirm.as_ref())
                                                .enabled(can_confirm),
                                        ],
                                    ) {
                                        if idx == 0 {
                                            *action_cb.borrow_mut() =
                                                Some(NewTrackAction::Cancel);
                                            close = true;
                                        } else if let Some(p) = plan_cell.take() {
                                            let instrument = instrument_rc
                                                .borrow()
                                                .as_ref()
                                                .and_then(|id| {
                                                    plugins.iter().find(|pl| {
                                                        pl.id == *id
                                                            && pl.is_instrument
                                                            && pl.error.is_none()
                                                    })
                                                })
                                                .cloned();
                                            *action_cb.borrow_mut() =
                                                Some(NewTrackAction::Confirm {
                                                    specs: p.specs,
                                                    instrument,
                                                });
                                            close = true;
                                        }
                                    }
                                },
                            );
                        });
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
