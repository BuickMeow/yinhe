pub mod dock;
pub mod event_browser;
pub mod info_panel;
#[cfg(test)]
mod panel_system_tests;
pub(crate) mod panel_ui;
#[cfg(test)]
mod panel_ui_tests;
pub(crate) mod soundfont;
#[cfg(test)]
mod track_recovery_tests;

use eframe::egui;
use rust_i18n::t;

use yinhe_editor_core::audio_settings::AudioSettings;
use yinhe_editor_core::audio_settings::ui_session::PanelContainer;
use yinhe_editor_core::document::Document;
use yinhe_editor_core::profile::{Cap, Profile};
use yinhe_editor_core::right_panel_layout::{PanelKind, RightPanelLayout};

use self::dock::DockSide;
use crate::edit_hud::EditHudHost;
use crate::edit_hud::nav::HudRequest;
use crate::panel_state::{DockContext, InfoContent, RightTab};
use crate::tool::Tool;
/// 侧栏面板一帧的结构/跳转/任务结果（共享内容与任务承载）。
#[derive(Default)]
pub(crate) struct PanelSystemOut {
    pub changed: bool,
    pub jump_request: Option<event_browser::JumpRequest>,
    pub history_jump: Option<usize>,
    pub layout_changed: bool,
    pub mixer_changed: bool,
    pub routing_changed: bool,
    pub mixer_before: Option<Box<yinhe_mixer::MixerParams>>,
    pub open_synth_config: Option<u8>,
    pub soundfont_changed: bool,
    pub automation_picker_req: Option<usize>,
    pub dock_req: Option<DockContext>,
    pub requests: Vec<HudRequest>,
    pub task_action: Option<crate::edit_hud::HumanizeTaskAction>,
    pub task_audition_toggled: bool,
    pub precision_action: Option<crate::edit_hud::PrecisionTaskAction>,
    pub precision_changed: bool,
    pub temp_pin: Option<PanelKind>,
    pub temp_close: bool,
    pub field_focus_consumed: bool,
}

type PanelShowOut = (
    bool,
    Option<event_browser::JumpRequest>,
    Option<usize>,
    bool,
    bool,
    bool,
    Option<Box<yinhe_mixer::MixerParams>>,
    Option<u8>,
    bool,
    Option<usize>,
    Option<DockContext>,
);

impl From<PanelSystemOut> for PanelShowOut {
    fn from(o: PanelSystemOut) -> Self {
        (
            o.changed,
            o.jump_request,
            o.history_jump,
            o.layout_changed,
            o.mixer_changed,
            o.routing_changed,
            o.mixer_before,
            o.open_synth_config,
            o.soundfont_changed,
            o.automation_picker_req,
            o.dock_req,
        )
    }
}

/// Render the right panel (if a tab is active). Old tuple wrapper for tests/gallery.
#[allow(dead_code, clippy::too_many_arguments)]
pub fn show(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    right_panel_width: &mut f32,
    right_tab: &mut Option<RightTab>,
    layout: &mut RightPanelLayout,
    other_layout: &mut RightPanelLayout,
    is_mix: bool,
    profile: Profile,
    doc: Option<&mut Document>,
    settings: Option<&mut AudioSettings>,
    audio: Option<&yinhe_audio::CpalAudioHandle>,
    event_browser_state: &mut event_browser::EventBrowserState,
    info_content: &mut Option<InfoContent>,
    automation_drag_ghost: Option<(u32, f32)>,
) -> PanelShowOut {
    show_system(
        ui,
        rect,
        right_panel_width,
        right_tab,
        layout,
        other_layout,
        is_mix,
        profile,
        doc,
        settings,
        audio,
        event_browser_state,
        info_content,
        automation_drag_ghost,
        None,
        Tool::Select,
        PanelContainer::Right,
        None,
        None,
    )
    .into()
}

