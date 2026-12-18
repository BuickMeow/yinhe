//! 插件参数面板（egui 浮窗）：枚举、搜索、拖动参数。
//!
//! 参数写入链路：拖动 → [`ParamQueue::push`]（UI 线程）→ 渲染线程下一块以
//! `ParamValue` 事件交给插件（CLAP 宿主没有直接 set_value 的 API）。
//! 参数读取：每帧只对**可见行**调 `get_param_value`（Kontakt 等插件参数可达
//! 数千个，不整体重读），拖动中优先用本地值避免抖动。
//! 插件请求 rescan（如 Kontakt 载入新音色）时自动重枚举参数列表。

use std::collections::HashMap;

use eframe::egui;
use rust_i18n::t;
use yinhe_mixer::ParamQueue;

use super::plugin_instance::{PluginInstance, PluginParam};

use crate::app::App;

/// 参数面板目标槽位。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ParamTarget {
    /// insert 链目标（MIDI 通道 / 音频通道 / LC / master）。
    Insert {
        target: yinhe_audio::InsertTarget,
        slot: usize,
    },
    /// MIDI 全局通道 + 该通道链内序号 + 乐器 uid（挂载的插件乐器）。
    Instrument { channel: u8, index: usize, uid: u64 },
}

/// 参数面板窗口 id（打开动作与窗口声明共用一个来源）。
pub(crate) fn viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("mix_param_panel")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParamLaneTarget {
    Instrument {
        channel: u8,
        uid: u64,
    },
    Insert {
        target: yinhe_audio::InsertTarget,
        slot: usize,
    },
}

/// 参数面板状态（打开时枚举一次；插件 rescan 时重枚举）。
pub(crate) struct ParamPanel {
    target: ParamTarget,
    /// 插件显示名（窗口标题）。
    title: String,
    /// 插件 id：槽位被换成别的插件时检测并重枚举。
    plugin_id: String,
    /// 写入队列（拖动时 push）。
    queue: std::sync::Arc<ParamQueue>,
    params: Vec<PluginParam>,
    /// 搜索过滤后的参数索引。
    filtered: Vec<usize>,
    search: String,
    /// 拖动中的本地值（优先于插件读值，松手后丢弃）。
    editing: HashMap<u32, f64>,
    /// search 变化后待重建 filtered。
    filter_dirty: bool,
    /// 本帧写过参数：用于标记工程 mixer 脏（保存时会把插件状态写进工程）。
    wrote_params: bool,
}

impl ParamPanel {
    /// 打开面板：枚举参数（无参数/枚举失败也可打开，显示空态）。
    pub(crate) fn open(target: ParamTarget, title: String, instance: &mut PluginInstance) -> Self {
        let params = instance.param_list();
        let queue = instance.param_queue();
        let mut panel = Self {
            target,
            title,
            plugin_id: instance.id().to_string(),
            queue,
            params,
            filtered: Vec::new(),
            search: String::new(),
            editing: HashMap::new(),
            filter_dirty: true,
            wrote_params: false,
        };
        panel.rebuild_filter();
        panel
    }

    fn rebuild_filter(&mut self) {
        let needle = self.search.trim().to_lowercase();
        self.filtered.clear();
        if needle.is_empty() {
            self.filtered.extend(0..self.params.len());
        } else {
            self.filtered
                .extend(self.params.iter().enumerate().filter_map(|(i, p)| {
                    (p.name.to_lowercase().contains(&needle)
                        || p.module.to_lowercase().contains(&needle))
                    .then_some(i)
                }));
        }
        self.filter_dirty = false;
    }

    fn refresh(&mut self, instance: &mut PluginInstance) {
        self.params = instance.param_list();
        self.editing.clear();
        self.rebuild_filter();
    }
}

