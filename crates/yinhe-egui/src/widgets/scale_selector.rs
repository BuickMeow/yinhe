//! 工作调式选择器：紧凑显示 `B Minor ▾`，点击展开根音 + 音阶面板。
//!
//! 由播放栏音乐信息区使用（原先内嵌在 PR 工具栏）。选择立即生效并固定，
//! Esc 恢复到打开前的值；关闭后再次打开保持当前值。

use eframe::egui;
use egui_material_icons::icons::ICON_ARROW_DROP_DOWN;
use rust_i18n::t;

use yinhe_types::{NOTE_NAMES, ScaleType, WorkingScale};

const POPUP_W: f32 = 226.0;
const BUTTON_H: f32 = 28.0;
const FONT: f32 = 12.0;

/// 选择器固定宽度（跟随界面字体缩放）：避免根音/调式名变化时右侧控件跳动。
pub(crate) fn width(ui: &egui::Ui) -> f32 {
    crate::scaling::scaled_font(ui.ctx(), 96.0)
}

/// 当前工作调式标签（如 `B Minor`）。
pub(crate) fn label(working: WorkingScale) -> String {
    format!(
        "{} {}",
        NOTE_NAMES[(working.root % 12) as usize],
        working.scale.english_name()
    )
}

#[derive(Clone, Copy, Debug)]
struct PopupState {
    open: bool,
    snapshot: Option<WorkingScale>,
    popup_rect: egui::Rect,
}

impl Default for PopupState {
    fn default() -> Self {
        Self {
            open: false,
            snapshot: None,
            popup_rect: egui::Rect::NOTHING,
        }
    }
}

fn tokens_factor(ui: &egui::Ui) -> f32 {
    crate::ui_kit::tokens::Tokens::new(ui.ctx(), crate::theme::dark_mode()).factor
}

