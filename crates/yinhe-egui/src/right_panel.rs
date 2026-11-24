pub mod automation_undo;
pub mod dock;
pub mod event_browser;
pub mod info_panel;

use eframe::egui;
use rust_i18n::t;

use yinhe_editor_core::audio_settings::LayoutSettings;
use yinhe_editor_core::document::Document;
use yinhe_editor_core::profile::Profile;
use yinhe_editor_core::right_panel_layout::{PanelKind, RightPanelLayout};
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

/// Render the right panel (if a tab is active).
///
/// `rect` is the full area reserved for the right panel, including a 4px
/// split-handle strip at its left edge.  Returns `true` if the audio engine
/// needs to be reloaded (soundfont config changed), plus whether the width
/// drag just ended this frame (layout settings persist trigger).
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub fn show(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    right_panel_width: &mut f32,
    right_tab: &mut Option<RightTab>,
    layout: &mut RightPanelLayout,
    // MIX 视图：图层选项卡显示通道级图层（MIX 图层）。
    is_mix: bool,
    profile: Profile,
    mut doc: Option<&mut Document>,
    audio: Option<&yinhe_audio::CpalAudioHandle>,
    event_browser_state: &mut event_browser::EventBrowserState,
    info_content: &mut Option<InfoContent>,
    automation_drag_ghost: Option<(u32, f32)>,
) -> (
    bool,
    Option<event_browser::JumpRequest>,
    Option<usize>,
    bool,
    bool,
    bool,
    Option<u8>,
) {
    let Some(tab) = *right_tab else {
        return (false, None, None, false, false, false, None);
    };
    // 旧入口（右键/快捷键 focus Info/EventBrowser）→ 仅在切换的那一帧定位选项卡，
    // 避免每帧重置用户手动选择的选项卡。
    let focus_id = ui.scope_id().with("rpanel_focus_hint");
    let last: Option<RightTab> = ui.data_mut(|d| d.get_temp(focus_id));
    if last != Some(tab) {
        match tab {
            // MIX 语境下「属性」默认指向通道属性，其它视图指向音轨属性。
            RightTab::Info => layout.focus_tab(if is_mix {
                PanelKind::Channel
            } else {
                PanelKind::Track
            }),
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
        match content_tag {
            1 => layout.focus_tab(PanelKind::Channel),
            2 => layout.focus_tab(PanelKind::Track),
            _ => {}
        }
        ui.data_mut(|d| d.insert_temp(content_focus_id, content_tag));
    }

    // 状态栏讲解行：悬停右栏面板本身（控件提示由各控件以高优先级覆盖）
    if ui.input(|i| i.pointer.hover_pos().is_some_and(|p| rect.contains(p))) {
        crate::widgets::hint::set_region(ui.ctx(), t!("hint.panel.right_panel"));
    }

    let theme = crate::theme::RIGHT_PANEL_MIN_WIDTH;
    // 宽度 clamp 由 App::right_panel_total_width 在布局时统一处理；这里只算拖拽上限。
    // 基准取窗口宽（不能取 ui.available：右栏占位 Panel 已扣掉右栏宽度）。
    let max_w = (ui.ctx().viewport_rect().width() - 60.0).max(theme + 4.0);

    // ── Split handle (SPLIT_HANDLE_W at the left edge) ──
    let handle_rect = egui::Rect::from_min_max(
        egui::pos2(rect.min.x, rect.min.y),
        egui::pos2(rect.min.x + crate::theme::SPLIT_HANDLE_W, rect.max.y),
    );
    let resp = crate::widgets::split_handle::vertical(ui, "__right_split__", handle_rect);
    crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.panel.right_split"));
    let width_drag_ended = resp.drag_stopped() || resp.double_clicked();
    if resp.dragged() {
        // Handle is at the left edge of a right-aligned panel.
        // Dragging right → panel narrows (width decreases).
        *right_panel_width = (*right_panel_width - resp.drag_delta().x)
            .clamp(theme, max_w - crate::theme::SPLIT_HANDLE_W);
    }
    if resp.double_clicked() {
        // 双击分割线 → 还原右侧栏默认宽度
        *right_panel_width = LayoutSettings::default().right_panel_width;
    }

    // ── Panel content area: full width after the split handle ──
    let content_rect = egui::Rect::from_min_max(
        egui::pos2(rect.min.x + crate::theme::SPLIT_HANDLE_W, rect.min.y),
        egui::pos2(rect.max.x, rect.max.y),
    );

    let mut port_changed = false;
    let mut routing_changed = false;
    // 通道属性面板的混音参数改动（单独推送，避免重建音频模型）。
    let mut mixer_changed = false;
    // 通道属性面板请求打开内置音源音色库配置窗口。
    let mut open_synth_config: Option<u8> = None;
    // 图层拖动排序等音轨结构变化 → 需 drop 引擎重建（与 port_changed 同路径）。
    let mut structural_changed = false;
    let mut jump_request: Option<event_browser::JumpRequest> = None;
    let mut history_jump: Option<usize> = None;

    // 边距由 dock 按「标签卡 / 内容」分别施加：分割线因此能铺满整宽。
    let mut layout_changed = false;
    ui.painter()
        .rect_filled(content_rect, 0.0, crate::theme::app_bg());

    let per_track_supported = audio.is_some();
    let doc_ref = &mut doc;
    layout_changed |= dock::show(ui, content_rect, layout, |ui, kind, _content| {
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
                        );
                        port_changed |= track_out.port_changed;
                        routing_changed |= track_out.routing_changed;
                    });
            }
            PanelKind::Channel => {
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
                        open_synth_config = out.open_synth_config;
                    });
            }
            PanelKind::Batch => {
                egui::ScrollArea::vertical()
                    .id_salt("rpanel_batch_scroll")
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        if let Some(doc) = doc_ref.as_deref_mut() {
                            info_panel::show_batch(ui, doc);
                        }
                    });
            }
            PanelKind::ProjectTree => {
                event_browser::show_tree(
                    ui,
                    doc_ref.as_deref_mut(),
                    event_browser_state,
                    !profile.has(yinhe_editor_core::profile::Cap::MixerAutomation)
                        && !profile.has(yinhe_editor_core::profile::Cap::PluginInstrument),
                );
            }
            PanelKind::EventBrowser => {
                jump_request =
                    event_browser::show_events(ui, doc_ref.as_deref_mut(), event_browser_state);
            }
            PanelKind::Layers => {
                if let Some(doc) = doc_ref.as_deref_mut() {
                    structural_changed |= info_panel::show_layers(ui, doc, is_mix);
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
    });

    (
        port_changed || structural_changed,
        jump_request,
        history_jump,
        width_drag_ended || layout_changed,
        mixer_changed,
        routing_changed,
        open_synth_config,
    )
}