/// 每帧渲染参数面板（MIX 模式；面板未打开时无操作）。
pub(crate) fn show(app: &mut App, ctx: &egui::Context) {
    let Some(mut panel) = app.mix_host.ui.param_panel.take() else {
        return;
    };
    let Some(idx) = app.docs.workspace_mut().active_doc else {
        app.mix_host.ui.param_panel = None;
        return;
    };

    // 「显示自动化」按钮状态：乐器参数按 uid 查，insert 参数按目标槽位查。
    let am_target = match panel.target {
        ParamTarget::Instrument { channel, uid, .. } => {
            Some(ParamLaneTarget::Instrument { channel, uid })
        }
        ParamTarget::Insert { target, slot } => Some(ParamLaneTarget::Insert { target, slot }),
    };
    let am_lanes: std::collections::HashSet<(u64, u32)> = match am_target {
        Some(ParamLaneTarget::Instrument { uid, .. }) => {
            let doc = &app.docs.workspace_mut().documents[idx];
            doc.data
                .model
                .tracks
                .iter()
                .flat_map(|t| t.automation_lanes.iter())
                .filter_map(|l| match &l.target {
                    yinhe_types::AutomationTarget::Param {
                        device:
                            yinhe_types::automation::ParamDevice::PluginInstrument {
                                uid: lane_uid, ..
                            },
                        id,
                        ..
                    } if *lane_uid == uid => Some((*lane_uid, *id)),
                    _ => None,
                })
                .collect()
        }
        _ => Default::default(),
    };
    let insert_lanes: std::collections::HashSet<(usize, u32)> = match am_target {
        Some(ParamLaneTarget::Insert { target, slot }) => {
            let doc = &app.docs.workspace_mut().documents[idx];
            doc.mixer
                .node(target)
                .map(|node| {
                    node.automation
                        .iter()
                        .filter_map(|lane| match &lane.target {
                            yinhe_types::AutomationTarget::InsertParam {
                                slot: lane_slot,
                                id,
                                ..
                            } if *lane_slot == slot => Some((slot, *id)),
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default()
        }
        _ => Default::default(),
    };
    let mut lane_requests: Vec<(u32, String, f32)> = Vec::new();

    // 独立 OS 窗口（viewport）：插件参数面板。
    let id = viewport_id();
    crate::chrome::dialog::raise_on_open(ctx, id);
    let title = format!("{} — {}", t!("mix.params_title"), panel.title);
    let mut close = false;
    ctx.show_viewport_immediate(
        id,
        crate::chrome::dialog::centered_viewport_builder(ctx, title.as_ref(), [460.0, 520.0], true),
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
                    crate::chrome::dialog::body_frame().show(ui, |ui| {
                        let instance: Option<&mut PluginInstance> = match panel.target {
                            ParamTarget::Insert { target, slot } => app
                                .mix_host
                                .mixer_racks
                                .get_mut(idx)
                                .and_then(|rack| rack.instance_mut(target, slot)),
                            ParamTarget::Instrument { channel, index, .. } => app
                                .mix_host
                                .instrument_racks
                                .get_mut(idx)
                                .and_then(|rack| rack.instance_mut(channel, index)),
                        };
                        let Some(instance) = instance else {
                            ui.label(
                                egui::RichText::new(t!("mix.params_unloaded"))
                                    .size(crate::scaling::scaled_font(
                                        ui.ctx(),
                                        crate::theme::BODY_FONT,
                                    ))
                                    .color(crate::theme::text_secondary()),
                            );
                            return;
                        };
                        if instance.id() != panel.plugin_id {
                            // 槽位被换成别的插件：重枚举参数。
                            panel.plugin_id = instance.id().to_string();
                            panel.refresh(instance);
                        } else if instance.take_params_rescan() {
                            panel.refresh(instance);
                        }
                        if panel.filter_dirty {
                            panel.rebuild_filter();
                        }

                        let ctx = ui.ctx().clone();
                        let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
                        let count = format!("{}/{}", panel.filtered.len(), panel.params.len());
                        let count_color = crate::theme::text_secondary();
                        let count_font =
                            egui::FontId::proportional(scale(crate::theme::SMALL_FONT));
                        let count_w = ui
                            .painter()
                            .layout_no_wrap(count.clone(), count_font, count_color)
                            .size()
                            .x;
                        let row_h = crate::widgets::control::h(ui.ctx());
                        let row = crate::ui_kit::layout::SlotRow::new()
                            .fraction(1.0)
                            .fixed(count_w)
                            .gap(scale(8.0))
                            .height(row_h);
                        row.show(ui, &[], |cells| {
                            cells.child_centered(0, |ui| {
                                ui.spacing_mut().item_spacing.x = scale(6.0);
                                ui.label(
                                    egui::RichText::new(t!("mix.search"))
                                        .size(scale(crate::theme::BODY_FONT))
                                        .color(crate::theme::text_label()),
                                );
                                let search_resp = crate::ui_kit::compat::control_text_input(
                                    ui,
                                    &mut panel.search,
                                    200.0,
                                    "plugin_param_search",
                                    None,
                                );
                                crate::widgets::hint::hover(
                                    ui.ctx(),
                                    &search_resp,
                                    t!("hint.mix.param_search"),
                                );
                                if search_resp.changed() {
                                    panel.filter_dirty = true;
                                }
                            });
                            cells.child_centered(1, |ui| {
                                ui.label(
                                    egui::RichText::new(count)
                                        .size(scale(crate::theme::SMALL_FONT))
                                        .color(count_color),
                                );
                            });
                        });
                        ui.separator();

                        if panel.params.is_empty() {
                            ui.label(
                                egui::RichText::new(t!("mix.no_params"))
                                    .size(crate::scaling::scaled_font(
                                        ui.ctx(),
                                        crate::theme::BODY_FONT,
                                    ))
                                    .color(crate::theme::text_secondary()),
                            );
                            return;
                        }

                        let row_h = crate::widgets::control::h(ui.ctx());
                        let list_h = ui.available_height();
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .max_height(list_h)
                            .show_rows(ui, row_h, panel.filtered.len(), |ui, range| {
                                for &pi in &panel.filtered[range] {
                                    let am_exists = match am_target {
                                        Some(ParamLaneTarget::Instrument { uid, .. }) => {
                                            Some(am_lanes.contains(&(uid, panel.params[pi].id)))
                                        }
                                        Some(ParamLaneTarget::Insert { slot, .. }) => Some(
                                            insert_lanes.contains(&(slot, panel.params[pi].id)),
                                        ),
                                        None => None,
                                    };
                                    let mut am_value = None;
                                    if param_row(
                                        ui,
                                        row_h,
                                        &panel.params[pi],
                                        instance,
                                        &mut panel.editing,
                                        &panel.queue,
                                        &mut panel.wrote_params,
                                        am_exists,
                                        &mut am_value,
                                    ) && am_target.is_some()
                                    {
                                        let p = &panel.params[pi];
                                        lane_requests.push((
                                            p.id,
                                            p.name.clone(),
                                            am_value.unwrap_or(0.0),
                                        ));
                                    }
                                }
                            });
                    });
                });
            if closed {
                close = true;
            }
        },
    );
    // 「显示自动化」：创建/定位该参数的 AM lane（窗口内无法借 app，攒到外部处理）。
    if let Some(am_target) = am_target {
        for (param_id, name, value) in lane_requests {
            match am_target {
                ParamLaneTarget::Instrument { channel, uid } => {
                    app.toggle_plugin_param_lane(idx, channel, uid, param_id, &name);
                }
                ParamLaneTarget::Insert { target, slot } => {
                    app.toggle_insert_param_lane(idx, target, slot, param_id, &name, value);
                }
            }
        }
    }
    if panel.wrote_params {
        // 参数变化写进插件 state，保存工程时随 InsertRef.state 持久化 → 标脏。
        app.docs.workspace_mut().documents[idx].mixer_mut();
        panel.wrote_params = false;
    }
    if close {
        crate::chrome::dialog::mark_viewport_closed(ctx, id);
        // 不放回 panel：窗口关闭。
    } else {
        app.mix_host.ui.param_panel = Some(panel);
    }
}

/// 单行参数：名称（模块/名称）+ 滑块 + 插件格式化值。
#[allow(clippy::too_many_arguments)] // UI 上下文透传，见 AGENTS 约定
pub(crate) fn param_row(
    ui: &mut egui::Ui,
    row_h: f32,
    p: &PluginParam,
    instance: &mut PluginInstance,
    editing: &mut HashMap<u32, f64>,
    queue: &ParamQueue,
    wrote_params: &mut bool,
    // Some(lane 已存在) = 显示「显示自动化」按钮。
    am_exists: Option<bool>,
    am_value: &mut Option<f32>,
) -> bool {
    // 拖动中优先本地值；否则读插件当前值；读不到退回默认值。
    let live = editing
        .get(&p.id)
        .copied()
        .or_else(|| instance.get_param_value(p.id))
        .unwrap_or(p.default);
    let mut am_clicked = false;

    let label = if p.module.is_empty() {
        p.name.clone()
    } else {
        format!("{}/{}", p.module, p.name)
    };
    let mut tracks = crate::ui_kit::layout::SlotRow::new()
        .fixed(170.0)
        .fraction(1.0)
        .fixed(90.0);
    if am_exists.is_some() {
        tracks = tracks.fixed(24.0);
    }
    let row = tracks.gap(4.0).height(row_h);
    row.show(ui, &[], |cells| {
        cells.child(0, egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.add_sized(
                [ui.available_width(), row_h],
                egui::Label::new(
                    egui::RichText::new(&label)
                        .size(crate::scaling::scaled_font(
                            ui.ctx(),
                            crate::theme::BODY_FONT,
                        ))
                        .color(crate::theme::text_primary()),
                )
                .truncate(),
            );
        });
        cells.child(1, egui::Layout::top_down(egui::Align::Min), |ui| {
            let mut value = live;
            let slider = crate::ui_kit::compat::slider(
                ui,
                &mut value,
                p.min..=p.max,
                ui.available_width().max(1.0),
                &label,
                !p.read_only,
                Some(p.default),
            );
            crate::widgets::hint::hover(ui.ctx(), &slider, t!("hint.mix.param_slider"));
            if slider.changed() {
                editing.insert(p.id, value);
                let norm = if p.max > p.min {
                    (value - p.min) / (p.max - p.min)
                } else {
                    value
                };
                queue.push(p.id, norm.clamp(0.0, 1.0));
                *wrote_params = true;
            }
            if slider.drag_stopped() || (slider.lost_focus() && !slider.has_focus()) {
                editing.remove(&p.id);
            }
        });
        cells.child(2, egui::Layout::top_down(egui::Align::Min), |ui| {
            let text = instance
                .value_to_text(p.id, live)
                .unwrap_or_else(|| format!("{live:.3}"));
            ui.add_sized(
                [ui.available_width(), row_h],
                egui::Label::new(
                    egui::RichText::new(text)
                        .size(crate::scaling::scaled_font(
                            ui.ctx(),
                            crate::theme::BODY_FONT,
                        ))
                        .color(crate::theme::text_primary()),
                )
                .truncate(),
            );
        });
        if am_exists.is_some() {
            cells.child(3, egui::Layout::top_down(egui::Align::Min), |ui| {
                let exists = am_exists == Some(true);
                let icon = egui_material_icons::icons::ICON_TIMELINE;
                let color = if exists {
                    crate::theme::accent_active()
                } else {
                    crate::theme::text_secondary()
                };
                let hint = t!("dock.show_automation").to_string();
                let size = crate::scaling::scaled_font(ui.ctx(), crate::theme::ICON_FONT);
                let resp = crate::widgets::flat::flat_button_filled_ghost(
                    ui,
                    icon.rich_text().size(size).color(color),
                    egui::vec2(row_h, row_h),
                    exists.then_some(crate::theme::selected_bg()),
                    true,
                )
                .on_hover_text(&hint)
                .accessible_name(hint);
                crate::widgets::hint::hover(ui.ctx(), &resp, t!("dock.show_automation"));
                if resp.clicked() {
                    am_clicked = true;
                    let norm = if p.max > p.min {
                        (live - p.min) / (p.max - p.min)
                    } else {
                        live
                    };
                    *am_value = Some(norm.clamp(0.0, 1.0) as f32);
                }
            });
        }
    });
    am_clicked
}
