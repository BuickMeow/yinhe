//! 真实 egui 的 Yinhe UI Kit 展示厅（Storybook 风格，测试截图入口）。
//!
//! 每个 story 都按 CSS 展示页相同尺寸绘制，由 `render_ui_kit_showcase` 输出
//! `target/ui-kit-gallery/egui-<story>-<theme>.png` 供与 design 图并列评审。

use eframe::egui::{self, Align, Layout, Sense, Ui, UiBuilder};
use egui_material_icons::icons::*;

use super::components;
use super::controls::{self, ButtonKind, ButtonSize};
use super::layout::{self, Grid};
use super::tokens::{ColorRole, Tokens};
use super::typography::{self, TypeStyle};

pub(crate) struct DemoState {
    pub text: String,
    pub search: String,
    pub checked_a: bool,
    pub checked_b: bool,
    pub mixed: bool,
    pub switch_off: bool,
    pub switch_on: bool,
    pub active_seg: usize,
    pub combo_selected: usize,
    pub number: i32,
    pub slider: f32,
    pub selected_row: usize,
    pub active_nav: usize,
    pub dialog_seg: usize,
    pub form_seg: usize,
}

impl Default for DemoState {
    fn default() -> Self {
        Self {
            text: "Studio Grand".to_owned(),
            search: String::new(),
            checked_a: true,
            checked_b: false,
            mixed: true,
            switch_off: false,
            switch_on: true,
            active_seg: 0,
            combo_selected: 0,
            number: 48000,
            slider: 0.62,
            selected_row: 0,
            active_nav: 0,
            dialog_seg: 0,
            form_seg: 1,
        }
    }
}

fn page(
    ui: &mut Ui,
    tokens: &Tokens,
    title: &str,
    subtitle: &str,
    add: impl FnOnce(&mut Ui, &Tokens),
) {
    let screen = ui.max_rect();
    ui.painter().rect_filled(screen, 0.0, tokens.palette.bg);
    let pad = tokens.px(24.0);
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(screen.shrink(pad))
            .layout(Layout::top_down(Align::Min)),
    );
    child.spacing_mut().item_spacing = egui::vec2(0.0, tokens.px(14.0));
    let header_h = tokens.px(26.0);
    let (header_rect, _) = child.allocate_exact_size(
        egui::vec2(child.available_width(), header_h),
        Sense::hover(),
    );
    let h1 = typography::layout_no_wrap(
        child.painter(),
        tokens,
        TypeStyle::H1,
        tokens.palette.text,
        title,
    );
    child.painter().galley(
        egui::pos2(
            header_rect.min.x,
            header_rect.center().y - h1.size().y * 0.5,
        ),
        h1,
        tokens.palette.text,
    );
    let sub = typography::layout_no_wrap(
        child.painter(),
        tokens,
        TypeStyle::Micro,
        tokens.palette.text_3,
        subtitle,
    );
    child.painter().galley(
        egui::pos2(
            header_rect.max.x - sub.size().x,
            header_rect.center().y - sub.size().y * 0.5,
        ),
        sub,
        tokens.palette.text_3,
    );
    add(&mut child, tokens);
}

