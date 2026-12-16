//! 设置 · 外观页（Yinhe UI Kit + Taffy 布局验证样板）。
//!
//! 外层窗口、标题栏、侧栏与内容区由 Taffy 计算；行内控件复用 UI Kit。

use eframe::egui;
use rust_i18n::t;
use taffy::prelude::*;

use crate::audio_settings::{AudioSettings, VelocityFillMode};

use super::controls::{self, ButtonKind, ButtonSize};
use super::tokens::Tokens;
use super::typography::TypeStyle;
use super::{components, typography};

#[derive(Clone, Copy, Debug)]
pub(crate) struct AppearanceSlots {
    pub window: egui::Rect,
    pub titlebar: egui::Rect,
    pub sidebar: egui::Rect,
    pub content: egui::Rect,
    pub header: egui::Rect,
    pub group1: egui::Rect,
    pub sep: egui::Rect,
    pub group2: egui::Rect,
}

fn abs_rect(tree: &TaffyTree<()>, id: NodeId) -> Result<egui::Rect, taffy::TaffyError> {
    let layout = tree.layout(id)?;
    let mut x = layout.location.x;
    let mut y = layout.location.y;
    let mut cur = tree.parent(id);
    while let Some(parent) = cur {
        let l = tree.layout(parent)?;
        x += l.location.x;
        y += l.location.y;
        cur = tree.parent(parent);
    }
    Ok(egui::Rect::from_min_size(
        egui::pos2(x, y),
        egui::vec2(layout.size.width, layout.size.height),
    ))
}

pub(crate) fn compute_slots(width: f32, height: f32) -> Result<AppearanceSlots, taffy::TaffyError> {
    let mut tree = TaffyTree::<()>::new();
    tree.disable_rounding();
    let titlebar = tree.new_leaf(Style {
        size: Size {
            width: auto(),
            height: length(38.0),
        },
        flex_shrink: 0.0,
        ..Default::default()
    })?;
    let sidebar = tree.new_leaf(Style {
        size: Size {
            width: length(176.0),
            height: auto(),
        },
        flex_shrink: 0.0,
        ..Default::default()
    })?;
    let header = tree.new_leaf(Style {
        size: Size {
            width: auto(),
            height: length(46.0),
        },
        margin: taffy::Rect {
            left: zero(),
            right: zero(),
            top: zero(),
            bottom: length(14.0),
        },
        flex_shrink: 0.0,
        ..Default::default()
    })?;
    let group1 = tree.new_leaf(Style {
        size: Size {
            width: auto(),
            height: length(129.0),
        },
        flex_shrink: 0.0,
        ..Default::default()
    })?;
    let sep = tree.new_leaf(Style {
        size: Size {
            width: auto(),
            height: length(1.0),
        },
        margin: taffy::Rect {
            left: zero(),
            right: zero(),
            top: length(8.0),
            bottom: length(8.0),
        },
        flex_shrink: 0.0,
        ..Default::default()
    })?;
    let group2 = tree.new_leaf(Style {
        size: Size {
            width: auto(),
            height: length(384.0),
        },
        flex_shrink: 0.0,
        ..Default::default()
    })?;
    let content = tree.new_with_children(
        Style {
            size: Size {
                width: auto(),
                height: auto(),
            },
            flex_grow: 1.0,
            flex_basis: zero(),
            min_size: Size {
                width: zero(),
                height: zero(),
            },
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::STRETCH,
            padding: taffy::Rect {
                left: length(24.0),
                right: length(24.0),
                top: length(20.0),
                bottom: length(18.0),
            },
            ..Default::default()
        },
        &[header, group1, sep, group2],
    )?;
    let body = tree.new_with_children(
        Style {
            size: Size {
                width: auto(),
                height: auto(),
            },
            flex_grow: 1.0,
            flex_basis: zero(),
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::STRETCH,
            min_size: Size {
                width: zero(),
                height: zero(),
            },
            ..Default::default()
        },
        &[sidebar, content],
    )?;
    let root = tree.new_with_children(
        Style {
            size: Size {
                width: length(width),
                height: length(height),
            },
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::STRETCH,
            ..Default::default()
        },
        &[titlebar, body],
    )?;
    tree.compute_layout(root, Size::MAX_CONTENT)?;
    Ok(AppearanceSlots {
        window: abs_rect(&tree, root)?,
        titlebar: abs_rect(&tree, titlebar)?,
        sidebar: abs_rect(&tree, sidebar)?,
        content: abs_rect(&tree, content)?,
        header: abs_rect(&tree, header)?,
        group1: abs_rect(&tree, group1)?,
        sep: abs_rect(&tree, sep)?,
        group2: abs_rect(&tree, group2)?,
    })
}

