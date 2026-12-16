//! 关于窗口：UI Kit 版徽标、名称版本、作者与版权、技术栈、项目链接、许可证。

use eframe::egui;
use rust_i18n::t;

use crate::ui_kit::components;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

pub(crate) fn viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("about_dialog")
}

/** 渲染完整关于窗口内容（测试与窗口共用）。 */
pub(crate) fn content(ui: &mut egui::Ui, tokens: &Tokens) {
    let width = ui.available_width();
    let center_x = ui.max_rect().center().x;
    let logo_side = tokens.px(82.0);
    let logo_rect = egui::Rect::from_min_size(
        egui::pos2(center_x - logo_side * 0.5, ui.next_widget_position().y),
        egui::vec2(logo_side, logo_side),
    );
    crate::welcome::logo_image()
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
        t!("about.version", v = crate::version::version()).as_ref(),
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
        tokens.palette.accent,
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
        tokens.palette.accent,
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
}

fn draw_title_bar(ui: &mut egui::Ui, tokens: &Tokens, title: &str, close: &mut bool) {
    let rect = components::dialog_titlebar(ui, tokens, title, true).rect;
    let drag_rect = egui::Rect::from_min_max(
        rect.min,
        egui::pos2(rect.max.x - tokens.px(38.0), rect.max.y),
    );
    let drag = ui.interact(
        drag_rect,
        ui.scope_id().with("about_title_drag"),
        egui::Sense::click_and_drag(),
    );
    if drag.dragged_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
    let close_rect = egui::Rect::from_min_size(
        egui::pos2(
            rect.max.x - tokens.px(8.0) - tokens.px(28.0),
            rect.min.y + tokens.px(5.0),
        ),
        egui::vec2(tokens.px(28.0), tokens.px(28.0)),
    );
    let close_resp = ui.interact(
        close_rect,
        ui.scope_id().with("about_title_close"),
        egui::Sense::click(),
    );
    if close_resp.clicked() {
        *close = true;
    }
    ui.painter().text(
        close_rect.center(),
        egui::Align2::CENTER_CENTER,
        egui_material_icons::icons::ICON_CLOSE.codepoint,
        egui::FontId::new(
            tokens.px(18.0),
            egui_material_icons::icons::ICON_CLOSE.font_family(),
        ),
        tokens.palette.text_3,
    );
    let g = typography::layout_no_wrap(
        ui.painter(),
        tokens,
        TypeStyle::TitleBar,
        tokens.palette.text_2,
        title,
    );
    ui.painter().galley(
        egui::pos2(
            rect.center().x - g.size().x * 0.5,
            rect.center().y - g.size().y * 0.5,
        ),
        g,
        tokens.palette.text_2,
    );
}

pub(crate) fn show_viewport(ctx: &egui::Context, show: &mut bool) {
    if !*show {
        return;
    }
    let title = t!("menu.about").to_string();
    crate::chrome::dialog::raise_on_open(ctx, viewport_id());
    ctx.show_viewport_immediate(
        viewport_id(),
        crate::chrome::dialog::centered_viewport_builder(
            ctx,
            title.as_ref(),
            [400.0, 430.0],
            false,
        ),
        |vctx, _class| {
            crate::theme::apply_to_ctx(vctx.ctx());
            if vctx.input(|i| i.viewport().close_requested()) {
                *show = false;
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
            let tokens = Tokens::new(vctx.ctx(), crate::theme::dark_mode());
            let mut hide_requested = false;
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(tokens.palette.bg)
                        .inner_margin(egui::Margin::same(0)),
                )
                .show(vctx, |ui| {
                    let mut title_close = false;
                    draw_title_bar(ui, &tokens, title.as_ref(), &mut title_close);
                    if title_close {
                        *show = false;
                        hide_requested = true;
                    }
                    ui.add_space(tokens.px(22.0));
                    egui::ScrollArea::vertical()
                        .auto_shrink([false; 2])
                        .show(ui, |ui| content(ui, &tokens));
                });
            if hide_requested {
                vctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        },
    );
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
        let image = h.render().expect("渲染关于窗口");
        assert!(image.pixels().any(|p| p != image.get_pixel(0, 0)));
    }
}