fn story_typography(ui: &mut Ui, tokens: &Tokens) {
    page(
        ui,
        tokens,
        "Yinhe Studio UI Kit",
        "Typography · 统一文字层级",
        |ui, tokens| {
            components::card(ui, tokens, tokens.palette.surface, 12.0, 0.0, |ui| {
                let rows: [(TypeStyle, &str, &str); 9] = [
                    (TypeStyle::H1, "H1", "录音室级工作区"),
                    (TypeStyle::H2, "H2", "参数与分组标题"),
                    (TypeStyle::DialogTitle, "DialogTitle", "新建音轨"),
                    (TypeStyle::InspectorTitle, "InspectorTitle", "音轨属性"),
                    (TypeStyle::Body, "Body", "当前采样率 48 kHz · 缓冲 256"),
                    (TypeStyle::Label, "Label", "采样率与缓冲区"),
                    (
                        TypeStyle::Caption,
                        "Caption",
                        "说明：更改将在下次播放时生效",
                    ),
                    (TypeStyle::Micro, "Micro", "Yinhe Studio 7.2.0 · 2026-12"),
                    (TypeStyle::SectionKicker, "SectionKicker", "PARAMETERS"),
                ];
                let pad_x = tokens.px(16.0);
                let spec_w = tokens.px(178.0);
                let width = ui.available_width();
                for (idx, (style, name, sample)) in rows.iter().enumerate() {
                    let spec = typography::spec(*style);
                    let h = tokens.px(spec.line_height + 14.0);
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, h), Sense::hover());
                    if idx + 1 < rows.len() {
                        ui.painter().hline(
                            egui::Rangef::new(rect.min.x + pad_x, rect.max.x - pad_x),
                            rect.max.y - 0.5,
                            egui::Stroke::new(1.0, tokens.palette.border),
                        );
                    }
                    let meta = format!(
                        "{name} · {:.0}/{:.0} · {}",
                        spec.size, spec.line_height, spec.weight
                    );
                    let _ = typography::paint_line(
                        ui.painter(),
                        tokens,
                        TypeStyle::Micro,
                        tokens.palette.text_3,
                        &meta,
                        egui::Rect::from_min_max(
                            egui::pos2(rect.min.x + pad_x, rect.min.y),
                            egui::pos2(rect.min.x + pad_x + spec_w, rect.max.y),
                        ),
                        false,
                    );
                    let color = typography::default_color(tokens, *style);
                    let _ = typography::paint_line(
                        ui.painter(),
                        tokens,
                        *style,
                        color,
                        sample,
                        egui::Rect::from_min_max(
                            egui::pos2(rect.min.x + pad_x + spec_w, rect.min.y),
                            egui::pos2(rect.max.x - pad_x, rect.max.y),
                        ),
                        false,
                    );
                }
            });
            components::card(ui, tokens, tokens.palette.surface, 12.0, 14.0, |ui| {
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), tokens.px(20.0)),
                    Sense::hover(),
                );
                let mut x = rect.min.x;
                for (label, role) in [
                    ("主文字 text", ColorRole::Text),
                    ("次要 text-2", ColorRole::Text2),
                    ("辅助 text-3", ColorRole::Text3),
                    ("强调 accent", ColorRole::Accent),
                ] {
                    let galley = typography::layout_no_wrap(
                        ui.painter(),
                        tokens,
                        TypeStyle::Body,
                        tokens.color(role),
                        label,
                    );
                    let width = galley.size().x;
                    let pos = egui::pos2(x, rect.center().y - galley.size().y * 0.5);
                    ui.painter().galley(pos, galley, tokens.color(role));
                    x += width + tokens.px(18.0);
                }
            });
        },
    );
}

fn labeled_control_row(ui: &mut Ui, tokens: &Tokens, label: &str, add: impl FnOnce(&mut Ui)) {
    let width = ui.available_width();
    let h = tokens.px(32.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, h), Sense::hover());
    let label_galley = typography::layout_no_wrap(
        ui.painter(),
        tokens,
        TypeStyle::Label,
        tokens.palette.text_2,
        label,
    );
    ui.painter().galley(
        egui::pos2(rect.min.x, rect.center().y - label_galley.size().y * 0.5),
        label_galley,
        tokens.palette.text_2,
    );
    let x = rect.min.x + tokens.px(102.0);
    let child_rect = egui::Rect::from_min_max(
        egui::pos2(x, rect.min.y),
        egui::pos2(rect.max.x, rect.max.y),
    );
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(child_rect)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = tokens.px(10.0);
            add(ui);
        },
    );
}

fn story_buttons(ui: &mut Ui, tokens: &Tokens, _state: &mut DemoState) {
    page(
        ui,
        tokens,
        "Buttons",
        "按钮 · 标准 / 主次 / ghost / 危险 / 小号",
        |ui, tokens| {
            components::card(ui, tokens, tokens.palette.surface, 12.0, 14.0, |ui| {
                ui.spacing_mut().item_spacing.y = tokens.px(14.0);
                labeled_control_row(ui, tokens, "常规", |ui| {
                    controls::button(ui, tokens, "好", ButtonKind::Primary, true);
                    controls::button(ui, tokens, "应用", ButtonKind::Secondary, true);
                    controls::button(ui, tokens, "取消", ButtonKind::Ghost, true);
                    controls::button(ui, tokens, "删除", ButtonKind::Danger, true);
                    controls::button_ex(
                        ui,
                        tokens,
                        "重置",
                        ButtonKind::Secondary,
                        ButtonSize::Small,
                        None,
                        true,
                    );
                    controls::icon_button(ui, tokens, ICON_ADD, "添加", false, true);
                });
                labeled_control_row(ui, tokens, "禁用", |ui| {
                    controls::button(ui, tokens, "好", ButtonKind::Primary, false);
                    controls::button(ui, tokens, "应用", ButtonKind::Secondary, false);
                    controls::button(ui, tokens, "取消", ButtonKind::Ghost, false);
                    controls::button(ui, tokens, "删除", ButtonKind::Danger, false);
                    controls::icon_button(ui, tokens, ICON_ADD, "添加", false, false);
                });
                labeled_control_row(ui, tokens, "状态", |ui| {
                    controls::button(ui, tokens, "悬浮", ButtonKind::Primary, true);
                    controls::button(ui, tokens, "悬浮", ButtonKind::Secondary, true);
                    controls::button(ui, tokens, "按下", ButtonKind::Primary, true);
                    controls::button(ui, tokens, "按下", ButtonKind::Secondary, true);
                    controls::button(ui, tokens, "聚焦", ButtonKind::Secondary, true);
                });
            });
            let (rect, _) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), tokens.px(18.0)),
                Sense::hover(),
            );
            let _ = typography::paint_line(
                ui.painter(),
                tokens,
                TypeStyle::Caption,
                tokens.palette.text_2,
                "控件高度 32，圆角 8，最小宽 76；小号 28 高、圆角 7；图标按钮 32 方格。",
                rect,
                false,
            );
        },
    );
}

