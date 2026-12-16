//! 右栏 Track Inspector（UI Kit 样板，阶段 5）。
//!
//! 340×620 面板：页签栏 + 音轨头 + 基本 / 路由 / 外观三组属性卡。
//! 先用独立 view model 验证专业编辑器密度与控件交互，阶段 6 接入 Document 数据绑定。

use eframe::egui;
use egui_material_icons::icons::*;

use super::components;
use super::controls::{self, ButtonKind, ButtonSize};
use super::tokens::Tokens;
use super::typography::{self, TypeStyle};

#[derive(Clone, Debug)]
pub(crate) struct TrackInspectorModel {
    pub active_tab: usize,
    pub title: String,
    pub subtitle: String,
    pub name: String,
    pub route_kind: usize,
    pub color: egui::Color32,
    pub default_color: egui::Color32,
}

impl Default for TrackInspectorModel {
    fn default() -> Self {
        let color = egui::Color32::from_rgb(74, 142, 226);
        Self {
            active_tab: 0,
            title: "Track 1".to_owned(),
            subtitle: "MIDI 1 · 音轨 1".to_owned(),
            name: "Track 1".to_owned(),
            route_kind: 0,
            color,
            default_color: color,
        }
    }
}

fn draw_tabs(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    model: &mut TrackInspectorModel,
    rect: egui::Rect,
) -> bool {
    let painter = ui.painter().clone();
    painter.rect_filled(rect, 0.0, tokens.palette.bg_elevated);
    painter.hline(
        rect.x_range(),
        rect.max.y - 0.5,
        egui::Stroke::new(1.0, tokens.palette.border),
    );
    let tabs = [
        ("音轨属性", Some(ICON_PIANO)),
        ("通道属性", None),
        ("事件", None),
        ("图层", None),
        ("历史记录", None),
    ];
    let mut x = rect.min.x + tokens.px(10.0);
    let mut changed = false;
    for (index, (label, icon)) in tabs.into_iter().enumerate() {
        let active = model.active_tab == index;
        let galley = typography::layout_no_wrap(
            &painter,
            tokens,
            TypeStyle::SmallButton,
            if active {
                tokens.palette.accent
            } else {
                tokens.palette.text_3
            },
            label,
        );
        let icon_w = if icon.is_some() { tokens.px(20.0) } else { 0.0 };
        let width = tokens.px(20.0) + icon_w + galley.size().x;
        let item_rect = egui::Rect::from_min_size(
            egui::pos2(x, rect.min.y + tokens.px(7.0)),
            egui::vec2(width, tokens.px(28.0)),
        );
        let resp = ui.interact(
            item_rect,
            ui.scope_id().with(("inspector_tab", index)),
            egui::Sense::click(),
        );
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, true, active, label.to_owned())
        });
        let color = if active {
            tokens.palette.accent
        } else if resp.hovered() {
            tokens.palette.text
        } else {
            tokens.palette.text_3
        };
        if active {
            painter.rect_filled(item_rect, tokens.px(7.0), tokens.palette.accent_soft);
        } else if resp.hovered() {
            painter.rect_filled(item_rect, tokens.px(7.0), tokens.palette.surface_hover);
        }
        if let Some(icon) = icon {
            painter.text(
                egui::pos2(item_rect.min.x + tokens.px(14.0), item_rect.center().y),
                egui::Align2::CENTER_CENTER,
                icon.codepoint,
                egui::FontId::new(tokens.px(15.0), icon.font_family()),
                color,
            );
        }
        let text_color = color;
        let galley =
            typography::layout_no_wrap(&painter, tokens, TypeStyle::SmallButton, text_color, label);
        painter.galley(
            egui::pos2(
                item_rect.min.x + tokens.px(20.0) + icon_w,
                item_rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            text_color,
        );
        if resp.clicked() && model.active_tab != index {
            model.active_tab = index;
            changed = true;
        }
        x += width + tokens.px(4.0);
    }
    changed
}

