use eframe::egui;

/// 选中态底色的圆角（播放栏/拖动模式/图钉按钮共用）。
const SELECTED_RADIUS: f32 = 4.0;

/// 无背景图标/文字按钮（单一绘制）。
///
/// 与旧 Label + hover_highlight 双层的区别：这里先 interact 拿到 hover 状态，
/// 再 painter 一次画完文字/图标 —— hover 时直接换色，不再叠画第二层
/// （消除重复绘制与文字位置跳动）。
///
/// 四态颜色：active = accent_text；hover 亮走 text_primary/暗走白；pressed 比 hover 回退一档；inactive = 传入基色。
/// 返回 `Response`（hovered/clicked/rect 供调用方使用）。
pub(crate) fn hover_button(
    ui: &mut egui::Ui,
    text: &str,
    font_id: egui::FontId,
    inactive_color: egui::Color32,
    is_active: bool,
    accessible_name: &str,
) -> egui::Response {
    hover_button_impl(
        ui,
        text,
        font_id,
        inactive_color,
        is_active,
        0.0,
        false,
        accessible_name,
        None,
        None,
    )
}

/// 与 `hover_button` 相同，但点击区是固定边长的方块（不随字形大小变化）。
/// 底部播放栏这类需要稳定命中区的图标按钮用。
#[allow(clippy::too_many_arguments)] // 自绘按钮参数透传
pub(crate) fn hover_button_sized(
    ui: &mut egui::Ui,
    text: &str,
    font_id: egui::FontId,
    size: egui::Vec2,
    inactive_color: egui::Color32,
    is_active: bool,
    accessible_name: &str,
) -> egui::Response {
    hover_button_impl(
        ui,
        text,
        font_id,
        inactive_color,
        is_active,
        0.0,
        false,
        accessible_name,
        Some(size),
        None,
    )
}

/// 与 [`hover_button_sized`] 同款四态，但选中时额外画一层淡底（"选中框"）。
/// 播放栏键数图钉、工具栏选中按钮共用，避免各自重复画底。
#[allow(clippy::too_many_arguments)]
pub(crate) fn hover_button_sized_with_bg(
    ui: &mut egui::Ui,
    text: &str,
    font_id: egui::FontId,
    size: egui::Vec2,
    inactive_color: egui::Color32,
    is_active: bool,
    selected_bg: egui::Color32,
    accessible_name: &str,
) -> egui::Response {
    hover_button_impl(
        ui,
        text,
        font_id,
        inactive_color,
        is_active,
        0.0,
        false,
        accessible_name,
        Some(size),
        Some(selected_bg),
    )
}

/// 与 `hover_button` 相同，但点击区固定为 `size` 且文字/图标绕中心旋转 `angle`。
#[allow(clippy::too_many_arguments)] // 自绘按钮参数透传
pub(crate) fn hover_button_sized_rotated(
    ui: &mut egui::Ui,
    text: &str,
    font_id: egui::FontId,
    size: egui::Vec2,
    inactive_color: egui::Color32,
    is_active: bool,
    angle: f32,
    accessible_name: &str,
) -> egui::Response {
    hover_button_impl(
        ui,
        text,
        font_id,
        inactive_color,
        is_active,
        angle,
        false,
        accessible_name,
        Some(size),
        None,
    )
}

/// 与 [`hover_button_sized_rotated`] 同款，但选中时画淡底（图钉按钮的旋转图标用）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn hover_button_sized_rotated_with_bg(
    ui: &mut egui::Ui,
    text: &str,
    font_id: egui::FontId,
    size: egui::Vec2,
    inactive_color: egui::Color32,
    is_active: bool,
    angle: f32,
    selected_bg: egui::Color32,
    accessible_name: &str,
) -> egui::Response {
    hover_button_impl(
        ui,
        text,
        font_id,
        inactive_color,
        is_active,
        angle,
        false,
        accessible_name,
        Some(size),
        Some(selected_bg),
    )
}

