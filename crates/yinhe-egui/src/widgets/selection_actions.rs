use eframe::egui;
use egui_material_icons::MaterialIcon;
use egui_material_icons::icons::*;
use rust_i18n::t;

/// 浮动工具条按钮对应的讲解行 key。
fn action_hint(action: SelectionAction) -> String {
    match action {
        SelectionAction::Delete => t!("hint.pr.sel_delete"),
        SelectionAction::Duplicate => t!("hint.pr.sel_duplicate"),
        SelectionAction::TransposeUp => t!("hint.pr.sel_transpose_up"),
        SelectionAction::TransposeDown => t!("hint.pr.sel_transpose_down"),
        SelectionAction::FlipHorizontal => t!("hint.pr.sel_flip_h"),
        SelectionAction::FlipVertical => t!("hint.pr.sel_flip_v"),
        SelectionAction::LengthDouble => t!("hint.pr.sel_length_double"),
        SelectionAction::LengthHalf => t!("hint.pr.sel_length_half"),
        SelectionAction::Humanize => t!("hint.pr.sel_humanize"),
        SelectionAction::FillGaps => t!("hint.pr.sel_fill_gaps"),
        SelectionAction::MergeNotes => t!("hint.pr.sel_merge_notes"),
        SelectionAction::GridConfirm => t!("hint.pr.sel_grid_split"),
        SelectionAction::LineConfirm | SelectionAction::ScissorsConfirm => {
            t!("hint.pr.sel_confirm")
        }
    }
    .to_string()
}

/// Actions that can be triggered from the floating action bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionAction {
    Delete,
    Duplicate,
    TransposeUp,
    TransposeDown,
    FlipHorizontal,
    FlipVertical,
    /// 网格切割：按当前量化切分框内音符（transport bar 按钮）。
    GridConfirm,
    /// 直线工具：确认按锚点线生成音符。
    LineConfirm,
    /// 剪刀工具：确认按锚点线切割音符。
    ScissorsConfirm,
    /// 变速：选中音符长度 ×2。
    LengthDouble,
    /// 变速：选中音符长度 ÷2。
    LengthHalf,
    /// 人性化：给选中音符注入随机偏差（时间/力度/时值）。
    Humanize,
    /// 填缝：把框选内音符终点贴合到同轨道下一个不同起点（消除断续与叠音）。
    FillGaps,
    /// 合并：把框选内首尾严格相接的同 key 音符合并成一个。
    MergeNotes,
}

/// PR 选框右缘拖动的三种模式。Gate/Scale/Riff 不再各画一个控制点，
/// 由 transport bar 的三联选择器决定当前拖动语义。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectionDragMode {
    #[default]
    Gate,
    Scale,
    Riff,
}

impl SelectionDragMode {
    pub const ALL: [Self; 3] = [Self::Gate, Self::Scale, Self::Riff];

    pub const fn icon(self) -> MaterialIcon {
        match self {
            Self::Gate => ICON_STRAIGHTEN,
            Self::Scale => ICON_LINEAR_SCALE,
            Self::Riff => ICON_CONTENT_COPY,
        }
    }

    pub fn hint(self) -> String {
        match self {
            Self::Gate => t!("hint.pr.drag_mode_gate").to_string(),
            Self::Scale => t!("hint.pr.drag_mode_scale").to_string(),
            Self::Riff => t!("hint.pr.drag_mode_riff").to_string(),
        }
    }
}

const DRAG_MODE_ID: &str = "pr_selection_drag_mode";

/// 读取当前 PR 选框拖动模式（默认 Gate）。
pub fn load_drag_mode(ctx: &egui::Context) -> SelectionDragMode {
    ctx.data_mut(|d| {
        d.get_persisted(egui::Id::unique(DRAG_MODE_ID))
            .unwrap_or_default()
    })
}