fn draw_section(ui: &mut egui::Ui, tokens: &Tokens, kicker: &str) {
    let g = typography::layout_no_wrap(
        ui.painter(),
        tokens,
        TypeStyle::SectionKicker,
        tokens.palette.text_3,
        kicker,
    );
    let h = tokens.px(16.0);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::hover());
    ui.painter().galley(
        egui::pos2(rect.min.x, rect.center().y - g.size().y * 0.5),
        g,
        tokens.palette.text_3,
    );
    ui.add_space(tokens.px(7.0));
}

pub(crate) fn show_track_inspector(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    model: &mut TrackInspectorModel,
) -> bool {
    let mut changed = false;
    let window = ui.max_rect();
    ui.painter()
        .rect_filled(window, 0.0, tokens.palette.bg_elevated);
    let tabs_rect =
        egui::Rect::from_min_size(window.min, egui::vec2(window.width(), tokens.px(42.0)));
    changed |= draw_tabs(ui, tokens, model, tabs_rect);

    let body_rect = egui::Rect::from_min_max(
        egui::pos2(
            window.min.x + tokens.px(16.0),
            tabs_rect.max.y + tokens.px(16.0),
        ),
        egui::pos2(
            window.max.x - tokens.px(16.0),
            window.max.y - tokens.px(16.0),
        ),
    );
    changed |= draw_track_inspector_body(ui, tokens, model, body_rect);
    changed
}

