use std::sync::mpsc;

use eframe::egui;
use rust_i18n::t;

use crate::ui_kit::components;
use crate::ui_kit::controls::{self, ButtonKind};
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

/// 截断字符串到指定最大显示宽度（按字符数估算），超出部分替换为省略号。
/// 返回值是截断后的字符串。注意这是近似值，不同字体宽度略有差异。
fn truncate_name(name: &str, max_chars: usize) -> String {
    if name.chars().count() <= max_chars {
        return name.to_string();
    }
    let truncated: String = name.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{}…", truncated)
}

/// State of the archive picker dialog.
pub(crate) enum ArchivePickerState {
    /// Background thread is opening the archive.
    Opening {
        path: String,
        rx: mpsc::Receiver<
            Result<
                (yinhe_archive::Archive, Vec<yinhe_archive::ArchiveEntry>),
                yinhe_archive::ArchiveError,
            >,
        >,
    },
    /// Archive is open and ready for selection.
    Opened(ArchivePicker),
}

/// The archive picker dialog state.
pub(crate) struct ArchivePicker {
    pub path: String,
    pub archive: yinhe_archive::Archive,
    pub entries: Vec<yinhe_archive::ArchiveEntry>,
    pub selected_idx: Option<usize>,
    pub search_query: String,
    pub filtered: Vec<usize>,
}

impl ArchivePicker {
    fn recompute_filter(&mut self) {
        let q = self.search_query.to_lowercase();
        self.filtered = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| q.is_empty() || e.name.to_lowercase().contains(&q))
            .map(|(i, _)| i)
            .collect();
        if let Some(idx) = self.selected_idx {
            if !self.filtered.contains(&idx) {
                self.selected_idx = self.filtered.first().copied();
            }
        } else {
            self.selected_idx = self.filtered.first().copied();
        }
    }
}

/// Format a byte size into a human-readable string.
fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{} B", bytes)
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Action returned by the archive picker.
pub(crate) enum ArchivePickerAction {
    None,
    Cancel,
    Error(String),
    LoadFile {
        archive: yinhe_archive::Archive,
        entry: yinhe_archive::ArchiveEntry,
    },
}