pub fn store_drag_mode(ctx: &egui::Context, mode: SelectionDragMode) {
    ctx.data_mut(|d| {
        d.insert_persisted(egui::Id::unique(DRAG_MODE_ID), mode);
    });
}

/// 浮动工具条按钮：`(icon, action)`。
pub type BarButton = (MaterialIcon, SelectionAction);

/// 选择工具的浮动条按钮（删除/复制/移调/变速/翻转/人性化/填缝/合并/网格切割）。
/// 图标旋转由 [`bar_button_rotation`] 决定（如 DOWNLOAD 倒置 180° 表示升八度）。
pub const SELECT_BAR_BUTTONS: [BarButton; 12] = [
    (ICON_DELETE, SelectionAction::Delete),
    (ICON_CONTENT_COPY, SelectionAction::Duplicate),
    (ICON_DOWNLOAD, SelectionAction::TransposeUp),
    (ICON_DOWNLOAD, SelectionAction::TransposeDown),
    (ICON_DOWNLOAD, SelectionAction::LengthHalf),
    (ICON_UPLOAD, SelectionAction::LengthDouble),
    (ICON_FLIP, SelectionAction::FlipHorizontal),
    (ICON_FLIP, SelectionAction::FlipVertical),
    (ICON_PERSON, SelectionAction::Humanize),
    (ICON_COMPARE_ARROWS, SelectionAction::FillGaps),
    (ICON_LINE_STYLE, SelectionAction::MergeNotes),
    (ICON_GRID_ON, SelectionAction::GridConfirm),
];

/// 图标旋转角（弧度）。0 = 不旋转。
/// - 升八度：DOWNLOAD 倒置 180°；
/// - 变速 ×2：UPLOAD 顺时针 90°；
/// - 变速 ÷2：DOWNLOAD 顺时针 90°；
/// - 垂直翻转：FLIP 旋转 90°。
fn bar_button_rotation(action: SelectionAction) -> f32 {
    use std::f32::consts::{FRAC_PI_2, PI};
    match action {
        SelectionAction::TransposeUp => PI,
        SelectionAction::LengthDouble => FRAC_PI_2,
        SelectionAction::LengthHalf => FRAC_PI_2,
        SelectionAction::FlipVertical => FRAC_PI_2,
        _ => 0.0,
    }
}

/// Gap between selection box right edge and the floating bar.
const GAP: f32 = 8.0;
/// 胶囊按钮的标准图标尺寸：比 transport bar 的 18px 再大一级，
/// 12 个按钮竖排时仍能在常见 PR 高度内放下。
const ICON_SIZE: f32 = 22.0;
/// Horizontal padding inside the pill.
const H_PAD: f32 = 8.0;
/// Vertical padding inside the pill.
const V_PAD: f32 = 6.0;
/// Spacing between buttons.
const BTN_SPACING: f32 = 4.0;
/// transport bar 选择动作组内按钮间距。
const TRANSPORT_GAP: f32 = 8.0;
/// transport bar 选择动作组图标尺寸。
const TRANSPORT_ICON_SIZE: f32 = 20.0;
/// 两个 transport bar 分组的内容高度；加 5px 上下内边距 = 36px，
/// 与播放栏岛同高同圆角（`PLAYBACK_ISLAND_H` / `ISLAND_RADIUS`）。
const GROUP_H: f32 = 26.0;
/// 选择动作岛左右内边距：外缘到首/末图标的视觉留白。
const TRANSPORT_PAD_X: f32 = 8.0;
/// 选择动作岛上下内边距：(36 - 26) / 2。
const TRANSPORT_PAD_Y: f32 = 5.0;
/// 拖动模式岛四周内边距：宽高与播放栏单按钮岛同拍（26 + 5×2 = 36）。
const MODE_ISLAND_PAD: f32 = 5.0;
/// transport bar 工具组按钮尺寸：与内容高度一致，保证三联图标垂直居中。
const MODE_BTN_SIZE: f32 = 26.0;
/// transport bar 工具组图标尺寸。
const MODE_ICON_SIZE: f32 = 20.0;