fn story_inputs(ui: &mut Ui, tokens: &Tokens, state: &mut DemoState) {
    page(
        ui,
        tokens,
        "Inputs",
        "输入 · 文本框 / 搜索 / 数字 / 下拉 / 滑块",
        |ui, tokens| {
            components::card(ui, tokens, tokens.palette.surface, 12.0, 14.0, |ui| {
                ui.spacing_mut().item_spacing.y = tokens.px(12.0);
                labeled_control_row(ui, tokens, "文本框", |ui| {
                    let r = controls::text_field(
                        ui,
                        tokens,
                        &mut state.text,
                        340.0,
                        "",
                        "demo_text",
                        true,
                    );
                    let _ = r;
                    let mut empty = String::new();
                    controls::text_field(
                        ui,
                        tokens,
                        &mut empty,
                        150.0,
                        "搜索音色",
                        "demo_text2",
                        true,
                    );
                });
                labeled_control_row(ui, tokens, "聚焦", |ui| {
                    let r1 = controls::text_field(
                        ui,
                        tokens,
                        &mut state.text,
                        240.0,
                        "",
                        "focus_a",
                        true,
                    );
                    let _ = r1;
                    let r2 = controls::text_field(
                        ui,
                        tokens,
                        &mut state.search,
                        150.0,
                        "搜索设置",
                        "focus_b",
                        true,
                    );
                    r2.request_focus();
                });
                labeled_control_row(ui, tokens, "搜索框", |ui| {
                    controls::search_field(
                        ui,
                        tokens,
                        &mut state.search,
                        240.0,
                        "按名称筛选",
                        "demo_search",
                        true,
                    );
                    ui.add_space(tokens.px(18.0));
                    let mut disabled_text = "不可编辑".to_owned();
                    controls::text_field(
                        ui,
                        tokens,
                        &mut disabled_text,
                        170.0,
                        "",
                        "demo_disabled",
                        false,
                    );
                });
                labeled_control_row(ui, tokens, "数字框", |ui| {
                    controls::number_field(
                        ui,
                        tokens,
                        &mut state.number,
                        0..=192000,
                        1000,
                        210.0,
                        "采样率",
                        true,
                    );
                    controls::combo_box(
                        ui,
                        tokens,
                        &mut state.combo_selected,
                        &["Studio Grand", "Steinway", "Yamaha"],
                        220.0,
                        "demo_combo",
                        true,
                    );
                });
                labeled_control_row(ui, tokens, "滑块", |ui| {
                    controls::slider(
                        ui,
                        tokens,
                        &mut state.slider,
                        0.0..=1.0,
                        170.0,
                        "音量",
                        true,
                    );
                    let _ = typography::text_colored(
                        ui,
                        tokens,
                        TypeStyle::Caption,
                        tokens.palette.text_2,
                        "62%",
                    );
                });
            });
            let (rect, _) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), tokens.px(18.0)),
                Sense::hover(),
            );
            let _ = typography::paint_line(
                ui.painter(),
                tokens,
                TypeStyle::Caption,
                tokens.palette.text_2,
                "输入高度 32，圆角 8；搜索框 12px；聚焦使用 3px 柔色外环与 1px 强调色内描边。",
                rect,
                false,
            );
        },
    );
}

