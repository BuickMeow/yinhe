//! 音轨右键菜单的共享构建（AR 轨道面板与右侧图层共用）。

use std::collections::HashSet;
use std::sync::Arc;

use eframe::egui;
use rust_i18n::t;
use yinhe_core::TrackInfo;

use super::TrackAction;
use yinhe_editor_core::shortcuts;

pub(crate) enum TrackMenuChoice {
    Action(TrackAction),
    Rename,
}

fn push_track_item(
    menu: &mut crate::widgets::context_menu::Menu<TrackMenuChoice>,
    label: &str,
    id: &'static str,
    choice: TrackMenuChoice,
) {
    menu.item(crate::widgets::context_menu::MenuItem::new(label, choice).action_id(id));
}

/// 构建并显示音轨右键菜单，返回本帧点击的命令。
///
/// `idx` 是 `track_info` / `tracks` 下标；`sub` 为 AM 子行下标（None = 主行）；
/// `tempo_lane` 为 Master 的 Tempo 自动化子行。
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_track_context_menu(
    _ui: &mut egui::Ui,
    resp: &egui::Response,
    idx: usize,
    sub: Option<usize>,
    tempo_lane: bool,
    track_info: &[TrackInfo],
    tracks: &[Arc<yinhe_core::TrackData>],
    track_selected: &HashSet<u16>,
    conductor_track_idx: Option<u16>,
    num_tracks: usize,
    midi_only: bool,
) -> Option<TrackMenuChoice> {
    let track_idx = track_info.get(idx).map(|t| t.index).unwrap_or(0);
    let is_conductor = conductor_track_idx == Some(track_idx);
    let track_kind = tracks.get(idx).map(|t| t.kind);
    let is_folder = track_kind == Some(yinhe_core::TrackKind::Folder);
    let folder_blocks_reorder = tracks
        .iter()
        .any(|t| t.kind == yinhe_core::TrackKind::Folder);
    let group_indices = if !is_conductor && !is_folder && !track_selected.is_empty() {
        let mut indices: Vec<usize> = track_selected.iter().map(|&t| t as usize).collect();
        if !indices.contains(&idx) {
            indices.push(idx);
        }
        indices.sort_unstable();
        indices.dedup();
        Some(indices)
    } else {
        None
    };

    crate::widgets::context_menu::show_for_response(resp, || {
        use crate::widgets::context_menu::Menu;
        let mut menu = Menu::new();
        if !is_conductor {
            push_track_item(
                &mut menu,
                t!("arrange.rename_track").as_ref(),
                shortcuts::ACTION_TRACK_RENAME,
                TrackMenuChoice::Rename,
            );
        }
        push_track_item(
            &mut menu,
            t!("arrange.track_properties").as_ref(),
            shortcuts::ACTION_TRACK_PROPERTIES,
            TrackMenuChoice::Action(TrackAction::ShowProperties { idx }),
        );
        // 设备链是 DAW 专属；黑乐谱没有混音/插件设备链入口。
        if is_conductor && !midi_only {
            push_track_item(
                &mut menu,
                t!("arrange.open_device_chain").as_ref(),
                "",
                TrackMenuChoice::Action(TrackAction::OpenMasterDock),
            );
        }
        if is_folder {
            push_track_item(
                &mut menu,
                t!("arrange.ungroup_folder").as_ref(),
                "",
                TrackMenuChoice::Action(TrackAction::UngroupTrack { idx }),
            );
        } else if let Some(indices) = &group_indices {
            push_track_item(
                &mut menu,
                t!("arrange.group_tracks").as_ref(),
                shortcuts::ACTION_TRACK_GROUP,
                TrackMenuChoice::Action(TrackAction::GroupTracks {
                    indices: indices.clone(),
                }),
            );
        }
        menu.separator();

        if tempo_lane {
            push_track_item(
                &mut menu,
                t!("arrange.delete_automation").as_ref(),
                shortcuts::ACTION_DELETE_AUTOMATION,
                TrackMenuChoice::Action(TrackAction::DeleteTempoAutomation),
            );
            return menu;
        }
        if let Some(lane_idx) = sub {
            push_track_item(
                &mut menu,
                t!("arrange.delete_automation").as_ref(),
                shortcuts::ACTION_DELETE_AUTOMATION,
                TrackMenuChoice::Action(TrackAction::DeleteAutomation { idx, lane_idx }),
            );
            return menu;
        }

        if !is_conductor && !is_folder {
            push_track_item(
                &mut menu,
                t!("arrange.add_below").as_ref(),
                shortcuts::ACTION_TRACK_ADD_BELOW,
                TrackMenuChoice::Action(TrackAction::AddTrack {
                    after_idx: Some(idx),
                }),
            );
            push_track_item(
                &mut menu,
                t!("arrange.add_above").as_ref(),
                shortcuts::ACTION_TRACK_ADD_ABOVE,
                TrackMenuChoice::Action(TrackAction::AddTrack {
                    after_idx: Some(idx.saturating_sub(1)),
                }),
            );
            menu.separator();
            if !folder_blocks_reorder && idx > 0 && conductor_track_idx != Some((idx - 1) as u16) {
                push_track_item(
                    &mut menu,
                    t!("arrange.move_up").as_ref(),
                    shortcuts::ACTION_TRACK_MOVE_UP,
                    TrackMenuChoice::Action(TrackAction::MoveUp { idx }),
                );
            }
            if !folder_blocks_reorder && idx < num_tracks.saturating_sub(1) {
                push_track_item(
                    &mut menu,
                    t!("arrange.move_down").as_ref(),
                    shortcuts::ACTION_TRACK_MOVE_DOWN,
                    TrackMenuChoice::Action(TrackAction::MoveDown { idx }),
                );
            }
            if !folder_blocks_reorder {
                menu.separator();
            }
            push_track_item(
                &mut menu,
                t!("arrange.delete_track").as_ref(),
                shortcuts::ACTION_TRACK_DELETE,
                TrackMenuChoice::Action(TrackAction::RemoveTrack { idx }),
            );
            menu.separator();
            // 「添加自动化」：自动化属于设备（XSynth / 插件），不属于音轨。
            push_track_item(
                &mut menu,
                t!("arrange.add_automation").as_ref(),
                shortcuts::ACTION_ADD_AUTOMATION,
                TrackMenuChoice::Action(TrackAction::OpenAutomationPicker { idx }),
            );
        } else {
            if is_conductor {
                push_track_item(
                    &mut menu,
                    t!("arrange.add_automation").as_ref(),
                    shortcuts::ACTION_ADD_AUTOMATION,
                    TrackMenuChoice::Action(TrackAction::OpenAutomationPicker { idx }),
                );
            }
            push_track_item(
                &mut menu,
                t!("arrange.add_below").as_ref(),
                shortcuts::ACTION_TRACK_ADD_BELOW,
                TrackMenuChoice::Action(TrackAction::AddTrack {
                    after_idx: Some(idx),
                }),
            );
        }
        menu
    })
}
