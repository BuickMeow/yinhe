//! 从曲目会话来源合成导出确认窗口：先列出将临时读取的源，确认后才读取。

use eframe::egui;
use rust_i18n::t;

use crate::app::song_session_host::{ComposeSource, PendingComposeExport};
use crate::ui_kit::components;
use crate::ui_kit::controls::{self, ButtonKind, ButtonSize};
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

pub(crate) fn viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("song_compose_confirm_dialog")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    None,
    Confirm,
    Cancel,
}

/// 确认窗口内容；独立视口与 kittest 交互回归共用这一实现。
fn contents_ui(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    title: &str,
    is_audio: bool,
    sources: &[ComposeSource],
    audio_stems: &mut bool,
    confirm_label: &str,
) -> Action {
    let window = ui.max_rect();
    ui.painter().rect_filled(window, 0.0, tokens.palette.bg);
    let mut title_close = false;
    components::dialog_titlebar(
        ui,
        tokens,
        title,
        "song_compose_title",
        false,
        &mut title_close,
    );
    let mut action = if title_close {
        Action::Cancel
    } else {
        Action::None
    };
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
            ui.spacing_mut().item_spacing.y = tokens.px(8.0);
            let summary = t!("dialog.compose_export.summary", n = sources.len()).to_string();
            let _ = typography::text_wrapped(
                ui,
                tokens,
                TypeStyle::Body,
                tokens.palette.text,
                &summary,
                ui.available_width().max(1.0),
            );
            if is_audio {
                let mix = t!("dialog.compose_audio.mode_mix");
                let stems = t!("dialog.compose_audio.mode_stems");
                if components::radio_row(ui, tokens, !*audio_stems, mix.as_ref(), 36.0).clicked() {
                    *audio_stems = false;
                }
                if components::radio_row(ui, tokens, *audio_stems, stems.as_ref(), 36.0).clicked() {
                    *audio_stems = true;
                }
            }
            let list_h = ui.available_height().max(tokens.px(80.0));
            let list_rect = egui::Rect::from_min_size(
                ui.cursor().min,
                egui::vec2(ui.available_width(), list_h),
            );
            ui.allocate_rect(list_rect, egui::Sense::hover());
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(list_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
                |ui| {
                    components::card(ui, tokens, tokens.palette.surface, 12.0, 6.0, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("song_compose_sources")
                            .max_height((list_h - tokens.px(12.0)).max(1.0))
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = tokens.px(4.0);
                                for source in sources {
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(ui.available_width(), tokens.px(36.0)),
                                        egui::Layout::top_down(egui::Align::Min),
                                        |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.spacing_mut().item_spacing.y = 0.0;
                                            let _ = typography::text(
                                                ui,
                                                tokens,
                                                TypeStyle::Body,
                                                &source.display_name,
                                            );
                                            let path_galley = typography::layout_truncated(
                                                ui.painter(),
                                                tokens,
                                                TypeStyle::Caption,
                                                tokens.palette.text_2,
                                                &source.path,
                                                (ui.available_width() - tokens.px(12.0)).max(1.0),
                                            );
                                            let (rect, _) = ui.allocate_exact_size(
                                                egui::vec2(ui.available_width(), tokens.px(18.0)),
                                                egui::Sense::hover(),
                                            );
                                            ui.painter().galley(
                                                egui::pos2(
                                                    rect.min.x + tokens.px(10.0),
                                                    rect.center().y - path_galley.size().y * 0.5,
                                                ),
                                                path_galley,
                                                tokens.palette.text_2,
                                            );
                                        },
                                    );
                                }
                            });
                    });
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
    let mut clicked: Option<Action> = None;
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(footer)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = tokens.px(8.0);
            if controls::button_ex(
                ui,
                tokens,
                confirm_label,
                ButtonKind::Primary,
                ButtonSize::Normal,
                None,
                true,
            )
            .clicked()
            {
                clicked = Some(Action::Confirm);
            }
            if controls::button_ex(
                ui,
                tokens,
                t!("common.cancel").as_ref(),
                ButtonKind::Ghost,
                ButtonSize::Normal,
                None,
                true,
            )
            .clicked()
            {
                clicked = Some(Action::Cancel);
            }
        },
    );
    if let Some(a) = clicked {
        action = a;
    }
    action
}

