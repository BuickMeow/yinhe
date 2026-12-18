//! 曲目会话管理窗口与卸载确认窗口。
//!
//! 曲目会话只把多份独立 `.yin` 在应用内实时拼接；这里不创建清单文件，
//! 不向 `.yin` 写入引用。历史记录来自应用本地设置。

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::song_session::SourceDiskState;

use crate::app::song_session_host::PendingSessionUnload;
use crate::ui_kit::components;
use crate::ui_kit::controls::{self, ButtonKind, ButtonSize};
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

pub(crate) fn viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("song_session_dialog")
}

pub(crate) fn unload_viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("song_session_unload_dialog")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SourceRow {
    pub instance_id: String,
    pub name: String,
    pub loaded: bool,
    pub active: bool,
    pub disk: SourceDiskState,
    pub track_count: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HistoryRow {
    pub session_id: String,
    pub name: String,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    None,
    NewSession,
    OpenHistory(String),
    RemoveHistory(String),
    AddSources,
    Close,
    Load(String),
    Unload(String),
    Activate(String),
    RemoveSource(String),
    Relocate(String),
    MergeSources,
    SaveSelectedTracks,
    ComposeExport,
    ComposeAudio,
}

fn status_key(disk: SourceDiskState) -> &'static str {
    match disk {
        SourceDiskState::Missing => "song_session.source_status.missing",
        SourceDiskState::Changed => "song_session.source_status.changed",
        SourceDiskState::Unknown => "song_session.source_status.unknown",
        SourceDiskState::Ready => "song_session.source_status.ready",
    }
}

fn footer_rect(tokens: &Tokens, window: egui::Rect) -> egui::Rect {
    egui::Rect::from_min_max(
        egui::pos2(
            window.min.x + tokens.px(20.0),
            window.max.y - tokens.px(50.0),
        ),
        egui::pos2(
            window.max.x - tokens.px(20.0),
            window.max.y - tokens.px(18.0),
        ),
    )
}

