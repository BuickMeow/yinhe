//! PR 顶部工具栏 + 钢琴/滚动条交界处的自动化宽按钮。
//!
//! 工具按钮横向常驻在钢琴卷帘顶部（取代原左侧竖条），点击即切换；
//! 悬停提示走底部讲解行。自动化开关/新增放在键盘列与底部滚动条交界的
//! 空白矩形里，做成两个宽按钮，避免再占用工具区。

use eframe::egui;
use egui_material_icons::icons::{
    ICON_ADD_CHART, ICON_BAR_CHART, ICON_KEYBOARD_ARROW_DOWN, ICON_KEYBOARD_ARROW_RIGHT,
    ICON_MORE_HORIZ,
};
use rust_i18n::t;

use crate::audio_settings::AudioSettings;
use crate::widgets::segmented::{
    segment_label_width, segmented, segmented_icons, segmented_icons_width, segmented_labels_width,
};
use crate::widgets::tools_panel::{ALL_TOOLS, Tool};
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::{
    AutomationPanelView, NOTE_NAMES, Orientation, PianoRollView, ScaleType, ScaleViewMode,
    WorkingScale,
};

/// 右侧分段开关的字体与最小段宽。
/// 这些量同时用于绘制与宽度预留，避免两处数字漂移导致按钮溢出右缘。
const ORIENT_SEG_MIN_W: f32 = 26.0;
const ORIENT_ICON_FONT: f32 = 14.0;
const SCOPE_SEG_MIN_W: f32 = 42.0;
const SCOPE_SEG_FONT: f32 = 10.5;
const SCALE_SEG_MIN_W: f32 = 40.0;
const SCALE_SEG_FONT: f32 = 11.0;
const SCALE_LABEL_MIN_W: f32 = 60.0;
const SCALE_EXPAND_W: f32 = 24.0;
const SCALE_POPUP_W: f32 = 226.0;

