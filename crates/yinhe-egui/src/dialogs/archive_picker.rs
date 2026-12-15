use std::sync::mpsc;

use rust_i18n::t;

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
pub(crate) fn show(
    state: &mut ArchivePickerState,
    ui: &mut eframe::egui::Ui,
) -> ArchivePickerAction {
    match state {
        ArchivePickerState::Opening { path, rx } => {
            match rx.try_recv() {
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
                    // Still loading — show spinner
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(t!("dialog.archive.scanning").as_ref());
                    });
                    ArchivePickerAction::None
                }
            }
        }
        ArchivePickerState::Opened(picker) => {
            let mut action = ArchivePickerAction::None;

            let filename = std::path::Path::new(&picker.path)
                .file_name()
                .map(|f| f.to_string_lossy().to_string())
                .unwrap_or_else(|| picker.path.clone());
            let display_name = truncate_name(&filename, 45);
            let source_resp = ui.label(
                eframe::egui::RichText::new(
                    t!("dialog.archive.source", name = display_name).as_ref(),
                )
                .size(crate::scaling::scaled_font(
                    ui.ctx(),
                    crate::theme::SUB_TITLE_FONT,
                ))
                .color(crate::theme::text_primary()),
            );
            if filename.len() != display_name.len() {
                source_resp.on_hover_text(&filename);
            }
            ui.add_space(4.0);

            let search_response = ui.horizontal(|ui| {
                use egui_material_icons::icons::ICON_SEARCH;
                ui.label(
                    eframe::egui::RichText::new(ICON_SEARCH.codepoint)
                        .family(ICON_SEARCH.font_family())
                        .size(crate::theme::ICON_FONT)
                        .color(crate::theme::text_label()),
                );
                crate::widgets::text_input::control_text_input(
                    ui,
                    &mut picker.search_query,
                    ui.available_width(),
                    "archive_search",
                    Some(t!("dialog.archive.search_hint").as_ref()),
                )
            });
            if search_response.inner.changed() {
                picker.recompute_filter();
            }
            ui.add_space(4.0);

            let row_height =
                crate::scaling::scaled_font(ui.ctx(), crate::widgets::control::ROOMY_H);
            let footer_h = crate::chrome::dialog_buttons::btn_zone_h(ui.ctx());
            let selected = std::cell::Cell::new(picker.selected_idx);
            let count = t!("dialog.archive.file_count", n = picker.filtered.len());
            let mut clicked = None;
            crate::chrome::dialog::content_with_bottom_buttons(
                ui,
                footer_h,
                |ui| {
                    eframe::egui::ScrollArea::vertical()
                        .auto_shrink([false; 2])
                        .show_rows(ui, row_height, picker.filtered.len(), |ui, row_range| {
                            for row_idx in row_range {
                                let &entry_idx = &picker.filtered[row_idx];
                                let entry = &picker.entries[entry_idx];
                                let is_selected = picker.selected_idx == Some(entry_idx);

                                let bg = if is_selected {
                                    crate::theme::selected_bg()
                                } else {
                                    eframe::egui::Color32::TRANSPARENT
                                };

                                let response = ui.add_sized(
                                    [ui.available_width(), row_height],
                                    eframe::egui::Button::new("")
                                        .fill(bg)
                                        .stroke(eframe::egui::Stroke::NONE)
                                        .corner_radius(eframe::egui::CornerRadius::ZERO),
                                );

                                // hover 用白色 3% 提亮（与主界面列表行一致），选中保持 ROW_SELECTED_BG
                                if response.hovered() && !is_selected {
                                    let rect = response.rect;
                                    ui.painter().rect_filled(
                                        rect,
                                        0.0,
                                        crate::theme::hover_color(crate::theme::app_bg()),
                                    );
                                }

                                if response.clicked() {
                                    picker.selected_idx = Some(entry_idx);
                                }
                                if response.double_clicked() {
                                    let entry = picker.entries[entry_idx].clone();
                                    action = ArchivePickerAction::LoadFile {
                                        archive: picker.archive.clone(),
                                        entry,
                                    };
                                    return;
                                }

                                let response_rect = response.rect;
                                let prefix = if is_selected { "▶ " } else { "  " };
                                let display_name = truncate_name(&entry.name, 55);
                                let text = format!("{}{}", prefix, display_name);
                                let size_text = format_size(entry.size);

                                ui.painter().text(
                                    response_rect.left_center() + eframe::egui::vec2(8.0, 0.0),
                                    eframe::egui::Align2::LEFT_CENTER,
                                    &text,
                                    eframe::egui::FontId::proportional(
                                        crate::scaling::scaled_font(
                                            ui.ctx(),
                                            crate::theme::BODY_FONT,
                                        ),
                                    ),
                                    if is_selected {
                                        crate::theme::text_bright()
                                    } else {
                                        crate::theme::text_primary()
                                    },
                                );

                                if display_name.len() != entry.name.len() {
                                    let name_rect = eframe::egui::Rect::from_min_size(
                                        response_rect.left_center() + eframe::egui::vec2(8.0, 0.0),
                                        eframe::egui::vec2(
                                            response_rect.width() * 0.75,
                                            response_rect.height(),
                                        ),
                                    );
                                    let name_resp = ui.interact(
                                        name_rect,
                                        ui.next_auto_id(),
                                        eframe::egui::Sense::hover(),
                                    );
                                    name_resp.on_hover_text(&entry.name);
                                }
                                ui.painter().text(
                                    response_rect.right_center() + eframe::egui::vec2(-8.0, 0.0),
                                    eframe::egui::Align2::RIGHT_CENTER,
                                    &size_text,
                                    eframe::egui::FontId::proportional(
                                        crate::scaling::scaled_font(
                                            ui.ctx(),
                                            crate::theme::BODY_FONT,
                                        ),
                                    ),
                                    crate::theme::text_secondary(),
                                );
                            }
                        });
                    selected.set(picker.selected_idx);
                },
                |ui| {
                    use crate::chrome::dialog_buttons::{DialogButton, dialog_button_row};
                    let cancel = t!("common.cancel");
                    let confirm = t!("common.confirm");
                    clicked = dialog_button_row(
                        ui,
                        &[
                            DialogButton::secondary(cancel.as_ref()),
                            DialogButton::primary(confirm.as_ref())
                                .enabled(selected.get().is_some()),
                        ],
                    );
                    ui.with_layout(
                        eframe::egui::Layout::left_to_right(eframe::egui::Align::Center),
                        |ui| {
                            ui.add(
                                eframe::egui::Label::new(
                                    eframe::egui::RichText::new(count.as_ref())
                                        .size(crate::scaling::scaled_font(
                                            ui.ctx(),
                                            crate::theme::SMALL_FONT,
                                        ))
                                        .color(crate::theme::text_secondary()),
                                )
                                .truncate(),
                            );
                        },
                    );
                },
            );
            match (clicked, picker.selected_idx) {
                (Some(0), _) => action = ArchivePickerAction::Cancel,
                (Some(1), Some(idx)) => {
                    action = ArchivePickerAction::LoadFile {
                        archive: picker.archive.clone(),
                        entry: picker.entries[idx].clone(),
                    }
                }
                _ => {}
            }

            if ui.input(|i| i.key_pressed(eframe::egui::Key::Escape)) {
                action = ArchivePickerAction::Cancel;
            }

            action
        }
    }
}