fn story_selection(ui: &mut Ui, tokens: &Tokens, state: &mut DemoState) {
    page(
        ui,
        tokens,
        "Selection",
        "选择 · 复选框 / 开关 / 分段",
        |ui, tokens| {
            Grid::new()
                .columns([layout::Track::Fraction(1.0), layout::Track::Fraction(1.0)])
                .column_gap(16.0)
                .show(ui, tokens.factor, |grid| {
                    grid.row(tokens.px(148.0), |cells| {
                        cells.cell(0, |ui| {
                            components::card(
                                ui,
                                tokens,
                                tokens.palette.surface,
                                12.0,
                                14.0,
                                |ui| {
                                    ui.spacing_mut().item_spacing.y = tokens.px(14.0);
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(ui.available_width(), tokens.px(24.0)),
                                        Layout::left_to_right(Align::Center),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.x = tokens.px(14.0);
                                            controls::checkbox(
                                                ui,
                                                tokens,
                                                &mut state.checked_b,
                                                "跟随工程",
                                                true,
                                            );
                                            controls::checkbox(
                                                ui,
                                                tokens,
                                                &mut state.checked_a,
                                                "导出音色",
                                                true,
                                            );
                                        },
                                    );
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(ui.available_width(), tokens.px(24.0)),
                                        Layout::left_to_right(Align::Center),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.x = tokens.px(14.0);
                                            controls::checkbox_mixed(
                                                ui,
                                                tokens,
                                                &mut state.checked_b,
                                                true,
                                                "部分选择",
                                                true,
                                            );
                                            let mut disabled = false;
                                            controls::checkbox(
                                                ui,
                                                tokens,
                                                &mut disabled,
                                                "不可用",
                                                false,
                                            );
                                        },
                                    );
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(ui.available_width(), tokens.px(24.0)),
                                        Layout::left_to_right(Align::Center),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.x = tokens.px(12.0);
                                            controls::switch(
                                                ui,
                                                tokens,
                                                &mut state.switch_off,
                                                "关闭",
                                                true,
                                            );
                                            let _ = typography::text_colored(
                                                ui,
                                                tokens,
                                                TypeStyle::Caption,
                                                tokens.palette.text_2,
                                                "关闭",
                                            );
                                            controls::switch(
                                                ui,
                                                tokens,
                                                &mut state.switch_on,
                                                "开启",
                                                true,
                                            );
                                            let _ = typography::text_colored(
                                                ui,
                                                tokens,
                                                TypeStyle::Caption,
                                                tokens.palette.text_2,
                                                "开启",
                                            );
                                        },
                                    );
                                },
                            );
                        });
                        cells.cell(1, |ui| {
                            components::card(
                                ui,
                                tokens,
                                tokens.palette.surface,
                                12.0,
                                14.0,
                                |ui| {
                                    ui.spacing_mut().item_spacing.y = tokens.px(14.0);
                                    typography::text_colored(
                                        ui,
                                        tokens,
                                        TypeStyle::Label,
                                        tokens.palette.text_2,
                                        "布局模式",
                                    );
                                    let options = ["自动", "横向", "纵向"];
                                    let _ = controls::segmented_control(
                                        ui,
                                        tokens,
                                        &options,
                                        &mut state.active_seg,
                                        "demo_selection",
                                        true,
                                    );
                                },
                            );
                        });
                    });
                });
        },
    );
}

fn story_lists(ui: &mut Ui, tokens: &Tokens, state: &mut DemoState) {
    page(
        ui,
        tokens,
        "Lists",
        "列表 · 选中态 / 右列 / 省略",
        |ui, tokens| {
            components::card(ui, tokens, tokens.palette.surface, 12.0, 14.0, |ui| {
                ui.spacing_mut().item_spacing.y = tokens.px(12.0);
                let _ = typography::text_colored(
                    ui,
                    tokens,
                    TypeStyle::Label,
                    tokens.palette.text_2,
                    "插件列表",
                );
                components::list_card(ui, tokens, |ui| {
                    ui.spacing_mut().item_spacing.y = tokens.px(2.0);
                    let rows = [
                        ("XSynth", "Yinhe"),
                        ("Surge XT", "CLAP"),
                        ("Vital", "VST3"),
                        ("Dexed", "VST3"),
                        (
                            "Favorite Instrument 这是一条非常长的插件名称用于检查省略",
                            "VST3",
                        ),
                    ];
                    for (index, (name, right)) in rows.into_iter().enumerate() {
                        let resp = components::list_row(
                            ui,
                            tokens,
                            name,
                            right,
                            state.selected_row == index,
                            true,
                        );
                        if resp.clicked() {
                            state.selected_row = index;
                        }
                    }
                });
            });
            components::card(ui, tokens, tokens.palette.surface, 12.0, 12.0, |ui| {
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), tokens.px(18.0)),
                    Sense::hover(),
                );
                let _ = typography::paint_line(
                    ui.painter(),
                    tokens,
                    TypeStyle::Caption,
                    tokens.palette.text_2,
                    "说明：列表行高 36，左右 padding 10，圆角 8；选中使用 accent-soft 底色。",
                    rect,
                    false,
                );
            });
        },
    );
}

