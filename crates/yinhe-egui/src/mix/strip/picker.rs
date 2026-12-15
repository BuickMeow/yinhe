//! 插件选择器与发送面板。

use eframe::egui;
use rust_i18n::t;
use yinhe_audio::InsertTarget;

use crate::mix::plugin_instance::PluginEntry;

use super::*;

/// 插件选择器窗口 id（打开动作与窗口声明共用一个来源）。
///
/// 乐器/效果器两个入口互斥，共用同一个窗口。
pub(crate) fn picker_viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("mix_plugin_picker")
}

/// 选择器左侧分类页签。
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum PickerTab {
    /// 全部（所有插件 + 内置 XSynth）。
    #[default]
    All,
    /// 乐器（内置 XSynth + 插件乐器）。
    Instrument,
    /// 效果器（插件效果器）。
    Effect,
    /// 扩展（全部已安装的 VST / CLAP 插件，不含内置）。
    Extension,
}

/// 选择器中内置 XSynth 行的选中 id（非插件条目）。
const XS_SELECTED_ID: &str = "__xsynth__";

impl PickerTab {
    const ALL: [Self; 4] = [Self::All, Self::Instrument, Self::Effect, Self::Extension];

    fn icon(self) -> egui_material_icons::MaterialIcon {
        use egui_material_icons::icons::*;
        match self {
            Self::All => ICON_APPS,
            Self::Instrument => ICON_PIANO,
            Self::Effect => ICON_GRADIENT,
            Self::Extension => ICON_EXTENSION,
        }
    }

    fn label(self) -> String {
        match self {
            Self::All => t!("mix.picker_tab_all").to_string(),
            Self::Instrument => t!("mix.picker_tab_instrument").to_string(),
            Self::Effect => t!("mix.picker_tab_effect").to_string(),
            Self::Extension => t!("mix.picker_tab_extension").to_string(),
        }
    }

    /// 该条目是否属于本分类。
    fn matches(self, plugin: &PluginEntry) -> bool {
        match self {
            Self::All => true,
            Self::Instrument => plugin.is_instrument,
            Self::Effect => plugin.is_effect,
            Self::Extension => true,
        }
    }

    /// 是否显示内置 XSynth 项（全部 / 乐器分类）。
    fn shows_xsynth(self) -> bool {
        matches!(self, Self::All | Self::Instrument)
    }
}

/// 选择器用途：效果器（insert 链）或乐器（MIDI 通道挂载）。
#[derive(Clone, Copy)]
enum PickerKind {
    /// 效果器：选中插件加到 `target` 的 insert 链。
    Effect { target: InsertTarget },
    /// 乐器：选中插件挂到 MIDI 通道；内置 XSynth 项 = 清除插件挂载。
    Instrument { channel: u8 },
    /// 重新定位：把选中插件写回 `target` 的指定槽位（保留槽位顺序）。
    Relocate { target: InsertTarget, slot: usize },
}

impl PickerKind {
    fn viewport_id(self) -> egui::ViewportId {
        // 统一窗口：乐器/效果器共用（两入口互斥，同一时刻只开一个）。
        picker_viewport_id()
    }

    /// 语境是否允许加载该插件（效果器语境不接受乐器插件）。
    fn can_pick(self, plugin: &PluginEntry) -> bool {
        match self {
            Self::Effect { .. } | Self::Relocate { .. } => plugin.is_effect,
            Self::Instrument { .. } => true,
        }
    }