fn slot_ui<R>(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    layout: egui::Layout,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(layout), add)
        .inner
}

const NAV_ICONS: [egui_material_icons::MaterialIcon; 11] = [
    egui_material_icons::icons::ICON_PALETTE,
    egui_material_icons::icons::ICON_DASHBOARD,
    egui_material_icons::icons::ICON_LANGUAGE,
    egui_material_icons::icons::ICON_SPEAKER,
    egui_material_icons::icons::ICON_FILE_DOWNLOAD,
    egui_material_icons::icons::ICON_EDIT,
    egui_material_icons::icons::ICON_KEYBOARD,
    egui_material_icons::icons::ICON_SAVE,
    egui_material_icons::icons::ICON_LIBRARY_MUSIC,
    egui_material_icons::icons::ICON_FOLDER_OPEN,
    egui_material_icons::icons::ICON_SETTINGS,
];

fn draw_sidebar(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    settings: &mut AudioSettings,
    slots: &AppearanceSlots,
    active_tab: usize,
    changed: &mut bool,
) {
    let base = slots.sidebar;
    ui.painter()
        .rect_filled(base, 0.0, tokens.palette.bg_elevated);
    let x = base.min.x + tokens.px(10.0);
    let w = base.width() - tokens.px(20.0);
    let search_rect = egui::Rect::from_min_size(
        egui::pos2(x, base.min.y + tokens.px(8.0)),
        egui::vec2(w, tokens.px(32.0)),
    );
    let mut search = settings.ui_session.settings_search.clone();
    let hint = t!("settings.search_hint").to_string();
    let resp = slot_ui(
        ui,
        search_rect,
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            controls::search_field(
                ui,
                tokens,
                &mut search,
                w / tokens.factor,
                &hint,
                "settings_kit_search",
                true,
            )
        },
    );
    if resp.changed() || search != settings.ui_session.settings_search {
        settings.ui_session.settings_search = search;
        *changed = true;
    }
    let kbd = typography::layout_no_wrap(
        ui.painter(),
        tokens,
        TypeStyle::Micro,
        tokens.palette.text_3,
        "⌘K",
    );
    ui.painter().galley(
        egui::pos2(
            search_rect.max.x - tokens.px(10.0) - kbd.size().x,
            search_rect.center().y - kbd.size().y * 0.5,
        ),
        kbd,
        tokens.palette.text_3,
    );

    let mut y = search_rect.max.y + tokens.px(8.0);
    for (group_key, cats) in crate::dialogs::settings::CATEGORY_GROUPS.iter() {
        let title = t!(*group_key).to_string();
        let title_g = typography::layout_no_wrap(
            ui.painter(),
            tokens,
            TypeStyle::SectionKicker,
            tokens.palette.text_3,
            &title,
        );
        let title_h = tokens.px(18.0);
        ui.painter().galley(
            egui::pos2(x + tokens.px(10.0), y + (title_h - title_g.size().y) * 0.5),
            title_g,
            tokens.palette.text_3,
        );
        y += title_h;
        for &cat in *cats {
            let rect = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, tokens.px(27.0)));
            let label = t!(crate::dialogs::settings::CATEGORY_KEYS[cat]).to_string();
            let active = cat == active_tab;
            let resp = slot_ui(ui, rect, egui::Layout::top_down(egui::Align::Min), |ui| {
                components::nav_item_sized(ui, tokens, NAV_ICONS[cat], &label, active, 27.0)
            });
            if resp.clicked() && !active {
                settings.ui_session.settings_tab = cat;
                *changed = true;
            }
            y += tokens.px(27.0);
        }
        y += tokens.px(4.0);
    }
}