/// 顶部横向工具栏（由 PR 布局扣出的整条顶部带）。
///
/// 右侧常驻视图开关：方向、CLIP/SONG、显示模式（全部/高亮/音阶）、临时展开 ♯、
/// 工作调式选择器与方形锁定/AUTO/和弦。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub fn show(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    active_tool: &mut Tool,
    view: &mut PianoRollView,
    working: &mut WorkingScale,
    project_key: WorkingScale,
    scale_mode: &mut ScaleViewMode,
    scale_expand_latched: &mut bool,
    scale_expand_held: bool,
    clip_mode: &mut bool,
    clip_enabled: bool,
    chord: Option<&str>,
    playing: bool,
    quantize_raw: &mut QuantizePreset,
    quantize_auto_resolved: QuantizePreset,
    ppq: u32,
    settings: &mut AudioSettings,
) -> bool {
    let mut working_choice = false;
    let scale_label = format!(
        "{} {}",
        NOTE_NAMES[(working.root % 12) as usize],
        working.scale.english_name()
    );
    let btn_size = egui::vec2(
        crate::theme::PR_TOOL_BTN_SIZE,
        crate::theme::PR_TOOL_BTN_SIZE,
    );
    let mut hovered_hint: Option<String> = None;
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        ui.set_clip_rect(rect.intersect(ui.clip_rect()));
        ui.painter()
            .rect_filled(rect, 0.0, crate::theme::island_bg());
        ui.spacing_mut().item_spacing.x = 2.0;
        // 横向放得下多少工具就显示多少，放不下的收进末尾「…」。
        let pad_x = 6.0;
        let spacing_x = 2.0;
        let slot = btn_size.x + spacing_x;
        // 右侧常驻开关（方向 / CLIP·SONG / Scale / 调式名 / 方形锁定 / AUTO / 和弦）
        // 按实际字形宽度预留，
        // 避免窄窗口下工具按钮与右侧分组重叠。
        // 分配固定槽位，休止和转位变化时左侧工具不会反复进出折叠菜单。
        let chord_w = if playing || chord.is_some() {
            segment_label_width(ui, "G#m(maj7)/A#", crate::theme::BODY_FONT, 0.0)
        } else {
            0.0
        };
        let right_reserve = right_group_width(
            ui,
            &scale_label,
            clip_enabled,
            chord_w,
            spacing_x,
            pad_x,
        );
        let avail = (rect.width() - pad_x * 2.0 - right_reserve).max(0.0);
        let fit = (((avail + spacing_x) / slot).floor() as usize).max(1);
        let n_visible = if fit >= ALL_TOOLS.len() {
            ALL_TOOLS.len()
        } else {
            fit.saturating_sub(1)
        };
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.add_space(pad_x);
            for tool in ALL_TOOLS.iter().take(n_visible) {
                if let Some(hint) = tool_button(ui, *tool, active_tool, btn_size) {
                    hovered_hint = Some(hint);
                }
            }
            if n_visible < ALL_TOOLS.len() {
                let more = tool_more_button(ui, btn_size);
                if more.hovered() {
                    hovered_hint = Some(t!("hint.tool_bar.more").to_string());
                }
                let width = crate::widgets::popup::clamp_width(&more.ctx, btn_size.x);
                egui::Popup::from_toggle_button_response(&more)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
                    .width(width)
                    .show(|ui| {
                        crate::widgets::popup::fit_width(ui, width);
                        crate::widgets::menu::popup_scroll(
                            ui,
                            ("pr_tool_overflow_scroll", more.id),
                            |ui| {
                                ui.with_layout(
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.y = spacing_x;
                                        for tool in ALL_TOOLS.iter().skip(n_visible) {
                                            tool_button(ui, *tool, active_tool, btn_size);
                                        }
                                    },
                                );
                            },
                        );
                    });
            }
            // ── 右侧视图开关：方向 / Scale / 调式选择 ──
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(pad_x);
                let h = 22.0;
                // [→|↓]：卷帘方向双联按钮（Material Icons，双段并列）。
                let orient_active = usize::from(view.is_vertical());
                if let Some(i) = segmented_icons(
                    ui,
                    &[ICON_KEYBOARD_ARROW_RIGHT, ICON_KEYBOARD_ARROW_DOWN],
                    Some(orient_active),
                    ORIENT_SEG_MIN_W,
                    h,
                    ORIENT_ICON_FONT,
                    "pr_orientation",
                ) {
                    view.set_orientation(if i == 0 {
                        Orientation::Horizontal
                    } else {
                        Orientation::Vertical
                    });
                }

                // [CLIP|SONG]：分段开关，小字号，带背景。总开关关闭时只保留 SONG。
                if clip_enabled {
                    let scope_active = usize::from(!*clip_mode);
                    let clip_label = t!("tool_bar.scope.clip");
                    let song_label = t!("tool_bar.scope.song");
                    if let Some(i) = segmented(
                        ui,
                        &[clip_label.as_ref(), song_label.as_ref()],
                        Some(scope_active),
                        SCOPE_SEG_MIN_W,
                        h,
                        SCOPE_SEG_FONT,
                        "pr_scope_seg",
                    ) {
                        *clip_mode = i == 0;
                    }
                } else {
                    *clip_mode = false;
                }

                // 显示模式：全部 / 高亮 / 音阶（三段互斥）。
                let all_label = t!("pr.scale_mode.all");
                let highlight_label = t!("pr.scale_mode.highlight");
                let scale_word = t!("pr.scale_mode.scale");
                let effective_mode = if *scale_mode == ScaleViewMode::Scale
                    && (*scale_expand_latched || scale_expand_held)
                {
                    ScaleViewMode::Highlight
                } else {
                    *scale_mode
                };
                let active_mode_idx = match effective_mode {
                    ScaleViewMode::Chromatic => 0,
                    ScaleViewMode::Highlight => 1,
                    ScaleViewMode::Scale => 2,
                };
                if let Some(i) = segmented(
                    ui,
                    &[
                        all_label.as_ref(),
                        highlight_label.as_ref(),
                        scale_word.as_ref(),
                    ],
                    Some(active_mode_idx),
                    SCALE_SEG_MIN_W,
                    h,
                    SCALE_SEG_FONT,
                    "pr_scale_mode",
                ) {
                    *scale_mode = match i {
                        0 => ScaleViewMode::Chromatic,
                        1 => ScaleViewMode::Highlight,
                        _ => ScaleViewMode::Scale,
                    };
                    *scale_expand_latched = false;
                }

                // 音阶模式下临时展开 ♯（锁存，再点返回音阶）。
                if *scale_mode == ScaleViewMode::Scale
                    && segmented(
                        ui,
                        &["#"],
                        effective_mode
                            .eq(&ScaleViewMode::Highlight)
                            .then_some(0),
                        SCALE_EXPAND_W,
                        h,
                        SCALE_SEG_FONT,
                        "pr_scale_expand",
                    )
                    .is_some()
                {
                    *scale_expand_latched = !*scale_expand_latched;
                }

                // 工作调式选择器：点击就地展开主音 + 音阶面板，选择即应用并固定。
                let label_w = segment_label_width(ui, &scale_label, SCALE_SEG_FONT, SCALE_LABEL_MIN_W);
                let scale_resp = ui.add(
                    egui::Button::new(
                        egui::RichText::new(format!("{scale_label} ▾"))
                            .size(SCALE_SEG_FONT)
                            .color(crate::theme::accent_text()),
                    )
                    .min_size(egui::vec2(label_w, h))
                    .corner_radius(3)
                    .fill(crate::theme::accent_soft()),
                );
                if scale_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                let popup_id = ui.scope_id().with("pr_scale_popup_state");
                let mut popup = ui
                    .data(|d| d.get_temp::<ScalePopupState>(popup_id))
                    .unwrap_or_default();
                if scale_resp.clicked() {
                    if popup.open {
                        popup.open = false;
                        popup.snapshot = None;
                    } else {
                        popup.open = true;
                        popup.snapshot = Some(*working);
                    }
                }
                let mut adopt_clicked = false;
                if popup.open {
                    let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                    if esc {
                        if let Some(snap) = popup.snapshot.take() {
                            *working = snap;
                        }
                        popup.open = false;
                    } else if ui.input(|i| i.pointer.any_pressed())
                        && let Some(pos) = ui.input(|i| i.pointer.interact_pos())
                        && !popup.popup_rect.contains(pos)
                        && !scale_resp.rect.contains(pos)
                    {
                        popup.open = false;
                        popup.snapshot = None;
                    }
                }
                if popup.open {
                    crate::app::escape::mark_overlay_visible(ui.ctx());
                    let popup_w = SCALE_POPUP_W * tokens_factor(ui);
                    let max_x = (ui.ctx().content_rect().max.x - popup_w - 6.0).max(6.0);
                    let popup_pos = egui::pos2(
                        (scale_resp.rect.right() - popup_w).clamp(6.0, max_x),
                        scale_resp.rect.bottom() + 4.0,
                    );
                    let area = egui::Area::new(popup_id.with("area"))
                        .order(egui::Order::Foreground)
                        .movable(false)
                        .fixed_pos(popup_pos)
                        .default_size(egui::vec2(
                            SCALE_POPUP_W * tokens_factor(ui),
                            280.0,
                        ))
                        .show(ui.ctx(), |ui| {
                            egui::Frame::new()
                                .fill(crate::theme::island_bg())
                                .corner_radius(8)
                                .inner_margin(egui::Margin::same(8))
                                .show(ui, |ui| {
                                    let tokens = crate::ui_kit::tokens::Tokens::new(
                                        ui.ctx(),
                                        crate::theme::dark_mode(),
                                    );
                                    ui.set_width(SCALE_POPUP_W * tokens.factor - 16.0);
                                    ui.horizontal(|ui| {
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(54.0, 220.0),
                                            egui::Layout::top_down(egui::Align::Min),
                                            |ui| {
                                                ui.set_width(54.0);
                                                egui::ScrollArea::vertical()
                                                    .id_salt("pr_scale_popup_roots")
                                                    .auto_shrink([false, false])
                                                    .show(ui, |ui| {
                                                        for root in 0..12u8 {
                                                            if crate::ui_kit::components::list_row_sized(
                                                                ui,
                                                                &tokens,
                                                                NOTE_NAMES[(root % 12) as usize],
                                                                "",
                                                                root == working.root,
                                                                true,
                                                                24.0,
                                                            )
                                                            .clicked()
                                                            {
                                                                working.root = root;
                                                                working_choice = true;
                                                            }
                                                        }
                                                    });
                                            },
                                        );
                                        ui.add_space(6.0);
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(140.0, 220.0),
                                            egui::Layout::top_down(egui::Align::Min),
                                            |ui| {
                                                ui.set_width(140.0);
                                                egui::ScrollArea::vertical()
                                                    .id_salt("pr_scale_popup_scales")
                                                    .auto_shrink([false, false])
                                                    .show(ui, |ui| {
                                                        for &sc in ScaleType::ALL {
                                                            if crate::ui_kit::components::list_row_sized(
                                                                ui,
                                                                &tokens,
                                                                sc.english_name(),
                                                                "",
                                                                sc == working.scale,
                                                                true,
                                                                24.0,
                                                            )
                                                            .clicked()
                                                            {
                                                                working.scale = sc;
                                                                working_choice = true;
                                                            }
                                                        }
                                                    });
                                            },
                                        );
                                    });
                                    ui.add_space(4.0);
                                    if crate::ui_kit::components::list_row_sized(
                                        ui,
                                        &tokens,
                                        t!("pr.scale.adopt_project_key").as_ref(),
                                        "",
                                        false,
                                        true,
                                        24.0,
                                    )
                                    .clicked()
                                    {
                                        adopt_clicked = true;
                                    }
                                });
                        });
                    popup.popup_rect = area.response.rect;
                    if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        popup.open = false;
                        popup.snapshot = None;
                    }
                }
                if adopt_clicked {
                    *working = project_key;
                    working_choice = true;
                    popup.open = false;
                    popup.snapshot = None;
                }
                ui.data_mut(|d| d.insert_temp(popup_id, popup));

                // 方形比例锁定：调式名与 AUTO 之间的图标按钮，点击打开基准时值弹窗。
                crate::widgets::square_lock::show_toolbar(ui, settings, ppq);

                // AUTO 量化：右起倒数第二个（调式名右侧、和弦左侧）。
                if let Some(q) = crate::widgets::quantize_button::show_toolbar(
                    ui,
                    *quantize_raw,
                    ppq,
                    quantize_auto_resolved,
                    "pr_quantize_toolbar",
                ) {
                    *quantize_raw = q;
                }

                // 和弦指示器：右起最后一个（最靠中间，只读文本）。
                if chord_w > 0.0 {
                    let (slot, resp) =
                        ui.allocate_exact_size(egui::vec2(chord_w, h), egui::Sense::hover());
                    if let Some(text) = chord {
                        ui.painter().text(
                            slot.right_center(),
                            egui::Align2::RIGHT_CENTER,
                            text,
                            egui::FontId::proportional(crate::theme::BODY_FONT),
                            crate::theme::text_primary(),
                        );
                        crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.chord_indicator"));
                    }
                }
            });
        });
    });

    let over_bar = ui
        .input(|i| i.pointer.hover_pos())
        .is_some_and(|p| rect.contains(p));
    if let Some(hint) = hovered_hint {
        crate::widgets::hint::set(ui.ctx(), hint);
    } else if over_bar {
        crate::widgets::hint::set_region(ui.ctx(), t!("hint.panel.tool_bar"));
    }
    working_choice
}