/// 与 [`hover_button_sized_rotated`] 同款，并可沿水平轴镜像图标。
/// 先绕中心旋转 `angle`，再以按钮中心为轴做左右镜像。
#[allow(clippy::too_many_arguments)]
pub(crate) fn hover_button_sized_transformed(
    ui: &mut egui::Ui,
    text: &str,
    font_id: egui::FontId,
    size: egui::Vec2,
    inactive_color: egui::Color32,
    is_active: bool,
    angle: f32,
    mirror_x: bool,
    accessible_name: &str,
) -> egui::Response {
    hover_button_impl(
        ui,
        text,
        font_id,
        inactive_color,
        is_active,
        angle,
        mirror_x,
        accessible_name,
        Some(size),
        None,
    )
}

/// hover 类控件的统一四态配色：active = accent_text；按下/悬停按暗色/亮色分支；
/// 常态 = 传入基色。`hover_button` 与自绘组合按钮（文字+图标，如音轨名）共用同一
/// 逻辑，保证时间码右侧控件配色方案一致。
pub(crate) fn hover_button_color(
    resp: &egui::Response,
    inactive_color: egui::Color32,
    is_active: bool,
) -> egui::Color32 {
    if is_active {
        crate::theme::accent_text()
    } else if resp.is_pointer_button_down_on() {
        if crate::theme::dark_mode() {
            crate::theme::text_primary()
        } else {
            crate::theme::text_primary().gamma_multiply(0.88)
        }
    } else if resp.hovered() {
        if crate::theme::dark_mode() {
            crate::theme::contrast_fg()
        } else {
            crate::theme::text_primary()
        }
    } else {
        inactive_color
    }
}

#[allow(clippy::too_many_arguments)] // 自绘按钮参数透传
fn hover_button_impl(
    ui: &mut egui::Ui,
    text: &str,
    font_id: egui::FontId,
    inactive_color: egui::Color32,
    is_active: bool,
    angle: f32,
    mirror_x: bool,
    accessible_name: &str,
    fixed_size: Option<egui::Vec2>,
    selected_bg: Option<egui::Color32>,
) -> egui::Response {
    // 用 PLACEHOLDER 排版：glyph 不带固定色，绘制时由 TextShape 的 fallback
    // 颜色统一着色（旋转分支与自绘组合按钮复用该 galley 时不会残留白色）。
    let galley =
        ui.painter()
            .layout_no_wrap(text.to_owned(), font_id.clone(), egui::Color32::PLACEHOLDER);
    let enabled = ui.is_enabled();
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(fixed_size.unwrap_or(galley.size()), sense);
    crate::ui_kit::a11y::name_button(&resp, accessible_name);
    let color = if enabled {
        hover_button_color(&resp, inactive_color, is_active)
    } else {
        crate::theme::text_disabled()
    };
    if let Some(bg) = selected_bg.filter(|_| is_active && enabled)
        && bg != egui::Color32::TRANSPARENT
    {
        ui.painter().rect_filled(rect, SELECTED_RADIUS, bg);
    }
    if angle == 0.0 && !mirror_x {
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            text,
            font_id,
            color,
        );
    } else {
        let pos = egui::Align2::CENTER_CENTER
            .anchor_size(rect.center(), galley.size())
            .min;
        let shape = egui::epaint::TextShape::new(pos, galley, color)
            .with_angle_and_anchor(angle, egui::Align2::CENTER_CENTER);
        if mirror_x {
            // epaint 只支持旋转不支持镜像：把单个字形 tessellate 成 mesh 后
            // 以按钮中心为轴翻转顶点 x 坐标，再交回 painter 绘制。
            let primitives = ui.ctx().tessellate(
                vec![egui::epaint::ClippedShape::new(
                    ui.painter().clip_rect(),
                    egui::Shape::Text(shape),
                )],
                ui.ctx().pixels_per_point(),
            );
            for primitive in primitives {
                if let egui::epaint::Primitive::Mesh(mut mesh) = primitive.primitive {
                    let center_x = rect.center().x;
                    for vertex in &mut mesh.vertices {
                        vertex.pos.x = center_x * 2.0 - vertex.pos.x;
                    }
                    ui.painter()
                        .add(egui::Shape::Mesh(std::sync::Arc::new(mesh)));
                }
            }
        } else {
            ui.painter().add(shape);
        }
    }
    if resp.has_focus() {
        let radius = crate::scaling::scaled_font(ui.ctx(), 4.0);
        crate::ui_kit::a11y::paint_focus_ring(ui, rect, radius);
    }
    resp
}
