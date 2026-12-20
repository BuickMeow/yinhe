//! 插件参数自动化的 GUI 录制。
//!
//! 插件原生 GUI（VST3 `performEdit`）改参 → 每帧从乐器机架取出归一化值，
//! 写入该参数**已存在的** AM lane（光标位置）；插件没有 lane 时不写
//!（避免用户只想临时调音色却被记录）。
//!
//! 一次 GUI 拖动（`beginEdit`/`endEdit` 界定）合并为一条 undo：
//! 首个变化捕获快照，编辑结束（endEdit 到达）且当帧无新变化时提交。

use rust_i18n::t;
use yinhe_types::automation::ParamDevice;
use yinhe_types::{AutomationEvent, AutomationTarget};

use crate::app::App;

/// 本次拖动写过的单个 lane（undo 提交用）：写入前事件 + 定位。
struct PluginParamWrite {
    track_idx: u16,
    lane_idx: usize,
    target: AutomationTarget,
    before: Vec<AutomationEvent>,
}

/// 一次插件参数 GUI 拖动会话（undo 合并边界）。
pub(crate) struct PluginParamDrag {
    /// 发起拖动的文档 id：提交时按 id 找回，切页/关闭后不写入别的工程。
    doc_id: u64,
    writes: Vec<PluginParamWrite>,
    /// 编辑前捕获的界面快照。
    snapshot: yinhe_editor_core::history::EditSnapshot,
}

impl App {
    /// 每帧处理插件 GUI 的改参队列（归一化值）与编辑状态。
    pub(crate) fn poll_plugin_param_automation(&mut self) {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let (changes, editing) = {
            let Some(rack) = self.mix_host.instrument_racks.get_mut(idx) else {
                return;
            };
            (
                std::mem::take(&mut rack.gui_param_changes),
                rack.gui_param_editing.clone(),
            )
        };
        let tick = {
            let doc = &self.docs.workspace_mut().documents[idx];
            doc.edit.cursor_tick.unwrap_or(0.0).max(0.0) as u32
        };
        let mut any_change = false;
        for (_channel, uid, param_id, value) in changes {
            let Some((track_idx, lane_idx, target)) = self.plugin_param_lane(idx, uid, param_id)
            else {
                continue;
            };
            // 首个变化：捕获快照（一次拖动 = 一条 undo）。
            if self.audio.plugin_param_drag.is_none() {
                let doc = &self.docs.workspace_mut().documents[idx];
                self.audio.plugin_param_drag = Some(PluginParamDrag {
                    doc_id: doc.doc_id,
                    writes: Vec::new(),
                    snapshot: doc.capture_snapshot(),
                });
            }
            // 本拖动首次写该 lane：先记录写入前事件（undo 用）。
            let already = self.audio.plugin_param_drag.as_ref().is_some_and(|d| {
                d.writes
                    .iter()
                    .any(|w| w.track_idx == track_idx && w.target == target)
            });
            if !already {
                let doc = &self.docs.workspace_mut().documents[idx];
                let before = crate::right_panel::automation_undo::snapshot_lane_events(
                    doc, track_idx, lane_idx, &target,
                );
                if let Some(drag) = self.audio.plugin_param_drag.as_mut() {
                    drag.writes.push(PluginParamWrite {
                        track_idx,
                        lane_idx,
                        target: target.clone(),
                        before,
                    });
                }
            }
            // 写入光标位置（同 tick 覆盖）。
            let value = value.clamp(0.0, 1.0) as f32;
            {
                let doc = &mut self.docs.workspace_mut().documents[idx];
                let has_event = doc.data.model.tracks[track_idx as usize].automation_lanes
                    [lane_idx]
                    .events
                    .iter()
                    .any(|e| e.tick == tick);
                if has_event {
                    doc.move_automation_event(
                        track_idx as usize,
                        lane_idx,
                        &target,
                        tick,
                        tick,
                        value,
                    );
                } else {
                    doc.add_automation_event(
                        track_idx as usize,
                        target.clone(),
                        AutomationEvent {
                            id: 0,
                            tick,
                            value,
                            shape: target.default_shape(),
                        },
                    );
                }
            }
            any_change = true;
        }
        if any_change {
            self.notify_audio_model_changed();
        }
        // 提交条件：编辑结束（endEdit 已到或插件不发 begin/end）+ 当帧无新变化。
        // 鼠标停顿时插件可能不再发 performEdit，但 editing 仍为 true → 不提前提交。
        if !any_change
            && editing.is_empty()
            && let Some(drag) = self.audio.plugin_param_drag.take()
            && let Some(doc_idx) = self.docs.workspace_mut().index_of_doc(drag.doc_id)
        {
            let doc = &mut self.docs.workspace_mut().documents[doc_idx];
            for w in drag.writes {
                let after = crate::right_panel::automation_undo::snapshot_lane_events(
                    doc,
                    w.track_idx,
                    w.lane_idx,
                    &w.target,
                );
                crate::right_panel::automation_undo::push_automation_undo(
                    doc,
                    w.track_idx,
                    w.lane_idx,
                    &w.target,
                    w.before,
                    after,
                    t!("undo.edit_plugin_param").as_ref(),
                    drag.snapshot.clone(),
                );
            }
        }
    }

