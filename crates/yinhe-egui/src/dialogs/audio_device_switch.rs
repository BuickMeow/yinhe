use eframe::egui;
use rust_i18n::t;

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
            egui::CentralPanel::default()
                .frame(egui::Frame {
                    fill: crate::theme::app_bg(),
                    ..Default::default()
                })
                .show(vctx, |ui| {
                    let mut title_close = false;
                    crate::chrome::dialog::title_bar_left(
                        ui,
                        t!("dialog.audio_switch.title").as_ref(),
                        &mut title_close,
                        true,
                    );
                    if title_close {
                        hide.set(true);
                    }
                    crate::chrome::dialog::body_frame().show(ui, |ui| {
                        let btn_zone_h = crate::chrome::dialog_buttons::btn_zone_h(ui.ctx());
                        crate::chrome::dialog::content_with_bottom_buttons(
                            ui,
                            btn_zone_h,
                            |ui| {
                                let ctx = ui.ctx().clone();
                                let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
                                ui.add_space(6.0);
                                ui.label(
                                    egui::RichText::new(message.as_ref())
                                        .size(scale(crate::theme::SUB_TITLE_FONT))
                                        .color(crate::theme::text_primary()),
                                );
                                ui.add_space(crate::theme::GAP_TIGHT);
                                ui.label(
                                    egui::RichText::new(prompt.as_ref())
                                        .size(scale(crate::theme::BODY_FONT))
                                        .color(crate::theme::text_secondary()),
                                );
                                ui.add_space(crate::theme::GAP);
                                if let Some(err) = &error_str {
                                    ui.label(
                                        egui::RichText::new(err)
                                            .size(scale(crate::theme::BODY_FONT))
                                            .color(crate::theme::danger_text_bright()),
                                    );
                                    ui.add_space(crate::theme::GAP_SM);
                                }
                                let pad = scale(6.0);
                                let max_inner = (ui.available_height() - 2.0 * pad).max(1.0);
                                egui::Frame::new()
                                    .fill(crate::theme::control_bg())
                                    .corner_radius(egui::CornerRadius::same(
                                        scale(12.0).round() as u8
                                    ))
                                    .inner_margin(egui::Margin::same(pad.round() as i8))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        egui::ScrollArea::vertical()
                                            .max_height(max_inner)
                                            .auto_shrink([false, true])
                                            .show(ui, |ui| {
                                                ui.spacing_mut().item_spacing.y = scale(2.0);
                                                if devices_vec.is_empty() {
                                                    ui.add_space(scale(8.0));
                                                    ui.label(
                                                        egui::RichText::new(
                                                            t!("dialog.audio_switch.no_devices")
                                                                .as_ref(),
                                                        )
                                                        .size(scale(crate::theme::BODY_FONT))
                                                        .color(crate::theme::text_secondary()),
                                                    );
                                                }
                                                let row_h = scale(36.0);
                                                for name in &devices_vec {
                                                    let resp = crate::widgets::rows::option_row(
                                                        ui, false, name, row_h,
                                                    );
                                                    if resp.clicked() {
                                                        *action_capture.borrow_mut() =
                                                            AudioDeviceSwitchAction::Switch(
                                                                name.clone(),
                                                            );
                                                        hide.set(true);
                                                    }
                                                }
                                            });
                                    });
                            },
                            |ui| {
                                use crate::chrome::dialog_buttons::{DialogButton, dialog_button};
                                let exit = t!("common.exit_app");
                                let refresh = t!("settings.refresh_devices");
                                let keep = t!("dialog.audio_switch.keep_current");
                                let h = crate::scaling::scaled_font(ui.ctx(), 32.0);
                                let gap = crate::scaling::scaled_font(ui.ctx(), 8.0);
                                let avail = ui.available_width();
                                ui.allocate_ui_with_layout(
                                    egui::vec2(avail, h),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = gap;
                                        if dialog_button(ui, &DialogButton::danger(exit.as_ref()))
                                            .clicked()
                                        {
                                            *action_capture.borrow_mut() =
                                                AudioDeviceSwitchAction::Exit;
                                            hide.set(true);
                                        }
                                        if dialog_button(ui, &DialogButton::ghost(refresh.as_ref()))
                                            .clicked()
                                        {
                                            *action_capture.borrow_mut() =
                                                AudioDeviceSwitchAction::Refresh;
                                        }
                                        if allow_keep_current {
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if dialog_button(
                                                        ui,
                                                        &DialogButton::primary(keep.as_ref()),
                                                    )
                                                    .clicked()
                                                    {
                                                        *action_capture.borrow_mut() =
                                                            AudioDeviceSwitchAction::KeepCurrent;
                                                        hide.set(true);
                                                    }
                                                },
                                            );
                                        } else {
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |_ui| {},
                                            );
                                        }
                                    },
                                );
                            },
                        );
                    });
                });
            if hide.get() {
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        },
    );

    std::mem::replace(&mut *action_rc.borrow_mut(), AudioDeviceSwitchAction::None)
}