/// 右栏渲染（App 用：共享内容与任务承载）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_system(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    right_panel_width: &mut f32,
    right_tab: &mut Option<RightTab>,
    layout: &mut RightPanelLayout,
    other_layout: &mut RightPanelLayout,
    is_mix: bool,
    profile: Profile,
    doc: Option<&mut Document>,
    settings: Option<&mut AudioSettings>,
    audio: Option<&yinhe_audio::CpalAudioHandle>,
    event_browser_state: &mut event_browser::EventBrowserState,
    info_content: &mut Option<InfoContent>,
    automation_drag_ghost: Option<(u32, f32)>,
    hud: Option<&mut EditHudHost>,
    active_tool: Tool,
    surface: PanelContainer,
    temp_kind: Option<PanelKind>,
    field_focus: Option<crate::panel_catalog::FieldId>,
) -> PanelSystemOut {
    let _ = right_panel_width;
    let Some(tab) = *right_tab else {
        return PanelSystemOut::default();
    };
    let focus_id = ui.scope_id().with("rpanel_focus_hint");
    let last: Option<RightTab> = ui.data_mut(|d| d.get_temp(focus_id));
    if last != Some(tab) {
        let kind = if is_mix {
            PanelKind::Channel
        } else {
            PanelKind::Track
        };
        if !layout.focus_tab(kind) {
            other_layout.focus_tab(kind);
        }
        ui.data_mut(|d| d.insert_temp(focus_id, tab));
    }

    let content_focus_id = ui.scope_id().with("rpanel_content_focus");
    let content_tag = match info_content {
        Some(InfoContent::Channel(_)) => 1u8,
        Some(InfoContent::Track) => 2,
        _ => 0,
    };
    let last_tag: Option<u8> = ui.data_mut(|d| d.get_temp(content_focus_id));
    if last_tag != Some(content_tag) {
        let kind = match content_tag {
            1 => Some(PanelKind::Channel),
            2 => Some(PanelKind::Track),
            _ => None,
        };
        if let Some(kind) = kind
            && !layout.focus_tab(kind)
        {
            other_layout.focus_tab(kind);
        }
        ui.data_mut(|d| d.insert_temp(content_focus_id, content_tag));
    }

    show_layout_inner(
        ui,
        rect,
        DockSide::Right,
        layout,
        other_layout,
        is_mix,
        profile,
        doc,
        settings,
        audio,
        event_browser_state,
        info_content,
        automation_drag_ghost,
        Some(t!("hint.panel.right_panel").as_ref()),
        hud,
        active_tool,
        surface,
        temp_kind,
        field_focus,
    )
}

/// 左栏渲染入口（旧 tuple wrapper，测试/工具兼容）。
#[allow(dead_code, clippy::too_many_arguments)]
pub fn show_left(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    layout: &mut RightPanelLayout,
    other_layout: &mut RightPanelLayout,
    is_mix: bool,
    profile: Profile,
    doc: Option<&mut Document>,
    settings: Option<&mut AudioSettings>,
    audio: Option<&yinhe_audio::CpalAudioHandle>,
    event_browser_state: &mut event_browser::EventBrowserState,
    info_content: &mut Option<InfoContent>,
    automation_drag_ghost: Option<(u32, f32)>,
) -> PanelShowOut {
    show_left_system(
        ui,
        rect,
        layout,
        other_layout,
        is_mix,
        profile,
        doc,
        settings,
        audio,
        event_browser_state,
        info_content,
        automation_drag_ghost,
        None,
        Tool::Select,
        PanelContainer::Left,
        None,
        None,
    )
    .into()
}

/// 左栏渲染（App 用：共享内容与任务承载）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_left_system(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    layout: &mut RightPanelLayout,
    other_layout: &mut RightPanelLayout,
    is_mix: bool,
    profile: Profile,
    doc: Option<&mut Document>,
    settings: Option<&mut AudioSettings>,
    audio: Option<&yinhe_audio::CpalAudioHandle>,
    event_browser_state: &mut event_browser::EventBrowserState,
    info_content: &mut Option<InfoContent>,
    automation_drag_ghost: Option<(u32, f32)>,
    hud: Option<&mut EditHudHost>,
    active_tool: Tool,
    surface: PanelContainer,
    temp_kind: Option<PanelKind>,
    field_focus: Option<crate::panel_catalog::FieldId>,
) -> PanelSystemOut {
    show_layout_inner(
        ui,
        rect,
        DockSide::Left,
        layout,
        other_layout,
        is_mix,
        profile,
        doc,
        settings,
        audio,
        event_browser_state,
        info_content,
        automation_drag_ghost,
        Some(t!("hint.panel.left_panel").as_ref()),
        hud,
        active_tool,
        surface,
        temp_kind,
        field_focus,
    )
}