    /// 选中一个插件条目：按语境与插件类型分派——
    /// 乐器语境选乐器 = 挂到通道；乐器语境选效果器 = 加到该通道 insert 链；
    /// 效果器语境只接受效果器。
    fn pick_plugin(self, plugin: &PluginEntry, actions: &mut Vec<MixAction>) {
        match self {
            Self::Effect { target } if plugin.is_effect => actions.push(MixAction::AddInsert {
                target,
                plugin: plugin.clone(),
            }),
            Self::Relocate { target, slot } if plugin.is_effect => {
                actions.push(MixAction::RelocateInsert {
                    target,
                    slot,
                    plugin: plugin.clone(),
                })
            }
            Self::Instrument { channel } if plugin.is_instrument => {
                actions.push(MixAction::AssignInstrument {
                    channel,
                    plugin: plugin.clone(),
                })
            }
            Self::Instrument { channel } => actions.push(MixAction::AddInsert {
                target: yinhe_types::ChannelId::Ap(yinhe_types::ApChannelId::new(
                    yinhe_types::ApGroupId(u16::from(channel)),
                    0,
                )),
                plugin: plugin.clone(),
            }),
            _ => {}
        }
    }

    /// 点击内置 XSynth（仅乐器）：清空该通道的插件乐器链（回到默认 XSynth）。
    fn pick_builtin(self, actions: &mut Vec<MixAction>) {
        if let Self::Instrument { channel } = self {
            actions.push(MixAction::ClearInstruments { channel });
        }
    }

    /// 窗口关闭后清理打开标记（两个入口共用同一窗口）。
    fn clear_open(self, app: &mut App) {
        app.mix_host.ui.picker_for = None;
        app.mix_host.ui.instrument_picker_for = None;
        app.mix_host.ui.relocate_picker_for = None;
    }
}

/// 加载当前选中项（双击 / 「好」共用）：插件按语境分派，XSynth 清空乐器链。
fn pick_selected(app: &App, kind: PickerKind, actions: &mut Vec<MixAction>) {
    let Some(sel) = app.mix_host.ui.picker_selected.clone() else {
        return;
    };
    if sel == XS_SELECTED_ID {
        kind.pick_builtin(actions);
        return;
    }
    if let Some(p) = app
        .mix_host
        .ui
        .scanned
        .as_ref()
        .and_then(|list| list.iter().find(|p| p.id == sel))
        && p.error.is_none()
        && kind.can_pick(p)
    {
        kind.pick_plugin(p, actions);
    }
}

/// 左侧分类栏（PR 工具栏同款 44px 竖条）：乐器 / 效果器 / 扩展 / 收藏。
fn picker_tab_bar(app: &mut App, ui: &mut egui::Ui) {
    let bar_w = crate::scaling::scaled_font(ui.ctx(), 50.0);
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(bar_w, ui.available_height()),
        egui::Sense::hover(),
    );
    // 贴窗口左缘、无底色（与窗口背景一体）。
    let btn = crate::scaling::scaled_font(ui.ctx(), 32.0);
    let tint =
        yinhe_theme::egui_colors::mix(crate::theme::app_bg(), crate::theme::accent_active(), 0.16);
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        ui.spacing_mut().item_spacing.y = crate::scaling::scaled_font(ui.ctx(), 6.0);
        ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
            ui.add_space(crate::scaling::scaled_font(ui.ctx(), 8.0));
            for tab in PickerTab::ALL {
                let selected = app.mix_host.ui.picker_tab == tab;
                let color = if selected {
                    crate::theme::accent_active()
                } else {
                    crate::theme::text_label()
                };
                let sel_bg = selected.then_some(tint);
                let resp = ui
                    .push_id(("picker_tab", tab as usize), |ui| {
                        crate::widgets::flat::flat_button_filled_ghost(
                            ui,
                            tab.icon()
                                .rich_text()
                                .size(crate::scaling::scaled_font(ui.ctx(), 18.0))
                                .color(color),
                            egui::vec2(btn, btn),
                            sel_bg,
                            true,
                        )
                    })
                    .inner;
                if resp.clicked() {
                    app.mix_host.ui.picker_tab = tab;
                    app.mix_host.ui.picker_selected = None;
                }
                // 独立窗口内用鼠标旁 tooltip（模式栏讲解不覆盖子窗口）。
                resp.on_hover_text(tab.label());
            }
        });
    });
}

