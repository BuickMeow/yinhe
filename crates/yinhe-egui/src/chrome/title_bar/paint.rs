//! 标题栏绘制：中央标题按钮（`歌名 - Yinhe` / `Yinhe`）。
//! 交互状态机与动作判定在父模块 `title_bar`，这里只负责几何测量与外观。

use std::sync::Arc;

use eframe::egui;

use yinhe_editor_core::document::Document;

/// 标题栏几何常量与坐标换算（show 与绘制函数共用，避免公式散落多处）。
pub(super) struct BarMetrics {
    pub bar_rect: egui::Rect,
    /// macOS 左侧留给红绿灯的宽度（原生全屏时红绿灯隐藏，收回为普通内边距）。
    pub left_padding: f32,
    /// 非 macOS 右侧留给自绘窗口按钮的宽度（macOS 为 0）。
    pub right_inset: f32,
    /// 标题栏左侧常驻菜单条矩形。
    pub menu_rect: egui::Rect,
    /// 左侧菜单条实测宽度（随语言/字体缩放变化；标题避让使用）。
    pub menu_strip_width: f32,
}

/// 标题按钮高度（居中于标题栏）。
const TITLE_BTN_H: f32 = 24.0;
/// 标题按钮左右内边距。
const TITLE_PAD_X: f32 = 6.0;
/// 未保存圆点占位（直径 8 + 间距 6）。
const DIRTY_DOT_W: f32 = 14.0;

impl BarMetrics {
    /// `fullscreen`：窗口是否处于 macOS 原生全屏（全屏到新桌面时系统红绿灯不显示，
    /// 无需为它留空）。
    pub(super) fn new(bar_rect: egui::Rect, fullscreen: bool, menu_strip_width: f32) -> Self {
        Self::with_side(
            bar_rect,
            fullscreen,
            crate::chrome::titlebar_layout::ControlSide::current(),
            menu_strip_width,
        )
    }

    /// 指定平台侧别的几何（测试里可分别覆盖 macOS 红绿灯与其它平台窗口按钮）。
    pub(super) fn with_side(
        bar_rect: egui::Rect,
        fullscreen: bool,
        side: crate::chrome::titlebar_layout::ControlSide,
        menu_strip_width: f32,
    ) -> Self {
        let insets = crate::chrome::titlebar_layout::TitleBarInsets::main(side, fullscreen);
        let menu_x = bar_rect.min.x + insets.left + crate::chrome::titlebar_layout::MENU_EDGE_PAD;
        let menu_rect = egui::Rect::from_min_size(
            egui::pos2(
                menu_x,
                bar_rect.center().y - crate::chrome::titlebar_layout::MENU_BUTTON_H * 0.5,
            ),
            egui::vec2(
                menu_strip_width,
                crate::chrome::titlebar_layout::MENU_BUTTON_H,
            ),
        );
        Self {
            bar_rect,
            left_padding: insets.left,
            right_inset: insets.right,
            menu_rect,
            menu_strip_width,
        }
    }

    /// 可用内容区右界（扣掉右侧自绘窗口按钮）。
    pub(super) fn content_right(&self) -> f32 {
        self.bar_rect.max.x - self.right_inset
    }

    /// 居中标题按钮的最大可用宽度（同时避让左侧菜单条与右侧控制区）。
    pub(super) fn title_max_width(&self) -> f32 {
        let gap = crate::chrome::titlebar_layout::TITLE_CONTROL_GAP;
        let left_occupied = self.left_padding
            + crate::chrome::titlebar_layout::MENU_EDGE_PAD
            + self.menu_strip_width;
        (self.bar_rect.width() - 2.0 * (left_occupied.max(self.right_inset) + gap)).max(1.0)
    }
}

/// 标题按钮的一个文字片段（预排版，绘制时按 hover/主题取色）。
pub(super) struct TitlePart {
    pub pos: egui::Pos2,
    pub galley: Arc<egui::Galley>,
    /// true = 歌名（主文字色）；false = 后缀 / 应用名（次文字色，hover 时提亮）。
    pub primary: bool,
}

/// 标题按钮几何与预排版结果（一次测量，绘制/命中复用）。
pub(super) struct TitleGeom {
    pub rect: egui::Rect,
    pub parts: Vec<TitlePart>,
    /// 未保存圆点圆心。
    pub dirty_dot: Option<egui::Pos2>,
}