pub(crate) fn show_viewport(
    ctx: &egui::Context,
    pending: Option<&mut PendingComposeExport>,
) -> Action {
    let Some(pending) = pending else {
        return Action::None;
    };
    let viewport_id = viewport_id();
    crate::chrome::dialog::raise_on_open(ctx, viewport_id);
    let is_audio = pending.targets == crate::app::song_session_host::ComposeTarget::Audio;
    let sources = pending.sources.clone();
    let title = if is_audio {
        t!("dialog.compose_audio.title").to_string()
    } else {
        t!("dialog.compose_export.title").to_string()
    };
    let confirm_label = if is_audio {
        t!("dialog.compose_audio.confirm").to_string()
    } else {
        t!("dialog.compose_export.confirm").to_string()
    };
    let audio_stems = &mut pending.audio_stems;
    let mut action = Action::None;
    ctx.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(
            ctx,
            title.as_ref(),
            if is_audio {
                [560.0, 430.0]
            } else {
                [560.0, 380.0]
            },
            false,
        ),
        |vctx, _class| {
            crate::theme::apply_to_ctx(vctx.ctx());
            let mut hide = false;
            if vctx.input(|i| i.viewport().close_requested())
                || vctx.input(|i| i.key_pressed(egui::Key::Escape))
            {
                action = Action::Cancel;
                hide = true;
            }
            let tokens = Tokens::new(vctx.ctx(), crate::theme::dark_mode());
            let ui_action = egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(tokens.palette.bg)
                        .inner_margin(egui::Margin::same(0)),
                )
                .show(vctx, |ui| {
                    contents_ui(
                        ui,
                        &tokens,
                        title.as_ref(),
                        is_audio,
                        &sources,
                        audio_stems,
                        confirm_label.as_str(),
                    )
                })
                .inner;
            if ui_action != Action::None {
                action = ui_action;
                hide = true;
            }
            if hide {
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                crate::chrome::dialog::mark_viewport_closed(vctx.ctx(), viewport_id);
            }
        },
    );
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable as _;

    struct State {
        is_audio: bool,
        sources: Vec<ComposeSource>,
        audio_stems: bool,
        action: Action,
    }

    fn sources() -> Vec<ComposeSource> {
        vec![
            ComposeSource {
                path: "/demo/音乐.yin".into(),
                display_name: "音乐".into(),
                alignment_origin: 0,
            },
            ComposeSource {
                path: "/demo/FX.yin".into(),
                display_name: "FX".into(),
                alignment_origin: 480,
            },
        ]
    }

    fn harness(is_audio: bool, audio_stems: bool) -> egui_kittest::Harness<'static, State> {
        let state = State {
            is_audio,
            sources: sources(),
            audio_stems,
            action: Action::None,
        };
        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            })
            .allow_missing_glyphs()
            .with_size(egui::vec2(560.0, 430.0))
            .build_ui_state(
                |ui, state: &mut State| {
                    let tokens = Tokens::new(ui.ctx(), true);
                    let title = if state.is_audio {
                        t!("dialog.compose_audio.title")
                    } else {
                        t!("dialog.compose_export.title")
                    };
                    let confirm = if state.is_audio {
                        t!("dialog.compose_audio.confirm")
                    } else {
                        t!("dialog.compose_export.confirm")
                    };
                    state.action = contents_ui(
                        ui,
                        &tokens,
                        title.as_ref(),
                        state.is_audio,
                        &state.sources,
                        &mut state.audio_stems,
                        confirm.as_ref(),
                    );
                },
                state,
            );
        harness.step();
        harness.step();
        harness
    }

    #[test]
    fn audio_mode_radio_switches_between_mix_and_stems_and_actions_work() {
        let stems_label = t!("dialog.compose_audio.mode_stems").to_string();
        let mix_label = t!("dialog.compose_audio.mode_mix").to_string();
        let confirm_label = t!("dialog.compose_audio.confirm").to_string();
        let cancel_label = t!("common.cancel").to_string();

        let mut h = harness(true, false);
        assert!(!h.state().audio_stems, "默认应为整曲总混");
        assert_eq!(
            h.query_all_by_role(egui::Role::RadioButton).count(),
            2,
            "音频目标应显示整曲总混/分轨两个单选项"
        );
        h.get_by_role_and_label(egui::Role::RadioButton, &stems_label)
            .click();
        h.step();
        assert!(h.state().audio_stems, "点击分轨应切换模式");
        h.get_by_role_and_label(egui::Role::Button, &confirm_label)
            .click();
        h.step();
        assert_eq!(h.state().action, Action::Confirm);
        assert!(h.state().audio_stems, "确认时应保留已选分轨模式");

        h.get_by_role_and_label(egui::Role::RadioButton, &mix_label)
            .click();
        h.step();
        assert!(!h.state().audio_stems, "切回整曲总混应清除分轨标记");
        h.get_by_role_and_label(egui::Role::Button, &cancel_label)
            .click();
        h.step();
        assert_eq!(h.state().action, Action::Cancel);
    }

    #[test]
    fn midi_target_has_no_audio_mode_radios() {
        let mut h = harness(false, false);
        assert_eq!(
            h.query_all_by_role(egui::Role::RadioButton).count(),
            0,
            "MIDI 目标不应显示音频模式单选"
        );
        let cancel_label = t!("common.cancel").to_string();
        h.get_by_role_and_label(egui::Role::Button, &cancel_label)
            .click();
        h.step();
        assert_eq!(h.state().action, Action::Cancel);
    }
}
