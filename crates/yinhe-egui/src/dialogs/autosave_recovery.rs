//! 自动保存恢复弹窗：启动时发现上次异常退出留下的备份，询问是否恢复。

use eframe::egui;
use rust_i18n::t;

use crate::app::autosave::AutoSaveEntry;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecoveryAction {
    None,
    Restore,
    Discard,
}

fn format_saved_at(unix_secs: u64) -> String {
    use chrono::{Local, TimeZone};
    match Local.timestamp_opt(unix_secs as i64, 0) {
        chrono::LocalResult::Single(dt) => dt.format("%m-%d %H:%M").to_string(),
        _ => String::new(),
    }
}

/// 显示恢复询问弹窗。`show` 为 false 时直接返回。
pub(crate) fn show_viewport(
    ctx: &egui::Context,
    entries: &[AutoSaveEntry],
    show: &mut bool,
) -> RecoveryAction {
    if !*show {
        return RecoveryAction::None;
    }
    let viewport_id = egui::ViewportId::from_hash_of("autosave_recovery_dialog");
    crate::chrome::dialog::raise_on_open(ctx, viewport_id);
    let title = t!("dialog.autosave_recovery.title");
    let mut action = RecoveryAction::None;

    ctx.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(
            ctx,
            title.as_ref(),
            crate::chrome::dialog::content_size(
                ctx,
                480.,
                &[t!("dialog.autosave_recovery.desc").as_ref()],
                entries
                    .iter()
                    .take(5)
                    .map(|e| 1 + usize::from(e.original.is_some()))
                    .sum(),
            ),
            true,
        ),
        |vctx, _class| {
            if vctx.input(|i| i.viewport().close_requested()) {
                // 关闭窗口 = 本次不处理（备份保留，下次启动再询问）
                *show = false;
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
            let mut hide_requested = false;
            egui::CentralPanel::default()
                .frame(egui::Frame {
                    fill: crate::theme::app_bg(),
                    ..Default::default()
                })
                .show(vctx, |ui| {
                    let mut title_close = false;
                    crate::chrome::dialog::title_bar_left(
                        ui,
                        title.as_ref(),
                        &mut title_close,
                        true,
                    );
                    if title_close {
                        *show = false;
                        hide_requested = true;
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
                                    egui::RichText::new(t!("dialog.autosave_recovery.desc").as_ref())
                                        .size(scale(crate::theme::BODY_FONT))
                                        .color(crate::theme::text_secondary()),
                                );
                                ui.add_space(crate::theme::GAP);
                                let pad = scale(6.0);
                                let max_inner = (ui.available_height() - 2.0 * pad).max(1.0);
                                egui::Frame::new()
                                    .fill(crate::theme::control_bg())
                                    .corner_radius(egui::CornerRadius::same(
                                        scale(12.0).round() as u8,
                                    ))
                                    .inner_margin(egui::Margin::same(pad.round() as i8))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        egui::ScrollArea::vertical()
                                            .max_height(max_inner)
                                            .auto_shrink([false, true])
                                            .show(ui, |ui| {
                                                ui.spacing_mut().item_spacing.y = 0.0;
                                                for (idx, entry) in
                                                    entries.iter().take(50).enumerate()
                                                {
                                                    if idx > 0 {
                                                        ui.add_space(scale(4.0));
                                                        let (line, _) = ui.allocate_exact_size(
                                                            egui::vec2(ui.available_width(), 1.0),
                                                            egui::Sense::hover(),
                                                        );
                                                        ui.painter().hline(
                                                            line.x_range(),
                                                            line.center().y,
                                                            egui::Stroke::new(
                                                                1.0,
                                                                crate::theme::line_fg(),
                                                            ),
                                                        );
                                                        ui.add_space(scale(4.0));
                                                    }
                                                    ui.allocate_ui_with_layout(
                                                        egui::vec2(
                                                            ui.available_width(),
                                                            scale(36.0),
                                                        ),
                                                        egui::Layout::left_to_right(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            ui.add_space(scale(6.0));
                                                            ui.label(
                                                                egui::RichText::new(&entry.name)
                                                                    .size(scale(
                                                                        crate::theme::SUB_TITLE_FONT,
                                                                    ))
                                                                    .color(crate::theme::text_primary()),
                                                            );
                                                            ui.with_layout(
                                                                egui::Layout::right_to_left(
                                                                    egui::Align::Center,
                                                                ),
                                                                |ui| {
                                                                    ui.add_space(scale(6.0));
                                                                    ui.label(
                                                                        egui::RichText::new(
                                                                            format_saved_at(
                                                                                entry.saved_at,
                                                                            ),
                                                                        )
                                                                        .size(scale(
                                                                            crate::theme::SMALL_FONT,
                                                                        ))
                                                                        .color(crate::theme::text_label()),
                                                                    );
                                                                },
                                                            );
                                                        },
                                                    );
                                                    if let Some(orig) = &entry.original {
                                                        ui.allocate_ui_with_layout(
                                                            egui::vec2(
                                                                ui.available_width(),
                                                                scale(24.0),
                                                            ),
                                                            egui::Layout::left_to_right(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                ui.add_space(scale(6.0));
                                                                ui.label(
                                                                    egui::RichText::new(orig)
                                                                        .size(scale(
                                                                            crate::theme::BODY_FONT,
                                                                        ))
                                                                        .color(crate::theme::text_secondary()),
                                                                );
                                                            },
                                                        );
                                                    }
                                                }
                                                if entries.len() > 50 {
                                                    ui.add_space(scale(4.0));
                                                    ui.label(
                                                        egui::RichText::new(
                                                            t!(
                                                                "dialog.autosave_recovery.more",
                                                                n = entries.len() - 50
                                                            )
                                                            .as_ref(),
                                                        )
                                                        .size(scale(crate::theme::BODY_FONT))
                                                        .color(crate::theme::text_secondary()),
                                                    );
                                                }
                                            });
                                    });
                            },
                            |ui| {
                                use crate::chrome::dialog_buttons::{
                                    DialogButton, dialog_button,
                                };
                                let discard = t!("dialog.autosave_recovery.discard");
                                let restore = t!("dialog.autosave_recovery.restore");
                                let h = crate::scaling::scaled_font(ui.ctx(), 32.0);
                                let gap = crate::scaling::scaled_font(ui.ctx(), 8.0);
                                let avail = ui.available_width();
                                ui.allocate_ui_with_layout(
                                    egui::vec2(avail, h),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = gap;
                                        if dialog_button(
                                            ui,
                                            &DialogButton::danger(discard.as_ref()),
                                        )
                                        .clicked()
                                        {
                                            action = RecoveryAction::Discard;
                                            *show = false;
                                            hide_requested = true;
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if dialog_button(
                                                    ui,
                                                    &DialogButton::primary(restore.as_ref()),
                                                )
                                                .clicked()
                                                {
                                                    action = RecoveryAction::Restore;
                                                    *show = false;
                                                    hide_requested = true;
                                                }
                                            },
                                        );
                                    },
                                );
                            },
                        );
                    });
                });
            if hide_requested {
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        },
    );

    action
}