    /// 添加/移除一条 AM lane（「添加自动化」窗口的条目切换）。
    /// 返回操作后该 lane 是否存在（供窗口回写对勾）。
    pub(crate) fn apply_automation_toggle(
        &mut self,
        idx: usize,
        track_idx: usize,
        target: &AutomationTarget,
        add: bool,
    ) -> bool {
        let (snapshot, action, exists_after) = {
            let doc = &mut self.docs.workspace_mut().documents[idx];
            if track_idx >= doc.data.model.tracks.len() {
                return false;
            }
            let is_master = doc.edit.track_cache.conductor_idx == Some(track_idx as u16)
                || doc.data.model.tracks[track_idx].kind == yinhe_core::TrackKind::Master;
            if is_master && matches!(target, AutomationTarget::Tempo) {
                if add {
                    if !doc.data.model.conductor.tempo.events.is_empty() {
                        return true;
                    }
                    let snapshot = doc.capture_snapshot();
                    let action = doc.add_tempo_automation().map(|a| (0usize, a));
                    (Some(snapshot), action, true)
                } else {
                    if doc.data.model.conductor.tempo.events.is_empty() {
                        return false;
                    }
                    let snapshot = doc.capture_snapshot();
                    let action = doc.delete_tempo_automation().map(|a| (0usize, a));
                    (Some(snapshot), action, false)
                }
            } else {
                let lane_idx = doc.data.model.tracks[track_idx]
                    .automation_lanes
                    .iter()
                    .position(|l| &l.target == target);
                if add {
                    if lane_idx.is_some() {
                        return true;
                    }
                    let snapshot = doc.capture_snapshot();
                    let action = doc.add_automation_lane(track_idx, target.clone());
                    (Some(snapshot), action, true)
                } else {
                    let Some(li) = lane_idx else {
                        return false;
                    };
                    let snapshot = doc.capture_snapshot();
                    let action = doc.remove_automation_lane(track_idx, li).map(|a| (li, a));
                    (Some(snapshot), action, false)
                }
            }
        };
        // 添加后自动展开该轨的自动化面板（移除时保持现状）。
        {
            let doc = &mut self.docs.workspace_mut().documents[idx];
            if let Some(e) = doc.edit.arr_am_expanded.get_mut(track_idx) {
                *e = true;
            }
        }
        if let (Some(snapshot), Some((_li, action))) = (snapshot, action) {
            let label = if add {
                t!("undo.create_automation")
            } else {
                t!("undo.delete_automation_lane")
            };
            let doc = &mut self.docs.workspace_mut().documents[idx];
            doc.push_undo(action, label.as_ref(), snapshot);
            self.notify_audio_model_changed();
        }
        exists_after
    }