/// 选择动作组（岛）宽度：12 个 20px 图标 + 11 个 8px 间距 + 左右 8px 内边距。
pub(crate) fn transport_buttons_width() -> f32 {
    let count = SELECT_BAR_BUTTONS.len() as f32;
    count * TRANSPORT_ICON_SIZE + (count - 1.0) * TRANSPORT_GAP + TRANSPORT_PAD_X * 2.0
}

/// 拖动模式选择器（岛）宽度：2/3 个 26px 按钮 + 2px 间距 + 四周 5px 内边距。
pub(crate) fn drag_mode_selector_width(allow_gate: bool) -> f32 {
    let count = if allow_gate { 3.0 } else { 2.0 };
    count * MODE_BTN_SIZE + (count - 1.0) * 2.0 + MODE_ISLAND_PAD * 2.0
}

/// transport bar 上的选择动作按钮组：与播放栏同款岛（island_bg + 6px 圆角、36px 高，无描边）。
///
/// `enabled == false`（无框选）时整组灰显且不可点。
pub fn show_transport_buttons(
    ui: &mut egui::Ui,
    enabled: bool,
    hovered_hint: &mut Option<String>,
) -> Option<SelectionAction> {
    let mut clicked = None;
    let mut grid_hovered = false;
    egui::Frame::new()
        .fill(crate::theme::island_bg())
        .inner_margin(egui::Margin {
            left: TRANSPORT_PAD_X as i8,
            right: TRANSPORT_PAD_X as i8,
            top: TRANSPORT_PAD_Y as i8,
            bottom: TRANSPORT_PAD_Y as i8,
        })
        .corner_radius(egui::CornerRadius::same(crate::theme::ISLAND_RADIUS as u8))
        .show(ui, |ui| {
            ui.add_enabled_ui(enabled, |ui| {
                ui.set_min_height(GROUP_H);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = TRANSPORT_GAP;
                    for (idx, &(icon, action)) in SELECT_BAR_BUTTONS.iter().enumerate() {
                        let font = egui::FontId::new(TRANSPORT_ICON_SIZE, icon.font_family());
                        let angle = bar_button_rotation(action);
                        let resp = if angle == 0.0 {
                            crate::widgets::hover::hover_button(
                                ui,
                                icon.codepoint,
                                font,
                                crate::theme::text_label(),
                                false,
                                action_hint(action).as_str(),
                            )
                        } else {
                            crate::widgets::hover::hover_button_rotated(
                                ui,
                                icon.codepoint,
                                font,
                                crate::theme::text_label(),
                                false,
                                angle,
                                action_hint(action).as_str(),
                            )
                        };
                        if resp.clicked() {
                            clicked = Some(action);
                        }
                        if resp.hovered() {
                            *hovered_hint = Some(action_hint(action));
                            if action == SelectionAction::GridConfirm {
                                grid_hovered = true;
                            }
                        }
                        // 倒数第二个按钮画完后清零：最后一个按钮前面的 8px
                        // 已经由上一个按钮的 advance 加好，只去掉它后面的自动间距。
                        if idx + 2 == SELECT_BAR_BUTTONS.len() {
                            ui.spacing_mut().item_spacing.x = 0.0;
                        }
                    }
                });
            });
        });
    ui.data_mut(|d| {
        d.insert_temp(
            egui::Id::unique(GRID_PREVIEW_HOVER_ID),
            enabled && grid_hovered,
        )
    });
    clicked
}