fn story_forms(ui: &mut Ui, tokens: &Tokens, state: &mut DemoState) {
    page(
        ui,
        tokens,
        "Forms",
        "表单 · 设置行 / 属性行",
        |ui, tokens| {
            let total_w = ui.available_width();
            let left_w = (total_w - tokens.px(16.0)) * 0.5;
            Grid::new()
                .columns([layout::Track::Fraction(1.0), layout::Track::Fraction(1.0)])
                .column_gap(16.0)
                .show(ui, tokens.factor, |grid| {
                    grid.row(tokens.px(198.0), |cells| {
                        cells.cell(0, |ui| {
                            components::card(ui, tokens, tokens.palette.surface, 12.0, 0.0, |ui| {
                                components::settings_row(
                                    ui,
                                    tokens,
                                    "实时预览",
                                    "更改参数时立即试听",
                                    true,
                                    |ui| {
                                        controls::switch(
                                            ui,
                                            tokens,
                                            &mut state.switch_on,
                                            "实时预览",
                                            true,
                                        );
                                    },
                                );
                                components::settings_row(
                                    ui,
                                    tokens,
                                    "界面缩放",
                                    "应用整体像素缩放",
                                    false,
                                    |ui| {
                                        let options = ["100%", "125%", "150%"];
                                        let _ = controls::segmented_control(
                                            ui,
                                            tokens,
                                            &options,
                                            &mut state.form_seg,
                                            "forms_scale",
                                            true,
                                        );
                                    },
                                );
                                components::settings_row(
                                    ui,
                                    tokens,
                                    "默认主题",
                                    "启动时使用的配色",
                                    false,
                                    |ui| {
                                        let options = ["深色", "浅色"];
                                        let _ = controls::combo_box(
                                            ui,
                                            tokens,
                                            &mut state.combo_selected,
                                            &options,
                                            110.0,
                                            "forms_theme",
                                            true,
                                        );
                                    },
                                );
                            });
                        });
                        cells.cell(1, |ui| {
                            let _ = left_w;
                            components::card(ui, tokens, tokens.palette.surface, 12.0, 0.0, |ui| {
                                components::inspector_row(ui, tokens, "音色", true, |ui| {
                                    let options = ["Studio Grand", "Steinway", "Yamaha"];
                                    let _ = controls::combo_box(
                                        ui,
                                        tokens,
                                        &mut state.combo_selected,
                                        &options,
                                        180.0,
                                        "inspector_combo",
                                        true,
                                    );
                                });
                                components::inspector_row(ui, tokens, "增益", false, |ui| {
                                    controls::button_ex(
                                        ui,
                                        tokens,
                                        "重置",
                                        ButtonKind::Secondary,
                                        ButtonSize::Small,
                                        None,
                                        true,
                                    );
                                    let mut value = "0.0 dB".to_owned();
                                    controls::text_field(
                                        ui,
                                        tokens,
                                        &mut value,
                                        88.0,
                                        "",
                                        "insp_gain",
                                        true,
                                    );
                                });
                                components::inspector_row(ui, tokens, "颜色", false, |ui| {
                                    controls::button_ex(
                                        ui,
                                        tokens,
                                        "更改",
                                        ButtonKind::Secondary,
                                        ButtonSize::Small,
                                        None,
                                        true,
                                    );
                                    let _ = typography::text_colored(
                                        ui,
                                        tokens,
                                        TypeStyle::Micro,
                                        tokens.palette.text_3,
                                        "#4A8EE2",
                                    );
                                    components::color_swatch(
                                        ui,
                                        tokens,
                                        egui::Color32::from_rgb(74, 142, 226),
                                    );
                                });
                            });
                        });
                    });
                });
            let (rect, _) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), tokens.px(18.0)),
                Sense::hover(),
            );
            let _ = typography::paint_line(
                ui.painter(),
                tokens,
                TypeStyle::Caption,
                tokens.palette.text_2,
                "设置行高 64/44，属性行高 48；卡片 surface、圆角 12，行间使用主题细线。",
                rect,
                false,
            );
        },
    );
}