    /// ParamPanel 的「显示自动化」按钮：确保该插件参数的 AM lane 存在并展开轨道。
    /// 已存在时只展开（不重复创建、不产生 undo）。
    pub(crate) fn toggle_plugin_param_lane(
        &mut self,
        idx: usize,
        channel: u8,
        uid: u64,
        param_id: u32,
        name: &str,
    ) {
        let target = AutomationTarget::Param {
            device: ParamDevice::PluginInstrument { channel, uid },
            id: param_id,
            name: name.to_string(),
        };
        let Some(track_idx) = ({
            let doc = &self.docs.workspace_mut().documents[idx];
            doc.data
                .model
                .tracks
                .iter()
                .position(|t| t.global_channel() == channel)
        }) else {
            return;
        };
        let (snapshot, action) = {
            let doc = &mut self.docs.workspace_mut().documents[idx];
            let exists = doc.data.model.tracks[track_idx]
                .automation_lanes
                .iter()
                .any(|l| l.target == target);
            if exists {
                (None, None)
            } else {
                let snapshot = doc.capture_snapshot();
                let action = doc.add_automation_lane(track_idx, target);
                (Some(snapshot), action)
            }
        };
        // 创建后自动展开该轨的自动化面板（已存在则只展开）。
        {
            let doc = &mut self.docs.workspace_mut().documents[idx];
            if let Some(e) = doc.edit.arr_am_expanded.get_mut(track_idx) {
                *e = true;
            }
        }
        if let (Some(snapshot), Some((_, action))) = (snapshot, action) {
            let doc = &mut self.docs.workspace_mut().documents[idx];
            doc.push_undo(action, t!("undo.create_automation").as_ref(), snapshot);
            self.notify_audio_model_changed();
        }
    }

    /// 找插件 GUI 改参对应的 AM lane：`(track_idx, lane_idx, target)`。
    ///
    /// ParamPanel 的「显示自动化」：为 insert 槽位创建参数 lane。
    pub(crate) fn toggle_insert_param_lane(
        &mut self,
        idx: usize,
        target: yinhe_audio::InsertTarget,
        slot: usize,
        param_id: u32,
        name: &str,
        value: f32,
    ) {
        let node = target;
        let lane_target = AutomationTarget::InsertParam {
            target,
            slot,
            id: param_id,
            name: name.to_string(),
        };
        let exists = self.docs.workspace_mut().documents[idx]
            .mixer
            .node(node)
            .is_some_and(|node| node.automation.iter().any(|l| l.target == lane_target));
        if exists {
            return;
        }
        let snapshot = self.docs.workspace_mut().documents[idx].capture_snapshot();
        let Some(action) = self.docs.workspace_mut().documents[idx].add_mixer_automation_lane(
            node,
            lane_target,
            value.clamp(0.0, 1.0),
        ) else {
            return;
        };
        let doc = &mut self.docs.workspace_mut().documents[idx];
        doc.push_undo(action, t!("undo.create_automation").as_ref(), snapshot);
        doc.mark_mixer_dirty();
        // 展开对应轨道（Master 没有轨道）。
        let track_idx =
            (0..doc.data.model.tracks.len()).find(|&i| doc.track_channel_id(i) == Some(target));
        if let Some(track_idx) = track_idx
            && let Some(expanded) = doc.edit.arr_am_expanded.get_mut(track_idx)
        {
            *expanded = true;
        }
        self.push_mixer_state_to_engine(idx);
    }

    /// 匹配规则：lane 的 target 是同乐器（uid 唯一）同 param_id 的
    /// `PluginInstrument`（name 不参与匹配，换插件显示名变化不影响）。
    fn plugin_param_lane(
        &self,
        idx: usize,
        uid: u64,
        param_id: u32,
    ) -> Option<(u16, usize, AutomationTarget)> {
        let doc = &self.docs.workspace().documents[idx];
        for (ti, track) in doc.data.model.tracks.iter().enumerate() {
            if let Some(li) = track.automation_lanes.iter().position(|l| {
                matches!(
                    &l.target,
                    AutomationTarget::Param {
                        device: ParamDevice::PluginInstrument { uid: u, .. },
                        id: pid,
                        ..
                    } if *u == uid && *pid == param_id
                )
            }) {
                return Some((ti as u16, li, track.automation_lanes[li].target.clone()));
            }
        }
        None
    }
}