pub(crate) fn show_viewport(
    ctx: &eframe::egui::Context,
    state: &mut Option<ArchivePickerState>,
) -> ArchivePickerAction {
    if state.is_none() {
        return ArchivePickerAction::None;
    }
    let viewport_id = eframe::egui::ViewportId::from_hash_of("archive_picker_dialog");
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
            eframe::egui::CentralPanel::default()
                .frame(eframe::egui::Frame {
                    fill: crate::theme::app_bg(),
                    ..Default::default()
                })
                .show(vctx, |ui| {
                    let mut close = close_requested;
                    crate::chrome::dialog::title_bar_left(
                        ui,
                        t!("dialog.archive.title").as_ref(),
                        &mut close,
                        true,
                    );
                    if close {
                        vctx_cmd.send_viewport_cmd(eframe::egui::ViewportCommand::Visible(false));
                        *action_cb.borrow_mut() = ArchivePickerAction::Cancel;
                    } else {
                        crate::chrome::dialog::body_frame().show(ui, |ui| {
                            let result = show(&mut taken_state_cb.borrow_mut(), ui);
                            *action_cb.borrow_mut() = result;
                        });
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
    ctx: &eframe::egui::Context,
    state: &mut Option<PasswordPrompt>,
) -> PasswordPromptAction {
    if state.is_none() {
        return PasswordPromptAction::None;
    }
    let viewport_id = eframe::egui::ViewportId::from_hash_of("archive_password_prompt_dialog");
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
            [460.0, 196.0],
            false,
        ),
        move |vctx, _class| {
            let close_requested = vctx.input(|i| i.viewport().close_requested());
            let vctx_cmd = vctx.clone();
            eframe::egui::CentralPanel::default()
                .frame(eframe::egui::Frame {
                    fill: crate::theme::app_bg(),
                    ..Default::default()
                })
                .show(vctx, |ui| {
                    let mut close = close_requested;
                    crate::chrome::dialog::title_bar_left(
                        ui,
                        t!("dialog.archive.password_title").as_ref(),
                        &mut close,
                        false,
                    );
                    if close {
                        vctx_cmd.send_viewport_cmd(eframe::egui::ViewportCommand::Visible(false));
                        *action_cb.borrow_mut() = PasswordPromptAction::Cancel;
                    } else {
                        crate::chrome::dialog::body_frame().show(ui, |ui| {
                            let result = show_password_prompt(&mut taken_state_cb.borrow_mut(), ui);
                            *action_cb.borrow_mut() = result;
                        });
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
        }
    }

    std::rc::Rc::into_inner(action)
        .map(|rc| rc.into_inner())
        .unwrap_or(PasswordPromptAction::None)
}

/// 渲染密码输入对话框内容。返回动作（None 表示对话框继续开启）。
fn show_password_prompt(
    prompt: &mut PasswordPrompt,
    ui: &mut eframe::egui::Ui,
) -> PasswordPromptAction {
    let filename = std::path::Path::new(&prompt.path)
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_else(|| prompt.path.clone());

    // 主体内容 + 底部按钮行（吸底）
    // 按钮闭包与输入框闭包不能同时可变借用 `prompt`，所以按钮点击只记录标志，
    // 动作在 helper 调用结束后根据最新 `prompt` 构造。
    let path = prompt.path.clone();
    let password_len = std::rc::Rc::new(std::cell::Cell::new(prompt.password.len()));
    let password_len_cb = password_len.clone();
    let cancel_clicked = std::rc::Rc::new(std::cell::Cell::new(false));
    let cancel_cb = cancel_clicked.clone();
    let confirm_clicked = std::rc::Rc::new(std::cell::Cell::new(false));
    let confirm_cb = confirm_clicked.clone();

    let btn_zone_h = crate::chrome::dialog_buttons::btn_zone_h(ui.ctx());
    crate::chrome::dialog::content_with_bottom_buttons(
        ui,
        btn_zone_h,
        |ui| {
            ui.add_space(6.0);
            let display_name = truncate_name(&filename, 40);
            let prompt_resp = ui.label(
                eframe::egui::RichText::new(
                    t!("dialog.archive.password_prompt", name = display_name).as_ref(),
                )
                .size(crate::scaling::scaled_font(
                    ui.ctx(),
                    crate::theme::SUB_TITLE_FONT,
                ))
                .color(crate::theme::text_primary()),
            );
            if filename.len() != display_name.len() {
                prompt_resp.on_hover_text(&filename);
            }

            if prompt.wrong {
                ui.add_space(2.0);
                ui.label(
                    egui::RichText::new(t!("dialog.archive.password_wrong").as_ref())
                        .size(crate::scaling::scaled_font(
                            ui.ctx(),
                            crate::theme::BODY_FONT,
                        ))
                        .color(crate::theme::text_primary()),
                );
            }

            ui.add_space(6.0);
            // 密码输入框 + 眼睛切换按钮：回车确认，Esc 取消
            let pass_h = crate::scaling::scaled_font(ui.ctx(), crate::widgets::control::ROOMY_H);
            crate::widgets::grid::fixed_columns(
                ui,
                4.0,
                pass_h,
                &[
                    egui_extras::Size::remainder(),
                    egui_extras::Size::exact(28.0),
                ],
                |cells| {
                    cells.cell(|ui| {
                        let resp = crate::widgets::text_input::control_password_input(
                            ui,
                            &mut prompt.password,
                            ui.available_width().max(1.0),
                            "archive_password",
                            Some(t!("dialog.archive.password_hint").as_ref()),
                            prompt.show_password,
                        );
                        if ui.memory(|m| m.focused().is_none()) && !resp.has_focus() {
                            resp.request_focus();
                        }
                    });
                    cells.cell(|ui| {
                        // 眼睛图标：切换明文/圆点显示
                        use egui_material_icons::icons::{ICON_VISIBILITY, ICON_VISIBILITY_OFF};
                        let icon = if prompt.show_password {
                            ICON_VISIBILITY_OFF
                        } else {
                            ICON_VISIBILITY
                        };
                        let label = t!("dialog.archive.password_hint").to_string();
                        let btn_resp = crate::widgets::flat::flat_button_filled_ghost(
                            ui,
                            icon.rich_text()
                                .size(crate::theme::ICON_FONT_LG)
                                .color(crate::theme::text_primary()),
                            egui::vec2(28.0, pass_h),
                            None,
                            true,
                        )
                        .on_hover_text(&label)
                        .accessible_name(label);
                        if btn_resp.clicked() {
                            prompt.show_password = !prompt.show_password;
                        }
                    });
                },
            );

            password_len_cb.set(prompt.password.len());
            ui.add_space(8.0);
            ui.separator();
        },
        |ui| {
            use crate::chrome::dialog_buttons::{DialogButton, dialog_button_row};
            let cancel = t!("common.cancel");
            let confirm = t!("common.confirm");
            let confirm_enabled = password_len.get() > 0;
            if let Some(idx) = dialog_button_row(
                ui,
                &[
                    DialogButton::secondary(cancel.as_ref()),
                    DialogButton::primary(confirm.as_ref()).enabled(confirm_enabled),
                ],
            ) {
                if idx == 0 {
                    cancel_cb.set(true);
                } else {
                    confirm_cb.set(true);
                }
            }
        },
    );

    let mut action = PasswordPromptAction::None;
    if confirm_clicked.get() {
        action = PasswordPromptAction::Confirm {
            path,
            password: prompt.password.clone(),
        };
    } else if cancel_clicked.get() {
        action = PasswordPromptAction::Cancel;
    }

    // 回车确认
    if ui.input(|i| i.key_pressed(eframe::egui::Key::Enter)) && !prompt.password.is_empty() {
        action = PasswordPromptAction::Confirm {
            path: prompt.path.clone(),
            password: prompt.password.clone(),
        };
    }
    // Esc 取消
    if ui.input(|i| i.key_pressed(eframe::egui::Key::Escape)) {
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