/// Show the archive picker dialog content inside an existing Ui.
/// Returns an action for the caller to perform.
pub(crate) fn show(state: &mut ArchivePickerState, ui: &mut egui::Ui) -> ArchivePickerAction {
    match state {
        ArchivePickerState::Opening { path, rx } => match rx.try_recv() {
            Ok(Ok((archive, entries))) => {
                let mut picker = ArchivePicker {
                    path: path.clone(),
                    archive,
                    entries,
                    selected_idx: None,
                    search_query: String::new(),
                    filtered: Vec::new(),
                };
                picker.recompute_filter();
                *state = ArchivePickerState::Opened(picker);
                ArchivePickerAction::None
            }
            Ok(Err(e)) => {
                ArchivePickerAction::Error(t!("dialog.archive.open_failed", e = e).to_string())
            }
            Err(_) => {
                let tokens = Tokens::active(ui.ctx());
                ui.add_space(tokens.px(8.0));
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), tokens.px(24.0)),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.spinner();
                        let _ = typography::text(
                            ui,
                            &tokens,
                            TypeStyle::Body,
                            t!("dialog.archive.scanning").as_ref(),
                        );
                    },
                );
                ArchivePickerAction::None
            }
        },
        ArchivePickerState::Opened(picker) => {
            let tokens = Tokens::active(ui.ctx());
            let mut action = ArchivePickerAction::None;
            let window = ui.max_rect();
            let filename = std::path::Path::new(&picker.path)
                .file_name()
                .map(|f| f.to_string_lossy().to_string())
                .unwrap_or_else(|| picker.path.clone());
            let display_name = truncate_name(&filename, 45);
            let source = t!("dialog.archive.source", name = display_name).to_string();
            let count = t!("dialog.archive.file_count", n = picker.filtered.len()).to_string();
            let mut selected_idx = picker.selected_idx;
            let mut confirm_clicked = false;

            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(window)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
                |ui| {
                    ui.set_width(window.width().max(1.0));
                    ui.spacing_mut().item_spacing.y = tokens.px(10.0);
                    let source_resp = typography::text(ui, &tokens, TypeStyle::H2, source.as_ref());
                    if filename.len() != display_name.len() {
                        source_resp.on_hover_text(&filename);
                    }
                    let search_resp = controls::search_field(
                        ui,
                        &tokens,
                        &mut picker.search_query,
                        (ui.available_width() / tokens.factor).max(1.0),
                        t!("dialog.archive.search_hint").as_ref(),
                        "archive_search",
                        true,
                    );
                    if search_resp.changed() {
                        picker.recompute_filter();
                        selected_idx = picker.selected_idx;
                    }

                    let content_bottom = window.max.y - tokens.px(66.0);
                    let top = ui.cursor().min.y;
                    let list_h = (content_bottom - top).max(tokens.px(72.0));
                    let list_rect = egui::Rect::from_min_size(
                        egui::pos2(window.min.x, top),
                        egui::vec2(window.width().max(1.0), list_h),
                    );
                    ui.allocate_rect(list_rect, egui::Sense::hover());
                    let inner_h = (list_h - tokens.px(12.0)).max(1.0);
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
                                    ui.set_height(inner_h);
                                    ui.set_min_height(inner_h);
                                    let row_h = tokens.px(36.0);
                                    egui::ScrollArea::vertical()
                                        .id_salt("archive_picker_list")
                                        .auto_shrink([false, false])
                                        .show_rows(
                                            ui,
                                            row_h,
                                            picker.filtered.len(),
                                            |ui, row_range| {
                                                for row_idx in row_range {
                                                    let &entry_idx = &picker.filtered[row_idx];
                                                    let entry = &picker.entries[entry_idx];
                                                    let is_selected =
                                                        picker.selected_idx == Some(entry_idx);
                                                    let size_text = format_size(entry.size);
                                                    let response = components::list_row_sized(
                                                        ui,
                                                        &tokens,
                                                        &entry.name,
                                                        &size_text,
                                                        is_selected,
                                                        true,
                                                        36.0,
                                                    );
                                                    if response.clicked() {
                                                        picker.selected_idx = Some(entry_idx);
                                                        selected_idx = Some(entry_idx);
                                                    }
                                                    if response.double_clicked() {
                                                        picker.selected_idx = Some(entry_idx);
                                                        selected_idx = Some(entry_idx);
                                                        action = ArchivePickerAction::LoadFile {
                                                            archive: picker.archive.clone(),
                                                            entry: picker.entries[entry_idx]
                                                                .clone(),
                                                        };
                                                        return;
                                                    }
                                                    if entry.name.chars().count() > 45 {
                                                        response.on_hover_text(&entry.name);
                                                    }
                                                }
                                            },
                                        );
                                },
                            );
                        },
                    );

                    let footer = egui::Rect::from_min_max(
                        egui::pos2(window.min.x, window.max.y - tokens.px(50.0)),
                        egui::pos2(window.max.x, window.max.y - tokens.px(18.0)),
                    );
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(footer)
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = tokens.px(8.0);
                            let count_resp = typography::text_colored(
                                ui,
                                &tokens,
                                TypeStyle::Micro,
                                tokens.palette.text_3,
                                count.as_ref(),
                            );
                            let _ = count_resp;
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = tokens.px(8.0);
                                    let cancel = t!("common.cancel");
                                    let confirm = t!("common.confirm");
                                    if controls::button(
                                        ui,
                                        &tokens,
                                        confirm.as_ref(),
                                        ButtonKind::Primary,
                                        selected_idx.is_some(),
                                    )
                                    .clicked()
                                    {
                                        confirm_clicked = true;
                                    }
                                    if controls::button(
                                        ui,
                                        &tokens,
                                        cancel.as_ref(),
                                        ButtonKind::Ghost,
                                        true,
                                    )
                                    .clicked()
                                    {
                                        action = ArchivePickerAction::Cancel;
                                    }
                                },
                            );
                        },
                    );
                },
            );

            if confirm_clicked && let Some(idx) = selected_idx {
                picker.selected_idx = Some(idx);
                action = ArchivePickerAction::LoadFile {
                    archive: picker.archive.clone(),
                    entry: picker.entries[idx].clone(),
                };
            }
            if matches!(&action, ArchivePickerAction::None)
                && ui.input(|i| i.key_pressed(egui::Key::Escape))
            {
                action = ArchivePickerAction::Cancel;
            }
            action
        }
    }
}