/// 厂家分组标题行（列表按厂家分组时的组头）。
fn vendor_header(ui: &mut egui::Ui, vendor: &str) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::hover());
    ui.painter().text(
        egui::pos2(rect.min.x + 6.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        vendor,
        egui::FontId::proportional(crate::theme::SUB_TITLE_FONT),
        crate::theme::text_primary(),
    );
    ui.painter().hline(
        rect.x_range(),
        rect.max.y - 0.5,
        egui::Stroke::new(1.0, crate::theme::line_fg()),
    );
}

/// 中间列表：自绘搜索框 + 星标筛选 + 按厂家分组 + 单击选中 / 双击加载。
fn picker_list(
    app: &mut App,
    ui: &mut egui::Ui,
    kind: PickerKind,
    actions: &mut Vec<MixAction>,
    close: &mut bool,
) {
    // 列宽由外部 three_columns 分配，这里直接使用当前 cell。
    let star_w = crate::scaling::scaled_font(ui.ctx(), 26.0);
    let mut filter = app.mix_host.ui.picker_filter.clone();
    let fav_only = app.mix_host.ui.picker_fav_only;
    let mut next_fav = fav_only;
    let search_h = crate::widgets::control::h(ui.ctx());
    crate::widgets::grid::fixed_columns(
        ui,
        crate::scaling::scaled_font(ui.ctx(), 6.0),
        search_h,
        &[
            egui_extras::Size::remainder(),
            egui_extras::Size::exact(star_w),
        ],
        |cells| {
            cells.cell(|ui| {
                let search_resp = crate::widgets::text_input::control_text_input(
                    ui,
                    &mut filter,
                    ui.available_width().max(1.0),
                    "mix_picker_search",
                    Some(&t!("mix.search")),
                );
                search_resp.on_hover_text(t!("hint.mix.picker_search"));
            });
            cells.cell(|ui| {
                let (icon, color) = if fav_only {
                    (
                        egui_material_icons::icons::ICON_STAR,
                        crate::theme::warning_gold(),
                    )
                } else {
                    (
                        egui_material_icons::icons::ICON_STAR.outlined(),
                        crate::theme::text_secondary(),
                    )
                };
                let star_resp = crate::widgets::flat::flat_button_filled_ghost(
                    ui,
                    icon.rich_text().size(crate::theme::ICON_FONT).color(color),
                    egui::vec2(star_w, crate::widgets::control::h(ui.ctx())),
                    None,
                    true,
                )
                .on_hover_text(t!("hint.mix.picker_fav_filter"))
                .accessible_name(t!("hint.mix.picker_fav_filter"));
                if star_resp.clicked() {
                    next_fav = !fav_only;
                }
            });
        },
    );
    app.mix_host.ui.picker_filter = filter;
    app.mix_host.ui.picker_fav_only = next_fav;
    ui.add_space(crate::scaling::scaled_font(ui.ctx(), 8.0));

    let filter = app.mix_host.ui.picker_filter.to_lowercase();
    let favorites = app.settings.audio_mut().favorite_plugins.clone();
    let fav_only = app.mix_host.ui.picker_fav_only;
    let tab = app.mix_host.ui.picker_tab;
    let mut clicked: Option<String> = None;
    let mut activated: Option<String> = None;

    let pad = crate::scaling::scaled_font(ui.ctx(), 6.0);
    let list_h = (ui.available_height() - 2.0 * pad).max(1.0);
    egui::Frame::new()
        .fill(crate::theme::control_bg())
        .corner_radius(egui::CornerRadius::same(
            crate::scaling::scaled_font(ui.ctx(), 12.0).round() as u8,
        ))
        .inner_margin(egui::Margin::same(pad.round() as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(list_h);
            egui::ScrollArea::vertical()
                .id_salt("mix_plugin_picker_list")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = crate::scaling::scaled_font(ui.ctx(), 2.0);
                    let mut any = false;
                    // 内置 XSynth：全部/乐器分类（选择 = 清除插件挂载）；
                    // 星标筛选（只看收藏）时隐藏（XSynth 不是插件、不可收藏）。
                    if tab.shows_xsynth()
                        && !fav_only
                        && (filter.is_empty() || "xsynth".contains(&filter))
                    {
                        any = true;
                        let selected =
                            app.mix_host.ui.picker_selected.as_deref() == Some(XS_SELECTED_ID);
                        let resp = plugin_row(
                            ui,
                            "XSynth",
                            yinhe_mixer::PluginFormat::Builtin,
                            true,
                            selected,
                        )
                        .on_hover_text(t!("hint.mix.picker_xsynth"));
                        if resp.clicked() {
                            clicked = Some(XS_SELECTED_ID.to_string());
                        }
                        if resp.double_clicked() {
                            activated = Some(XS_SELECTED_ID.to_string());
                        }
                    }
                    if let Some(plugins) = app.mix_host.ui.scanned.as_ref() {
                        // 过滤（分类 + 星标筛选 + 搜索）后**按厂家分组**，
                        // 组内按名称排序；组头仅在厂家非空时绘制。
                        let mut list: Vec<&PluginEntry> = plugins
                            .iter()
                            .filter(|p| tab.matches(p))
                            .filter(|p| !fav_only || favorites.iter().any(|f| f == &p.id))
                            .filter(|p| {
                                filter.is_empty() || p.name.to_lowercase().contains(&filter)
                            })
                            .collect();
                        list.sort_by(|a, b| {
                            a.vendor.cmp(&b.vendor).then_with(|| a.name.cmp(&b.name))
                        });
                        let mut last_vendor: Option<&str> = None;
                        for p in list {
                            if !p.vendor.is_empty() && last_vendor != Some(p.vendor.as_str()) {
                                vendor_header(ui, &p.vendor);
                                last_vendor = Some(p.vendor.as_str());
                            }
                            any = true;
                            let enabled = p.error.is_none() && kind.can_pick(p);
                            let selected =
                                app.mix_host.ui.picker_selected.as_deref() == Some(p.id.as_str());
                            let resp =
                                plugin_row(ui, &p.display_name(), p.format, enabled, selected);
                            if let Some(err) = &p.error {
                                // 加载失败的插件：灰色不可选，hover 显示原因。
                                resp.on_hover_text(err);
                                continue;
                            }
                            if !kind.can_pick(p) {
                                resp.on_hover_text(t!("mix.picker_not_applicable"));
                                continue;
                            }
                            let resp = resp.on_hover_text(t!("hint.mix.picker_plugin"));
                            if resp.clicked() {
                                clicked = Some(p.id.clone());
                            }
                            if resp.double_clicked() {
                                activated = Some(p.id.clone());
                            }
                        }
                    }
                    if !any {
                        ui.label(
                            egui::RichText::new(t!("mix.picker_empty").to_string())
                                .size(crate::scaling::scaled_font(
                                    ui.ctx(),
                                    crate::theme::BODY_FONT,
                                ))
                                .color(crate::theme::text_secondary()),
                        );
                    }
                });
        });
    if let Some(sel) = clicked {
        app.mix_host.ui.picker_selected = Some(sel);
    }
    if let Some(sel) = activated {
        app.mix_host.ui.picker_selected = Some(sel);
        pick_selected(app, kind, actions);
        *close = true;
    }
}