fn draw_track_inspector_body(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    model: &mut TrackInspectorModel,
    body_rect: egui::Rect,
) -> bool {
    let mut changed = false;
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(body_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |child| {
            child.spacing_mut().item_spacing = egui::vec2(0.0, tokens.px(18.0));
            let head_h = tokens.px(34.0);
            let (head_rect, _) = child.allocate_exact_size(
                egui::vec2(child.available_width(), head_h),
                egui::Sense::hover(),
            );
            let avatar = egui::Rect::from_min_size(
                head_rect.min,
                egui::vec2(tokens.px(34.0), tokens.px(34.0)),
            );
            child
                .painter()
                .rect_filled(avatar, tokens.px(9.0), tokens.palette.surface_3);
            child.painter().text(
                avatar.center(),
                egui::Align2::CENTER_CENTER,
                ICON_PIANO.codepoint,
                egui::FontId::new(tokens.px(19.0), ICON_PIANO.font_family()),
                tokens.palette.text_2,
            );
            let title_x = avatar.max.x + tokens.px(10.0);
            let title_g = typography::layout_no_wrap(
                child.painter(),
                tokens,
                TypeStyle::InspectorTitle,
                tokens.palette.text,
                &model.title,
            );
            child.painter().galley(
                egui::pos2(title_x, head_rect.min.y),
                title_g,
                tokens.palette.text,
            );
            let sub_g = typography::layout_no_wrap(
                child.painter(),
                tokens,
                TypeStyle::Micro,
                tokens.palette.text_3,
                &model.subtitle,
            );
            child.painter().galley(
                egui::pos2(title_x, head_rect.min.y + tokens.px(22.0)),
                sub_g,
                tokens.palette.text_3,
            );

            draw_section(child, tokens, "基本");
            components::card(child, tokens, tokens.palette.surface, 12.0, 0.0, |ui| {
                components::inspector_row(ui, tokens, "音轨名称", true, |ui| {
                    let w = ui.available_width() / tokens.factor;
                    let resp = controls::text_field(
                        ui,
                        tokens,
                        &mut model.name,
                        w,
                        "",
                        "track_name_kit",
                        true,
                    );
                    if resp.changed() {
                        changed = true;
                    }
                });
            });

            draw_section(child, tokens, "路由");
            components::card(child, tokens, tokens.palette.surface, 12.0, 0.0, |ui| {
                components::inspector_row(ui, tokens, "音频输出", true, |ui| {
                    let w = ui.available_width() / tokens.factor;
                    let options = ["LC 通道".to_string(), "AP 通道".to_string()];
                    let refs = [options[0].as_str(), options[1].as_str()];
                    if controls::combo_box(
                        ui,
                        tokens,
                        &mut model.route_kind,
                        &refs,
                        w,
                        "track_route_kit",
                        true,
                    ) {
                        changed = true;
                    }
                });
            });

            draw_section(child, tokens, "外观");
            components::card(child, tokens, tokens.palette.surface, 12.0, 0.0, |ui| {
                components::inspector_row(ui, tokens, "轨道颜色", true, |ui| {
                    let reset = controls::button_ex(
                        ui,
                        tokens,
                        "重置",
                        ButtonKind::Ghost,
                        ButtonSize::Small,
                        None,
                        model.color != model.default_color,
                    );
                    if reset.clicked() {
                        model.color = model.default_color;
                        changed = true;
                    }
                    let hex = format!(
                        "#{:02X}{:02X}{:02X}",
                        model.color.r(),
                        model.color.g(),
                        model.color.b()
                    );
                    let _ = typography::text_colored(
                        ui,
                        tokens,
                        TypeStyle::Micro,
                        tokens.palette.text_3,
                        &hex,
                    );
                    let chip = components::color_swatch(ui, tokens, model.color);
                    if chip.clicked() {
                        model.color = if model.color == model.default_color {
                            egui::Color32::from_rgb(242, 193, 78)
                        } else {
                            model.default_color
                        };
                        changed = true;
                    }
                });
            });
        },
    );
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable as _;

    #[test]
    fn inspector_controls_update_model() {
        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
            })
            .with_size(egui::vec2(340.0, 620.0))
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, model: &mut TrackInspectorModel| {
                    let tokens = Tokens::new(ui.ctx(), true);
                    show_track_inspector(ui, &tokens, model);
                },
                TrackInspectorModel::default(),
            );
        for _ in 0..3 {
            harness.step();
        }
        let input = harness.get_by_role(egui::Role::TextInput);
        input.click();
        harness.step();
        harness.event(egui::Event::Text(" Lead".into()));
        harness.step();
        assert!(harness.state().name.ends_with(" Lead"));
        let chip = harness.get_by_role_and_label(egui::Role::Button, "颜色样本");
        chip.click();
        harness.step();
        assert_ne!(harness.state().color, harness.state().default_color);
    }

    #[test]
    #[ignore = "需要图形设备，单独运行；渲染 Track Inspector 截图"]
    fn render_track_inspector_showcase() {
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-kit-gallery");
        std::fs::create_dir_all(&dir).expect("创建展示厅输出目录");
        for (theme_name, dark) in [("dark", true), ("light", false)] {
            let mut harness = egui_kittest::Harness::builder()
                .wgpu()
                .with_context_setup(move |ctx| {
                    crate::theme::set_theme(if dark {
                        yinhe_theme::base::BaseColors::DARK
                    } else {
                        yinhe_theme::base::BaseColors::LIGHT
                    });
                    crate::theme::apply_to_ctx(ctx);
                    crate::fonts::install(ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
                })
                .with_pixels_per_point(1.0)
                .with_size(egui::vec2(340.0, 620.0))
                .allow_missing_glyphs()
                .with_accessibility_check(false)
                .build_ui_state(
                    move |ui, model: &mut TrackInspectorModel| {
                        let tokens = Tokens::new(ui.ctx(), dark);
                        show_track_inspector(ui, &tokens, model);
                    },
                    TrackInspectorModel::default(),
                );
            for _ in 0..4 {
                harness.step();
            }
            let path = dir.join(format!("egui-track-inspector-{theme_name}.png"));
            harness
                .render()
                .expect("渲染 Track Inspector")
                .save(&path)
                .expect("保存 Track Inspector 截图");
            eprintln!("Track Inspector 截图：{}", path.display());
        }
    }
}
