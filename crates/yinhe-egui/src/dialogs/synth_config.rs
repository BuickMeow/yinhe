//! 内置合成器的配置窗口（虚拟乐器界面）：配置该源通道使用的音色库。
//!
//! 与 VST 插件"每个实例有自己的界面"对应——内置合成器作为虚拟乐器，
//! 此窗口就是它的"界面"：
//! - 默认使用**全局音色库**（设置 → 音色库）；
//! - 可为当前通道单独配置一组音色库（随工程保存；同一通道多轨共享）。

use std::cell::RefCell;
use std::rc::Rc;

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::audio_settings::FileDialogKind;
use yinhe_editor_core::config::SfEntry;

use crate::app::App;
use crate::ui_kit::components;
use crate::ui_kit::controls::{self, ButtonKind, ButtonSize};
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

/// 配置窗口 id：每个源通道一个（可同时打开多个通道的配置）。
pub(crate) fn viewport_id(channel: u8) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("synth_config_dialog", channel))
}

/// 显示内置合成器配置窗口；返回 true = 配置有变更（调用方需重载音频）。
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
    let label = crate::channel_labels::channel_label(channel);
    let title = format!("{} · {label}", t!("dock.builtin_synth"));

    let viewport_id = viewport_id(channel);
    let sf_dialog_id = egui::Id::unique(("yinhe_synth_sf_dialog", channel));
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
            if let Some(paths) = crate::file_dialog::take_ui_result(vctx.ctx(), sf_dialog_id)
                .and_then(crate::file_dialog::DialogAnswer::into_multiple)
                && let Some(entries) = overrides
                    .iter_mut()
                    .find(|(c, _)| *c == channel)
                    .map(|(_, entries)| entries)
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
            let mut use_global = !overrides.iter().any(|(c, _)| *c == channel);
            let mut close = false;
            if vctx.input(|i| i.viewport().close_requested()) {
                close = true;
            }
            let tokens = Tokens::new(vctx.ctx(), crate::theme::dark_mode());
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(tokens.palette.bg)
                        .inner_margin(egui::Margin::same(0)),
                )
                .show(vctx, |ui| {
                    let window = ui.max_rect();
                    ui.painter().rect_filled(window, 0.0, tokens.palette.bg);
                    let title_id = format!("synth_config_{channel}");
                    let bar = components::dialog_titlebar(
                        ui, &tokens, &title, &title_id, true, &mut close,
                    );
                    let body = egui::Rect::from_min_max(
                        egui::pos2(
                            window.min.x + tokens.px(20.0),
                            bar.rect.max.y + tokens.px(14.0),
                        ),
                        egui::pos2(
                            window.max.x - tokens.px(20.0),
                            window.max.y - tokens.px(18.0),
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
                            let clear_confirm_id =
                                ui.make_persistent_id(("synth_clear_sf_confirm", channel));
                            let switch_confirm_id =
                                ui.make_persistent_id(("synth_use_global_confirm", channel));
                            let channel_count = overrides
                                .iter()
                                .find(|(c, _)| *c == channel)
                                .map_or(0, |(_, entries)| entries.len());

                            // ── 模式选择：默认（全局） / 此通道专用 ──
                            let use_global_label = t!("soundfont.use_global").to_string();
                            let use_channel_label = t!("soundfont.use_channel").to_string();
                            let mut switch_to_global = false;
                            let mut switch_to_channel = false;
                            let mut request_switch_global = false;
                            components::panel_card(ui, &tokens, 6.0, 6.0, |ui| {
                                ui.spacing_mut().item_spacing.y = tokens.px(2.0);
                                if components::radio_row(
                                    ui,
                                    &tokens,
                                    use_global,
                                    &use_global_label,
                                    36.0,
                                )
                                .clicked()
                                    && !use_global
                                {
                                    if channel_count == 0 {
                                        use_global = true;
                                        switch_to_global = true;
                                    } else {
                                        request_switch_global = true;
                                    }
                                }
                                if components::radio_row(
                                    ui,
                                    &tokens,
                                    !use_global,
                                    &use_channel_label,
                                    36.0,
                                )
                                .clicked()
                                    && use_global
                                {
                                    use_global = false;
                                    switch_to_channel = true;
                                }
                            });
                            if request_switch_global {
                                crate::dialogs::confirm::request(ui.ctx(), switch_confirm_id);
                            }
                            let switch_title = t!("confirm.use_global_soundfonts.title");
                            let switch_message = t!(
                                "confirm.use_global_soundfonts.message",
                                count = channel_count
                            );
                            if crate::dialogs::confirm::show_pending(
                                ui.ctx(),
                                switch_confirm_id,
                                switch_title.as_ref(),
                                switch_message.as_ref(),
                                t!("common.confirm").as_ref(),
                            ) == Some(true)
                            {
                                use_global = true;
                                switch_to_global = true;
                            }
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

                            if use_global {
                                let _ = typography::text_wrapped(
                                    ui,
                                    &tokens,
                                    TypeStyle::Caption,
                                    tokens.palette.text_2,
                                    t!("soundfont.global_hint").as_ref(),
                                    width,
                                );
                                ui.add_space(tokens.px(6.0));
                                let _ = typography::text(
                                    ui,
                                    &tokens,
                                    TypeStyle::H2,
                                    t!("soundfont.global_current").as_ref(),
                                );
                                components::panel_card(ui, &tokens, 14.0, 14.0, |ui| {
                                    if global_entries.is_empty() {
                                        let _ = typography::text_wrapped(
                                            ui,
                                            &tokens,
                                            TypeStyle::Caption,
                                            tokens.palette.text_3,
                                            t!("soundfont.not_configured").as_ref(),
                                            ui.available_width(),
                                        );
                                    } else {
                                        ui.spacing_mut().item_spacing.y = tokens.px(4.0);
                                        for e in &global_entries {
                                            let color = if e.enabled {
                                                tokens.palette.text
                                            } else {
                                                tokens.palette.text_3
                                            };
                                            let galley = typography::layout_truncated(
                                                ui.painter(),
                                                &tokens,
                                                TypeStyle::Body,
                                                color,
                                                &e.name,
                                                ui.available_width(),
                                            );
                                            ui.painter().galley(ui.cursor().min, galley, color);
                                            ui.add_space(tokens.px(20.0));
                                        }
                                    }
                                });
                                let _ = typography::text_wrapped(
                                    ui,
                                    &tokens,
                                    TypeStyle::Caption,
                                    tokens.palette.text_2,
                                    t!("soundfont.edit_in_settings").as_ref(),
                                    width,
                                );
                            } else {
                                let entries = overrides
                                    .iter_mut()
                                    .find(|(c, _)| *c == channel)
                                    .map(|(_, e)| e);
                                let Some(entries) = entries else {
                                    return;
                                };
                                let mut clear_requested = false;
                                ui.allocate_ui_with_layout(
                                    egui::vec2(width, tokens.px(28.0)),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = tokens.px(8.0);
                                        let add_label = t!("soundfont.add").to_string();
                                        if controls::button_ex(
                                            ui,
                                            &tokens,
                                            &add_label,
                                            ButtonKind::Primary,
                                            ButtonSize::Small,
                                            None,
                                            true,
                                        )
                                        .clicked()
                                        {
                                            let dialog = crate::file_dialog::with_dir(
                                                soundfont_dir.as_deref(),
                                            )
                                            .add_filter("SoundFont", &["sf2", "sfz"]);
                                            crate::file_dialog::request_ui(
                                                ui.ctx(),
                                                sf_dialog_id,
                                                crate::file_dialog::multiple(dialog.pick_files()),
                                            );
                                        }
                                        let clear_label = t!("common.clear").to_string();
                                        if controls::button_ex(
                                            ui,
                                            &tokens,
                                            &clear_label,
                                            ButtonKind::Ghost,
                                            ButtonSize::Small,
                                            None,
                                            true,
                                        )
                                        .clicked()
                                            && !entries.is_empty()
                                        {
                                            clear_requested = true;
                                        }
                                    },
                                );
                                if clear_requested {
                                    crate::dialogs::confirm::request(ui.ctx(), clear_confirm_id);
                                }
                                let clear_title = t!("confirm.clear_channel_soundfonts.title");
                                let clear_message = t!(
                                    "confirm.clear_channel_soundfonts.message",
                                    count = entries.len()
                                );
                                if crate::dialogs::confirm::show_pending(
                                    ui.ctx(),
                                    clear_confirm_id,
                                    clear_title.as_ref(),
                                    clear_message.as_ref(),
                                    t!("common.confirm").as_ref(),
                                ) == Some(true)
                                {
                                    entries.clear();
                                    *changed_rc.borrow_mut() = true;
                                }
                                ui.add_space(tokens.px(2.0));
                                let salt = format!("chan{channel}");
                                if crate::dialogs::sf_list::sf_list(ui, entries, &salt) {
                                    *changed_rc.borrow_mut() = true;
                                }
                            }
                        },
                    );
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