pub(crate) fn show_viewport(
    ctx: &egui::Context,
    open: &mut bool,
    session_name: Option<&str>,
    name_draft: &mut String,
    sources: &[SourceRow],
    history: &[HistoryRow],
) -> Action {
    if !*open {
        return Action::None;
    }
    let viewport_id = viewport_id();
    crate::chrome::dialog::raise_on_open(ctx, viewport_id);
    let title = t!("file.song_session").to_string();
    let mut action = Action::None;
    ctx.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(ctx, title.as_ref(), [580.0, 480.0], true),
        |vctx, _class| {
            crate::theme::apply_to_ctx(vctx.ctx());
            if vctx.input(|i| i.viewport().close_requested()) {
                *open = false;
                action = Action::Close;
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
                    components::dialog_titlebar(
                        ui,
                        &tokens,
                        title.as_ref(),
                        "song_session_title",
                        false,
                        &mut title_close,
                    );
                    if title_close {
                        *open = false;
                        hide_requested = true;
                        action = Action::Close;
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
                    let footer = footer_rect(&tokens, window);

                    if session_name.is_some() {
                        // ── 会话视图：来源列表 + 添加来源 ──
                        ui.scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(body)
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                            |ui| {
                                ui.set_width(ui.available_width().max(1.0));
                                ui.spacing_mut().item_spacing.y = tokens.px(8.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = tokens.px(8.0);
                                    ui.add(
                                        egui::TextEdit::singleline(name_draft)
                                            .hint_text(t!("song_session.name").as_ref())
                                            .desired_width(tokens.px(260.0)),
                                    );
                                    if controls::button_ex(
                                        ui,
                                        &tokens,
                                        t!("song_session.add_sources").as_ref(),
                                        ButtonKind::Secondary,
                                        ButtonSize::Normal,
                                        None,
                                        true,
                                    )
                                    .clicked()
                                    {
                                        action = Action::AddSources;
                                    }
                                });
                                let list_h = (ui.available_height() - tokens.px(4.0)).max(1.0);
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
                                        components::card(
                                            ui,
                                            &tokens,
                                            tokens.palette.surface,
                                            12.0,
                                            6.0,
                                            |ui| {
                                                egui::ScrollArea::vertical()
                                                    .id_salt("song_session_sources")
                                                    .max_height(
                                                        (list_h - tokens.px(12.0)).max(1.0),
                                                    )
                                                    .auto_shrink([false, true])
                                                    .show(ui, |ui| {
                                                        ui.set_width(ui.available_width());
                                                        ui.spacing_mut().item_spacing.y =
                                                            tokens.px(4.0);
                                                        if sources.is_empty() {
                                                            let _ = typography::text_wrapped(
                                                                ui,
                                                                &tokens,
                                                                TypeStyle::Body,
                                                                tokens.palette.text_2,
                                                                t!("song_session.empty_sources")
                                                                    .as_ref(),
                                                                ui.available_width()
                                                                    .max(1.0)
                                                                    - tokens.px(12.0),
                                                            );
                                                        }
                                                        for (idx, source) in
                                                            sources.iter().enumerate()
                                                        {
                                                            if idx > 0 {
                                                                let (line, _) = ui
                                                                    .allocate_exact_size(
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
                                                            }
                                                            let status_key =
                                                                status_key(source.disk);
                                                            let status =
                                                                t!(status_key).to_string();
                                                            let tracks = source
                                                                .track_count
                                                                .map(|n| {
                                                                    t!(
                                                                        "song_session.track_count",
                                                                        n = n
                                                                    )
                                                                    .to_string()
                                                                })
                                                                .unwrap_or_default();
                                                            let mut load_clicked = false;
                                                            let mut unload_clicked = false;
                                                            let mut activate_clicked = false;
                                                            let mut remove_clicked = false;
                                                            let mut relocate_clicked = false;
                                                            ui.allocate_ui_with_layout(
                                                                egui::vec2(
                                                                    ui.available_width(),
                                                                    tokens.px(40.0),
                                                                ),
                                                                egui::Layout::left_to_right(
                                                                    egui::Align::Center,
                                                                ),
                                                                |ui| {
                                                                    ui.spacing_mut()
                                                                        .item_spacing
                                                                        .x = tokens.px(6.0);
                                                                    ui.vertical(|ui| {
                                                                        ui.spacing_mut()
                                                                            .item_spacing
                                                                            .y = 0.0;
                                                                        ui.set_width(tokens.px(250.0));
                                                                        let name_color = if source
                                                                            .active
                                                                        {
                                                                            tokens.palette.accent
                                                                        } else {
                                                                            tokens.palette.text
                                                                        };
                                                                        let _ = typography::text_colored(
                                                                            ui,
                                                                            &tokens,
                                                                            TypeStyle::Body,
                                                                            name_color,
                                                                            &source.name,
                                                                        );
                                                                        let mut meta =
                                                                            Vec::new();
                                                                        if source.active {
                                                                            meta.push(
                                                                                t!(
                                                                                    "song_session.active"
                                                                                )
                                                                                .to_string(),
                                                                            );
                                                                        }
                                                                        meta.push(status);
                                                                        if !tracks.is_empty() {
                                                                            meta.push(tracks);
                                                                        }
                                                                        let _ = typography::text_colored(
                                                                            ui,
                                                                            &tokens,
                                                                            TypeStyle::Caption,
                                                                            tokens.palette.text_2,
                                                                            &meta.join(" · "),
                                                                        );
                                                                    });
                                                                    ui.with_layout(
                                                                        egui::Layout::right_to_left(
                                                                            egui::Align::Center,
                                                                        ),
                                                                        |ui| {
                                                                            ui.spacing_mut()
                                                                                .item_spacing
                                                                                .x = tokens.px(4.0);
                                                                            if controls::button_ex(
                                                                                ui,
                                                                                &tokens,
                                                                                t!("song_session.action.remove")
                                                                                    .as_ref(),
                                                                                ButtonKind::Ghost,
                                                                                ButtonSize::Small,
                                                                                None,
                                                                                !source.loaded,
                                                                            )
                                                                            .clicked()
                                                                            {
                                                                                remove_clicked = true;
                                                                            }
                                                                            if source.loaded {
                                                                                if !source.active
                                                                                    && controls::button_ex(
                                                                                        ui,
                                                                                        &tokens,
                                                                                        t!("song_session.action.activate")
                                                                                            .as_ref(),
                                                                                        ButtonKind::Secondary,
                                                                                        ButtonSize::Small,
                                                                                        None,
                                                                                        true,
                                                                                    )
                                                                                    .clicked()
                                                                                {
                                                                                    activate_clicked = true;
                                                                                }
                                                                                if controls::button_ex(
                                                                                    ui,
                                                                                    &tokens,
                                                                                    t!("song_session.action.unload")
                                                                                        .as_ref(),
                                                                                    ButtonKind::Secondary,
                                                                                    ButtonSize::Small,
                                                                                    None,
                                                                                    true,
                                                                                )
                                                                                .clicked()
                                                                                {
                                                                                    unload_clicked = true;
                                                                                }
                                                                            } else {
                                                                                if matches!(
                                                                                    source.disk,
                                                                                    SourceDiskState::Missing
                                                                                        | SourceDiskState::Changed
                                                                                ) && controls::button_ex(
                                                                                    ui,
                                                                                    &tokens,
                                                                                    t!("song_session.action.relocate")
                                                                                        .as_ref(),
                                                                                    ButtonKind::Secondary,
                                                                                    ButtonSize::Small,
                                                                                    None,
                                                                                    true,
                                                                                )
                                                                                .clicked()
                                                                                {
                                                                                    relocate_clicked = true;
                                                                                }
                                                                                if controls::button_ex(
                                                                                    ui,
                                                                                    &tokens,
                                                                                    t!("song_session.action.load").as_ref(),
                                                                                    ButtonKind::Primary,
                                                                                    ButtonSize::Small,
                                                                                    None,
                                                                                    !matches!(
                                                                                        source.disk,
                                                                                        SourceDiskState::Missing
                                                                                    ),
                                                                                )
                                                                                .clicked()
                                                                                {
                                                                                    load_clicked = true;
                                                                                }
                                                                            }
                                                                        },
                                                                    );
                                                                },
                                                            );
                                                            if load_clicked {
                                                                action =
                                                                    Action::Load(source.instance_id.clone());
                                                            } else if unload_clicked {
                                                                action = Action::Unload(
                                                                    source.instance_id.clone(),
                                                                );
                                                            } else if activate_clicked {
                                                                action = Action::Activate(
                                                                    source.instance_id.clone(),
                                                                );
                                                            } else if remove_clicked {
                                                                action = Action::RemoveSource(
                                                                    source.instance_id.clone(),
                                                                );
                                                            } else if relocate_clicked {
                                                                action = Action::Relocate(
                                                                    source.instance_id.clone(),
                                                                );
                                                            }
                                                        }
                                                    });
                                            },
                                        );
                                    },
                                );
                            },
                        );
                    } else {
                        // ── 历史视图：本地曲目会话条目 ──
                        ui.scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(body)
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                            |ui| {
                                ui.set_width(ui.available_width().max(1.0));
                                ui.spacing_mut().item_spacing.y = tokens.px(6.0);
                                let _ = typography::text(
                                    ui,
                                    &tokens,
                                    TypeStyle::H2,
                                    t!("song_session.history_title").as_ref(),
                                );
                                let list_h = (ui.available_height() - tokens.px(4.0)).max(1.0);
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
                                        components::card(
                                            ui,
                                            &tokens,
                                            tokens.palette.surface,
                                            12.0,
                                            6.0,
                                            |ui| {
                                                egui::ScrollArea::vertical()
                                                    .id_salt("song_session_history")
                                                    .max_height(
                                                        (list_h - tokens.px(12.0)).max(1.0),
                                                    )
                                                    .auto_shrink([false, true])
                                                    .show(ui, |ui| {
                                                        ui.set_width(ui.available_width());
                                                        ui.spacing_mut().item_spacing.y =
                                                            tokens.px(4.0);
                                                        if history.is_empty() {
                                                            let _ = typography::text_wrapped(
                                                                ui,
                                                                &tokens,
                                                                TypeStyle::Body,
                                                                tokens.palette.text_2,
                                                                t!("song_session.history_empty")
                                                                    .as_ref(),
                                                                ui.available_width()
                                                                    .max(1.0)
                                                                    - tokens.px(12.0),
                                                            );
                                                        }
                                                        for (idx, row) in
                                                            history.iter().enumerate()
                                                        {
                                                            if idx > 0 {
                                                                let (line, _) = ui
                                                                    .allocate_exact_size(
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
                                                            }
                                                            let mut open_clicked = false;
                                                            let mut remove_clicked = false;
                                                            ui.allocate_ui_with_layout(
                                                                egui::vec2(
                                                                    ui.available_width(),
                                                                    tokens.px(40.0),
                                                                ),
                                                                egui::Layout::left_to_right(
                                                                    egui::Align::Center,
                                                                ),
                                                                |ui| {
                                                                    ui.spacing_mut()
                                                                        .item_spacing
                                                                        .x = tokens.px(6.0);
                                                                    ui.vertical(|ui| {
                                                                        ui.spacing_mut()
                                                                            .item_spacing
                                                                            .y = 0.0;
                                                                        ui.set_width(tokens.px(400.0));
                                                                        let _ = typography::text(
                                                                            ui,
                                                                            &tokens,
                                                                            TypeStyle::Body,
                                                                            &row.name,
                                                                        );
                                                                        let _ = typography::text_colored(
                                                                            ui,
                                                                            &tokens,
                                                                            TypeStyle::Caption,
                                                                            tokens.palette.text_2,
                                                                            &row.detail,
                                                                        );
                                                                    });
                                                                    ui.with_layout(
                                                                        egui::Layout::right_to_left(
                                                                            egui::Align::Center,
                                                                        ),
                                                                        |ui| {
                                                                            ui.spacing_mut()
                                                                                .item_spacing
                                                                                .x = tokens.px(4.0);
                                                                            if controls::button_ex(
                                                                                ui,
                                                                                &tokens,
                                                                                t!("song_session.action.remove_history")
                                                                                    .as_ref(),
                                                                                ButtonKind::Ghost,
                                                                                ButtonSize::Small,
                                                                                None,
                                                                                true,
                                                                            )
                                                                            .clicked()
                                                                            {
                                                                                remove_clicked = true;
                                                                            }
                                                                            if controls::button_ex(
                                                                                ui,
                                                                                &tokens,
                                                                                t!("song_session.action.open_history")
                                                                                    .as_ref(),
                                                                                ButtonKind::Primary,
                                                                                ButtonSize::Small,
                                                                                None,
                                                                                true,
                                                                            )
                                                                            .clicked()
                                                                            {
                                                                                open_clicked = true;
                                                                            }
                                                                        },
                                                                    );
                                                                },
                                                            );
                                                            if open_clicked {
                                                                action = Action::OpenHistory(
                                                                    row.session_id.clone(),
                                                                );
                                                            } else if remove_clicked {
                                                                action = Action::RemoveHistory(
                                                                    row.session_id.clone(),
                                                                );
                                                            }
                                                        }
                                                    });
                                            },
                                        );
                                    },
                                );
                            },
                        );
                    }

                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(footer)
                            .layout(egui::Layout::right_to_left(egui::Align::Center)),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = tokens.px(8.0);
                            let close_label = t!("song_session.close").to_string();
                            if controls::button_ex(
                                ui,
                                &tokens,
                                close_label.as_str(),
                                ButtonKind::Ghost,
                                ButtonSize::Normal,
                                None,
                                true,
                            )
                            .clicked()
                            {
                                *open = false;
                                hide_requested = true;
                                action = Action::Close;
                            }
                            if session_name.is_some() {
                                let audio_label =
                                    t!("song_session.compose_audio").to_string();
                                if controls::button_ex(
                                    ui,
                                    &tokens,
                                    audio_label.as_str(),
                                    ButtonKind::Secondary,
                                    ButtonSize::Normal,
                                    None,
                                    true,
                                )
                                .clicked()
                                {
                                    action = Action::ComposeAudio;
                                }
                                let compose_label =
                                    t!("song_session.compose_export").to_string();
                                if controls::button_ex(
                                    ui,
                                    &tokens,
                                    compose_label.as_str(),
                                    ButtonKind::Secondary,
                                    ButtonSize::Normal,
                                    None,
                                    true,
                                )
                                .clicked()
                                {
                                    action = Action::ComposeExport;
                                }
                                let merge_label = t!("song_session.merge_sources").to_string();
                                if controls::button_ex(
                                    ui,
                                    &tokens,
                                    merge_label.as_str(),
                                    ButtonKind::Secondary,
                                    ButtonSize::Normal,
                                    None,
                                    true,
                                )
                                .clicked()
                                {
                                    action = Action::MergeSources;
                                }
                                let save_label =
                                    t!("song_session.save_selected").to_string();
                                if controls::button_ex(
                                    ui,
                                    &tokens,
                                    save_label.as_str(),
                                    ButtonKind::Secondary,
                                    ButtonSize::Normal,
                                    None,
                                    true,
                                )
                                .clicked()
                                {
                                    action = Action::SaveSelectedTracks;
                                }
                            }
                            if session_name.is_none() {
                                let new_label = t!("song_session.new").to_string();
                                if controls::button_ex(
                                    ui,
                                    &tokens,
                                    new_label.as_str(),
                                    ButtonKind::Primary,
                                    ButtonSize::Normal,
                                    None,
                                    true,
                                )
                                .clicked()
                                {
                                    action = Action::NewSession;
                                }
                            }
                        },
                    );
                });
            if hide_requested {
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                crate::chrome::dialog::mark_viewport_closed(vctx.ctx(), viewport_id);
            }
        },
    );
    action
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnloadAction {
    None,
    Unload,
    SaveAndUnload,
    DiscardAndUnload,
    Cancel,
}