/// 右侧信息面板：选中插件的名称/厂商/格式/路径 + 收藏 star 开关。
fn picker_info(app: &mut App, ui: &mut egui::Ui) {
    let info_w = ui.available_width().max(1.0);
    let ctx = ui.ctx().clone();
    let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
    ui.allocate_ui_with_layout(
        egui::vec2(info_w, ui.available_height()),
        egui::Layout::top_down(egui::Align::LEFT),
        |ui| {
            ui.add_space(crate::theme::GAP_SM);
            let Some(sel) = app.mix_host.ui.picker_selected.clone() else {
                ui.label(
                    egui::RichText::new(t!("mix.picker_info_empty").to_string())
                        .size(scale(crate::theme::BODY_FONT))
                        .color(crate::theme::text_secondary()),
                );
                return;
            };
            if sel == XS_SELECTED_ID {
                ui.label(
                    egui::RichText::new("XSynth")
                        .size(scale(crate::theme::SUB_TITLE_FONT))
                        .color(crate::theme::text_primary()),
                );
                ui.label(
                    egui::RichText::new(format!("{} · Yinhe", t!("mix.picker_tab_instrument")))
                        .size(scale(crate::theme::SMALL_FONT))
                        .color(crate::theme::text_label()),
                );
                ui.add_space(crate::theme::GAP);
                ui.label(
                    egui::RichText::new(t!("mix.picker_info_empty").to_string())
                        .size(scale(crate::theme::BODY_FONT))
                        .color(crate::theme::text_secondary()),
                );
                return;
            }
            let Some(p) = app
                .mix_host
                .ui
                .scanned
                .as_ref()
                .and_then(|l| l.iter().find(|p| p.id == sel))
                .cloned()
            else {
                return;
            };
            let is_fav = app
                .settings
                .audio_mut()
                .favorite_plugins
                .iter()
                .any(|f| f == &p.id);
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(&p.name)
                        .size(scale(crate::theme::SUB_TITLE_FONT))
                        .color(crate::theme::text_primary()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (icon, color) = if is_fav {
                        (
                            egui_material_icons::icons::ICON_STAR,
                            crate::theme::warning_gold(),
                        )
                    } else {
                        (
                            egui_material_icons::icons::ICON_STAR.outlined(),
                            crate::theme::text_secondary(),
                        )
                    };
                    let hint = t!("hint.mix.picker_favorite").to_string();
                    let resp = crate::widgets::flat::flat_button_filled_ghost(
                        ui,
                        icon.rich_text()
                            .size(scale(crate::theme::ICON_FONT))
                            .color(color),
                        egui::vec2(24.0, 24.0),
                        None,
                        true,
                    )
                    .on_hover_text(&hint)
                    .accessible_name(hint);
                    if resp.clicked() {
                        if is_fav {
                            app.settings
                                .audio_mut()
                                .favorite_plugins
                                .retain(|f| f != &p.id);
                        } else {
                            app.settings.audio_mut().favorite_plugins.push(p.id.clone());
                        }
                        app.settings.audio_mut().save();
                    }
                });
            });
            ui.add_space(crate::theme::GAP_SM);
            let kind_text = if p.is_instrument {
                t!("mix.picker_tab_instrument")
            } else if p.is_effect {
                t!("mix.picker_tab_effect")
            } else {
                t!("mix.picker_tab_extension")
            };
            ui.label(
                egui::RichText::new(format!(
                    "{} · {}",
                    kind_text,
                    match p.format {
                        yinhe_mixer::PluginFormat::Clap => "CLAP",
                        yinhe_mixer::PluginFormat::Vst3 => "VST3",
                        yinhe_mixer::PluginFormat::Builtin => "Yinhe",
                    }
                ))
                .size(scale(crate::theme::BODY_FONT))
                .color(crate::theme::text_secondary()),
            );
            ui.label(
                egui::RichText::new(&p.vendor)
                    .size(scale(crate::theme::BODY_FONT))
                    .color(crate::theme::text_secondary()),
            );
            ui.add_space(crate::theme::GAP_SM);
            let path = p.path.display().to_string();
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&path)
                        .size(scale(crate::theme::BODY_FONT))
                        .color(crate::theme::text_primary()),
                )
                .wrap(),
            )
            .on_hover_text(path);
        },
    );
}