/// 显示工作调式选择器。`above = true` 时弹层向上展开（播放栏在窗口底部）。
/// 返回 true 表示本帧改变了工作调式（调用方写回文档）。
pub(crate) fn show(
    ui: &mut egui::Ui,
    working: &mut WorkingScale,
    project_key: WorkingScale,
    width: f32,
    id_salt: &str,
    above: bool,
) -> bool {
    let before = *working;
    let label = label(*working);
    let resp = ui
        .push_id(id_salt, |ui| {
            let (rect, resp) =
                ui.allocate_exact_size(egui::vec2(width, BUTTON_H), egui::Sense::click());
            if ui.is_rect_visible(rect) {
                // 工作调式是常驻音乐上下文，不是激活开关：使用中性控件底色，
                // 不标强调色（强调色留给视图/开关等激活态）。
                let base = crate::theme::control_bg();
                let fill = if resp.is_pointer_button_down_on() {
                    crate::theme::pressed_color(base)
                } else if resp.hovered() {
                    crate::theme::hover_color(base)
                } else {
                    base
                };
                ui.painter().rect_filled(rect, 6.0, fill);
                let font = egui::FontId::proportional(FONT);
                let color = crate::theme::text_primary();
                let arrow_w = 22.0;
                let text_max = (rect.width() - arrow_w - 12.0).max(0.0);
                let mut shown = label.clone();
                let mut galley = ui
                    .painter()
                    .layout_no_wrap(shown.clone(), font.clone(), color);
                if galley.size().x > text_max {
                    let chars: Vec<char> = label.chars().collect();
                    let mut n = chars.len();
                    while n > 0 {
                        n -= 1;
                        shown = chars[..n].iter().collect::<String>() + "…";
                        galley = ui
                            .painter()
                            .layout_no_wrap(shown.clone(), font.clone(), color);
                        if galley.size().x <= text_max {
                            break;
                        }
                    }
                }
                let text_pos =
                    egui::pos2(rect.min.x + 8.0, rect.center().y - galley.size().y * 0.5);
                ui.painter()
                    .with_clip_rect(rect)
                    .galley(text_pos, galley, color);
                // 右侧下拉三角固定放在按钮右缘，文字左对齐，保持按钮内节奏稳定。
                let tri_center = egui::pos2(rect.max.x - 12.0, rect.center().y);
                ui.painter().text(
                    tri_center,
                    egui::Align2::CENTER_CENTER,
                    ICON_ARROW_DROP_DOWN.codepoint,
                    egui::FontId::new(16.0, ICON_ARROW_DROP_DOWN.font_family()),
                    color,
                );
            }
            resp
        })
        .inner;
    crate::widgets::a11y::name_button(&resp, t!("hint.playback.scale_selector"));
    crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.playback.scale_selector"));
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let popup_id = ui.scope_id().with(id_salt).with("popup_state");
    let mut popup = ui
        .data(|d| d.get_temp::<PopupState>(popup_id))
        .unwrap_or_default();
    if resp.clicked() {
        if popup.open {
            popup.open = false;
            popup.snapshot = None;
        } else {
            popup.open = true;
            popup.snapshot = Some(*working);
        }
    }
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
            && !resp.rect.contains(pos)
        {
            popup.open = false;
            popup.snapshot = None;
        }
    }
    let mut adopt_clicked = false;
    if popup.open {
        crate::app::escape::mark_overlay_visible(ui.ctx());
        let factor = tokens_factor(ui);
        let popup_w = POPUP_W * factor;
        let popup_h = 276.0 * factor;
        let max_x = (ui.ctx().content_rect().max.x - popup_w - 6.0).max(6.0);
        let x = (resp.rect.right() - popup_w).clamp(6.0, max_x);
        let y = if above {
            (resp.rect.min.y - popup_h - 4.0).max(6.0)
        } else {
            (resp.rect.max.y + 4.0).min((ui.ctx().content_rect().max.y - popup_h - 6.0).max(6.0))
        };
        let area = egui::Area::new(popup_id.with("area"))
            .order(egui::Order::Foreground)
            .movable(false)
            .fixed_pos(egui::pos2(x, y))
            .default_size(egui::vec2(popup_w, popup_h))
            .show(ui.ctx(), |ui| {
                egui::Frame::new()
                    .fill(crate::theme::island_bg())
                    .corner_radius(8)
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        let tokens =
                            crate::ui_kit::tokens::Tokens::new(ui.ctx(), crate::theme::dark_mode());
                        ui.set_width(popup_w - 16.0);
                        ui.horizontal(|ui| {
                            ui.allocate_ui_with_layout(
                                egui::vec2(54.0, 220.0),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.set_width(54.0);
                                    egui::ScrollArea::vertical()
                                        .id_salt("scale_selector_roots")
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
                                        .id_salt("scale_selector_scales")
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
        popup.open = false;
        popup.snapshot = None;
    }
    ui.data_mut(|d| d.insert_temp(popup_id, popup));
    *working != before
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable as _;

    struct State {
        working: WorkingScale,
        project_key: WorkingScale,
    }

    #[test]
    fn popup_applies_immediately_and_esc_restores() {
        let initial = WorkingScale {
            root: 1,
            scale: ScaleType::NaturalMinor,
        };
        let mut first_frame = true;
        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            })
            .with_size(egui::vec2(1200.0, 500.0))
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state(
                move |ui, state: &mut State| {
                    if first_frame {
                        first_frame = false;
                        ui.ctx().add_font(egui_material_icons::font_insert());
                        return;
                    }
                    let w = width(ui);
                    show(
                        ui,
                        &mut state.working,
                        state.project_key,
                        w,
                        "scale_selector_test",
                        false,
                    );
                },
                State {
                    working: initial,
                    project_key: WorkingScale {
                        root: 0,
                        scale: ScaleType::Major,
                    },
                },
            );
        harness.step();
        harness
            .get_by_label(t!("hint.playback.scale_selector").as_ref())
            .click();
        harness.step();
        harness.step();
        harness.get_by_label("D").click();
        harness.step();
        assert_eq!(harness.state().working.root, 2, "选择根音立即应用");
        harness.get_by_label("Major").click();
        harness.step();
        assert_eq!(harness.state().working.scale, ScaleType::Major);
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert_eq!(harness.state().working, initial, "Esc 还原打开前状态");
    }
}
