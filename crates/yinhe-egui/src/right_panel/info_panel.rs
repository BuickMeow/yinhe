//! 右侧 Info 面板入口（多栏停靠内容源）。
//!
//! 由右栏多栏布局按选项卡类型分发：
//! - `Track` → [`show_track`]：自动化锚点信息优先，否则音轨属性。
//! - `Batch` → [`show_batch`]：选框批量改值/变速/翻转。
//! - `Layers` → [`show_layers`]：每轨的选中 / 可见 / 锁定。
//! - `History` → [`show_history`]：撤销/重做栈标签。
//! - `Summary` → [`show_summary`]：当前选中轨的音轨统计。
//! - `Selection` → [`show_selection_info`]：选框统计。
//!
//! 工程设置只在独立浮窗（见 `dialogs::prop_panels`）。

mod anchor;
mod channel;
mod channels;
mod history;
mod layers;
mod layers_groups;
mod layers_mix;
pub(crate) mod selection;
mod summary;
mod track;

use eframe::egui;

use rust_i18n::t;
use yinhe_editor_core::document::Document;
use yinhe_editor_core::profile::Profile;
use yinhe_types::{AutomationEvent, AutomationTarget};

use super::InfoContent;

// re-export：arrange.rs 通过 `crate::right_panel::info_panel::send_skip_tracks` 调用
pub(crate) use track::send_skip_tracks;
// 右键锚点 popup 复用锚点字段编辑的 undo guard / Move 构造。
pub(crate) use anchor::{LaneUndoGuard, lane_guard, move_anchor_edit};

/// 「音轨属性」选项卡。返回本帧的改动结果。
///
/// 自动化锚点信息优先于音轨属性。
pub(crate) fn show_track(
    ui: &mut egui::Ui,
    doc: Option<&mut Document>,
    info_content: &mut Option<InfoContent>,
    automation_drag_ghost: Option<(u32, f32)>,
    profile: Profile,
) -> track::TrackInfoOut {
    let Some(doc) = doc else {
        crate::widgets::hint::empty_hint(ui, t!("common.no_document").as_ref());
        return track::TrackInfoOut::default();
    };
    render_track(ui, doc, info_content, automation_drag_ghost, profile)
}

fn render_track(
    ui: &mut egui::Ui,
    doc: &mut Document,
    info_content: &mut Option<InfoContent>,
    automation_drag_ghost: Option<(u32, f32)>,
    profile: Profile,
) -> track::TrackInfoOut {
    match info_content.clone() {
        Some(InfoContent::Anchor {
            track_idx,
            lane_idx,
            event_idx,
            target,
            node,
        }) => {
            let lane_events: Option<&[AutomationEvent]> = if let Some(node) = node {
                doc.mixer
                    .node(node)
                    .and_then(|n| {
                        n.automation
                            .iter()
                            .find(|l| l.target == target)
                            .or_else(|| n.automation.get(lane_idx))
                    })
                    .map(|l| l.events.as_slice())
            } else if matches!(target, AutomationTarget::Tempo) {
                Some(&doc.data.model.conductor.tempo.events)
            } else {
                doc.data
                    .model
                    .tracks
                    .get(track_idx as usize)
                    .and_then(|t| t.automation_lanes.get(lane_idx))
                    .map(|l| l.events.as_slice())
            };
            let live_event = lane_events.and_then(|events| events.get(event_idx));
            if let Some(evt) = live_event {
                let (live_tick, live_value) =
                    automation_drag_ghost.unwrap_or((evt.tick, evt.value));
                anchor::show_anchor_info(
                    ui,
                    doc,
                    track_idx,
                    lane_idx,
                    event_idx,
                    live_tick,
                    live_value,
                    evt.shape,
                    &target,
                    node,
                    info_content,
                );
            } else {
                *info_content = None;
            }
            track::TrackInfoOut::default()
        }
        // 通道焦点不影响「音轨属性」选项卡：它仍显示当前选中轨。
        Some(InfoContent::Track) | Some(InfoContent::Channel(_)) | None => {
            track::show_track_info(ui, doc, profile)
        }
    }
}

/// 「通道属性」选项卡。返回本帧通道级改动。
pub(crate) fn show_channel(
    ui: &mut egui::Ui,
    doc: Option<&mut Document>,
    info_content: &mut Option<InfoContent>,
    per_track_supported: bool,
    profile: Profile,
) -> channel::ChannelInfoOut {
    let Some(doc) = doc else {
        crate::widgets::hint::empty_hint(ui, t!("common.no_document").as_ref());
        return channel::ChannelInfoOut::default();
    };
    channel::show_channel_info(ui, doc, info_content, per_track_supported, profile)
}

/// 「通道」面板（黑乐谱工作区）：按 MIDI 源通道一页批量配置默认乐器与鼓。
pub(crate) fn show_channels(
    ui: &mut egui::Ui,
    doc: Option<&mut Document>,
) -> channels::ChannelsOut {
    let Some(doc) = doc else {
        crate::widgets::hint::empty_hint(ui, t!("common.no_document").as_ref());
        return channels::ChannelsOut::default();
    };
    channels::show(ui, doc)
}

/// 图层面板单帧输出：是否需要刷新音频，以及需要转交 App 的弹窗/设备链请求。
#[derive(Default)]
pub(crate) struct LayersOutcome {
    pub changed: bool,
    pub automation_picker_req: Option<usize>,
    pub dock_req: Option<crate::chrome::device_chain::DockContext>,
}

/// 「图层」选项卡。`is_mix` 时显示 MIX 通道级图层（MIX 图层面板），
/// 否则显示轨道级图层。
pub(crate) fn show_layers(
    ui: &mut egui::Ui,
    doc: &mut Document,
    is_mix: bool,
    audio: Option<&yinhe_audio::CpalAudioHandle>,
    info_content: &mut Option<InfoContent>,
    midi_only: bool,
) -> LayersOutcome {
    if is_mix {
        let _ = (audio, info_content, midi_only);
        LayersOutcome {
            changed: layers_mix::show(ui, doc),
            ..Default::default()
        }
    } else {
        layers::show(ui, doc, audio, info_content, midi_only)
    }
}

/// 「历史记录」选项卡。返回被点击行的目标撤销栈长度。
pub(crate) fn show_history(ui: &mut egui::Ui, doc: &mut Document) -> Option<usize> {
    history::show(ui, doc)
}

/// 「音轨统计」选项卡。
pub(crate) fn show_summary(ui: &mut egui::Ui, doc: &mut Document) {
    summary::show_summary_panel(ui, doc);
}

/// 「选框统计」选项卡：选框位置/数量/跨度等只读信息。
pub(crate) fn show_selection_info(ui: &mut egui::Ui, doc: &Document) {
    selection::show_info(ui, doc);
}

/// 「批处理」选项卡：对选框批量改值（力度/键位/…）、变速、翻转。
pub(crate) fn show_batch(ui: &mut egui::Ui, doc: &mut Document) {
    selection::show_batch(ui, doc);
}