/// transport bar 上的选择器（岛样式，无描边）：PR 为 Gate / Scale / Riff，AR 为 Scale / Riff。
pub fn show_drag_mode_selector(ui: &mut egui::Ui, allow_gate: bool) {
    let mut mode = load_drag_mode(ui.ctx());
    if !allow_gate && mode == SelectionDragMode::Gate {
        mode = SelectionDragMode::Scale;
        store_drag_mode(ui.ctx(), mode);
    }
    let ar_modes = [SelectionDragMode::Scale, SelectionDragMode::Riff];
    let modes: &[SelectionDragMode] = if allow_gate {
        &SelectionDragMode::ALL
    } else {
        &ar_modes
    };
    egui::Frame::new()
        .fill(crate::theme::island_bg())
        .inner_margin(egui::Margin::same(MODE_ISLAND_PAD as i8))
        .corner_radius(egui::CornerRadius::same(crate::theme::ISLAND_RADIUS as u8))
        .show(ui, |ui| {
            ui.set_min_height(GROUP_H);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (idx, m) in modes.iter().copied().enumerate() {
                    let active = m == mode;
                    let (rect, resp) = ui.allocate_exact_size(
                        egui::vec2(MODE_BTN_SIZE, MODE_BTN_SIZE),
                        egui::Sense::click(),
                    );
                    crate::widgets::a11y::name_button(&resp, m.hint());
                    if active {
                        ui.painter()
                            .rect_filled(rect, 4.0, crate::theme::control_selected_bg());
                    } else if resp.hovered() {
                        ui.painter().rect_filled(
                            rect,
                            4.0,
                            crate::theme::hover_color(crate::theme::app_bg()),
                        );
                    }
                    let color = if active {
                        crate::theme::accent_active()
                    } else {
                        crate::theme::text_primary()
                    };
                    let icon = m.icon();
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        icon.codepoint,
                        egui::FontId::new(MODE_ICON_SIZE, icon.font_family()),
                        color,
                    );
                    if resp.hovered() {
                        crate::widgets::hint::set(ui.ctx(), m.hint());
                    }
                    if resp.clicked() {
                        mode = m;
                    }
                    // 同上：倒数第二个画完后清零，保留最后一个按钮前的 2px。
                    if idx + 2 == modes.len() {
                        ui.spacing_mut().item_spacing.x = 0.0;
                    }
                }
            });
        });
    store_drag_mode(ui.ctx(), mode);
}

/// Compute the screen-space rect of the floating action bar for a given
/// selection rect, or `None` if the bar would be clipped / off-screen.
/// `btn_count` 决定条高（直线/剪刀工具各 1 个确认按钮）。
pub fn bar_rect(
    content_rect: egui::Rect,
    sel_view_rect: egui::Rect,
    btn_count: usize,
) -> Option<egui::Rect> {
    let sel_screen = egui::Rect::from_min_max(
        egui::pos2(
            content_rect.min.x + sel_view_rect.min.x,
            content_rect.min.y + sel_view_rect.min.y,
        ),
        egui::pos2(
            content_rect.min.x + sel_view_rect.max.x,
            content_rect.min.y + sel_view_rect.max.y,
        ),
    );

    let bar_w = ICON_SIZE + H_PAD * 2.0;
    let bar_h = ICON_SIZE * btn_count as f32
        + V_PAD * 2.0
        + btn_count.saturating_sub(1) as f32 * BTN_SPACING;

    let bar_x = sel_screen.max.x + GAP;
    let bar_y = sel_screen.center().y - bar_h / 2.0;

    // 整体平移到 content 区域内（不压缩高度，避免背景与按钮脱节）
    let max_y = (content_rect.max.y - bar_h).max(content_rect.min.y);
    let bar_y = bar_y.clamp(content_rect.min.y, max_y);
    let bar_rect = egui::Rect::from_min_max(
        egui::pos2(bar_x, bar_y),
        egui::pos2(bar_x + bar_w, bar_y + bar_h),
    );

    if bar_rect.max.x > content_rect.max.x - 4.0 {
        return None;
    }
    // content 区域本身太小时隐藏
    if content_rect.height() < bar_h * 0.5 {
        return None;
    }

    Some(bar_rect)
}