fn scroll_sidebar_field(ui: &egui::Ui, field: crate::panel_catalog::FieldId) {
    if let Some(rect) = crate::panel_catalog::field_rect(ui.ctx(), field) {
        ui.scroll_to_rect(rect, Some(egui::Align::Center));
    }
}

/// 侧栏（左/右共用）实际内容渲染。
/// 点击鼓映射来源：聚焦对应轨的事件浏览器筛选并请求时间线跳转。
fn apply_drum_locate(
    loc: info_panel::DrumLocate,
    browser: &mut event_browser::EventBrowserState,
    jump: &mut Option<event_browser::JumpRequest>,
) {
    browser.selected_track = Some(loc.track);
    browser.filter.sysex = true;
    browser.filter.notes = false;
    browser.filter.automation = false;
    browser.filter.pc = false;
    browser.filter.text = false;
    browser.filter.tempo = false;
    browser.filter.time_sig = false;
    browser.filter.key_sig = false;
    browser.filter.markers = false;
    browser.filter.sysex_tick_min = Some(loc.tick);
    browser.filter.sysex_tick_max = Some(loc.tick);
    *jump = Some(event_browser::JumpRequest {
        tick: loc.tick,
        note: Some((loc.track, 0)),
    });
}

#[allow(clippy::too_many_arguments)]
fn show_layout_inner(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    side: DockSide,
    layout: &mut RightPanelLayout,
    other_layout: &mut RightPanelLayout,
    is_mix: bool,
    profile: Profile,
    mut doc: Option<&mut Document>,
    mut settings: Option<&mut AudioSettings>,
    audio: Option<&yinhe_audio::CpalAudioHandle>,
    event_browser_state: &mut event_browser::EventBrowserState,
    info_content: &mut Option<InfoContent>,
    automation_drag_ghost: Option<(u32, f32)>,
    region_hint: Option<&str>,
    mut hud: Option<&mut EditHudHost>,
    active_tool: Tool,
    surface: PanelContainer,
    temp_kind: Option<PanelKind>,
    field_focus: Option<crate::panel_catalog::FieldId>,
) -> PanelSystemOut {
    // 状态栏讲解行：悬停侧栏面板本身（控件提示由各控件以高优先级覆盖）
    if let Some(text) = region_hint
        && ui.input(|i| i.pointer.hover_pos().is_some_and(|p| rect.contains(p)))
    {
        crate::widgets::hint::set_region(ui.ctx(), text);
    }

    let content_rect = rect;
    let width_drag_ended = false;

    let mut port_changed = false;
    let mut routing_changed = false;
    // 通道属性面板的混音参数改动（单独推送，避免重建音频模型）。
    let mut mixer_changed = false;
    let mut mixer_before: Option<Box<yinhe_mixer::MixerParams>> = None;
    // 通道属性面板请求打开内置音源音色库配置窗口。
    let mut open_synth_config: Option<u8> = None;
    // 侧栏音色库面板改动了全局音色库：调用方需保存设置并在线同步。
    let mut soundfont_changed = false;
    // 图层拖动排序等音轨结构变化 → 需 drop 引擎重建（与 port_changed 同路径）。
    let mut structural_changed = false;
    let mut jump_request: Option<event_browser::JumpRequest> = None;
    let mut history_jump: Option<usize> = None;
    let mut automation_picker_req: Option<usize> = None;
    let mut dock_req: Option<DockContext> = None;
    let midi_only = !profile.has(Cap::MixerAutomation) && !profile.has(Cap::PluginInstrument);
    let mut requests: Vec<HudRequest> = Vec::new();
    let mut task_action = None;
    let mut task_audition_toggled = false;
    let mut precision_action = None;
    let mut precision_changed = false;
    let mut temp_pin = None;
    let mut temp_close = false;
    let mut field_focus_consumed = false;

    // 边距由 dock 按「标签卡 / 内容」分别施加：分割线因此能铺满整宽。
    let mut layout_changed = false;
    ui.painter().rect_filled(
        content_rect,
        0.0,
        crate::ui_kit::Tokens::active(ui.ctx()).palette.bg,
    );

    // 未固定侧栏临时页：渲染在侧栏顶部，提供固定/关闭入口；不改持久化布局。
    let mut dock_rect = content_rect;
    let temp_for_side = temp_kind.filter(|kind| {
        let expected = match side {
            DockSide::Left => PanelContainer::Left,
            DockSide::Right => PanelContainer::Right,
        };
        surface == expected && !layout.contains(*kind)
    });
    if let Some(kind) = temp_for_side {
        let header_h = 26.0;
        let total_h = content_rect.height();
        let temp_h = if total_h >= 220.0 {
            (total_h * 0.55).clamp(140.0, total_h - 80.0)
        } else {
            total_h
        };
        let temp_rect =
            egui::Rect::from_min_size(content_rect.min, egui::vec2(content_rect.width(), temp_h));
        let rest = egui::Rect::from_min_max(
            egui::pos2(content_rect.min.x, temp_rect.max.y + 2.0),
            content_rect.max,
        );
        if rest.height() > 40.0 {
            dock_rect = rest;
        }
        let mut temp_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(temp_rect)
                .id_salt(("sidebar_temp_page", side)),
        );
        temp_ui.set_clip_rect(temp_rect.intersect(ui.clip_rect()));
        temp_ui
            .painter()
            .rect_filled(temp_rect, 0.0, crate::theme::island_bg());
        let tokens = crate::ui_kit::Tokens::active(ui.ctx());
        let label_key = kind.label_key();
        let label = rust_i18n::t!(label_key).to_string();
        let mut pin_clicked = false;
        let mut close_clicked = false;
        temp_ui.allocate_ui_with_layout(
            egui::vec2(temp_rect.width(), header_h),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = tokens.px(2.0);
                ui.add_space(tokens.px(4.0));
                let g = crate::ui_kit::typography::layout_truncated(
                    ui.painter(),
                    &tokens,
                    crate::ui_kit::typography::TypeStyle::Label,
                    tokens.palette.text,
                    &label,
                    (ui.available_width() - tokens.px(56.0)).max(1.0),
                );
                let (text_rect, _) =
                    ui.allocate_exact_size(egui::vec2(g.size().x, header_h), egui::Sense::hover());
                ui.painter().galley(
                    egui::pos2(text_rect.min.x, text_rect.center().y - g.size().y * 0.5),
                    g,
                    tokens.palette.text,
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let close_label = rust_i18n::t!("common.close").to_string();
                    if crate::ui_kit::controls::icon_button_sized(
                        ui,
                        &tokens,
                        egui_material_icons::icons::ICON_CLOSE,
                        &close_label,
                        false,
                        true,
                        22.0,
                    )
                    .clicked()
                    {
                        close_clicked = true;
                    }
                    let pin_label = rust_i18n::t!("panel.menu.pin_current_group").to_string();
                    if crate::ui_kit::controls::icon_button_sized(
                        ui,
                        &tokens,
                        egui_material_icons::icons::ICON_KEEP,
                        &pin_label,
                        false,
                        true,
                        22.0,
                    )
                    .clicked()
                    {
                        pin_clicked = true;
                    }
                });
            },
        );
        if pin_clicked {
            temp_pin = Some(kind);
        }
        if close_clicked {
            temp_close = true;
        }
        let body_h = (temp_rect.height() - header_h - 2.0).max(1.0);
        egui::ScrollArea::vertical()
            .id_salt(("sidebar_temp_scroll", side))
            .max_height(body_h)
            .auto_shrink([false, false])
            .show(&mut temp_ui, |ui| {
                ui.set_width((temp_rect.width() - tokens.px(16.0)).max(1.0));
                if let (Some(doc), Some(host)) = (doc.as_deref_mut(), hud.as_deref_mut()) {
                    let out = crate::edit_hud::show_sidebar_panel(
                        ui,
                        kind,
                        doc,
                        active_tool,
                        host,
                        surface,
                    );
                    if let Some(field) = field_focus
                        && field.panel() == kind
                    {
                        scroll_sidebar_field(ui, field);
                        field_focus_consumed = true;
                    }
                    port_changed |= out.doc_changed;
                    requests.extend(out.requests);
                    if out.task_action.is_some() {
                        task_action = out.task_action;
                    }
                    task_audition_toggled |= out.task_audition_toggled;
                    if out.precision_action.is_some() {
                        precision_action = out.precision_action;
                    }
                    precision_changed |= out.precision_changed;
                } else {
                    crate::widgets::hint::empty_hint(
                        ui,
                        rust_i18n::t!("common.no_document").as_ref(),
                    );
                }
            });
    }

    let per_track_supported = audio.is_some();
    let doc_ref = &mut doc;
    let hud_pinned: Vec<PanelKind> = settings
        .as_deref()
        .map(|s| {
            s.layout
                .edit_hud
                .groups
                .columns
                .iter()
                .flat_map(|c| c.tabs.iter().copied())
                .collect()
        })
        .unwrap_or_default();
    let protected_tab = hud
        .as_deref()
        .and_then(crate::edit_hud::active_task_panel_kind);
    let dock_outcome = dock::show_with_hud(
        ui,
        dock_rect,
        side,
        layout,
        other_layout,
        profile,
        &hud_pinned,
        protected_tab,
        |ui, kind, _content| {
            // 右栏所有面板统一紧凑高度（20）：输入框/下拉/按钮/列表行。
            crate::ui_kit::control::compact_scope(ui, |ui| match kind {
                PanelKind::Track => {
                    egui::ScrollArea::vertical()
                        .id_salt("rpanel_track_scroll")
                        .auto_shrink([false; 2])
                        .show(ui, |ui| {
                            let track_out = info_panel::show_track(
                                ui,
                                doc_ref.as_deref_mut(),
                                info_content,
                                automation_drag_ghost,
                                profile,
                            );
                            port_changed |= track_out.port_changed;
                            routing_changed |= track_out.routing_changed;
                        });
                }
                PanelKind::Channel => {
                    if profile == Profile::BlackMidi {
                        // 黑乐谱工作区：同一标签改为 MIDI 源通道面板，原单通道
                        // 属性里的混音/插件分组本就不在黑乐谱开放。
                        let out = info_panel::show_channels(ui, doc_ref.as_deref_mut());
                        port_changed |= out.model_changed;
                        if out.open_synth_config.is_some() {
                            open_synth_config = out.open_synth_config;
                        }
                        if let Some(loc) = out.locate {
                            apply_drum_locate(loc, event_browser_state, &mut jump_request);
                        }
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt("rpanel_channel_scroll")
                            .auto_shrink([false; 2])
                            .show(ui, |ui| {
                                let out = info_panel::show_channel(
                                    ui,
                                    doc_ref.as_deref_mut(),
                                    info_content,
                                    per_track_supported,
                                    profile,
                                );
                                port_changed |= out.model_changed;
                                mixer_changed |= out.mixer_changed;
                                if mixer_before.is_none() {
                                    mixer_before = out.mixer_before;
                                }
                                open_synth_config = out.open_synth_config;
                                if let Some(loc) = out.locate {
                                    apply_drum_locate(loc, event_browser_state, &mut jump_request);
                                }
                            });
                    }
                }
                // Batch 已迁为独立弹窗；ProjectTree 已移除（旧布局由 ensure_all 清理）。
                PanelKind::Batch | PanelKind::ProjectTree => {}
                PanelKind::EventBrowser => {
                    jump_request =
                        event_browser::show_events(ui, doc_ref.as_deref_mut(), event_browser_state);
                }
                PanelKind::Layers => {
                    if let Some(doc) = doc_ref.as_deref_mut() {
                        let out = info_panel::show_layers(
                            ui,
                            doc,
                            is_mix,
                            audio,
                            info_content,
                            midi_only,
                        );
                        structural_changed |= out.changed;
                        if out.automation_picker_req.is_some() {
                            automation_picker_req = out.automation_picker_req;
                        }
                        if out.dock_req.is_some() {
                            dock_req = out.dock_req;
                        }
                    }
                }
                PanelKind::Soundfont => {
                    if let Some(settings) = settings.as_deref_mut() {
                        soundfont_changed |= soundfont::show(ui, settings);
                    } else {
                        crate::widgets::hint::empty_hint(ui, t!("common.no_document").as_ref());
                    }
                }
                PanelKind::History => {
                    if let Some(doc) = doc_ref.as_deref_mut() {
                        history_jump = info_panel::show_history(ui, doc);
                    }
                }
                PanelKind::Summary => {
                    egui::ScrollArea::vertical()
                        .id_salt("rpanel_summary_scroll")
                        .auto_shrink([false; 2])
                        .show(ui, |ui| {
                            if let Some(doc) = doc_ref.as_deref_mut() {
                                info_panel::show_summary(ui, doc);
                            }
                        });
                }
                PanelKind::Song => {
                    egui::ScrollArea::vertical()
                        .id_salt("rpanel_song_scroll")
                        .auto_shrink([false; 2])
                        .show(ui, |ui| {
                            event_browser::show_song(ui, doc_ref.as_deref());
                        });
                }
                PanelKind::Selection => {
                    egui::ScrollArea::vertical()
                        .id_salt("rpanel_selection_scroll")
                        .auto_shrink([false; 2])
                        .show(ui, |ui| {
                            if let Some(doc) = doc_ref.as_deref_mut() {
                                port_changed |= info_panel::show_selection_info(ui, doc);
                            }
                        });
                }
                PanelKind::Smart
                | PanelKind::Notes
                | PanelKind::Mirinae
                | PanelKind::Humanize
                | PanelKind::RiffTask
                | PanelKind::WarpTask
                | PanelKind::QuantizeTask
                | PanelKind::SplitTask => {
                    if let (Some(doc), Some(host)) = (doc_ref.as_deref_mut(), hud.as_deref_mut()) {
                        let out = egui::ScrollArea::vertical()
                            .id_salt(("sidebar_shared_scroll", kind))
                            .auto_shrink([false; 2])
                            .show(ui, |ui| {
                                let out = crate::edit_hud::show_sidebar_panel(
                                    ui,
                                    kind,
                                    doc,
                                    active_tool,
                                    host,
                                    surface,
                                );
                                if let Some(field) = field_focus
                                    && field.panel() == kind
                                {
                                    scroll_sidebar_field(ui, field);
                                    field_focus_consumed = true;
                                }
                                out
                            })
                            .inner;
                        port_changed |= out.doc_changed;
                        requests.extend(out.requests);
                        if out.task_action.is_some() {
                            task_action = out.task_action;
                        }
                        task_audition_toggled |= out.task_audition_toggled;
                        if out.precision_action.is_some() {
                            precision_action = out.precision_action;
                        }
                        precision_changed |= out.precision_changed;
                    } else if doc_ref.is_none() {
                        crate::widgets::hint::empty_hint(ui, t!("common.no_document").as_ref());
                    } else {
                        crate::widgets::hint::empty_hint(ui, t!("common.none").as_ref());
                    }
                }
                PanelKind::Unknown => {}
            });
            let _ = audio;
        },
    );
    layout_changed |= dock_outcome.changed;
    let mut save_hud_prefs = false;
    for request in dock_outcome.requests {
        match request {
            dock::DockRequest::PinHud(kind) => {
                if let Some(s) = settings.as_deref_mut()
                    && !s.layout.edit_hud.groups.contains(kind)
                {
                    s.layout.edit_hud.groups.add_tab(kind, 0);
                    save_hud_prefs = true;
                    layout_changed = true;
                }
            }
            dock::DockRequest::UnpinHud(kind) => {
                if protected_tab == Some(kind) {
                    continue;
                }
                if let Some(s) = settings.as_deref_mut()
                    && s.layout.edit_hud.groups.remove_tab(kind)
                {
                    save_hud_prefs = true;
                    layout_changed = true;
                }
            }
            dock::DockRequest::Customize(source) => {
                if let Some(s) = settings.as_deref_mut() {
                    let target = match source {
                        Some(dock::DockSide::Left) => {
                            yinhe_editor_core::audio_settings::ui_session::PanelContainer::Left
                        }
                        Some(dock::DockSide::Right) | None => {
                            yinhe_editor_core::audio_settings::ui_session::PanelContainer::Right
                        }
                    };
                    crate::panel_customize::open(s, target);
                }
            }
        }
    }
    if save_hud_prefs && let Some(s) = settings {
        s.save();
    }

    PanelSystemOut {
        changed: port_changed || structural_changed,
        jump_request,
        history_jump,
        layout_changed: width_drag_ended || layout_changed,
        mixer_changed,
        routing_changed,
        mixer_before,
        open_synth_config,
        soundfont_changed,
        automation_picker_req,
        dock_req,
        requests,
        task_action,
        task_audition_toggled,
        precision_action,
        precision_changed,
        temp_pin,
        temp_close,
        field_focus_consumed,
    }
}