fn story_navigation(ui: &mut Ui, tokens: &Tokens, state: &mut DemoState) {
    page(
        ui,
        tokens,
        "Navigation",
        "导航 · 侧栏 / 分组 / 页签",
        |ui, tokens| {
            let row_h = (ui.available_height() - tokens.px(32.0)).max(tokens.px(220.0));
            let width = ui.available_width();
            let (row_rect, _) = ui.allocate_exact_size(egui::vec2(width, row_h), Sense::hover());
            let side_w = tokens.px(188.0);
            let gap = tokens.px(16.0);
            let side_rect = egui::Rect::from_min_size(row_rect.min, egui::vec2(side_w, row_h));
            let main_rect = egui::Rect::from_min_size(
                egui::pos2(side_rect.max.x + gap, row_rect.min.y),
                egui::vec2(width - side_w - gap, row_h),
            );
            ui.painter()
                .rect_filled(side_rect, tokens.px(12.0), tokens.palette.bg_elevated);
            ui.painter()
                .rect_filled(main_rect, tokens.px(12.0), tokens.palette.surface);

            let side_inner = side_rect.shrink2(egui::vec2(tokens.px(10.0), tokens.px(10.0)));
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(side_inner)
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    ui.spacing_mut().item_spacing.y = tokens.px(2.0);
                    let _ = controls::search_field(
                        ui,
                        tokens,
                        &mut state.search,
                        168.0,
                        "搜索设置",
                        "nav_search",
                        true,
                    );
                    ui.add_space(tokens.px(4.0));
                    let group_title = |ui: &mut Ui, text: &str| {
                        let (rect, _) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), tokens.px(15.0)),
                            Sense::hover(),
                        );
                        let _ = typography::paint_line(
                            ui.painter(),
                            tokens,
                            TypeStyle::SectionKicker,
                            tokens.palette.text_3,
                            text,
                            egui::Rect::from_min_max(
                                egui::pos2(rect.min.x + tokens.px(10.0), rect.min.y),
                                rect.max,
                            ),
                            false,
                        );
                        ui.add_space(tokens.px(3.0));
                    };
                    group_title(ui, "外观");
                    for (index, (icon, label)) in [(ICON_PALETTE, "主题"), (ICON_DASHBOARD, "外观")]
                        .into_iter()
                        .enumerate()
                    {
                        let resp = components::nav_item(
                            ui,
                            tokens,
                            icon,
                            label,
                            state.active_nav == index,
                        );
                        if resp.clicked() {
                            state.active_nav = index;
                        }
                        ui.add_space(tokens.px(2.0));
                    }
                    ui.add_space(tokens.px(6.0));
                    group_title(ui, "音频与 MIDI");
                    for (offset, (icon, label)) in [
                        (ICON_SPEAKER, "音频"),
                        (ICON_FILE_DOWNLOAD, "MIDI 导出"),
                        (ICON_LIBRARY_MUSIC, "音色库"),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let index = offset + 2;
                        let resp = components::nav_item(
                            ui,
                            tokens,
                            icon,
                            label,
                            state.active_nav == index,
                        );
                        if resp.clicked() {
                            state.active_nav = index;
                        }
                        ui.add_space(tokens.px(2.0));
                    }
                },
            );

            // 页签条（42 高）
            let tab_h = tokens.px(42.0);
            let mut tab_x = main_rect.min.x + tokens.px(10.0);
            for (index, label) in ["音轨", "通道", "事件", "图层", "历史"]
                .into_iter()
                .enumerate()
            {
                let color = if index == 0 {
                    tokens.palette.accent
                } else {
                    tokens.palette.text_3
                };
                let galley = typography::layout_no_wrap(
                    ui.painter(),
                    tokens,
                    TypeStyle::SmallButton,
                    color,
                    label,
                );
                let w = galley.size().x + tokens.px(20.0);
                let rect = egui::Rect::from_min_size(
                    egui::pos2(tab_x, main_rect.min.y + tokens.px(7.0)),
                    egui::vec2(w, tokens.px(28.0)),
                );
                if index == 0 {
                    ui.painter()
                        .rect_filled(rect, tokens.px(7.0), tokens.palette.accent_soft);
                }
                ui.painter().galley(
                    egui::pos2(
                        rect.center().x - galley.size().x * 0.5,
                        rect.center().y - galley.size().y * 0.5,
                    ),
                    galley,
                    color,
                );
                tab_x += w + tokens.px(4.0);
            }
            ui.painter().hline(
                egui::Rangef::new(main_rect.min.x, main_rect.max.x),
                main_rect.min.y + tab_h - 0.5,
                egui::Stroke::new(1.0, tokens.palette.border),
            );
            let main_child = egui::Rect::from_min_max(
                egui::pos2(
                    main_rect.min.x + tokens.px(16.0),
                    main_rect.min.y + tab_h + tokens.px(16.0),
                ),
                egui::pos2(
                    main_rect.max.x - tokens.px(16.0),
                    main_rect.max.y - tokens.px(16.0),
                ),
            );
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(main_child)
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    ui.spacing_mut().item_spacing.y = tokens.px(16.0);
                    let (head_rect, _) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), tokens.px(34.0)),
                        Sense::hover(),
                    );
                    let avatar = egui::Rect::from_min_size(
                        head_rect.min,
                        egui::vec2(tokens.px(34.0), tokens.px(34.0)),
                    );
                    ui.painter()
                        .rect_filled(avatar, tokens.px(9.0), tokens.palette.surface_3);
                    ui.painter().text(
                        avatar.center(),
                        egui::Align2::CENTER_CENTER,
                        ICON_PIANO.codepoint,
                        egui::FontId::new(tokens.px(19.0), ICON_PIANO.font_family()),
                        tokens.palette.text_2,
                    );
                    let _ = typography::paint_line(
                        ui.painter(),
                        tokens,
                        TypeStyle::InspectorTitle,
                        tokens.palette.text,
                        "音轨 01",
                        egui::Rect::from_min_max(
                            egui::pos2(avatar.max.x + tokens.px(10.0), head_rect.min.y),
                            egui::pos2(head_rect.max.x, head_rect.center().y),
                        ),
                        false,
                    );
                    let _ = typography::paint_line(
                        ui.painter(),
                        tokens,
                        TypeStyle::Micro,
                        tokens.palette.text_3,
                        "Solo · 通道 A01",
                        egui::Rect::from_min_max(
                            egui::pos2(avatar.max.x + tokens.px(10.0), head_rect.center().y),
                            egui::pos2(head_rect.max.x, head_rect.max.y),
                        ),
                        false,
                    );
                    components::card(ui, tokens, tokens.palette.surface, 12.0, 0.0, |ui| {
                        components::inspector_row(ui, tokens, "名称", true, |ui| {
                            let _ = controls::text_field(
                                ui,
                                tokens,
                                &mut state.text,
                                360.0,
                                "",
                                "nav_name",
                                true,
                            );
                        });
                        components::inspector_row(ui, tokens, "颜色", false, |ui| {
                            controls::button_ex(
                                ui,
                                tokens,
                                "更改",
                                ButtonKind::Secondary,
                                ButtonSize::Small,
                                None,
                                true,
                            );
                            let _ = typography::text_colored(
                                ui,
                                tokens,
                                TypeStyle::Micro,
                                tokens.palette.text_3,
                                "#4A8EE2",
                            );
                            components::color_swatch(
                                ui,
                                tokens,
                                egui::Color32::from_rgb(74, 142, 226),
                            );
                        });
                    });
                },
            );
            let cap_top = row_rect.max.y + tokens.px(14.0);
            let _ = typography::paint_line(
                ui.painter(),
                tokens,
                TypeStyle::Caption,
                tokens.palette.text_2,
                "侧栏 188 宽，导航项 30 高、圆角 8；页签 28 高、圆角 7。",
                egui::Rect::from_min_size(
                    egui::pos2(row_rect.min.x, cap_top),
                    egui::vec2(row_rect.width(), tokens.px(18.0)),
                ),
                false,
            );
        },
    );
}

