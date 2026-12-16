//! CSS 设计稿文字样式的 Rust 表达：字号、行高、字重、语义色与换行。

use std::sync::Arc;

use eframe::egui::{self, Color32, FontFamily, Galley, Painter, Pos2, Rect, Sense};

use super::{ColorRole, Tokens};

/// 设计稿中的文字角色（字号 / 行高 / 字重）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TypeStyle {
    H1,
    H2,
    DialogTitle,
    InspectorTitle,
    TitleBar,
    Body,
    Label,
    Caption,
    Micro,
    SectionKicker,
    DialogDesc,
    Button,
    SmallButton,
    NavItem,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TypeSpec {
    pub size: f32,
    pub line_height: f32,
    pub weight: u16,
    pub color: ColorRole,
}

pub(crate) fn spec(style: TypeStyle) -> TypeSpec {
    let (size, line_height, weight, color) = match style {
        TypeStyle::H1 => (18.0, 26.0, 650, ColorRole::Text),
        TypeStyle::H2 => (13.0, 20.0, 650, ColorRole::Text),
        TypeStyle::DialogTitle => (14.0, 20.0, 650, ColorRole::Text),
        TypeStyle::InspectorTitle => (15.0, 20.0, 650, ColorRole::Text),
        TypeStyle::TitleBar => (13.0, 20.0, 600, ColorRole::Text2),
        TypeStyle::Body => (13.0, 20.0, 500, ColorRole::Text),
        TypeStyle::Label => (12.0, 18.0, 500, ColorRole::Text2),
        TypeStyle::Caption => (12.0, 18.0, 500, ColorRole::Text2),
        TypeStyle::Micro => (11.0, 16.0, 500, ColorRole::Text3),
        TypeStyle::SectionKicker => (11.0, 16.0, 650, ColorRole::Text3),
        TypeStyle::DialogDesc => (12.0, 18.0, 500, ColorRole::Text2),
        TypeStyle::Button => (13.0, 20.0, 600, ColorRole::Text),
        TypeStyle::SmallButton => (12.0, 20.0, 600, ColorRole::Text),
        TypeStyle::NavItem => (13.0, 20.0, 500, ColorRole::Text2),
    };
    TypeSpec {
        size,
        line_height,
        weight,
        color,
    }
}

pub(crate) fn family_for_weight(weight: u16) -> FontFamily {
    let name = if weight >= 600 {
        crate::fonts::KIT_FAMILY_SEMIBOLD
    } else if weight >= 450 {
        crate::fonts::KIT_FAMILY_MEDIUM
    } else {
        crate::fonts::KIT_FAMILY_REGULAR
    };
    FontFamily::Name(name.into())
}

pub(crate) fn font_id(tokens: &Tokens, style: TypeStyle) -> egui::FontId {
    let s = spec(style);
    egui::FontId::new(tokens.px(s.size), family_for_weight(s.weight))
}

pub(crate) fn default_color(tokens: &Tokens, style: TypeStyle) -> Color32 {
    tokens.color(spec(style).color)
}

pub(crate) fn line_height(tokens: &Tokens, style: TypeStyle) -> f32 {
    tokens.px(spec(style).line_height)
}

pub(crate) fn layout_no_wrap(
    painter: &Painter,
    tokens: &Tokens,
    style: TypeStyle,
    color: Color32,
    text: &str,
) -> Arc<Galley> {
    painter.layout_no_wrap(text.to_owned(), font_id(tokens, style), color)
}

pub(crate) fn layout_wrapped(
    painter: &Painter,
    tokens: &Tokens,
    style: TypeStyle,
    color: Color32,
    text: &str,
    width: f32,
) -> Arc<Galley> {
    painter.layout(
        text.to_owned(),
        font_id(tokens, style),
        color,
        width.max(1.0),
    )
}

/// 单行省略截断：超宽时二分字符数并追加省略号。
pub(crate) fn layout_truncated(
    painter: &Painter,
    tokens: &Tokens,
    style: TypeStyle,
    color: Color32,
    text: &str,
    max_width: f32,
) -> Arc<Galley> {
    let full = layout_no_wrap(painter, tokens, style, color, text);
    if full.size().x <= max_width || text.is_empty() {
        return full;
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let mut candidate: String = chars[..mid].iter().collect();
        candidate.push('…');
        let g = layout_no_wrap(painter, tokens, style, color, &candidate);
        if g.size().x <= max_width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut out: String = chars[..lo].iter().collect();
    out.push('…');
    layout_no_wrap(painter, tokens, style, color, &out)
}

/// 在 `rect` 内绘制单行文字，返回文字实际占用的矩形。
/// `center` 为 false 时左对齐，为 true 时水平居中。
pub(crate) fn paint_line(
    painter: &Painter,
    tokens: &Tokens,
    style: TypeStyle,
    color: Color32,
    text: &str,
    rect: Rect,
    center: bool,
) -> Rect {
    let galley = layout_no_wrap(painter, tokens, style, color, text);
    let size = galley.size();
    let x = if center {
        rect.center().x - size.x * 0.5
    } else {
        rect.min.x
    };
    let pos = Pos2::new(x, rect.center().y - size.y * 0.5);
    painter.galley(pos, galley, color);
    Rect::from_min_size(pos, size)
}

/// 左对齐单行文字节点（占用固定行高，垂直居中）。
pub(crate) fn text(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    style: TypeStyle,
    text: &str,
) -> egui::Response {
    text_colored(ui, tokens, style, default_color(tokens, style), text)
}

pub(crate) fn text_colored(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    style: TypeStyle,
    color: Color32,
    text: &str,
) -> egui::Response {
    let galley = layout_no_wrap(ui.painter(), tokens, style, color, text);
    let height = line_height(tokens, style).max(galley.size().y);
    let (rect, resp) = ui.allocate_exact_size(slot_size(galley.size().x, height), Sense::hover());
    let pos = Pos2::new(rect.min.x, rect.center().y - galley.size().y * 0.5);
    ui.painter().galley(pos, galley, color);
    resp
}

pub(crate) fn text_wrapped(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    style: TypeStyle,
    color: Color32,
    text: &str,
    width: f32,
) -> egui::Response {
    let galley = layout_wrapped(ui.painter(), tokens, style, color, text, width);
    let rows = galley.rows.len().max(1) as f32;
    let height = (line_height(tokens, style) * rows).max(galley.size().y);
    let (rect, resp) = ui.allocate_exact_size(slot_size(width, height), Sense::hover());
    let pos = Pos2::new(rect.min.x, rect.center().y - galley.size().y * 0.5);
    ui.painter().galley(pos, galley, color);
    resp
}

fn slot_size(width: f32, height: f32) -> egui::Vec2 {
    egui::vec2(width, height)
}
