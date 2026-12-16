//! 自动保存恢复弹窗：启动时发现上次异常退出留下的备份，询问是否恢复。

use eframe::egui;
use rust_i18n::t;

use crate::app::autosave::AutoSaveEntry;
use crate::ui_kit::components;
use crate::ui_kit::controls::{self, ButtonKind};
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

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
    let title = t!("dialog.autosave_recovery.title").to_string();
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
                // 每个条目按「文件名 + 原文件名」占行；额外预留一行，保证列表最小高度
                // (72) 与正文顶部内边距后仍不侵入底部按钮区（中文/英文文案高度不变）。
                entries
                    .iter()
                    .take(5)
                    .map(|e| 1 + usize::from(e.original.is_some()))
                    .sum::<usize>()
                    + 1,
            ),
            true,
        ),
        |vctx, _class| {
            if vctx.input(|i| i.viewport().close_requested()) {
                // 关闭窗口 = 本次不处理（备份保留，下次启动再询问）
                *show = false;
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
            let tokens = Tokens::new(vctx.ctx(), crate::theme::dark_mode());
            let mut hide_requested = false;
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
                        "autosave_recovery",
                        true,
                        &mut title_close,
                    );
                    if title_close {
                        *show = false;
                        hide_requested = true;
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
                            ui.spacing_mut().item_spacing.y = tokens.px(10.0);
                            let width = ui.available_width().max(1.0);
                            let _ = typography::text_wrapped(
                                ui,
                                &tokens,
                                TypeStyle::Caption,
                                tokens.palette.text_2,
                                t!("dialog.autosave_recovery.desc").as_ref(),
                                width,
                            );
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
                                                .id_salt("autosave_recovery_list")
                                                .max_height((list_h - tokens.px(12.0)).max(1.0))
                                                .auto_shrink([false, true])
                                                .show(ui, |ui| {
                                                    ui.set_width(ui.available_width());
                                                    ui.spacing_mut().item_spacing.y = 0.0;
                                                    for (idx, entry) in
                                                        entries.iter().take(50).enumerate()
                                                    {
                                                        if idx > 0 {
                                                            ui.add_space(tokens.px(4.0));
                                                            let (line, _) = ui.allocate_exact_size(
                                                                egui::vec2(
                                                                    ui.available_width(),
                                                                    1.0,
                                                                ),
                                                                egui::Sense::hover(),
                                                            );
                                                            ui.painter().hline(
                                                                line.x_range(),
                                                                line.center().y,
                                                                egui::Stroke::new(
                                                                    1.0,
                                                                    tokens.palette.border,
                                                                ),
                                                            );
                                                            ui.add_space(tokens.px(4.0));
                                                        }
                                                        components::list_info_row(
                                                            ui,
                                                            &tokens,
                                                            &entry.name,
                                                            &format_saved_at(entry.saved_at),
                                                            36.0,
                                                        );
                                                        if let Some(orig) = &entry.original {
                                                            let (rect, _) = ui.allocate_exact_size(
                                                                egui::vec2(
                                                                    ui.available_width(),
                                                                    tokens.px(24.0),
                                                                ),
                                                                egui::Sense::hover(),
                                                            );
                                                            let galley =
                                                                typography::layout_truncated(
                                                                    ui.painter(),
                                                                    &tokens,
                                                                    TypeStyle::Caption,
                                                                    tokens.palette.text_2,
                                                                    orig,
                                                                    (rect.width()
                                                                        - tokens.px(16.0))
                                                                    .max(1.0),
                                                                );
                                                            ui.painter().galley(
                                                                egui::pos2(
                                                                    rect.min.x + tokens.px(10.0),
                                                                    rect.center().y
                                                                        - galley.size().y * 0.5,
                                                                ),
                                                                galley,
                                                                tokens.palette.text_2,
                                                            );
                                                        }
                                                    }
                                                    if entries.len() > 50 {
                                                        ui.add_space(tokens.px(4.0));
                                                        let _ = typography::text_wrapped(
                                                            ui,
                                                            &tokens,
                                                            TypeStyle::Body,
                                                            tokens.palette.text_2,
                                                            t!(
                                                                "dialog.autosave_recovery.more",
                                                                n = entries.len() - 50
                                                            )
                                                            .as_ref(),
                                                            ui.available_width(),
                                                        );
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
                            let discard = t!("dialog.autosave_recovery.discard");
                            let restore = t!("dialog.autosave_recovery.restore");
                            if controls::button(
                                ui,
                                &tokens,
                                discard.as_ref(),
                                ButtonKind::Danger,
                                true,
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
                                    if controls::button(
                                        ui,
                                        &tokens,
                                        restore.as_ref(),
                                        ButtonKind::Primary,
                                        true,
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
                });
            if hide_requested {
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        },
    );

    action
}