pub(crate) fn show_unload_viewport(
    ctx: &egui::Context,
    pending: Option<&PendingSessionUnload>,
) -> UnloadAction {
    let Some(pending) = pending else {
        return UnloadAction::None;
    };
    let viewport_id = unload_viewport_id();
    crate::chrome::dialog::raise_on_open(ctx, viewport_id);
    let title = t!("song_session.unload.title").to_string();
    let message = if pending.dirty {
        t!("song_session.unload.dirty_message").to_string()
    } else {
        t!("song_session.unload.clean_message").to_string()
    };
    let mut action = UnloadAction::None;
    ctx.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(
            ctx,
            title.as_ref(),
            [460.0, 200.0],
            false,
        ),
        |vctx, _class| {
            crate::theme::apply_to_ctx(vctx.ctx());
            if vctx.input(|i| i.viewport().close_requested()) {
                action = UnloadAction::Cancel;
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
            let tokens = Tokens::new(vctx.ctx(), crate::theme::dark_mode());
            let mut hide = false;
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
                        title.as_ref(),
                        "song_session_unload_title",
                        false,
                        &mut title_close,
                    );
                    if title_close {
                        action = UnloadAction::Cancel;
                        hide = true;
                    }
                    let body = egui::Rect::from_min_max(
                        egui::pos2(
                            window.min.x + tokens.px(20.0),
                            window.min.y + tokens.px(crate::theme::TITLE_BAR_H + 16.0),
                        ),
                        egui::pos2(
                            window.max.x - tokens.px(20.0),
                            window.max.y - tokens.px(60.0),
                        ),
                    );
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(body)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| {
                            let _ = typography::text_wrapped(
                                ui,
                                &tokens,
                                TypeStyle::Body,
                                tokens.palette.text,
                                &message,
                                ui.available_width().max(1.0),
                            );
                        },
                    );
                    let footer = footer_rect(&tokens, window);
                    let mut clicked: Option<UnloadAction> = None;
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(footer)
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = tokens.px(8.0);
                            if pending.dirty {
                                if controls::button_ex(
                                    ui,
                                    &tokens,
                                    t!("song_session.unload.discard").as_ref(),
                                    ButtonKind::Danger,
                                    ButtonSize::Normal,
                                    None,
                                    true,
                                )
                                .clicked()
                                {
                                    clicked = Some(UnloadAction::DiscardAndUnload);
                                }
                            } else if controls::button_ex(
                                ui,
                                &tokens,
                                t!("song_session.unload.confirm").as_ref(),
                                ButtonKind::Danger,
                                ButtonSize::Normal,
                                None,
                                true,
                            )
                            .clicked()
                            {
                                clicked = Some(UnloadAction::Unload);
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = tokens.px(8.0);
                                    if controls::button_ex(
                                        ui,
                                        &tokens,
                                        t!("common.cancel").as_ref(),
                                        ButtonKind::Ghost,
                                        ButtonSize::Normal,
                                        None,
                                        true,
                                    )
                                    .clicked()
                                    {
                                        clicked = Some(UnloadAction::Cancel);
                                    }
                                    if pending.dirty
                                        && controls::button_ex(
                                            ui,
                                            &tokens,
                                            t!("song_session.unload.save").as_ref(),
                                            ButtonKind::Primary,
                                            ButtonSize::Normal,
                                            None,
                                            true,
                                        )
                                        .clicked()
                                    {
                                        clicked = Some(UnloadAction::SaveAndUnload);
                                    }
                                },
                            );
                        },
                    );
                    if let Some(a) = clicked {
                        action = a;
                        hide = true;
                    }
                });
            if hide {
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                crate::chrome::dialog::mark_viewport_closed(vctx.ctx(), viewport_id);
            }
        },
    );
    action
}
