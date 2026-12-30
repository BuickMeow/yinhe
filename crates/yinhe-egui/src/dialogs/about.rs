//! 关于窗口：UI Kit 版徽标、名称版本、作者与版权、技术栈、项目链接、许可证。

use eframe::egui;
use rust_i18n::t;

use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

/** 渲染完整关于窗口内容（测试与窗口共用）。 */
pub(crate) fn content(ui: &mut egui::Ui, tokens: &Tokens) {
    let width = ui.available_width();
    let top = ui.next_widget_position().y;
    let center_x = ui.max_rect().center().x;
    let logo_side = tokens.px(82.0);
    let logo_rect = egui::Rect::from_min_size(
        egui::pos2(center_x - logo_side * 0.5, top),
        egui::vec2(logo_side, logo_side),
    );
    crate::chrome::welcome::logo_image()
        .tint(tokens.palette.text)
        .fit_to_exact_size(logo_rect.size())
        .paint_at(ui, logo_rect);
    let mut y = logo_rect.max.y + tokens.px(8.0);
    let paint_line = |ui: &mut egui::Ui,
                      y: &mut f32,
                      style: TypeStyle,
                      color: egui::Color32,
                      text: &str,
                      center: bool| {
        let g = typography::layout_no_wrap(ui.painter(), tokens, style, color, text);
        let line_h = typography::line_height(tokens, style);
        let x = if center {
            center_x - g.size().x * 0.5
        } else {
            ui.max_rect().center().x - g.size().x * 0.5
        };
        ui.painter()
            .galley(egui::pos2(x, *y + (line_h - g.size().y) * 0.5), g, color);
        *y += line_h;
        let _ = width;
    };
    let title_text = "Yinhe";
    let title_font = egui::FontId::new(tokens.px(22.0), typography::family_for_weight(650));
    let title_g =
        ui.painter()
            .layout_no_wrap(title_text.to_owned(), title_font, tokens.palette.text);
    let title_w = title_g.size().x;
    let title_h = title_g.size().y;
    ui.painter().galley(
        egui::pos2(center_x - title_w * 0.5, y),
        title_g,
        tokens.palette.text,
    );
    y += title_h + tokens.px(2.0);
    paint_line(
        ui,
        &mut y,
        TypeStyle::Micro,
        tokens.palette.text_3,
        &crate::version::display_name(),
        true,
    );
    y += tokens.px(10.0);
    let divider = egui::Rect::from_min_size(
        egui::pos2(center_x - tokens.px(90.0), y),
        egui::vec2(tokens.px(180.0), 1.0),
    );
    ui.painter()
        .rect_filled(divider, 0.0, tokens.palette.border);
    y += tokens.px(11.0);
    for (index, text) in [
        t!("about.author").to_string(),
        t!("about.copyright").to_string(),
        t!("about.tech").to_string(),
    ]
    .into_iter()
    .enumerate()
    {
        paint_line(
            ui,
            &mut y,
            TypeStyle::Caption,
            tokens.palette.text_2,
            &text,
            true,
        );
        if index < 2 {
            y += tokens.px(4.0);
        }
    }
    y += tokens.px(6.0);
    let url = "https://github.com/buickmeow/yinhe";
    let link_text = "github.com/buickmeow/yinhe";
    let link_g = typography::layout_no_wrap(
        ui.painter(),
        tokens,
        TypeStyle::Caption,
        tokens.palette.accent_text,
        link_text,
    );
    let link_rect = egui::Rect::from_min_size(
        egui::pos2(center_x - link_g.size().x * 0.5, y),
        egui::vec2(link_g.size().x, tokens.px(18.0)),
    );
    ui.painter().galley(
        egui::pos2(
            link_rect.min.x,
            link_rect.center().y - link_g.size().y * 0.5,
        ),
        link_g,
        tokens.palette.accent_text,
    );
    let link_resp = ui.interact(
        link_rect,
        ui.scope_id().with("about_link"),
        egui::Sense::click(),
    );
    if link_resp.clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
    y += tokens.px(18.0) + tokens.px(4.0);
    paint_line(
        ui,
        &mut y,
        TypeStyle::Caption,
        tokens.palette.text_2,
        t!("about.license").as_ref(),
        true,
    );
    // 内容全部由 painter 绝对定位，显式占用实际高度，
    // 否则父级 ScrollArea 量到 0 高会把正文全部裁掉。
    let _ = ui.allocate_space(egui::vec2(width.max(1.0), (y - top).max(1.0)));
}

pub(crate) fn show_modal(ctx: &egui::Context, show: &mut bool) {
    if !*show {
        return;
    }
    let title = t!("menu.about").to_string();
    let outcome = crate::chrome::modal::show(
        ctx,
        crate::chrome::modal::ModalOptions {
            id: egui::Id::unique("about_modal"),
            title: &title,
            width: 400.0,
            dismiss: crate::chrome::modal::ModalDismiss::CANCEL,
            alert: false,
            scope: crate::view_interaction::modal_input::ModalScope::Viewport,
            doc_id: None,
            draggable: false,
        },
        content,
    );
    if let Some(outcome) = outcome
        && outcome.dismissed
    {
        *show = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_about_smoke() {
        let mut first = true;
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                egui_extras::install_image_loaders(ctx);
                crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            })
            .with_size(egui::vec2(400.0, 430.0))
            .build_ui_state(
                move |ui, _state: &mut ()| {
                    let tokens = Tokens::new(ui.ctx(), true);
                    if first {
                        first = false;
                        return;
                    }
                    content(ui, &tokens);
                },
                (),
            );
        h.step();
        h.step();
        fn contains_text(shape: &egui::Shape, needle: &str) -> bool {
            match shape {
                egui::Shape::Text(t) => t.galley.text() == needle,
                egui::Shape::Vec(items) => items.iter().any(|s| contains_text(s, needle)),
                _ => false,
            }
        }
        let version = crate::version::display_name();
        assert!(
            h.output()
                .shapes
                .iter()
                .any(|clipped| contains_text(&clipped.shape, &version)),
            "关于窗口应显示统一版本名 {version}"
        );
        let image = h.render().expect("渲染关于窗口");
        assert!(image.pixels().any(|p| p != image.get_pixel(0, 0)));
    }

    #[test]
    fn about_modal_shows_body_and_unified_version() {
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(900.0, 700.0))
            .build_ui_state(
                |ui, open: &mut bool| {
                    show_modal(ui.ctx(), open);
                },
                true,
            );
        h.step();
        h.step();
        fn contains_text(shape: &egui::Shape, needle: &str) -> bool {
            match shape {
                egui::Shape::Text(t) => t.galley.text() == needle,
                egui::Shape::Vec(items) => items.iter().any(|s| contains_text(s, needle)),
                _ => false,
            }
        }
        let version = crate::version::display_name();
        assert!(
            h.output()
                .shapes
                .iter()
                .any(|clipped| contains_text(&clipped.shape, &version)),
            "关于模态正文应显示版本名 {version}"
        );
        let author = t!("about.author").to_string();
        assert!(
            h.output()
                .shapes
                .iter()
                .any(|clipped| contains_text(&clipped.shape, &author)),
            "关于模态正文不应被 ScrollArea 裁成 0 高"
        );
    }
}