/// 钢琴/滚动条交界处的两个宽按钮：左 = 显示自动化，右 = 新增自动化。
///
/// `rect` 为滚动条左侧空白区（键盘列宽 × 滚动条高）。
pub fn show_auto_buttons(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    show_panels: &mut bool,
    panels: &mut Vec<AutomationPanelView>,
) {
    if rect.width() < 16.0 || rect.height() < 8.0 {
        return;
    }
    // 外框区域只铺背景；两个按钮矩形内缩 2px，留出 padding。
    let pad = 2.0;
    ui.painter()
        .rect_filled(rect, 0.0, crate::theme::island_bg());
    let gap = 2.0;
    let inner = egui::Rect::from_min_max(
        egui::pos2(rect.min.x + pad, rect.min.y + pad),
        egui::pos2(rect.max.x - pad, rect.max.y - pad),
    );
    let mut toggle_requested = false;
    let mut add_requested = false;
    let row = crate::ui_kit::layout::SlotRow::new()
        .fraction(1.0)
        .fraction(1.0)
        .gap(gap)
        .height(inner.height());
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
        row.show(ui, &[], |cells| {
            cells.child(0, egui::Layout::top_down(egui::Align::Min), |ui| {
                let cell = ui.max_rect();
                let toggle = icon_button_at(
                    ui,
                    cell.center(),
                    cell.size(),
                    "pr_auto_toggle",
                    ICON_BAR_CHART,
                    *show_panels,
                );
                crate::widgets::hint::hover(ui.ctx(), &toggle, t!("hint.pr.auto_toggle"));
                if toggle.clicked() {
                    toggle_requested = true;
                }
            });
            cells.child(1, egui::Layout::top_down(egui::Align::Min), |ui| {
                let cell = ui.max_rect();
                let add = icon_button_at(
                    ui,
                    cell.center(),
                    cell.size(),
                    "pr_auto_add",
                    ICON_ADD_CHART,
                    false,
                );
                crate::widgets::hint::hover(ui.ctx(), &add, t!("hint.pr.auto_add"));
                if add.clicked() {
                    add_requested = true;
                }
            });
        });
    });
    if toggle_requested {
        *show_panels = !*show_panels;
        if *show_panels && panels.is_empty() {
            panels.push(AutomationPanelView::default());
        }
    }
    if add_requested {
        *show_panels = true;
        panels.push(AutomationPanelView::default());
    }
}