fn story_dialog(ui: &mut Ui, tokens: &Tokens, state: &mut DemoState) {
    let screen = ui.max_rect();
    ui.painter()
        .rect_filled(screen, 0.0, tokens.palette.bg_elevated);
    let dialog = egui::Rect::from_min_size(
        egui::pos2(tokens.px(160.0), tokens.px(46.0)),
        egui::vec2(tokens.px(440.0), tokens.px(336.0)),
    );
    ui.painter()
        .rect_filled(dialog, tokens.px(12.0), tokens.palette.bg);
    let title_rect = egui::Rect::from_min_size(
        dialog.min,
        egui::vec2(dialog.width(), tokens.px(crate::theme::TITLE_BAR_H)),
    );
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(title_rect)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            components::dialog_titlebar(ui, tokens, "导出工程", true);
        },
    );

    let body_rect = egui::Rect::from_min_max(
        egui::pos2(
            dialog.min.x + tokens.px(20.0),
            title_rect.max.y + tokens.px(18.0),
        ),
        egui::pos2(
            dialog.max.x - tokens.px(20.0),
            dialog.max.y - tokens.px(66.0),
        ),
    );
    let form_row = |ui: &mut Ui, tokens: &Tokens, label: &str, add: &mut dyn FnMut(&mut Ui)| {
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, tokens.px(32.0)), Sense::hover());
        let label_galley = typography::layout_no_wrap(
            ui.painter(),
            tokens,
            TypeStyle::Label,
            tokens.palette.text_2,
            label,
        );
        ui.painter().galley(
            egui::pos2(rect.min.x, rect.center().y - label_galley.size().y * 0.5),
            label_galley,
            tokens.palette.text_2,
        );
        let control_rect = egui::Rect::from_min_max(
            egui::pos2(rect.min.x + tokens.px(104.0), rect.min.y),
            egui::pos2(rect.max.x, rect.max.y),
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(control_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = tokens.px(8.0);
                add(ui);
            },
        );
    };

    ui.scope_builder(
        UiBuilder::new()
            .max_rect(body_rect)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.spacing_mut().item_spacing.y = tokens.px(12.0);
            let _ = typography::text(ui, tokens, TypeStyle::DialogTitle, "导出压缩 MIDI");
            let _ = typography::text_wrapped(
                ui,
                tokens,
                TypeStyle::DialogDesc,
                tokens.palette.text_2,
                "将当前工程导出为 MIDI 文件，保留轨道、速度与时间签名。",
                body_rect.width(),
            );
            form_row(ui, tokens, "目标范围", &mut |ui| {
                let options = ["全部工程", "当前选区"];
                let _ = controls::segmented_control(
                    ui,
                    tokens,
                    &options,
                    &mut state.dialog_seg,
                    "dialog_seg",
                    true,
                );
            });
            form_row(ui, tokens, "包含内容", &mut |ui| {
                controls::checkbox(ui, tokens, &mut state.checked_b, "写入歌曲信息", true);
            });
            form_row(ui, tokens, "文件名", &mut |ui| {
                let _ = controls::text_field(
                    ui,
                    tokens,
                    &mut state.text,
                    body_rect.width() - tokens.px(104.0),
                    "",
                    "dialog_filename",
                    true,
                );
            });
        },
    );

    let footer_rect = egui::Rect::from_min_max(
        egui::pos2(dialog.min.x, dialog.max.y - tokens.px(66.0)),
        dialog.max,
    );
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(footer_rect)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            components::dialog_footer(ui, tokens, dialog.width(), None, "导出", "取消", true);
        },
    );
}