/// 绘制完整设置窗口的「外观」页；返回设置是否变化。
pub(crate) fn show_appearance_page(
    ui: &mut egui::Ui,
    settings: &mut AudioSettings,
    main_ctx: &egui::Context,
    tokens: &Tokens,
) -> bool {
    let mut changed = false;
    let window = ui.max_rect();
    let Ok(slots) = compute_slots(window.width(), window.height()) else {
        return false;
    };
    ui.painter().rect_filled(window, 0.0, tokens.palette.bg);
    let title = t!("settings.title").to_string();
    slot_ui(
        ui,
        slots.titlebar,
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            components::dialog_titlebar(ui, tokens, &title, true);
        },
    );
    draw_sidebar(ui, tokens, settings, &slots, 1, &mut changed);

    let content_rect = slots.content;
    let header_rect = slots.header;
    let group1 = slots.group1;
    let group2 = slots.group2;
    let sep = slots.sep;
    let clip = egui::Rect::from_min_max(egui::pos2(window.min.x, window.min.y), window.max);
    let content_clip = content_rect.intersect(clip);
    let painter = ui.painter().clone().with_clip_rect(content_clip);
    let title = t!("settings.cat.appearance").to_string();
    let subtitle = "缩放、字体与渲染视觉选项".to_owned();
    let title_g =
        typography::layout_no_wrap(&painter, tokens, TypeStyle::H1, tokens.palette.text, &title);
    painter.galley(
        egui::pos2(header_rect.min.x, header_rect.min.y),
        title_g,
        tokens.palette.text,
    );
    let sub_g = typography::layout_no_wrap(
        &painter,
        tokens,
        TypeStyle::Caption,
        tokens.palette.text_2,
        &subtitle,
    );
    painter.galley(
        egui::pos2(
            header_rect.min.x,
            header_rect.min.y + tokens.px(26.0) + tokens.px(2.0),
        ),
        sub_g,
        tokens.palette.text_2,
    );
    painter.rect_filled(group1, tokens.px(12.0), tokens.palette.surface);
    painter.rect_filled(group2, tokens.px(12.0), tokens.palette.surface);
    painter.rect_filled(
        egui::Rect::from_min_size(
            egui::pos2(sep.min.x, sep.center().y),
            egui::vec2(sep.width(), 1.0),
        ),
        0.0,
        tokens.palette.border,
    );

    let width1 = group1.width();
    let row = |index: usize| {
        let top = if index < 2 {
            group1.min.y + index as f32 * tokens.px(64.0)
        } else {
            group2.min.y + (index - 2) as f32 * tokens.px(64.0)
        };
        egui::Rect::from_min_size(
            egui::pos2(group1.min.x, top),
            egui::vec2(width1, tokens.px(64.0)),
        )
    };

    let slider_width = |available: f32| {
        ((available - tokens.px(34.0 + 44.0 + 24.0)) / tokens.factor).clamp(100.0, 170.0)
    };

    // Group 1 row 1: 界面缩放
    slot_ui(ui, row(0), egui::Layout::top_down(egui::Align::Min), |ui| {
        components::settings_row(
            ui,
            tokens,
            t!("settings.appearance.ui_scale").as_ref(),
            t!("settings.appearance.ui_scale_desc").as_ref(),
            true,
            |ui| {
                let key = ui.scope_id().with("ui_scale_drag_kit");
                let mut value = ui
                    .data(|d| d.get_temp::<f32>(key))
                    .unwrap_or(settings.ui_scale);
                let available = ui.available_width();
                let reset = controls::button_ex(
                    ui,
                    tokens,
                    "重置",
                    ButtonKind::Ghost,
                    ButtonSize::Small,
                    None,
                    true,
                );
                let percent = format!("{:.0}%", value * 100.0);
                let _ = typography::text_colored(
                    ui,
                    tokens,
                    TypeStyle::Micro,
                    tokens.palette.text_3,
                    &percent,
                );
                let slider = controls::slider(
                    ui,
                    tokens,
                    &mut value,
                    0.75..=2.0,
                    slider_width(available),
                    "界面缩放",
                    true,
                );
                if slider.dragged() {
                    ui.data_mut(|d| d.insert_temp(key, value));
                }
                let commit = slider.drag_stopped() || (slider.changed() && !slider.dragged());
                if reset.clicked() {
                    ui.data_mut(|d| d.remove::<f32>(key));
                    settings.ui_scale = 1.0;
                    crate::scaling::apply_ui_scale(main_ctx, 1.0);
                    changed = true;
                } else if commit {
                    ui.data_mut(|d| d.remove::<f32>(key));
                    if (settings.ui_scale - value).abs() > f32::EPSILON {
                        settings.ui_scale = value;
                        crate::scaling::apply_ui_scale(main_ctx, value);
                        changed = true;
                    }
                }
            },
        );
    });

    // Group 1 row 2: 字体大小
    slot_ui(ui, row(1), egui::Layout::top_down(egui::Align::Min), |ui| {
        components::settings_row(
            ui,
            tokens,
            t!("settings.appearance.font_scale").as_ref(),
            t!("settings.appearance.font_scale_desc").as_ref(),
            false,
            |ui| {
                let key = ui.scope_id().with("font_scale_drag_kit");
                let mut value = ui
                    .data(|d| d.get_temp::<f32>(key))
                    .unwrap_or(settings.font_scale);
                let available = ui.available_width();
                let reset = controls::button_ex(
                    ui,
                    tokens,
                    "重置",
                    ButtonKind::Ghost,
                    ButtonSize::Small,
                    None,
                    true,
                );
                let percent = format!("{:.0}%", value * 100.0);
                let _ = typography::text_colored(
                    ui,
                    tokens,
                    TypeStyle::Micro,
                    tokens.palette.text_3,
                    &percent,
                );
                let slider = controls::slider(
                    ui,
                    tokens,
                    &mut value,
                    0.75..=2.0,
                    slider_width(available),
                    "字体大小",
                    true,
                );
                if slider.dragged() {
                    ui.data_mut(|d| d.insert_temp(key, value));
                }
                let commit = slider.drag_stopped() || (slider.changed() && !slider.dragged());
                if reset.clicked() {
                    ui.data_mut(|d| d.remove::<f32>(key));
                    settings.font_scale = 1.0;
                    crate::scaling::apply_font_scale(main_ctx, 1.0);
                    changed = true;
                } else if commit {
                    ui.data_mut(|d| d.remove::<f32>(key));
                    if (settings.font_scale - value).abs() > f32::EPSILON {
                        settings.font_scale = value;
                        crate::scaling::apply_font_scale(main_ctx, value);
                        changed = true;
                    }
                }
            },
        );
    });
    // Group 2 row 1: 音符描边
    let title = t!("settings.render.note_outline").to_string();
    let hint = t!("settings.render.note_outline_desc").to_string();
    if bool_row(
        ui,
        tokens,
        row(2),
        &title,
        &hint,
        true,
        &mut settings.note_outline,
    ) {
        changed = true;
    }

    // Group 2 row 2: 最小边框宽度
    let resp = slot_ui(ui, row(3), egui::Layout::top_down(egui::Align::Min), |ui| {
        components::settings_row(
            ui,
            tokens,
            t!("settings.render.min_border_width").as_ref(),
            t!("settings.render.min_border_width_desc").as_ref(),
            false,
            |ui| {
                controls::number_field_f32(
                    ui,
                    tokens,
                    &mut settings.min_border_width,
                    0.0..=5.0,
                    0.1,
                    2,
                    110.0,
                    "最小边框宽度",
                    true,
                )
            },
        )
    });
    if resp.inner.changed() {
        changed = true;
    }

    // Group 2 row 3: 力度填充样式
    let options = [
        t!("settings.render.velocity_style_bottom_up").to_string(),
        t!("settings.render.velocity_style_left_right").to_string(),
        t!("settings.render.velocity_style_color_fade").to_string(),
    ];
    let mut selected = match settings.velocity_fill_mode {
        VelocityFillMode::BottomUp => 0usize,
        VelocityFillMode::LeftToRight => 1,
        VelocityFillMode::ColorFade => 2,
    };
    let resp = slot_ui(ui, row(4), egui::Layout::top_down(egui::Align::Min), |ui| {
        components::settings_row(
            ui,
            tokens,
            t!("settings.render.velocity_style").as_ref(),
            t!("settings.render.velocity_style_desc").as_ref(),
            false,
            |ui| {
                let refs = [
                    options[0].as_str(),
                    options[1].as_str(),
                    options[2].as_str(),
                ];
                controls::combo_box(
                    ui,
                    tokens,
                    &mut selected,
                    &refs,
                    112.0,
                    "velocity_mode_kit",
                    true,
                )
            },
        )
    });
    if resp.inner {
        settings.velocity_fill_mode = match selected {
            0 => VelocityFillMode::BottomUp,
            1 => VelocityFillMode::LeftToRight,
            _ => VelocityFillMode::ColorFade,
        };
        changed = true;
    }

    // Group 2 rows 4-6: 开关
    let switches = [
        (
            "settings.render.gpu_cull",
            "settings.render.gpu_cull_desc",
            5usize,
        ),
        (
            "settings.render.gray_other_tracks",
            "settings.render.gray_other_tracks_desc",
            6,
        ),
        ("settings.render.lod", "settings.render.lod_desc", 7),
    ];
    let field_refs = [
        &mut settings.use_gpu_cull,
        &mut settings.gray_other_tracks,
        &mut settings.lod_enabled,
    ];
    for (idx, (title_key, hint_key, row_index)) in switches.iter().enumerate() {
        let title = t!(*title_key).to_string();
        let hint = t!(*hint_key).to_string();
        if bool_row(
            ui,
            tokens,
            row(*row_index),
            &title,
            &hint,
            false,
            field_refs[idx],
        ) {
            changed = true;
        }
    }
    changed
}

