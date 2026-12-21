//! Pianoroll 背景绘制：工作调式色块 + 分组线。
//!
//! 与 `widgets/grid_lines` 的职责区分：
//! - `grid_lines` 画**竖向时间轴网格**（小节/拍/sub-beat），pianoroll 和 arrangement 共用
//! - 本模块画**横向 key 轴背景**（全部/高亮/音阶三种显示模式），pianoroll 专属
//! - 纵向（瀑布流）视角下，key 轴沿 x 排布、时间轴沿 y 排布，色带/分组线随之转置
//!
//! 背景只读取当前 PR 布局（`PianoRollView::layout`），不再按工程调号事件沿时间分段；
//! 工程调号仍由时间标尺/时间线显示。

use eframe::egui;

use yinhe_types::{Orientation, PianoRollView, ScaleViewMode};

/// 绘制 PR 背景（工作调式 + 八度/主音分组线）。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub fn paint(
    painter: &egui::Painter,
    content_rect: egui::Rect,
    kb_w: f32,
    kh: f32,
    view: &PianoRollView,
    content_opacity: f32,
) {
    match view.layout.mode {
        ScaleViewMode::Chromatic => paint_chromatic(painter, content_rect, kb_w, kh, view),
        ScaleViewMode::Highlight => {
            paint_highlight(painter, content_rect, kb_w, kh, view, content_opacity)
        }
        ScaleViewMode::Scale => paint_scale(painter, content_rect, kb_w, kh, view, content_opacity),
    }
    match view.layout.mode {
        ScaleViewMode::Scale => paint_root_lines(painter, content_rect, kb_w, kh, view),
        ScaleViewMode::Chromatic | ScaleViewMode::Highlight => {
            paint_octave_lines(painter, content_rect, kb_w, kh, view)
        }
    }
}

/// 某个可见键在内容区中的整行矩形；不在可见视口内或隐藏时返回 None。
fn row_rect(
    content_rect: egui::Rect,
    kb_w: f32,
    kh: f32,
    view: &PianoRollView,
    key: u16,
) -> Option<egui::Rect> {
    if !view.layout.is_visible_key(key) {
        return None;
    }
    let cross = view.key_to_cross_px(key as u8);
    match view.orientation() {
        Orientation::Horizontal => {
            let y = content_rect.min.y + cross;
            if y + kh < content_rect.min.y || y > content_rect.max.y {
                return None;
            }
            let left = content_rect.min.x + kb_w;
            Some(egui::Rect::from_min_size(
                egui::pos2(left, y),
                egui::vec2((content_rect.max.x - left).max(0.0), kh),
            ))
        }
        Orientation::Vertical => {
            let x = content_rect.min.x + cross;
            if x + kh < content_rect.min.x || x > content_rect.max.x {
                return None;
            }
            Some(egui::Rect::from_min_size(
                egui::pos2(x, content_rect.min.y),
                egui::vec2(kh, content_rect.height()),
            ))
        }
    }
}

fn fill_row(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    if rect.width() > 0.0 && rect.height() > 0.0 && color.a() > 0 {
        painter.rect_filled(rect, 0.0, color);
    }
}

/// 全部模式：标准半音键盘的黑键条纹底纹。
fn paint_chromatic(
    painter: &egui::Painter,
    content_rect: egui::Rect,
    kb_w: f32,
    kh: f32,
    view: &PianoRollView,
) {
    let bk_color = crate::theme::canvas_black_row();
    for key in view.layout.visible_keys() {
        if !yinhe_types::is_black_key(key as u8) {
            continue;
        }
        if let Some(rect) = row_rect(content_rect, kb_w, kh, view, key) {
            fill_row(painter, rect, bk_color);
        }
    }
}

/// 高亮模式：完整半音行，调内行轻高亮、主音行更明显，黑键保留条纹。
fn paint_highlight(
    painter: &egui::Painter,
    content_rect: egui::Rect,
    kb_w: f32,
    kh: f32,
    view: &PianoRollView,
    content_opacity: f32,
) {
    let bk_color = crate::theme::canvas_black_row();
    let root_color = crate::theme::accent_soft().gamma_multiply(content_opacity);
    let scale_color = crate::theme::accent_soft().gamma_multiply(content_opacity * 0.24);
    for key in view.layout.visible_keys() {
        let Some(rect) = row_rect(content_rect, kb_w, kh, view, key) else {
            continue;
        };
        let color = if view.layout.is_root(key) {
            root_color
        } else if view.layout.in_scale(key) {
            scale_color
        } else if yinhe_types::is_black_key(key as u8) {
            bk_color
        } else {
            continue;
        };
        fill_row(painter, rect, color);
    }
}

