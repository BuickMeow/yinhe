use eframe::egui;
use rust_i18n::t;

use crate::ui_kit::components;
use crate::ui_kit::controls::{self, ButtonKind};
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

/// "音频设备切换"对话框的用户动作。
///
/// `show_viewport` 每帧返回一个；`None` 表示用户还没做出选择。
pub(crate) enum AudioDeviceSwitchAction {
    None,
    /// 用户点了一个设备名，请求切换。
    Switch(String),
    /// 用户点了"刷新设备列表"。
    Refresh,
    /// 用户点了"保持当前设备"（仅在 `allow_keep_current = true` 时出现）。
    KeepCurrent,
    /// 用户点了"退出 yinhe"。
    Exit,
}

/// 显示"音频设备已断开/变更"对话框，让用户选一个新的输出设备。
///
/// `devices` 是当前系统可用的设备名列表（由调用方从
/// `yinhe_audio::list_output_devices()` 拉取，刷新时也由调用方更新）。
/// `error` 是上一次 spawn 失败的错误信息（如果有），用来在对话框底部红字提示。
/// `allow_keep_current` = true 时显示"保持当前设备"按钮（设备列表变更场景，
/// 流还活着）；= false 时不显示（stream_error 场景，流已死必须切换）。
///
/// 对话框不能被标题栏关闭按钮关掉 —— 用户必须选一个设备、保持当前或点"退出"。
/// 首次（重新）打开时拉到前台；不每帧抢焦点，否则用户无法操作主窗口。
pub(crate) fn show_viewport(
    ctx: &egui::Context,
    devices: &[String],
    error: Option<&str>,
    allow_keep_current: bool,
) -> AudioDeviceSwitchAction {
    let viewport_id = egui::ViewportId::from_hash_of("audio_device_switch_dialog");
    crate::chrome::dialog::raise_on_open(ctx, viewport_id);

    let action_rc = std::rc::Rc::new(std::cell::RefCell::new(AudioDeviceSwitchAction::None));
    let action_capture = action_rc.clone();
    let devices_vec = devices.to_vec();
    let error_str = error.map(|s| s.to_string());
    let message = if allow_keep_current {
        t!("dialog.audio_switch.devices_changed")
    } else {
        t!("dialog.audio_switch.stream_error")
    };
    let prompt = if allow_keep_current {
        t!("dialog.audio_switch.select_new")
    } else {
        t!("dialog.audio_switch.select_device")
    };
    let mut size = crate::chrome::dialog::content_size(
        ctx,
        480.,
        &[message.as_ref(), prompt.as_ref()],
        devices.len().clamp(2, 9) + usize::from(error.is_some()) + 1,
    );
    size[1] += crate::scaling::scaled_font(ctx, 10.0);
    let ctx_clone = ctx.clone();

    ctx_clone.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(
            &ctx_clone,
            t!("dialog.audio_switch.title").as_ref(),
            size,
            true,
        ),
        move |vctx, _class| {
            let hide = std::cell::Cell::new(false);
            if vctx.input(|i| i.viewport().close_requested()) {
                hide.set(true);
            }
            let tokens = Tokens::new(vctx.ctx(), crate::theme::dark_mode());
            let title = t!("dialog.audio_switch.title").to_string();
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
                    components::dialog_titlebar_left(
                        ui,
                        &tokens,
                        &title,
                        "audio_device_switch",
                        true,
                        &mut title_close,
                    );
                    if title_close {
                        hide.set(true);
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
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(body)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| {
                            ui.set_width(ui.available_width().max(1.0));
                            ui.spacing_mut().item_spacing.y = tokens.px(6.0);
                            let width = ui.available_width().max(1.0);
                            let _ = typography::text_wrapped(
                                ui,
                                &tokens,
                                TypeStyle::DialogTitle,
                                tokens.palette.text,
                                message.as_ref(),
                                width,
                            );
                            let _ = typography::text_wrapped(
                                ui,
                                &tokens,
                                TypeStyle::Caption,
                                tokens.palette.text_2,
                                prompt.as_ref(),
                                width,
                            );
                            if let Some(err) = &error_str {
                                let _ = typography::text_wrapped(
                                    ui,
                                    &tokens,
                                    TypeStyle::Body,
                                    tokens.palette.danger,
                                    err,
                                    width,
                                );
                            }
                            ui.add_space(tokens.px(6.0));
                            let list_h =
                                (ui.available_height() - tokens.px(6.0)).max(tokens.px(72.0));
                            let list_rect = egui::Rect::from_min_size(
                                ui.cursor().min,
                                egui::vec2(width, list_h),
                            );
                            ui.allocate_rect(list_rect, egui::Sense::hover());
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .max_rect(list_rect)
                                    .layout(egui::Layout::top_down(egui::Align::Min)),
                                |ui| {
                                    components::card(
                                        ui,
                                        &tokens,
                                        tokens.palette.surface,
                                        12.0,
                                        6.0,
                                        |ui| {
                                            egui::ScrollArea::vertical()
                                                .id_salt("audio_switch_device_list")
                                                .max_height((list_h - tokens.px(12.0)).max(1.0))
                                                .auto_shrink([false, true])
                                                .show(ui, |ui| {
                                                    ui.set_width(ui.available_width());
                                                    ui.spacing_mut().item_spacing.y =
                                                        tokens.px(2.0);
                                                    if devices_vec.is_empty() {
                                                        ui.add_space(tokens.px(6.0));
                                                        let _ = typography::text_wrapped(
                                                            ui,
                                                            &tokens,
                                                            TypeStyle::Body,
                                                            tokens.palette.text_2,
                                                            t!("dialog.audio_switch.no_devices")
                                                                .as_ref(),
                                                            ui.available_width(),
                                                        );
                                                    }
                                                    for (index, name) in
                                                        devices_vec.iter().enumerate()
                                                    {
                                                        let resp = components::list_row(
                                                            ui, &tokens, name, "", false, true,
                                                        );
                                                        if resp.clicked() {
                                                            *action_capture.borrow_mut() =
                                                                AudioDeviceSwitchAction::Switch(
                                                                    name.clone(),
                                                                );
                                                            hide.set(true);
                                                        }
                                                        let _ = index;
                                                    }
                                                });
                                        },
                                    );
                                },
                            );
                        },
                    );

                    let footer = egui::Rect::from_min_max(
                        egui::pos2(
                            window.min.x + tokens.px(20.0),
                            window.max.y - tokens.px(50.0),
                        ),
                        egui::pos2(
                            window.max.x - tokens.px(20.0),
                            window.max.y - tokens.px(18.0),
                        ),
                    );
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(footer)
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = tokens.px(8.0);
                            let exit = t!("common.exit_app");
                            let refresh = t!("settings.refresh_devices");
                            let keep = t!("dialog.audio_switch.keep_current");
                            if controls::button(
                                ui,
                                &tokens,
                                exit.as_ref(),
                                ButtonKind::Danger,
                                true,
                            )
                            .clicked()
                            {
                                *action_capture.borrow_mut() = AudioDeviceSwitchAction::Exit;
                                hide.set(true);
                            }
                            if controls::button(
                                ui,
                                &tokens,
                                refresh.as_ref(),
                                ButtonKind::Ghost,
                                true,
                            )
                            .clicked()
                            {
                                *action_capture.borrow_mut() = AudioDeviceSwitchAction::Refresh;
                            }
                            if allow_keep_current {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if controls::button(
                                            ui,
                                            &tokens,
                                            keep.as_ref(),
                                            ButtonKind::Primary,
                                            true,
                                        )
                                        .clicked()
                                        {
                                            *action_capture.borrow_mut() =
                                                AudioDeviceSwitchAction::KeepCurrent;
                                            hide.set(true);
                                        }
                                    },
                                );
                            }
                        },
                    );
                });
            if hide.get() {
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        },
    );

    std::mem::replace(&mut *action_rc.borrow_mut(), AudioDeviceSwitchAction::None)
}