fn bool_row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    rect: egui::Rect,
    title: &str,
    hint: &str,
    first: bool,
    value: &mut bool,
) -> bool {
    let resp = slot_ui(ui, rect, egui::Layout::top_down(egui::Align::Min), |ui| {
        components::settings_row(ui, tokens, title, hint, first, |ui| {
            controls::switch(ui, tokens, value, title, true)
        })
    });
    resp.inner.changed()
}

/// 绘制除外观页以外的设置分类 / 搜索结果：Taffy 窗口槽位 + UI Kit 侧栏，
/// 右侧嵌入既有分类内容函数，保留业务逻辑与并行会话的最新控件实现。
pub(crate) fn show_category_page(
    ui: &mut egui::Ui,
    settings: &mut AudioSettings,
    main_ctx: &egui::Context,
    tokens: &Tokens,
) -> bool {
    let mut changed = false;
    let window = ui.max_rect();
    let Ok(slots) = compute_slots(window.width(), window.height()) else {
        return false;
    };
    ui.painter().rect_filled(window, 0.0, tokens.palette.bg);
    let title = t!("settings.title").to_string();
    slot_ui(
        ui,
        slots.titlebar,
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            components::dialog_titlebar(ui, tokens, &title, true);
        },
    );
    let active_tab = settings.ui_session.settings_tab.min(
        crate::dialogs::settings::CATEGORY_KEYS
            .len()
            .saturating_sub(1),
    );
    settings.ui_session.settings_tab = active_tab;
    draw_sidebar(ui, tokens, settings, &slots, active_tab, &mut changed);

    let content_inner = egui::Rect::from_min_max(
        egui::pos2(
            slots.content.min.x + tokens.px(24.0),
            slots.content.min.y + tokens.px(20.0),
        ),
        egui::pos2(
            slots.content.max.x - tokens.px(24.0),
            slots.content.max.y - tokens.px(18.0),
        ),
    );
    let clip = content_inner.intersect(window);
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(content_inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            ui.set_clip_rect(clip);
            ui.set_width(content_inner.width().max(1.0));
            egui::ScrollArea::vertical()
                .id_salt("settings_kit_content_scroll")
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    ui.set_width(ui.available_width().max(1.0));
                    ui.spacing_mut().item_spacing.y = tokens.px(8.0);
                    changed |=
                        crate::dialogs::settings::show_search_results(ui, settings, main_ctx);
                });
        },
    );
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_slots_adapt_to_width() {
        for width in [840.0f32, 720.0, 600.0] {
            let slots = compute_slots(width, 620.0).expect("Taffy appearance");
            assert_eq!(slots.window.width(), width);
            assert_eq!(slots.titlebar.height(), 38.0);
            assert_eq!(slots.sidebar.width(), 176.0);
            assert_eq!(slots.sidebar.min.x, 0.0);
            assert_eq!(slots.content.min.x, 176.0);
            assert_eq!(slots.content.max.x, width);
            assert_eq!(slots.header.min.x, 200.0);
            assert_eq!(slots.group1.min.x, 200.0);
            assert_eq!(slots.group2.min.x, 200.0);
            let inner_w = width - 176.0 - 48.0;
            assert!((slots.header.width() - inner_w).abs() < 0.01);
            assert!((slots.group1.width() - inner_w).abs() < 0.01);
            assert!((slots.group2.width() - inner_w).abs() < 0.01);
            assert!(slots.group2.max.x <= width - 24.0 + 0.01);
        }
    }

    #[test]
    #[ignore = "需要图形设备，单独运行；渲染 Taffy 外观设置页截图"]
    fn render_settings_appearance_showcase() {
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
                .with_size(egui::vec2(840.0, 620.0))
                .allow_missing_glyphs()
                .with_accessibility_check(false)
                .build_ui_state(
                    move |ui, settings: &mut AudioSettings| {
                        let ctx = ui.ctx().clone();
                        let tokens = Tokens::new(&ctx, dark);
                        show_appearance_page(ui, settings, &ctx, &tokens);
                    },
                    AudioSettings::default(),
                );
            for _ in 0..4 {
                harness.step();
            }
            let path = dir.join(format!("egui-settings-appearance-{theme_name}.png"));
            harness
                .render()
                .expect("渲染外观设置页")
                .save(&path)
                .expect("保存外观设置页截图");
            eprintln!("外观设置页截图：{}", path.display());
        }
    }
}