/// 音阶模式：每行等高，只保留调内行；主音行高亮，其余行用极轻分隔线区分。
fn paint_scale(
    painter: &egui::Painter,
    content_rect: egui::Rect,
    kb_w: f32,
    kh: f32,
    view: &PianoRollView,
    content_opacity: f32,
) {
    let root_color = crate::theme::accent_soft().gamma_multiply(content_opacity);
    let separator = crate::theme::canvas_octave_line().gamma_multiply(0.45);
    for key in view.layout.visible_keys() {
        let Some(rect) = row_rect(content_rect, kb_w, kh, view, key) else {
            continue;
        };
        if view.layout.is_root(key) {
            fill_row(painter, rect, root_color);
        }
        // 行间细分隔线（不抢音符视觉）。
        match view.orientation() {
            Orientation::Horizontal => {
                painter.hline(
                    egui::Rangef::new(rect.min.x, rect.max.x),
                    rect.min.y,
                    egui::Stroke::new(1.0, separator),
                );
            }
            Orientation::Vertical => {
                painter.vline(
                    rect.min.x,
                    egui::Rangef::new(rect.min.y, rect.max.y),
                    egui::Stroke::new(1.0, separator),
                );
            }
        }
    }
}

/// 最高键（最后一行）的外缘（横向 = 顶边 y；纵向 = 右边缘 x），相对内容区左上角。
pub(super) fn top_key_edge(view: &PianoRollView) -> f32 {
    let rows = view.layout.row_count();
    let Some(last_row) = rows.checked_sub(1) else {
        return 0.0;
    };
    let top = view
        .layout
        .row_to_key(last_row)
        .unwrap_or(view.layout.end()) as u8;
    if view.is_vertical() {
        view.key_to_cross_px(top) + view.key_height
    } else {
        view.key_to_cross_px(top)
    }
}

/// 某个 C 键对应的八度线副轴像素（相对内容区起点）。
///
/// 横向高音在上：C 的**底缘**（C 与下方 B 之间）；
/// 纵向低音在左：C 的**左缘**（左侧 B 与 C 之间）。
pub(super) fn octave_line_cross_px(view: &PianoRollView, key: u16) -> f32 {
    if view.is_vertical() {
        view.key_to_cross_px(key as u8)
    } else {
        view.key_to_y(key as u8) + view.key_height
    }
}

/// 绘制八度线（每个 C 的底缘/左缘，全部/高亮模式）。
fn paint_octave_lines(
    painter: &egui::Painter,
    content_rect: egui::Rect,
    kb_w: f32,
    _kh: f32,
    view: &PianoRollView,
) {
    let octave_line = crate::theme::canvas_octave_line();
    let content_left = content_rect.min.x + kb_w;
    let start = view.layout.start as usize;
    let end = view.layout.end() as usize;
    for key_idx in (0..=end).step_by(12) {
        if key_idx < start {
            continue;
        }
        let key = key_idx as u16;
        if !view.layout.is_visible_key(key) {
            continue;
        }
        let cross = octave_line_cross_px(view, key);
        match view.orientation() {
            Orientation::Horizontal => {
                let screen_y = content_rect.min.y + cross;
                if screen_y < content_rect.min.y || screen_y > content_rect.max.y {
                    continue;
                }
                painter.line_segment(
                    [
                        egui::pos2(content_left, screen_y),
                        egui::pos2(content_rect.max.x, screen_y),
                    ],
                    egui::Stroke::new(1.0, octave_line),
                );
            }
            Orientation::Vertical => {
                let screen_x = content_rect.min.x + cross;
                if screen_x < content_rect.min.x || screen_x > content_rect.max.x {
                    continue;
                }
                painter.line_segment(
                    [
                        egui::pos2(screen_x, content_rect.min.y),
                        egui::pos2(screen_x, content_rect.max.y),
                    ],
                    egui::Stroke::new(1.0, octave_line),
                );
            }
        }
    }
    // 最高键的外缘也收一条线（128 键时 = G9 顶部），代表最后一个键。
    let top = top_key_edge(view);
    match view.orientation() {
        Orientation::Horizontal => {
            let top_y = content_rect.min.y + top;
            if top_y >= content_rect.min.y && top_y <= content_rect.max.y {
                painter.line_segment(
                    [
                        egui::pos2(content_left, top_y),
                        egui::pos2(content_rect.max.x, top_y),
                    ],
                    egui::Stroke::new(1.0, octave_line),
                );
            }
        }
        Orientation::Vertical => {
            let top_x = content_rect.min.x + top;
            if top_x >= content_rect.min.x && top_x <= content_rect.max.x {
                painter.line_segment(
                    [
                        egui::pos2(top_x, content_rect.min.y),
                        egui::pos2(top_x, content_rect.max.y),
                    ],
                    egui::Stroke::new(1.0, octave_line),
                );
            }
        }
    }
}