pub(crate) fn draw_story(ui: &mut Ui, dark: bool, story: &str, state: &mut DemoState) {
    let tokens = Tokens::new(ui.ctx(), dark);
    match story {
        "typography" => story_typography(ui, &tokens),
        "buttons" => story_buttons(ui, &tokens, state),
        "inputs" => story_inputs(ui, &tokens, state),
        "selection" => story_selection(ui, &tokens, state),
        "lists" => story_lists(ui, &tokens, state),
        "forms" => story_forms(ui, &tokens, state),
        "navigation" => story_navigation(ui, &tokens, state),
        "dialog" => story_dialog(ui, &tokens, state),
        _ => {}
    }
}

pub(crate) const STORIES: [(&str, &str, f32, f32); 8] = [
    ("typography", "Typography", 760.0, 560.0),
    ("buttons", "Buttons", 760.0, 380.0),
    ("inputs", "Inputs", 760.0, 440.0),
    ("selection", "Selection", 760.0, 380.0),
    ("lists", "Lists", 760.0, 440.0),
    ("forms", "Forms", 760.0, 460.0),
    ("navigation", "Navigation", 760.0, 480.0),
    ("dialog", "Dialog", 760.0, 460.0),
];

#[test]
#[ignore = "需要图形设备，单独运行；渲染 UI Kit 组件展示厅截图"]
fn render_ui_kit_showcase() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-kit-gallery");
    std::fs::create_dir_all(&dir).expect("创建展示厅输出目录");
    for (id, _title, width, height) in STORIES {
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
                .with_size(egui::vec2(width, height))
                .allow_missing_glyphs()
                .build_ui_state(
                    move |ui, state: &mut DemoState| draw_story(ui, dark, id, state),
                    DemoState::default(),
                );
            for _ in 0..4 {
                harness.step();
            }
            let path = dir.join(format!("egui-{id}-{theme_name}.png"));
            harness
                .render()
                .expect("渲染 UI Kit 展示厅")
                .save(&path)
                .expect("保存展示厅截图");
            eprintln!("UI Kit 截图：{}", path.display());
        }
    }
}