/// 单个工具按钮：图标按钮，选中态用统一的 `accent_soft` 底 + 强调色图标。
/// 返回悬停时的提示文案（未悬停 = None）。
fn tool_button(
    ui: &mut egui::Ui,
    tool: Tool,
    active_tool: &mut Tool,
    btn_size: egui::Vec2,
) -> Option<String> {
    let is_active = *active_tool == tool;
    let color = if is_active {
        crate::theme::accent_text()
    } else {
        crate::theme::text_primary()
    };
    let sel_bg = is_active.then(crate::theme::accent_soft);
    let resp = ui
        .push_id(("tool_bar_btn", tool.pin_index()), |ui| {
            crate::widgets::flat::flat_button_filled_ghost(
                ui,
                tool.icon()
                    .rich_text()
                    .size(crate::theme::PR_TOOL_BTN_FONT)
                    .color(color),
                btn_size,
                sel_bg,
                true,
            )
        })
        .inner;
    if resp.clicked() {
        *active_tool = tool;
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.hovered()
        .then(|| crate::chrome::menu_actions::tool_hint(tool))
}

/// 溢出「…」按钮：点击弹出子悬浮栏放剩余工具。
fn tool_more_button(ui: &mut egui::Ui, btn_size: egui::Vec2) -> egui::Response {
    ui.push_id("tool_bar_more", |ui| {
        crate::widgets::flat::flat_button_filled_ghost(
            ui,
            ICON_MORE_HORIZ
                .rich_text()
                .size(crate::theme::PR_TOOL_BTN_FONT)
                .color(crate::theme::text_primary()),
            btn_size,
            None,
            true,
        )
    })
    .inner
}

/// 右侧整组（方向 / CLIP·SONG / Scale / 调式名 / 方形锁定 / AUTO / 和弦）占用的宽度。
///
/// 与绘制共用同一套实测宽度，工具区据此计算还能放几个按钮，避免两组重叠。
fn right_group_width(
    ui: &egui::Ui,
    scale_label: &str,
    clip_enabled: bool,
    chord_w: f32,
    spacing_x: f32,
    pad_x: f32,
) -> f32 {
    let orient_w = segmented_icons_width(
        ui,
        &[ICON_KEYBOARD_ARROW_RIGHT, ICON_KEYBOARD_ARROW_DOWN],
        ORIENT_ICON_FONT,
        ORIENT_SEG_MIN_W,
    );
    let scope_w = if clip_enabled {
        let clip_label = t!("tool_bar.scope.clip");
        let song_label = t!("tool_bar.scope.song");
        segmented_labels_width(
            ui,
            &[clip_label.as_ref(), song_label.as_ref()],
            SCOPE_SEG_FONT,
            SCOPE_SEG_MIN_W,
        )
    } else {
        0.0
    };
    let all_label = t!("pr.scale_mode.all");
    let highlight_label = t!("pr.scale_mode.highlight");
    let scale_word = t!("pr.scale_mode.scale");
    let scale_w = segmented_labels_width(
        ui,
        &[
            all_label.as_ref(),
            highlight_label.as_ref(),
            scale_word.as_ref(),
        ],
        SCALE_SEG_FONT,
        SCALE_SEG_MIN_W,
    ) + SCALE_EXPAND_W;
    let label_w = segment_label_width(ui, scale_label, SCALE_SEG_FONT, SCALE_LABEL_MIN_W) + 8.0;
    let quantize_w = crate::widgets::quantize_button::TOOL_W;
    let square_w = crate::widgets::square_lock::BTN_W;
    // 组内间隔数 = 项数 - 1，额外留一格作为工具区与右侧分组之间的保底间距。
    let mut items = 2.0 + if clip_enabled { 1.0 } else { 0.0 } + 1.0;
    items += 2.0;
    if chord_w > 0.0 {
        items += 1.0;
    }
    orient_w
        + scope_w
        + scale_w
        + label_w
        + square_w
        + quantize_w
        + chord_w
        + spacing_x * (items + 1.0)
        + pad_x
}

/// 固定中心点的图标按钮：与工具按钮同款选中底 + 强调色图标。
fn icon_button_at(
    ui: &mut egui::Ui,
    center: egui::Pos2,
    btn_size: egui::Vec2,
    id_salt: &str,
    icon: egui_material_icons::MaterialIcon,
    is_active: bool,
) -> egui::Response {
    let color = if is_active {
        crate::theme::accent_text()
    } else {
        crate::theme::text_primary()
    };
    let sel_bg = is_active.then(crate::theme::accent_soft);
    let rect = egui::Rect::from_center_size(center, btn_size);
    ui.push_id(id_salt, |ui| {
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            crate::widgets::flat::flat_button_filled_ghost(
                ui,
                icon.rich_text()
                    .size(crate::theme::PR_TOOL_BTN_FONT)
                    .color(color),
                btn_size,
                sel_bg,
                true,
            )
        })
        .inner
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_rects(
        ctx: &egui::Context,
        width: f32,
        chord: Option<&str>,
    ) -> Vec<(String, egui::Rect)> {
        let rect = egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(width, crate::theme::PR_TOOL_BAR_H),
        );
        let mut view = PianoRollView::default();
        let mut tool = Tool::Select;
        let mut clip_mode = false;
        let mut settings = crate::audio_settings::AudioSettings::default();
        let mut working = WorkingScale {
            root: 0,
            scale: ScaleType::Major,
        };
        let project_key = working;
        let mut scale_mode = ScaleViewMode::Chromatic;
        let mut expand_latched = false;
        let output = ctx.run_ui(Default::default(), |ui| {
            ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                show(
                    ui,
                    rect,
                    &mut tool,
                    &mut view,
                    &mut working,
                    project_key,
                    &mut scale_mode,
                    &mut expand_latched,
                    false,
                    &mut clip_mode,
                    true,
                    chord,
                    true,
                    &mut QuantizePreset::Auto,
                    QuantizePreset::Auto,
                    480,
                    &mut settings,
                );
            });
        });
        let mut out = Vec::new();
        for cs in &output.shapes {
            if let egui::Shape::Text(t) = &cs.shape {
                out.push((
                    t.galley.text().to_owned(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                ));
            }
        }
        output.drop_without_applying_deltas();
        out
    }

    /// 调式选择器就地弹层：选择即应用并保持打开；Esc 还原打开前状态。
    #[test]
    fn scale_popup_applies_immediately_and_esc_restores() {
        use egui_kittest::kittest::Queryable as _;
        struct State {
            view: PianoRollView,
            tool: Tool,
            clip_mode: bool,
            settings: crate::audio_settings::AudioSettings,
            working: WorkingScale,
            project_key: WorkingScale,
            scale_mode: ScaleViewMode,
            expand_latched: bool,
        }
        let initial_working = WorkingScale {
            root: 0,
            scale: ScaleType::Major,
        };
        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            })
            .with_size(egui::vec2(1200.0, 600.0))
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, state: &mut State| {
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(0.0, 0.0),
                        egui::vec2(1200.0, crate::theme::PR_TOOL_BAR_H),
                    );
                    ui.scope_builder(
                        egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(
                            egui::pos2(0.0, 0.0),
                            egui::vec2(1200.0, 600.0),
                        )),
                        |ui| {
                            show(
                                ui,
                                rect,
                                &mut state.tool,
                                &mut state.view,
                                &mut state.working,
                                state.project_key,
                                &mut state.scale_mode,
                                &mut state.expand_latched,
                                false,
                                &mut state.clip_mode,
                                true,
                                None,
                                true,
                                &mut QuantizePreset::Auto,
                                QuantizePreset::Auto,
                                480,
                                &mut state.settings,
                            );
                        },
                    );
                },
                State {
                    view: PianoRollView::default(),
                    tool: Tool::Select,
                    clip_mode: false,
                    settings: crate::audio_settings::AudioSettings::default(),
                    working: initial_working,
                    project_key: WorkingScale {
                        root: 0,
                        scale: ScaleType::Major,
                    },
                    scale_mode: ScaleViewMode::Chromatic,
                    expand_latched: false,
                },
            );
        harness.step();
        // 点击调式名展开面板。
        harness.get_by_label("C Major ▾").click();
        harness.step();
        harness.step();
        // 选择 D：立即生效并固定，面板保持打开可继续选音阶。
        harness.get_by_label("D").click();
        harness.step();
        assert_eq!(harness.state().working.root, 2, "选择 D 立即应用");
        harness.get_by_label("Minor").click();
        harness.step();
        assert_eq!(harness.state().working.scale, ScaleType::NaturalMinor);
        assert_eq!(
            harness.state().scale_mode,
            ScaleViewMode::Chromatic,
            "选调不强制切模式"
        );
        // Esc 还原打开前状态。
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert_eq!(
            harness.state().working,
            initial_working,
            "Esc 还原打开前状态"
        );
    }

    /// 三档模式切换不强制选调，♯ 锁存展开复用高亮模式。
    #[test]
    fn scale_mode_segments_and_expand_toggle() {
        use egui_kittest::kittest::Queryable as _;
        struct State {
            view: PianoRollView,
            tool: Tool,
            clip_mode: bool,
            settings: crate::audio_settings::AudioSettings,
            working: WorkingScale,
            scale_mode: ScaleViewMode,
            expand_latched: bool,
        }
        let working = WorkingScale {
            root: 0,
            scale: ScaleType::Major,
        };
        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            })
            .with_size(egui::vec2(1200.0, 200.0))
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, state: &mut State| {
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(0.0, 0.0),
                        egui::vec2(1200.0, crate::theme::PR_TOOL_BAR_H),
                    );
                    show(
                        ui,
                        rect,
                        &mut state.tool,
                        &mut state.view,
                        &mut state.working,
                        working,
                        &mut state.scale_mode,
                        &mut state.expand_latched,
                        false,
                        &mut state.clip_mode,
                        true,
                        None,
                        true,
                        &mut QuantizePreset::Auto,
                        QuantizePreset::Auto,
                        480,
                        &mut state.settings,
                    );
                },
                State {
                    view: PianoRollView::default(),
                    tool: Tool::Select,
                    clip_mode: false,
                    settings: crate::audio_settings::AudioSettings::default(),
                    working,
                    scale_mode: ScaleViewMode::Chromatic,
                    expand_latched: false,
                },
            );
        harness.step();
        harness.get_by_label(&t!("pr.scale_mode.scale")).click();
        harness.step();
        assert_eq!(harness.state().scale_mode, ScaleViewMode::Scale);
        harness.get_by_label("#").click();
        harness.step();
        assert!(harness.state().expand_latched, "♯ 锁存展开");
        harness.get_by_label("#").click();
        harness.step();
        assert!(!harness.state().expand_latched, "再点返回音阶");
    }

    /// 回归：右侧文字分段组不得互相压住，且必须完整落在工具栏内。
    #[test]
    fn right_text_groups_stay_separated() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, 400, "zh-CN");
        ctx.run_ui(Default::default(), |_| {})
            .drop_without_applying_deltas();
        for width in [1600.0, 1400.0, 1200.0, 1000.0, 900.0] {
            let rects = text_rects(&ctx, width, Some("Cmaj7"));
            let mut expected = rects.clone();
            expected.retain(|(text, _)| text != "Cmaj7");
            for chord in [None, Some("C"), Some("G#m(maj7)/A#")] {
                let mut actual = text_rects(&ctx, width, chord);
                actual.retain(|(text, _)| Some(text.as_str()) != chord);
                assert_eq!(actual, expected, "和弦变化不应改变工具位置与数量");
            }

            let find = |needle: &str| {
                rects
                    .iter()
                    .find(|(t, _)| t == needle)
                    .map(|(_, r)| *r)
                    .unwrap_or_else(|| panic!("缺少文字 {needle}: {rects:?}"))
            };
            let scale = find("C Major ▾");
            // 右起顺序：和弦（最靠中间）→ AUTO → 调式名。
            let auto_text = format!("{} ▾", t!("quantize.auto_short"));
            let auto = find(&auto_text);
            let chord = find("Cmaj7");
            assert!(
                chord.max.x <= auto.min.x + 0.5,
                "和弦应在 AUTO 左侧 (width={width}): {chord:?} {auto:?}"
            );
            assert!(
                auto.max.x <= scale.min.x + 0.5,
                "AUTO 应在调式名左侧 (width={width}): {auto:?} {scale:?}"
            );
            for r in [scale, auto, chord] {
                assert!(
                    r.min.x >= 0.0 && r.max.x <= width,
                    "文字超出工具栏 (width={width}): {r:?}"
                );
            }
            for (text, r) in &rects {
                assert!(
                    r.min.x >= 0.0 && r.max.x <= width,
                    "「{text}」超出工具栏 (width={width}): {r:?}"
                );
            }
        }
    }
}

/// 临时展开/弹出面板的简单缩放系数（跟随界面缩放，避免弹层过小）。
fn tokens_factor(ui: &egui::Ui) -> f32 {
    crate::ui_kit::tokens::Tokens::new(ui.ctx(), crate::theme::dark_mode()).factor
}

#[derive(Clone, Copy, Debug)]
struct ScalePopupState {
    open: bool,
    snapshot: Option<WorkingScale>,
    popup_rect: egui::Rect,
}

impl Default for ScalePopupState {
    fn default() -> Self {
        Self {
            open: false,
            snapshot: None,
            popup_rect: egui::Rect::NOTHING,
        }
    }
}
