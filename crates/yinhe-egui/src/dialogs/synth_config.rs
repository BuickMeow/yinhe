//! 内置 Yinhe 音源的配置窗口（虚拟乐器界面）：配置该源通道使用的音色库。
//!
//! 与 VST 插件"每个实例有自己的界面"对应——Yinhe 是内置合成器，此窗口就是
//! 它的"界面"：
//! - 默认使用**全局音色库**（设置 → 音色库）；
//! - 可为当前通道单独配置一组音色库（随工程保存；同一通道多轨共享）。

use std::cell::RefCell;
use std::rc::Rc;

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::audio_settings::FileDialogKind;
use yinhe_editor_core::config::SfEntry;

use crate::app::App;

/// 配置窗口 id：每个源通道一个（可同时打开多个通道的配置）。
pub(crate) fn viewport_id(channel: u8) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("synth_config_dialog", channel))
}

/// 显示 Yinhe 配置窗口；返回 true = 配置有变更（调用方需重载音频）。
pub(crate) fn show_viewport(app: &mut App, ctx: &egui::Context) -> bool {
    let Some(channel) = app.mix_host.ui.synth_config_for else {
        return false;
    };
    let Some(idx) = app.docs.workspace_mut().active_doc else {
        return false;
    };

    // 快照出本帧要编辑的数据（闭包内不借用 app）。
    let overrides = app.docs.workspace_mut().documents[idx]
        .edit
        .project_sf
        .overrides
        .clone();
    let global_entries = app.settings.audio_mut().global_sf_config.entries.clone();
    let soundfont_dir = app
        .settings
        .audio_mut()
        .dialog_dir(FileDialogKind::SoundFont)
        .map(str::to_owned);
    let label = crate::mix::channel_label(channel);
    let title = format!("Yinhe · {label}");

    let viewport_id = viewport_id(channel);
    crate::chrome::dialog::raise_on_open(ctx, viewport_id);
    let open_rc = Rc::new(RefCell::new(true));
    let open_out = Rc::clone(&open_rc);
    let changed_rc = Rc::new(RefCell::new(false));
    let changed_out = Rc::clone(&changed_rc);
    let ctx_clone = ctx.clone();

    let overrides_rc = Rc::new(RefCell::new(overrides));
    let overrides_out = Rc::clone(&overrides_rc);

    ctx_clone.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(&ctx_clone, &title, [400.0, 420.0], true),
        move |vctx, _class| {
            let mut overrides = overrides_rc.borrow_mut();
            let mut use_global = !overrides.iter().any(|(c, _)| *c == channel);
            let mut close = false;
            if vctx.input(|i| i.viewport().close_requested()) {
                close = true;
            }
            egui::CentralPanel::default()
                .frame(egui::Frame {
                    fill: crate::theme::app_bg(),
                    ..Default::default()
                })
                .show(vctx, |ui| {
                    crate::chrome::dialog::title_bar(ui, &title, &mut close, true);
                    crate::chrome::dialog::body_frame().show(ui, |ui| {
                        // ── 模式选择：默认（全局） / 此通道专用 ──
                        let use_global_label = t!("soundfont.use_global").to_string();
                        let use_channel_label = t!("soundfont.use_channel").to_string();
                        let mut switch_to_global = false;
                        let mut switch_to_channel = false;
                        crate::widgets::rows::list_card(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            if mode_row(ui, use_global, use_global_label.as_ref()) {
                                if !use_global {
                                    use_global = true;
                                    switch_to_global = true;
                                }
                            }
                            if mode_row(ui, !use_global, use_channel_label.as_ref()) {
                                if use_global {
                                    use_global = false;
                                    switch_to_channel = true;
                                }
                            }
                        });
                        if switch_to_global {
                            overrides.retain(|(c, _)| *c != channel);
                            *changed_rc.borrow_mut() = true;
                        }
                        if switch_to_channel {
                            if !overrides.iter().any(|(c, _)| *c == channel) {
                                overrides.push((channel, Vec::new()));
                            }
                            *changed_rc.borrow_mut() = true;
                        }

                        ui.add_space(crate::theme::GAP);
                        let ctx = ui.ctx().clone();
                        let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);

                        if use_global {
                            ui.label(
                                egui::RichText::new(t!("soundfont.global_hint"))
                                    .size(scale(crate::theme::BODY_FONT))
                                    .color(crate::theme::text_secondary()),
                            );
                            ui.add_space(crate::theme::GAP_SM);
                            ui.label(
                                egui::RichText::new(t!("soundfont.global_current"))
                                    .size(scale(crate::theme::SUB_TITLE_FONT))
                                    .color(crate::theme::text_primary()),
                            );
                            ui.add_space(crate::theme::GAP_SM);
                            crate::widgets::rows::list_card(ui, |ui| {
                                ui.add_space(scale(8.0));
                                if global_entries.is_empty() {
                                    ui.label(
                                        egui::RichText::new(t!("soundfont.not_configured"))
                                            .size(scale(crate::theme::BODY_FONT))
                                            .color(crate::theme::text_secondary()),
                                    );
                                } else {
                                    for e in &global_entries {
                                        let color = if e.enabled {
                                            crate::theme::text_primary()
                                        } else {
                                            crate::theme::text_disabled()
                                        };
                                        ui.label(
                                            egui::RichText::new(&e.name)
                                                .size(scale(crate::theme::BODY_FONT))
                                                .color(color),
                                        );
                                    }
                                }
                                ui.add_space(scale(8.0));
                            });
                            ui.add_space(crate::theme::GAP);
                            ui.label(
                                egui::RichText::new(t!("soundfont.edit_in_settings"))
                                    .size(scale(crate::theme::BODY_FONT))
                                    .color(crate::theme::text_secondary()),
                            );
                        } else {
                            // 工具栏在列表上方（sf_list 的滚动区占满剩余高度）。
                            ui.horizontal(|ui| {
                                let entries = overrides
                                    .iter_mut()
                                    .find(|(c, _)| *c == channel)
                                    .map(|(_, e)| e);
                                let Some(entries) = entries else {
                                    return;
                                };
                                if crate::widgets::flat::flat_button_filled_auto(
                                    ui,
                                    t!("soundfont.add").as_ref(),
                                    true,
                                )
                                .clicked()
                                    && let Some(paths) =
                                        crate::file_dialog::with_dir(soundfont_dir.as_deref())
                                            .add_filter("SoundFont", &["sf2", "sfz"])
                                            .pick_files()
                                {
                                    for path in paths {
                                        let name = path
                                            .file_stem()
                                            .and_then(|n| n.to_str())
                                            .unwrap_or("SoundFont")
                                            .to_string();
                                        entries.push(SfEntry {
                                            path: path.to_string_lossy().to_string(),
                                            name,
                                            enabled: true,
                                        });
                                    }
                                    *changed_rc.borrow_mut() = true;
                                }
                                if crate::widgets::flat::flat_button_filled_auto(
                                    ui,
                                    t!("common.clear").as_ref(),
                                    true,
                                )
                                .clicked()
                                {
                                    entries.clear();
                                    *changed_rc.borrow_mut() = true;
                                }
                            });
                            ui.add_space(4.0);
                            let salt = format!("chan{channel}");
                            let entries = overrides
                                .iter_mut()
                                .find(|(c, _)| *c == channel)
                                .map(|(_, e)| e);
                            if let Some(entries) = entries
                                && crate::dialogs::sf_list::sf_list(ui, entries, &salt)
                            {
                                *changed_rc.borrow_mut() = true;
                            }
                        }
                    });
                });
            if close {
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                *open_out.borrow_mut() = false;
            }
        },
    );

    let changed = *changed_out.borrow();
    if changed {
        // 变更写回工程（保存快照再写入 .yin）。
        let overrides = overrides_out.borrow();
        app.docs.workspace_mut().documents[idx]
            .edit
            .project_sf
            .overrides = overrides.clone();
    }
    if !*open_rc.borrow() {
        app.mix_host.ui.synth_config_for = None;
    }
    changed
}

/// 模式单选行：圆点在左、文字在后，整行可点，选中行柔色强调底。
fn mode_row(ui: &mut egui::Ui, selected: bool, label: &str) -> bool {
    let ctx = ui.ctx().clone();
    let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
    let h = scale(36.0);
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::click());
    let radius = scale(8.0);
    if selected {
        let tint = yinhe_theme::egui_colors::mix(
            crate::theme::control_bg(),
            crate::theme::accent_active(),
            0.14,
        );
        ui.painter().rect_filled(rect, radius, tint);
    } else if resp.hovered() {
        ui.painter().rect_filled(
            rect,
            radius,
            crate::theme::hover_color(crate::theme::control_bg()),
        );
    }
    let r = crate::widgets::radio::radius(&ctx);
    let center = egui::pos2(rect.min.x + scale(16.0) + r, rect.center().y);
    crate::widgets::radio::paint_radio(ui.painter(), center, r, selected, resp.hovered());
    ui.painter().text(
        egui::pos2(center.x + r + scale(8.0), rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(scale(crate::theme::BODY_FONT)),
        crate::theme::text_primary(),
    );
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), selected, label)
    });
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}