/// 统一插件选择器窗口：左侧分类（全部/乐器/效果器/扩展，贴窗口左缘）+ 中间列表 +
/// 右侧插件信息与收藏 + 底部按钮。单击选中、双击或「好」加载选中项。
fn picker_window(
    app: &mut App,
    ctx: &egui::Context,
    kind: PickerKind,
    actions: &mut Vec<MixAction>,
) {
    let id = kind.viewport_id();
    crate::chrome::dialog::raise_on_open(ctx, id);
    let title = t!("mix.picker_title").to_string();
    let mut close = false;
    ctx.show_viewport_immediate(
        id,
        crate::chrome::dialog::centered_viewport_builder(ctx, title.as_ref(), [680.0, 460.0], true),
        |vctx, _class| {
            if vctx.input(|i| i.viewport().close_requested()) {
                close = true;
            }
            let mut closed = close;
            egui::CentralPanel::default()
                .frame(egui::Frame {
                    fill: crate::theme::app_bg(),
                    ..Default::default()
                })
                .show(vctx, |ui| {
                    crate::chrome::dialog::title_bar(ui, title.as_ref(), &mut closed, true);
                    egui::Frame::new()
                        .inner_margin(egui::Margin {
                            // 左栏贴窗口左缘（无内边距、无底色），列表与信息保留右/下边距。
                            left: 0,
                            right: 12,
                            top: 0,
                            bottom: 12,
                        })
                        .show(ui, |ui| {
                            // 左栏分类 + 中间列表上下贯通到窗口底缘；只有右栏
                            // （插件信息）带底部按钮行，按钮只占右侧栏宽度。
                            let btn_zone = crate::chrome::dialog_buttons::btn_zone_h(ui.ctx());
                            crate::widgets::grid::three_columns(
                                ui,
                                crate::scaling::scaled_font(ui.ctx(), 12.0),
                                crate::scaling::scaled_font(ui.ctx(), 50.0),
                                crate::scaling::scaled_font(ui.ctx(), 196.0),
                                |cells| {
                                    cells.cell(|ui| picker_tab_bar(app, ui));
                                    cells.cell(|ui| {
                                        picker_list(app, ui, kind, actions, &mut close)
                                    });
                                    cells.cell(|ui| {
                                        crate::widgets::grid::content_footer(
                                            ui,
                                            0.0,
                                            btn_zone,
                                            |cells| {
                                                cells.cell(|ui| picker_info(app, ui));
                                                cells.cell(|ui| {
                                                    // 底部按钮贴底（bottom_up）：下边距与右边距一致。
                                                    ui.with_layout(
                                                        egui::Layout::bottom_up(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            let ok_text = t!("mix.picker_ok");
                                                            let cancel_text =
                                                                t!("mix.picker_cancel");
                                                            let ok_enabled = app
                                                                .mix_host.ui
                                                                .picker_selected
                                                                .is_some();
                                                            if let Some(idx) =
                                                                crate::chrome::dialog_buttons::dialog_button_row(
                                                                    ui,
                                                                    &[
                                                                        crate::chrome::dialog_buttons::DialogButton::ghost(
                                                                            cancel_text.as_ref(),
                                                                        ),
                                                                        crate::chrome::dialog_buttons::DialogButton::primary(
                                                                            ok_text.as_ref(),
                                                                        )
                                                                        .enabled(ok_enabled),
                                                                    ],
                                                                )
                                                            {
                                                                match idx {
                                                                    0 => close = true,
                                                                    1 => {
                                                                        pick_selected(
                                                                            app, kind, actions,
                                                                        );
                                                                        close = true;
                                                                    }
                                                                    _ => {}
                                                                }
                                                            }
                                                        },
                                                    );
                                                });
                                            },
                                        );
                                    });
                                },
                            );
                        });
                });
            if closed {
                close = true;
            }
        },
    );
    if close {
        crate::chrome::dialog::mark_viewport_closed(ctx, id);
        kind.clear_open(app);
    }
}