/// 测量并排版标题按钮：
/// - 无文档：`Yinhe`；
/// - 有文档：`歌名 - Yinhe`，窄窗先隐藏 ` - Yinhe` 后缀，再截断歌名加省略号。
pub(super) fn layout_title(
    ui: &egui::Ui,
    painter: &egui::Painter,
    m: &BarMetrics,
    documents: &[Document],
    active_doc: Option<usize>,
) -> TitleGeom {
    let font = egui::FontId::proportional(crate::scaling::scaled_font(
        ui.ctx(),
        crate::theme::SUB_TITLE_FONT,
    ));
    let active = active_doc.and_then(|i| documents.get(i));
    let max_w = m.title_max_width();
    let inner_max = (max_w - TITLE_PAD_X * 2.0).max(1.0);
    let btn_center_x = m.bar_rect.center().x;
    let center_y = m.bar_rect.center().y;

    let measure = |text: &str| {
        painter
            .layout_no_wrap(text.to_string(), font.clone(), egui::Color32::PLACEHOLDER)
            .size()
            .x
    };

    let mut parts: Vec<(String, bool)> = Vec::new();
    let mut dirty = false;
    if let Some(doc) = active {
        dirty = doc.is_dirty();
        let name = if doc.file_name.is_empty() {
            rust_i18n::t!("common.no_document").to_string()
        } else {
            doc.file_name.clone()
        };
        let suffix = " - Yinhe";
        let dot_w = if dirty { DIRTY_DOT_W } else { 0.0 };
        let full_w = measure(&name) + measure(suffix);
        if full_w + dot_w <= inner_max {
            parts.push((name, true));
            parts.push((suffix.to_string(), false));
        } else if measure(&name) + dot_w <= inner_max {
            parts.push((name, true));
        } else {
            // 超长歌名：逐字符截断，末尾加省略号。
            let budget = (inner_max - dot_w).max(1.0);
            let ellipsis = "\u{2026}";
            let mut truncated = String::new();
            for c in name.chars() {
                let test = format!("{truncated}{c}{ellipsis}");
                if measure(&test) > budget {
                    break;
                }
                truncated.push(c);
            }
            parts.push((format!("{truncated}{ellipsis}"), true));
        }
    } else {
        parts.push(("Yinhe".to_string(), false));
    }

    // 预排版并按内容宽度居中于标题栏；按钮矩形按实际文字宽。
    let galleys: Vec<(Arc<egui::Galley>, bool)> = parts
        .into_iter()
        .map(|(text, primary)| {
            (
                // 占位色：实际颜色由 paint_title 按主题主/次文字色在绘制时回填，
                // 不能在预排版时写死颜色（否则主题切换与次文字色都不会生效）。
                painter.layout_no_wrap(text, font.clone(), egui::Color32::PLACEHOLDER),
                primary,
            )
        })
        .collect();
    let dot_w = if dirty { DIRTY_DOT_W } else { 0.0 };
    let text_w: f32 = galleys.iter().map(|(g, _)| g.size().x).sum();
    let content_w = (dot_w + text_w).min(inner_max);
    let rect = egui::Rect::from_center_size(
        egui::pos2(btn_center_x, center_y),
        egui::vec2((content_w + TITLE_PAD_X * 2.0).min(max_w), TITLE_BTN_H),
    );
    let start_x = rect.center().x - (dot_w + text_w) * 0.5;
    let mut x = start_x + dot_w;
    let mut out_parts = Vec::with_capacity(galleys.len());
    for (galley, primary) in galleys {
        let y = center_y - galley.size().y * 0.5;
        let w = galley.size().x;
        out_parts.push(TitlePart {
            pos: egui::pos2(x, y),
            galley,
            primary,
        });
        x += w;
    }
    let dirty_dot = dirty.then(|| egui::pos2(start_x + 4.0, center_y));
    TitleGeom {
        rect,
        parts: out_parts,
        dirty_dot,
    }
}

/// 绘制标题按钮：悬停/按下给轻底色，不加边框；歌名主文字色、后缀次文字色。
pub(super) fn paint_title(painter: &egui::Painter, ui: &egui::Ui, geom: &TitleGeom) {
    let hovered = ui.rect_contains_pointer(geom.rect);
    if hovered {
        painter.rect_filled(
            geom.rect,
            4.0,
            crate::theme::hover_color(crate::theme::workspace_bg()),
        );
    }
    if let Some(dot) = geom.dirty_dot {
        painter.circle_filled(dot, 4.0, crate::theme::tab_dirty_dot());
    }
    for part in &geom.parts {
        let color = if part.primary {
            crate::theme::text_primary()
        } else {
            crate::theme::text_secondary()
        };
        painter.galley(part.pos, part.galley.clone(), color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// macOS 窗口模式为红绿灯留 80px；原生全屏（新桌面，红绿灯隐藏）收回为 10px。
    #[test]
    fn left_padding_follows_fullscreen() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1200.0, 32.0));
        let windowed = BarMetrics::new(rect, false, 200.0);
        let fullscreen = BarMetrics::new(rect, true, 200.0);
        if cfg!(target_os = "macos") {
            assert_eq!(windowed.left_padding, 80.0);
        } else {
            assert_eq!(windowed.left_padding, 10.0);
        }
        assert_eq!(fullscreen.left_padding, 10.0);
    }

    /// 非 macOS 五个窗口按钮占右侧 230；macOS 右侧图钉/设置两个图标按同宽 46 占 92；
    /// 可用内容右界不进入右侧按钮区。
    #[test]
    fn content_reserves_right_buttons_only_on_other_platforms() {
        use crate::chrome::titlebar_layout::ControlSide;
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 32.0));
        let other = BarMetrics::with_side(rect, false, ControlSide::Right, 200.0);
        assert_eq!(other.right_inset, 230.0);
        assert_eq!(other.content_right(), 400.0 - 230.0);

        let mac = BarMetrics::with_side(rect, false, ControlSide::Left, 200.0);
        assert_eq!(mac.left_padding, 80.0);
        assert_eq!(mac.right_inset, 92.0);
        assert_eq!(mac.content_right(), 400.0 - 92.0);
    }
}