pub(crate) fn show_viewport(
    ctx: &egui::Context,
    state: &mut Option<ArchivePickerState>,
) -> ArchivePickerAction {
    if state.is_none() {
        return ArchivePickerAction::None;
    }
    let viewport_id = egui::ViewportId::from_hash_of("archive_picker_dialog");
    crate::chrome::dialog::raise_on_open(ctx, viewport_id);

    let Some(state_mut) = state.as_mut() else {
        return ArchivePickerAction::None;
    };
    let taken_state = std::rc::Rc::new(std::cell::RefCell::new(std::mem::replace(
        state_mut,
        ArchivePickerState::Opening {
            path: String::new(),
            rx: std::sync::mpsc::channel().1,
        },
    )));
    let action = std::rc::Rc::new(std::cell::RefCell::new(ArchivePickerAction::None));
    let ctx_clone = ctx.clone();
    let taken_state_cb = taken_state.clone();
    let action_cb = action.clone();

    ctx_clone.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(
            &ctx_clone,
            t!("dialog.archive.title").as_ref(),
            [560.0, 400.0],
            true,
        ),
        move |vctx, _class| {
            let close_requested = vctx.input(|i| i.viewport().close_requested());
            let vctx_cmd = vctx.clone();
            let tokens = Tokens::new(vctx.ctx(), crate::theme::dark_mode());
            let title = t!("dialog.archive.title").to_string();
            let mut close = close_requested;
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(tokens.palette.bg)
                        .inner_margin(egui::Margin::same(0)),
                )
                .show(vctx, |ui| {
                    let window = ui.max_rect();
                    ui.painter().rect_filled(window, 0.0, tokens.palette.bg);
                    components::dialog_titlebar_left(
                        ui,
                        &tokens,
                        &title,
                        "archive_picker",
                        true,
                        &mut close,
                    );
                    if close {
                        vctx_cmd.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                        *action_cb.borrow_mut() = ArchivePickerAction::Cancel;
                    } else {
                        let body = egui::Rect::from_min_max(
                            egui::pos2(
                                window.min.x + tokens.px(20.0),
                                window.min.y + tokens.px(crate::theme::TITLE_BAR_H + 14.0),
                            ),
                            egui::pos2(window.max.x - tokens.px(20.0), window.max.y),
                        );
                        ui.scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(body)
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                            |ui| {
                                let result = show(&mut taken_state_cb.borrow_mut(), ui);
                                *action_cb.borrow_mut() = result;
                            },
                        );
                    }
                });
        },
    );

    if let Some(taken_state) = std::rc::Rc::into_inner(taken_state) {
        *state = Some(taken_state.into_inner());
    }

    std::rc::Rc::into_inner(action)
        .map(|rc| rc.into_inner())
        .unwrap_or(ArchivePickerAction::None)
}

// ── 密码输入对话框 ──

/// 密码输入对话框状态。
pub(crate) struct PasswordPrompt {
    pub path: String,
    pub password: String,
    /// `true` 表示之前提交的密码错误，需要重新输入。
    pub wrong: bool,
    /// `true` 时明文显示密码，`false` 时圆点遮蔽。
    pub show_password: bool,
}

impl PasswordPrompt {
    pub(crate) fn new(path: String, wrong: bool) -> Self {
        Self {
            path,
            password: String::new(),
            wrong,
            show_password: false,
        }
    }

    fn clone_state(&self) -> PasswordPrompt {
        PasswordPrompt {
            path: self.path.clone(),
            password: self.password.clone(),
            wrong: self.wrong,
            show_password: self.show_password,
        }
    }
}