/// 网格切割悬停标志（egui temp data）：为 true 时钢琴卷帘把当前选框
/// 切换成「网格预览」（强调色选框 + 量化网格线）。
pub const GRID_PREVIEW_HOVER_ID: &str = "pr_grid_preview_hover";

/// Show a vertical floating action bar to the right of the selection box.
///
/// `buttons` 决定按钮数量与动作：选择工具是 `SELECT_BAR_BUTTONS`，
/// 直线/剪刀工具各一个确认按钮。
/// Returns the action that was clicked, if any.
pub fn show(
    ui: &mut egui::Ui,
    content_rect: egui::Rect,
    sel_view_rect: Option<egui::Rect>,
    buttons: &[BarButton],
) -> Option<SelectionAction> {
    let sel = sel_view_rect?;
    let btn_count = buttons.len();
    if btn_count == 0 {
        return None;
    }

    // 几何与命中测试共享同一实现（bar_rect），避免两处重复计算。
    let bar = bar_rect(content_rect, sel, btn_count)?;

    // Bar dimensions（按钮排布用）
    let bar_w = ICON_SIZE + H_PAD * 2.0;

    // Draw background pill (rounded rect with semi-circle ends)
    let bg_color = crate::theme::line_fg();
    let corner_radius = bar_w / 2.0;
    ui.painter().rect_filled(bar, corner_radius, bg_color);

    let mut result = None;
    let mut grid_hovered = false;
    let pointer_pos = ui.input(|i| i.pointer.hover_pos());
    let released = ui.input(|i| i.pointer.primary_released());
    let pressed = ui.input(|i| i.pointer.primary_pressed());

    // 预计算按钮矩形（press 帧也要用）。
    let btn_rects: Vec<egui::Rect> = (0..btn_count)
        .map(|i| {
            let btn_y = bar.min.y + V_PAD + i as f32 * (ICON_SIZE + BTN_SPACING);
            egui::Rect::from_min_max(
                egui::pos2(bar.min.x, btn_y),
                egui::pos2(bar.max.x, btn_y + ICON_SIZE),
            )
        })
        .collect();

    // 记录按下时所在的按钮：只有 press 和 release 落在同一个按钮上才算点击。
    // 否则从音乐区拖拽到工具条上释放会误触发按钮动作（事件穿透的反向）。
    let press_btn_id = ui.scope_id().with("sel_bar_press_btn");
    let mut press_btn: Option<usize> = ui
        .data_mut(|d| d.get_persisted(press_btn_id))
        .unwrap_or(None);
    if pressed {
        press_btn = pointer_pos.and_then(|p| btn_rects.iter().position(|r| r.contains(p)));
        ui.data_mut(|d| d.insert_persisted(press_btn_id, press_btn));
    }

    for (i, &(icon, action)) in buttons.iter().enumerate() {
        let btn_rect = btn_rects[i];

        // Hover detection（hover 变白 + 统一增益底色，与全项目图标按钮基准风格一致）
        let hovered = pointer_pos.is_some_and(|p| btn_rect.contains(p));
        if hovered {
            crate::widgets::hint::set(ui.ctx(), action_hint(action));
            if action == SelectionAction::GridConfirm {
                grid_hovered = true;
            }
        }
        if hovered {
            let down = pressed && press_btn == Some(i);
            let bg = if down {
                crate::theme::pressed_color(crate::theme::app_bg())
            } else {
                crate::theme::hover_color(crate::theme::app_bg())
            };
            ui.painter().rect_filled(btn_rect, 4.0, bg);
        }
        let color = if hovered {
            crate::theme::contrast_fg()
        } else {
            crate::theme::text_label()
        };

        // Draw icon（按动作旋转，如垂直翻转 = FLIP 旋转 90°）
        let icon_font_id = egui::FontId::new(ICON_SIZE, icon.font_family());
        let angle = bar_button_rotation(action);
        if angle == 0.0 {
            ui.painter().text(
                btn_rect.center(),
                egui::Align2::CENTER_CENTER,
                icon.codepoint,
                icon_font_id,
                color,
            );
        } else {
            let galley =
                ui.painter()
                    .layout_no_wrap(icon.codepoint.to_string(), icon_font_id, color);
            let pos = egui::Align2::CENTER_CENTER
                .anchor_size(btn_rect.center(), galley.size())
                .min;
            ui.painter().add(
                egui::epaint::TextShape::new(pos, galley, color)
                    .with_angle_and_anchor(angle, egui::Align2::CENTER_CENTER),
            );
        }

        // Manual click detection: press and release on the same button,
        // with release still hovering it (press 起点记录防拖拽穿透误触)。
        if released && hovered && press_btn == Some(i) {
            result = Some(action);
        }
    }

    // release 后清除 press 记录，避免影响下一次点击。
    if released {
        ui.data_mut(|d| d.insert_persisted(press_btn_id, Option::<usize>::None));
    }

    // 胶囊在选框绘制之后调用；这里写入标记，下一帧选框切成网格预览。
    ui.data_mut(|d| d.insert_temp(egui::Id::unique(GRID_PREVIEW_HOVER_ID), grid_hovered));

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn content() -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0))
    }

    /// 浮动 ✓ 条（Grid/Line/Scissors 工具的 1 个确认按钮）几何：
    /// 位于选框右侧、贴近右边缘时隐藏。
    #[test]
    fn bar_rect_normal() {
        let sel = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(200.0, 50.0));
        let bar = bar_rect(content(), sel, 1);
        assert!(bar.is_some());
        let bar = bar.unwrap();
        assert!(bar.min.x > sel.max.x);
    }

    #[test]
    fn bar_rect_near_right_edge_is_hidden() {
        // 选框贴近右边缘 → 条会被裁掉，返回 None。
        let sel = egui::Rect::from_min_size(egui::pos2(600.0, 100.0), egui::vec2(180.0, 50.0));
        let bar = bar_rect(content(), sel, 1);
        assert!(bar.is_none(), "bar should be clipped at right edge");
    }

    /// 选择工具胶囊要能竖排放下全部 12 个按钮，且不超出内容区。
    #[test]
    fn selection_capsule_fits_twelve_buttons() {
        let sel = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(200.0, 50.0));
        let bar = bar_rect(content(), sel, SELECT_BAR_BUTTONS.len()).expect("胶囊应可见");
        assert!(
            bar.height() >= 300.0,
            "12 个 22px 按钮的胶囊高度异常: {bar:?}"
        );
        assert!(bar.max.y <= content().max.y, "胶囊超出内容区底部: {bar:?}");
    }

    #[test]
    fn bar_rect_wide_content() {
        let wide = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(2000.0, 600.0));
        let sel = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(200.0, 50.0));
        let bar = bar_rect(wide, sel, 1);
        assert!(bar.is_some());
    }

    /// 选择按钮表：动作不重复（防复制粘贴时漏改），且每个动作都有讲解文案来源。
    /// 新按钮追加末尾，数量变化时此测试会提醒同步提示文案。
    #[test]
    fn select_bar_buttons_are_unique() {
        assert_eq!(SELECT_BAR_BUTTONS.len(), 12);
        for (i, &(_, a)) in SELECT_BAR_BUTTONS.iter().enumerate() {
            for &(_, b) in &SELECT_BAR_BUTTONS[i + 1..] {
                assert_ne!(a, b, "动作重复绑定: {a:?}");
            }
        }
        // 讲解行必须能取到非空文案（缺失 key 会回退为 key 本身，也非空；
        // 真正的 key 完整性由 i18n_tests 覆盖）。
        for &(_, action) in SELECT_BAR_BUTTONS.iter() {
            assert!(!action_hint(action).is_empty(), "缺少讲解文案: {action:?}");
        }
    }
}