/// 统一插件选择器（独立 OS 窗口）：效果器语境（insert 链）。
/// 左侧分类可切到乐器/扩展/收藏；乐器插件在此语境不可选。
pub(crate) fn plugin_picker(
    app: &mut App,
    ctx: &egui::Context,
    target: InsertTarget,
    actions: &mut Vec<MixAction>,
) {
    picker_window(app, ctx, PickerKind::Effect { target }, actions);
}

/// 统一插件选择器（独立 OS 窗口）：乐器语境（MIDI 通道挂载）。
/// 初始分类为乐器；选择效果器则加到该通道 insert 链；选择 XSynth 清空插件挂载。
/// 重新定位：为缺失插件槽位选择新文件。
pub(crate) fn relocate_picker(
    app: &mut App,
    ctx: &egui::Context,
    target: InsertTarget,
    slot: usize,
    actions: &mut Vec<MixAction>,
) {
    picker_window(app, ctx, PickerKind::Relocate { target, slot }, actions);
}

pub(crate) fn instrument_picker(
    app: &mut App,
    ctx: &egui::Context,
    channel: u8,
    actions: &mut Vec<MixAction>,
) {
    picker_window(app, ctx, PickerKind::Instrument { channel }, actions);
}

/// 插件选择器的一行：名称（超宽裁剪）+ 右格式标签（CLAP / VST3 / Yinhe）。
///
/// `enabled = false`（加载失败/语境不支持）时灰色且不响应点击；
/// `selected` 时整行柔色强调底；hover 提示由调用方追加。
fn plugin_row(
    ui: &mut egui::Ui,
    name: &str,
    format: yinhe_mixer::PluginFormat,
    enabled: bool,
    selected: bool,
) -> egui::Response {
    let ctx = ui.ctx().clone();
    let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
    let row_h = scale(36.0);
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_h),
        egui::Sense::click(),
    );
    let radius = scale(8.0);
    let text_color = if !enabled {
        crate::theme::text_disabled()
    } else {
        crate::theme::text_primary()
    };
    if selected {
        let tint = yinhe_theme::egui_colors::mix(
            crate::theme::control_bg(),
            crate::theme::accent_active(),
            0.14,
        );
        ui.painter().rect_filled(rect, radius, tint);
    } else if enabled && resp.hovered() {
        ui.painter().rect_filled(
            rect,
            radius,
            crate::theme::hover_color(crate::theme::control_bg()),
        );
    }
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, enabled, selected, name.to_owned())
    });
    let fmt = match format {
        yinhe_mixer::PluginFormat::Clap => "CLAP",
        yinhe_mixer::PluginFormat::Vst3 => "VST3",
        yinhe_mixer::PluginFormat::Builtin => "Yinhe",
    };
    let fmt_galley = ui.painter().layout_no_wrap(
        fmt.to_owned(),
        egui::FontId::proportional(scale(crate::theme::SMALL_FONT)),
        if enabled {
            crate::theme::text_label()
        } else {
            crate::theme::text_disabled()
        },
    );
    let pad = scale(10.0);
    let name_max = (rect.width() - 2.0 * pad - fmt_galley.size().x - scale(8.0)).max(1.0);
    let name_galley = ui.painter().layout(
        name.to_owned(),
        egui::FontId::proportional(scale(crate::theme::SUB_TITLE_FONT)),
        text_color,
        name_max,
    );
    let name_pos = egui::pos2(
        rect.min.x + pad,
        rect.center().y - name_galley.size().y * 0.5,
    );
    ui.painter()
        .with_clip_rect(rect)
        .galley(name_pos, name_galley, text_color);
    ui.painter().galley(
        egui::pos2(
            rect.max.x - pad - fmt_galley.size().x,
            rect.center().y - fmt_galley.size().y * 0.5,
        ),
        fmt_galley,
        if enabled {
            crate::theme::text_label()
        } else {
            crate::theme::text_disabled()
        },
    );
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp.on_hover_cursor(egui::CursorIcon::NotAllowed)
    }
}