/// 密码输入对话框返回的动作。
pub(crate) enum PasswordPromptAction {
    None,
    Cancel,
    /// 用户确认密码，重新打开压缩包。
    Confirm {
        path: String,
        password: String,
    },
}

/// 显示密码输入对话框 viewport。
pub(crate) fn show_password_prompt_viewport(
    ctx: &egui::Context,
    state: &mut Option<PasswordPrompt>,
) -> PasswordPromptAction {
    if state.is_none() {
        return PasswordPromptAction::None;
    }
    let viewport_id = egui::ViewportId::from_hash_of("archive_password_prompt_dialog");
    crate::chrome::dialog::raise_on_open(ctx, viewport_id);

    let Some(state_mut) = state.as_mut() else {
        return PasswordPromptAction::None;
    };
    let taken_state = std::rc::Rc::new(std::cell::RefCell::new(state_mut.clone_state()));
    let action = std::rc::Rc::new(std::cell::RefCell::new(PasswordPromptAction::None));
    let ctx_clone = ctx.clone();
    let taken_state_cb = taken_state.clone();
    let action_cb = action.clone();

    ctx_clone.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(
            &ctx_clone,
            t!("dialog.archive.password_title").as_ref(),
            [460.0, 220.0],
            false,
        ),
        move |vctx, _class| {
            let close_requested = vctx.input(|i| i.viewport().close_requested());
            let vctx_cmd = vctx.clone();
            let tokens = Tokens::new(vctx.ctx(), crate::theme::dark_mode());
            let title = t!("dialog.archive.password_title").to_string();
            let mut close = close_requested;
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(tokens.palette.bg)
                        .inner_margin(egui::Margin::same(0)),
                )
                .show(vctx, |ui| {
                    let window = ui.max_rect();
                    ui.painter().rect_filled(window, 0.0, tokens.palette.bg);
                    components::dialog_titlebar_left(
                        ui,
                        &tokens,
                        &title,
                        "archive_password",
                        false,
                        &mut close,
                    );
                    if close {
                        vctx_cmd.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                        *action_cb.borrow_mut() = PasswordPromptAction::Cancel;
                    } else {
                        let body = egui::Rect::from_min_max(
                            egui::pos2(
                                window.min.x + tokens.px(20.0),
                                window.min.y + tokens.px(crate::theme::TITLE_BAR_H + 16.0),
                            ),
                            egui::pos2(window.max.x - tokens.px(20.0), window.max.y),
                        );
                        ui.scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(body)
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                            |ui| {
                                let result =
                                    show_password_prompt(&mut taken_state_cb.borrow_mut(), ui);
                                *action_cb.borrow_mut() = result;
                            },
                        );
                    }
                });
        },
    );

    // 把对话框中的状态写回（密码文本框内容）。
    if let Some(taken_state) = std::rc::Rc::into_inner(taken_state) {
        let inner = taken_state.into_inner();
        if let Some(s) = state.as_mut() {
            s.password = inner.password;
            s.wrong = inner.wrong;
            s.show_password = inner.show_password;
        }
    }

    std::rc::Rc::into_inner(action)
        .map(|rc| rc.into_inner())
        .unwrap_or(PasswordPromptAction::None)
}

