pub mod automation_undo;
pub mod dock;
pub mod event_browser;
pub mod info_panel;
pub(crate) mod panel_ui;
#[cfg(test)]
mod panel_ui_tests;
pub(crate) mod soundfont;
#[cfg(test)]
mod track_recovery_tests;

use eframe::egui;
use rust_i18n::t;

use yinhe_editor_core::audio_settings::AudioSettings;
use yinhe_editor_core::document::Document;
use yinhe_editor_core::profile::{Cap, Profile};
use yinhe_editor_core::right_panel_layout::{PanelKind, RightPanelLayout};

use self::dock::DockSide;
use yinhe_types::AutomationTarget;

/// 兼容旧接口：哪一类内容需要展示（用于右键/快捷键定位到对应选项卡）。
/// 新的多栏布局里，它映射到 `PanelKind` 并 focus 对应标签。
#[derive(PartialEq, Clone, Copy)]
pub enum RightTab {
    Info,
}

/// 工程设置独立窗口的打开状态（浮动 viewport，保留为独立窗口）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FloatPanel {
    /// 工程设置浮窗（唯一入口）。
    ProjectSettings,
}

/// 信息面板中展示的内容类型（多合一设计）。
#[derive(Clone, Debug)]
pub enum InfoContent {
    /// 选中的自动化锚点，通过 event_idx 在 lane.events 中的索引定位。
    /// value/tick/shape 从模型实时读取，锚点移动/undo 后索引仍能跟踪。
    Anchor {
        track_idx: u16,
        lane_idx: usize,
        event_idx: usize,
        target: AutomationTarget,
        /// Some = lane 属于 MixerNode.automation（LC / Master）。
        node: Option<yinhe_types::ChannelId>,
    },
    /// 选中的音轨（由 doc.edit.track_selected 决定哪些音轨）
    Track,
    /// 选中的混音通道（MIX 通道 AR / 通道条点击）。
    Channel(yinhe_types::ChannelId),
}

/// 面板区低优先级讲解：仅当指针悬停在该面板可见区域（`clip_rect`）时写入。
///
/// 多栏停靠下每个子面板都会渲染并调用本函数；若无条件写入，后渲染的栏会
/// 覆盖掉指针真正所在栏的提示。用 clip 判定保证只有指针所在面板生效。
pub(crate) fn region_hint(ui: &egui::Ui, text: impl Into<String>) {
    let hovered = ui
        .input(|i| i.pointer.hover_pos())
        .is_some_and(|p| ui.clip_rect().contains(p));
    if hovered {
        crate::widgets::hint::set_region(ui.ctx(), text);
    }
}

/// 侧栏面板一帧的返回值：结构变化、跳转请求、历史跳转、宽度变化、
/// 混音改动、路由改动、改动前混音快照、请求打开内置音源配置。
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
    Option<crate::chrome::device_chain::DockContext>,
);

/// Render the right panel (if a tab is active).
///
/// `rect` 是属性栏岛的矩形；岛间 gap 的拖拽由 App::show_panels_and_overlays 处理。  Returns `true` if the audio engine
/// needs to be reloaded (soundfont config changed), plus whether the width
/// drag just ended this frame (layout settings persist trigger).
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub fn show(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    right_panel_width: &mut f32,
    right_tab: &mut Option<RightTab>,
    layout: &mut RightPanelLayout,
    // 对侧（左栏）布局：同一组件池，标签可跨左右侧栏拖动。
    other_layout: &mut RightPanelLayout,
    // MIX 视图：图层选项卡显示通道级图层（MIX 图层）。
    is_mix: bool,
    profile: Profile,
    doc: Option<&mut Document>,
    settings: Option<&mut AudioSettings>,
    audio: Option<&yinhe_audio::CpalAudioHandle>,
    event_browser_state: &mut event_browser::EventBrowserState,
    info_content: &mut Option<InfoContent>,
    automation_drag_ghost: Option<(u32, f32)>,
) -> PanelShowOut {
    let _ = right_panel_width;
    let Some(tab) = *right_tab else {
        return (
            false, None, None, false, false, false, None, None, false, None, None,
        );
    };
    // 旧入口（右键/快捷键 focus Info/EventBrowser）→ 仅在切换的那一帧定位选项卡，
    // 避免每帧重置用户手动选择的选项卡。
    let focus_id = ui.scope_id().with("rpanel_focus_hint");
    let last: Option<RightTab> = ui.data_mut(|d| d.get_temp(focus_id));
    if last != Some(tab) {
        // MIX 语境下「属性」默认指向通道属性，其它视图指向音轨属性；
        // 侧栏共用组件池，目标面板可能在左栏。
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

    // 通道/音轨焦点切换：点击 MIX 通道行时自动切到「通道属性」，
    // 点击轨道行时切回「音轨属性」。只在判别式变化的那一帧 focus。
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

    show_layout(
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
    )
}

/// 左栏渲染入口：与右栏共用同一套停靠/内容渲染，只是默认标签不同且不做焦点跳转。
#[allow(clippy::too_many_arguments)]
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
    show_layout(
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
    )
}

/// 侧栏（左/右共用）实际内容渲染。
#[allow(clippy::too_many_arguments)]
fn show_layout(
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
) -> PanelShowOut {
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
    let mut dock_req: Option<crate::chrome::device_chain::DockContext> = None;
    let midi_only = !profile.has(Cap::MixerAutomation) && !profile.has(Cap::PluginInstrument);

    // 边距由 dock 按「标签卡 / 内容」分别施加：分割线因此能铺满整宽。
    let mut layout_changed = false;
    ui.painter().rect_filled(
        content_rect,
        0.0,
        crate::ui_kit::Tokens::active(ui.ctx()).palette.bg_elevated,
    );

    let per_track_supported = audio.is_some();
    let doc_ref = &mut doc;
    layout_changed |= dock::show(
        ui,
        content_rect,
        side,
        layout,
        other_layout,
        profile,
        |ui, kind, _content| {
            // 右栏所有面板统一紧凑高度（20）：输入框/下拉/按钮/列表行。
            crate::widgets::control::compact_scope(ui, |ui| match kind {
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
                            if let Some(doc) = doc_ref.as_deref() {
                                info_panel::show_selection_info(ui, doc);
                            }
                        });
                }
            });
            let _ = audio;
        },
    );

    (
        port_changed || structural_changed,
        jump_request,
        history_jump,
        width_drag_ended || layout_changed,
        mixer_changed,
        routing_changed,
        mixer_before,
        open_synth_config,
        soundfont_changed,
        automation_picker_req,
        dock_req,
    )
}