/// 音阶模式的分组线：以工作调式主音为每组音阶的视觉分界。
fn paint_root_lines(
    painter: &egui::Painter,
    content_rect: egui::Rect,
    kb_w: f32,
    kh: f32,
    view: &PianoRollView,
) {
    let line_color = crate::theme::canvas_octave_line();
    let content_left = content_rect.min.x + kb_w;
    for key in view.layout.visible_keys() {
        if !view.layout.is_root(key) {
            continue;
        }
        match view.orientation() {
            Orientation::Horizontal => {
                let screen_y = content_rect.min.y + view.key_to_cross_px(key as u8) + kh;
                if screen_y < content_rect.min.y || screen_y > content_rect.max.y {
                    continue;
                }
                painter.line_segment(
                    [
                        egui::pos2(content_left, screen_y),
                        egui::pos2(content_rect.max.x, screen_y),
                    ],
                    egui::Stroke::new(1.0, line_color),
                );
            }
            Orientation::Vertical => {
                let screen_x = content_rect.min.x + view.key_to_cross_px(key as u8);
                if screen_x < content_rect.min.x || screen_x > content_rect.max.x {
                    continue;
                }
                painter.line_segment(
                    [
                        egui::pos2(screen_x, content_rect.min.y),
                        egui::pos2(screen_x, content_rect.max.y),
                    ],
                    egui::Stroke::new(1.0, line_color),
                );
            }
        }
    }
    let top = top_key_edge(view);
    match view.orientation() {
        Orientation::Horizontal => {
            let top_y = content_rect.min.y + top;
            if top_y >= content_rect.min.y && top_y <= content_rect.max.y {
                painter.line_segment(
                    [
                        egui::pos2(content_left, top_y),
                        egui::pos2(content_rect.max.x, top_y),
                    ],
                    egui::Stroke::new(1.0, line_color),
                );
            }
        }
        Orientation::Vertical => {
            let top_x = content_rect.min.x + top;
            if top_x >= content_rect.min.x && top_x <= content_rect.max.x {
                painter.line_segment(
                    [
                        egui::pos2(top_x, content_rect.min.y),
                        egui::pos2(top_x, content_rect.max.y),
                    ],
                    egui::Stroke::new(1.0, line_color),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::{Orientation, PianoRollView, ScaleViewMode, WorkingScale};

    /// 最高键的外缘：128 键滚到顶时是 G9 顶边（横向 = 内容区 y=0），纵向是最右键的右缘。
    #[test]
    fn top_key_edge_closes_last_key() {
        let mut view = PianoRollView {
            key_height: 10.0,
            ..Default::default()
        };
        view.base.scroll_x = 0.0;
        view.base.scroll_y = 0.0;
        view.orientation = Orientation::Horizontal;
        // 128 行 × 10px 正好铺满：最高键 G9 的顶边在 0。
        assert_eq!(top_key_edge(&view), 0.0);
        // 往下滚 30px 后顶边跟着上移（超出内容区，不画）。
        view.base.scroll_y = 30.0;
        assert_eq!(top_key_edge(&view), -30.0);
        // 纵向：最右键（127）的右缘 = 128 行总宽。
        view.orientation = Orientation::Vertical;
        view.base.scroll_y = 0.0;
        assert_eq!(top_key_edge(&view), 1280.0);
    }

    /// 八度线位置：横向在 C 的底缘（B 在下、C 在上），
    /// 纵向在 C 的左缘（B 在左、C 在右），不是 C 的右缘（C/C#）。
    #[test]
    fn octave_line_sits_between_b_and_c_in_both_orientations() {
        let mut view = PianoRollView {
            key_height: 10.0,
            ..Default::default()
        };
        view.orientation = Orientation::Horizontal;
        let c0_bottom = octave_line_cross_px(&view, 12);
        let b_neg1_top = view.key_to_y(11);
        assert!(
            (c0_bottom - b_neg1_top).abs() < 0.01,
            "横向八度线应在 C0 底缘 / B-1 顶缘: {c0_bottom} vs {b_neg1_top}"
        );

        view.orientation = Orientation::Vertical;
        let c0_left = octave_line_cross_px(&view, 12);
        let b_neg1_right = view.key_to_cross_px(11) + view.key_height;
        assert!(
            (c0_left - b_neg1_right).abs() < 0.01,
            "纵向八度线应在 C0 左缘 / B-1 右缘: {c0_left} vs {b_neg1_right}"
        );
        assert!(
            (c0_left - 120.0).abs() < 0.01,
            "128 键 10px 下 C0 左缘应在第 12 键起点 120px"
        );
        // 旧错误位置：C 的右缘 = 130px（C/C# 之间）。
        assert!((c0_left - 130.0).abs() > 5.0);
    }

    #[test]
    fn scale_top_edge_uses_last_visible_row() {
        let mut view = PianoRollView {
            key_height: 10.0,
            ..Default::default()
        };
        view.layout =
            yinhe_types::PitchLayout::new(128, WorkingScale::C_MAJOR, ScaleViewMode::Scale);
        // C 大调 128 键最后一行是 key 127，总行数 75；横向顶边在 0。
        assert_eq!(view.layout.row_count(), 75);
        assert_eq!(top_key_edge(&view), 0.0);
        view.orientation = Orientation::Vertical;
        assert_eq!(top_key_edge(&view), 750.0);
    }
}