/// 渲染密码输入对话框内容。返回动作（None 表示对话框继续开启）。
fn show_password_prompt(prompt: &mut PasswordPrompt, ui: &mut egui::Ui) -> PasswordPromptAction {
    let tokens = Tokens::active(ui.ctx());
    let window = ui.max_rect();
    let filename = std::path::Path::new(&prompt.path)
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_else(|| prompt.path.clone());
    let display_name = truncate_name(&filename, 40);
    let prompt_text = t!("dialog.archive.password_prompt", name = display_name).to_string();
    let wrong_text = t!("dialog.archive.password_wrong").to_string();
    let hint = t!("dialog.archive.password_hint").to_string();
    let mut cancel_clicked = false;
    let mut confirm_clicked = false;
    let content_bottom = window.max.y - tokens.px(66.0);

    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(egui::Rect::from_min_max(
                window.min,
                egui::pos2(window.max.x, content_bottom),
            ))
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            ui.set_width(window.width().max(1.0));
            ui.spacing_mut().item_spacing.y = tokens.px(8.0);
            let width = ui.available_width().max(1.0);
            let _ = typography::text_wrapped(
                ui,
                &tokens,
                TypeStyle::DialogTitle,
                tokens.palette.text,
                &prompt_text,
                width,
            );
            if prompt.wrong {
                let _ = typography::text_wrapped(
                    ui,
                    &tokens,
                    TypeStyle::Caption,
                    tokens.palette.text_2,
                    &wrong_text,
                    width,
                );
            }
            ui.add_space(tokens.px(4.0));
            let row_h = tokens.px(32.0);
            let (rect, _) = ui.allocate_exact_size(egui::vec2(width, row_h), egui::Sense::hover());
            let eye_w = tokens.px(32.0);
            let gap = tokens.px(8.0);
            let field_w = (rect.width() - eye_w - gap).max(1.0);
            let field_rect = egui::Rect::from_min_size(rect.min, egui::vec2(field_w, row_h));
            let resp = ui
                .scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(field_rect)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    |ui| {
                        controls::password_field(
                            ui,
                            &tokens,
                            &mut prompt.password,
                            field_w / tokens.factor,
                            &hint,
                            "archive_password",
                            true,
                        )
                    },
                )
                .inner;
            if ui.memory(|m| m.focused().is_none()) && !resp.has_focus() {
                resp.request_focus();
            }
            let eye_rect = egui::Rect::from_min_size(
                egui::pos2(rect.max.x - eye_w, rect.min.y),
                egui::vec2(eye_w, row_h),
            );
            let icon = if prompt.show_password {
                egui_material_icons::icons::ICON_VISIBILITY_OFF
            } else {
                egui_material_icons::icons::ICON_VISIBILITY
            };
            let btn = ui
                .scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(eye_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                    |ui| {
                        controls::icon_button(ui, &tokens, icon, &hint, prompt.show_password, true)
                    },
                )
                .inner
                .on_hover_text(&hint);
            if btn.clicked() {
                prompt.show_password = !prompt.show_password;
            }
        },
    );

    let footer = egui::Rect::from_min_max(
        egui::pos2(window.min.x, window.max.y - tokens.px(50.0)),
        egui::pos2(window.max.x, window.max.y - tokens.px(18.0)),
    );
    let cancel = t!("common.cancel");
    let confirm = t!("common.confirm");
    let confirm_enabled = !prompt.password.is_empty();
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(footer)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = tokens.px(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = tokens.px(8.0);
                if controls::button(
                    ui,
                    &tokens,
                    confirm.as_ref(),
                    ButtonKind::Primary,
                    confirm_enabled,
                )
                .clicked()
                {
                    confirm_clicked = true;
                }
                if controls::button(ui, &tokens, cancel.as_ref(), ButtonKind::Ghost, true).clicked()
                {
                    cancel_clicked = true;
                }
            });
        },
    );

    let mut action = PasswordPromptAction::None;
    if confirm_clicked {
        action = PasswordPromptAction::Confirm {
            path: prompt.path.clone(),
            password: prompt.password.clone(),
        };
    } else if cancel_clicked {
        action = PasswordPromptAction::Cancel;
    }
    if ui.input(|i| i.key_pressed(egui::Key::Enter)) && !prompt.password.is_empty() {
        action = PasswordPromptAction::Confirm {
            path: prompt.path.clone(),
            password: prompt.password.clone(),
        };
    }
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        action = PasswordPromptAction::Cancel;
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_size_bytes() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1023), "1023 B");
    }

    #[test]
    fn format_size_kilobytes() {
        assert_eq!(format_size(1024), "1.0 KB");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(1024 * 1024 - 1), "1024.0 KB");
    }

    #[test]
    fn format_size_megabytes() {
        assert_eq!(format_size(1024 * 1024), "1.0 MB");
        assert_eq!(format_size(1024 * 1024 * 5), "5.0 MB");
    }
}
