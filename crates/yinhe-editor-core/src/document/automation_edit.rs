//! Automation event editing: add, move, delete, set-shape, apply-batch.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use yinhe_types::AutomationEdit;
use yinhe_types::AutomationEvent;
use yinhe_types::AutomationTarget;

use crate::history::{AutomationDelta, MixerAutomationDelta, UndoAction};
use crate::num_expr::{NumOp, apply_ops, apply_ops_round};

use super::Document;

/// AM 锚点批量编辑的字段（Info 面板选框编辑）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnchorField {
    /// 值。
    Value,
    /// tick。
    Tick,
}

/// 构造锚点 Tick/Value 移动编辑：有 MixerNode 时走 `NodeMove`，否则走轨道 `Move`。
///
/// 侧栏锚点编辑器与弹层共用，避免各自按 `node` 分支拼装同一条编辑规则。
pub fn move_anchor_edit(
    node: Option<yinhe_types::ChannelId>,
    track_idx: u16,
    lane_idx: usize,
    target: &AutomationTarget,
    old_tick: u32,
    new_tick: u32,
    new_value: f32,
) -> AutomationEdit {
    match node {
        Some(node) => AutomationEdit::NodeMove {
            node,
            lane_idx,
            target: target.clone(),
            old_tick,
            new_tick,
            new_value,
        },
        None => AutomationEdit::Move {
            track_idx,
            lane_idx,
            target: target.clone(),
            old_tick,
            new_tick,
            new_value,
        },
    }
}

impl Document {
    /// 在指定 track 的指定 lane 上添加一个 automation 事件。
    ///
    /// 如果该 track 没有 target 对应的 lane，会先创建。
    /// 返回 (track_idx, lane_idx, UndoAction)，调用方需把 UndoAction push 到 history。
    ///
    /// 如果 `target` 是 `Tempo`，忽略 `track_idx`，直接操作 `conductor.tempo`。
    pub fn add_automation_event(
        &mut self,
        track_idx: usize,
        target: yinhe_types::AutomationTarget,
        mut event: yinhe_types::AutomationEvent,
    ) -> Option<(usize, usize, UndoAction)> {
        // id 0 = 未分配：所有新增事件统一在此发号（UI 构造点传 0 即可）。
        if event.id == 0 {
            event.id = Arc::make_mut(&mut self.data.model).alloc_automation_id();
        }
        let is_tempo = matches!(target, yinhe_types::AutomationTarget::Tempo);
        // Tempo 无视 track_idx（conductor 持有），delta 里统一记 0/0。
        let result_track = if is_tempo { 0 } else { track_idx };
        let model = Arc::make_mut(&mut self.data.model);
        let (lane, lane_idx) = model.ensure_automation_lane_mut(track_idx, target.clone())?;
        lane.insert_sorted(event);
        model.commit_automation(&target);
        self.data.bump_revision();
        Some((
            result_track,
            lane_idx,
            UndoAction::Automation(AutomationDelta {
                track_idx: result_track,
                lane_idx,
                target,
                // 增量 delta：只存被编辑的事件（before 空 = 纯新增）。
                before: vec![],
                after: vec![event],
            }),
        ))
    }

    /// 插入或更新单个 automation 事件（同 tick 后写覆盖，不产生重复锚点）。
    ///
    /// 与播放端“同 tick 多次写入按顺序最后一条生效”一致；值与形状都未变化
    /// 时返回 `None`，不置脏、不写历史。
    ///
    /// 用于 UI 的"在当前位置插入事件"：lane 不存在时懒创建（Tempo 恒存在）。
    /// 返回 `(result_track, lane_idx, UndoAction)`；Tempo 的 result_track 恒为 0。
    pub fn upsert_automation_event(
        &mut self,
        track_idx: usize,
        target: yinhe_types::AutomationTarget,
        mut event: yinhe_types::AutomationEvent,
    ) -> Option<(usize, usize, UndoAction)> {
        if event.id == 0 {
            event.id = Arc::make_mut(&mut self.data.model).alloc_automation_id();
        }
        let is_tempo = matches!(target, yinhe_types::AutomationTarget::Tempo);
        let result_track = if is_tempo { 0 } else { track_idx };
        let model = Arc::make_mut(&mut self.data.model);
        let (lane, lane_idx) = model.ensure_automation_lane_mut(track_idx, target.clone())?;
        let old = lane.events.iter().find(|e| e.tick == event.tick).copied();
        if let Some(old) = old {
            if old.value == event.value && old.shape == event.shape {
                return None;
            }
            // 保持旧 id，选择集/撤销身份稳定。
            event.id = old.id;
        }
        let before: Vec<AutomationEvent> = old.into_iter().collect();
        lane.upsert(event);
        model.commit_automation(&target);
        self.data.bump_revision();
        Some((
            result_track,
            lane_idx,
            UndoAction::Automation(AutomationDelta {
                track_idx: result_track,
                lane_idx,
                target,
                before,
                after: vec![event],
            }),
        ))
    }

    /// 修改指定 lane 上已有事件的值，允许双向增减并保留原 id/shape。
    ///
    /// 事件列表编辑已有锚点使用；与 [`Self::upsert_automation_event`] 的
    /// “同 tick 取最大值且重建默认形状”插入语义区分。tick 不存在返回 None。
    pub fn set_automation_event_value(
        &mut self,
        track_idx: usize,
        target: yinhe_types::AutomationTarget,
        tick: u32,
        value: f32,
    ) -> Option<UndoAction> {
        let is_tempo = matches!(target, yinhe_types::AutomationTarget::Tempo);
        let result_track = if is_tempo { 0 } else { track_idx };
        let model = Arc::make_mut(&mut self.data.model);
        let (lane, lane_idx) = model.automation_lane_mut(track_idx, &target)?;
        let idx = lane.events.iter().position(|e| e.tick == tick)?;
        let before = lane.events[idx];
        if before.value == value {
            return None;
        }
        lane.events[idx].value = value;
        let after = vec![lane.events[idx]];
        model.commit_automation(&target);
        self.data.bump_revision();
        Some(UndoAction::Automation(AutomationDelta {
            track_idx: result_track,
            lane_idx,
            target,
            before: vec![before],
            after,
        }))
    }

    /// 粘贴事件用：已有同 tick 锚点时覆盖其值并保留原 id/shape；
    /// 不存在时才按 `shape_for_insert` 新建（同 tick 始终唯一）。
    pub fn put_automation_event_value(
        &mut self,
        track_idx: usize,
        target: yinhe_types::AutomationTarget,
        tick: u32,
        value: f32,
        shape_for_insert: yinhe_types::SegmentShape,
    ) -> Option<UndoAction> {
        let is_tempo = matches!(target, yinhe_types::AutomationTarget::Tempo);
        let result_track = if is_tempo { 0 } else { track_idx };
        let model = Arc::make_mut(&mut self.data.model);
        let existing = model
            .automation_lane_mut(track_idx, &target)
            .and_then(|(lane, _)| lane.events.iter().position(|e| e.tick == tick));
        if let Some(idx) = existing {
            let (lane, lane_idx) = model.automation_lane_mut(track_idx, &target)?;
            let before = lane.events[idx];
            if before.value == value {
                return None;
            }
            lane.events[idx].value = value;
            let after = vec![lane.events[idx]];
            model.commit_automation(&target);
            self.data.bump_revision();
            return Some(UndoAction::Automation(AutomationDelta {
                track_idx: result_track,
                lane_idx,
                target,
                before: vec![before],
                after,
            }));
        }
        let id = model.alloc_automation_id();
        let (lane, lane_idx) = model.ensure_automation_lane_mut(track_idx, target.clone())?;
        let event = AutomationEvent {
            id,
            tick,
            value,
            shape: shape_for_insert,
        };
        lane.insert_sorted(event);
        model.commit_automation(&target);
        self.data.bump_revision();
        Some(UndoAction::Automation(AutomationDelta {
            track_idx: result_track,
            lane_idx,
            target,
            before: Vec::new(),
            after: vec![event],
        }))
    }

    /// 批量写入自动化事件（同 tick 后写覆盖前写），一次 undo。
    ///
    /// 用于 AM 直线工具这类"一次操作插入一串锚点"的场景：所有实际变化
    /// 合并成一个 `AutomationDelta`（before = 被覆盖的旧事件，after = 新事件）；
    /// 与旧事件值/形状完全相同则不写该点，若全部无变化返回 None。
    pub fn upsert_automation_events_batch(
        &mut self,
        track_idx: usize,
        target: yinhe_types::AutomationTarget,
        events: &[yinhe_types::AutomationEvent],
    ) -> Option<UndoAction> {
        if events.is_empty() {
            return None;
        }
        let is_tempo = matches!(target, yinhe_types::AutomationTarget::Tempo);
        let result_track = if is_tempo { 0 } else { track_idx };
        let model = Arc::make_mut(&mut self.data.model);
        // 批内同 tick 按输入顺序后写覆盖，避免取 max 改变数值。
        let mut merged: BTreeMap<u32, yinhe_types::AutomationEvent> = BTreeMap::new();
        for event in events {
            merged.insert(event.tick, *event);
        }
        for event in merged.values_mut() {
            if event.id == 0 {
                event.id = model.alloc_automation_id();
            }
        }
        let (lane, lane_idx) = model.ensure_automation_lane_mut(track_idx, target.clone())?;
        let mut before: Vec<AutomationEvent> = Vec::new();
        let mut after: Vec<AutomationEvent> = Vec::with_capacity(merged.len());
        let old_events = std::mem::take(&mut lane.events);
        let mut old_iter = old_events.into_iter().peekable();
        let mut out = Vec::with_capacity(old_iter.len() + merged.len());
        for (_, mut event) in merged {
            while old_iter.peek().is_some_and(|e| e.tick < event.tick) {
                if let Some(old) = old_iter.next() {
                    out.push(old);
                }
            }
            if old_iter.peek().is_some_and(|e| e.tick == event.tick) {
                let old = old_iter.next().expect("peek 已确认存在");
                if old.value == event.value && old.shape == event.shape {
                    out.push(old);
                    continue;
                }
                event.id = old.id;
                before.push(old);
            }
            after.push(event);
            out.push(event);
        }
        out.extend(old_iter);
        lane.events = out;
        if after.is_empty() {
            return None;
        }
        model.commit_automation(&target);
        self.data.bump_revision();
        Some(UndoAction::Automation(AutomationDelta {
            track_idx: result_track,
            lane_idx,
            target,
            before,
            after,
        }))
    }

    /// 添加 Tempo 自动化：在 tick 0 写入当前默认 BPM，供用户后续在 AR 中编辑。
    /// 已有 Tempo 事件时返回 None。返回的 UndoAction 需调用方 push。
    pub fn add_tempo_automation(&mut self) -> Option<UndoAction> {
        if !self.data.model.conductor.tempo.events.is_empty() {
            return None;
        }
        let event = AutomationEvent {
            id: 0,
            tick: 0,
            value: self.data.model.meta.default_bpm,
            shape: AutomationTarget::Tempo.default_shape(),
        };
        self.add_automation_event(0, AutomationTarget::Tempo, event)
            .map(|(_, _, action)| action)
    }

    /// 删除 Tempo 自动化（清空全部 tempo 事件，保留 lane 容器）。
    /// 无事件时返回 None。返回的 UndoAction 需调用方 push。
    pub fn delete_tempo_automation(&mut self) -> Option<UndoAction> {
        let before = self.data.model.conductor.tempo.events.clone();
        if before.is_empty() {
            return None;
        }
        let model = Arc::make_mut(&mut self.data.model);
        model.tempo_automation_muted = false;
        let conductor = Arc::make_mut(&mut model.conductor);
        conductor.tempo.events.clear();
        model.commit_automation(&AutomationTarget::Tempo);
        self.data.bump_revision();
        Some(UndoAction::Automation(AutomationDelta {
            track_idx: 0,
            lane_idx: 0,
            target: AutomationTarget::Tempo,
            before,
            after: Vec::new(),
        }))
    }

    /// 创建空的 automation lane（同 target 已存在时返回 None）。
    /// 返回 (lane_idx, UndoAction)。lane 插入到该轨 lanes 末尾。
    ///
    /// 不支持 Tempo：Tempo lane 由 conductor 持有（conductor.tempo），
    /// 不在 track.automation_lanes，传 Tempo 返回 None。
    pub fn add_automation_lane(
        &mut self,
        track_idx: usize,
        target: AutomationTarget,
    ) -> Option<(usize, UndoAction)> {
        if matches!(target, AutomationTarget::Tempo) {
            return None;
        }
        let model = Arc::make_mut(&mut self.data.model);
        let track = model.tracks.get_mut(track_idx)?;
        // 权限唯一入口：Folder 不承载任何自动化。
        if !track.allows_automation_target(&target) {
            return None;
        }
        let track = Arc::make_mut(track);
        // 同 target 的 lane 每轨至多一条（与 add_automation_event 的懒创建一致）。
        if track.automation_lanes.iter().any(|l| l.target == target) {
            return None;
        }
        let lane = yinhe_types::AutomationLane {
            target,
            track: track_idx as u16,
            events: Vec::new(),
        };
        track.automation_lanes.push(lane.clone());
        let lane_idx = track.automation_lanes.len() - 1;
        self.data.bump_revision();
        Some((
            lane_idx,
            UndoAction::AutomationLane {
                track_idx,
                lane_idx,
                before: None,
                after: Some(lane),
            },
        ))
    }

    /// 为任意 MixerNode 创建自动化 lane（LC / Master）。
    /// `initial_value` 是归一化值；已存在同 target 时返回 None。
    pub fn add_mixer_automation_lane(
        &mut self,
        node_id: yinhe_types::ChannelId,
        target: yinhe_types::AutomationTarget,
        initial_value: f32,
    ) -> Option<UndoAction> {
        let event_id = Arc::make_mut(&mut self.data.model).alloc_automation_id();
        let node = self.mixer.node_mut(node_id)?;
        if node.automation.iter().any(|l| l.target == target) {
            return None;
        }
        let lane = yinhe_types::AutomationLane {
            target,
            track: 0,
            events: vec![yinhe_types::AutomationEvent {
                id: event_id,
                tick: 0,
                value: initial_value.clamp(0.0, 1.0),
                shape: yinhe_types::SegmentShape::linear_curve(),
            }],
        };
        node.automation.push(lane.clone());
        let lane_idx = node.automation.len() - 1;
        self.data.bump_revision();
        Some(UndoAction::MixerAutomationLane {
            node: node_id,
            lane_idx,
            before: None,
            after: Some(lane),
        })
    }

    /// 在任意 MixerNode 的 target lane 上添加事件（不存在则懒创建）。
    pub fn add_mixer_automation_event(
        &mut self,
        node_id: yinhe_types::ChannelId,
        target: yinhe_types::AutomationTarget,
        mut event: yinhe_types::AutomationEvent,
    ) -> Option<UndoAction> {
        if event.id == 0 {
            event.id = Arc::make_mut(&mut self.data.model).alloc_automation_id();
        }
        let node = self.mixer.node_mut(node_id)?;
        let lane_idx = node
            .automation
            .iter()
            .position(|l| l.target == target)
            .unwrap_or_else(|| {
                node.automation.push(yinhe_types::AutomationLane {
                    target: target.clone(),
                    track: 0,
                    events: Vec::new(),
                });
                node.automation.len() - 1
            });
        let lane = &mut node.automation[lane_idx];
        lane.insert_sorted(event);
        self.data.bump_revision();
        Some(UndoAction::MixerAutomation(MixerAutomationDelta {
            node: node_id,
            lane_idx,
            target,
            before: Vec::new(),
            after: vec![event],
        }))
    }

    /// 粘贴/插入 MixerNode 自动化事件：已有同 tick 覆盖值并保留原形状/id，
    /// 不存在时新建；无实际变化返回 None（不置脏、不写历史）。
    pub fn put_mixer_automation_event_value(
        &mut self,
        node_id: yinhe_types::ChannelId,
        target: yinhe_types::AutomationTarget,
        tick: u32,
        value: f32,
        shape_for_insert: yinhe_types::SegmentShape,
    ) -> Option<UndoAction> {
        let model = Arc::make_mut(&mut self.data.model);
        if let Some(node) = self.mixer.node_mut(node_id) {
            let idx = node
                .automation
                .iter()
                .position(|l| l.target == target)
                .unwrap_or_else(|| {
                    node.automation.push(yinhe_types::AutomationLane {
                        target: target.clone(),
                        track: 0,
                        events: Vec::new(),
                    });
                    node.automation.len() - 1
                });
            let lane = &mut node.automation[idx];
            if let Some(existing) = lane.events.iter().position(|e| e.tick == tick) {
                let before = lane.events[existing];
                if before.value == value {
                    return None;
                }
                lane.events[existing].value = value;
                let after = vec![lane.events[existing]];
                self.data.bump_revision();
                return Some(UndoAction::MixerAutomation(MixerAutomationDelta {
                    node: node_id,
                    lane_idx: idx,
                    target,
                    before: vec![before],
                    after,
                }));
            }
            let id = model.alloc_automation_id();
            let event = yinhe_types::AutomationEvent {
                id,
                tick,
                value,
                shape: shape_for_insert,
            };
            let lane = &mut self
                .mixer
                .node_mut(node_id)
                .expect("节点已确认存在")
                .automation[idx];
            lane.insert_sorted(event);
            self.data.bump_revision();
            return Some(UndoAction::MixerAutomation(MixerAutomationDelta {
                node: node_id,
                lane_idx: idx,
                target,
                before: Vec::new(),
                after: vec![event],
            }));
        }
        None
    }

    /// 移动任意 MixerNode lane 上的单个事件。
    pub fn move_mixer_automation_event(
        &mut self,
        node_id: yinhe_types::ChannelId,
        lane_idx: usize,
        target: &yinhe_types::AutomationTarget,
        old_tick: u32,
        new_tick: u32,
        new_value: f32,
    ) -> Option<UndoAction> {
        let node = self.mixer.node_mut(node_id)?;
        let idx = node
            .automation
            .iter()
            .position(|l| l.target == *target)
            .unwrap_or(lane_idx);
        let lane = node.automation.get_mut(idx)?;
        let orig = lane.events.iter().find(|e| e.tick == old_tick).copied()?;
        if old_tick == new_tick && orig.value == new_value {
            return None;
        }
        lane.remove_at(old_tick)?;
        let mut before = vec![orig];
        let new_evt = yinhe_types::AutomationEvent {
            tick: new_tick,
            value: new_value,
            ..orig
        };
        if let Some(conflict) = lane.upsert(new_evt) {
            before.push(conflict);
        }
        let after = vec![new_evt];
        self.data.bump_revision();
        Some(UndoAction::MixerAutomation(MixerAutomationDelta {
            node: node_id,
            lane_idx,
            target: target.clone(),
            before,
            after,
        }))
    }

    /// 批量移动任意 MixerNode lane 上的事件。
    pub fn move_mixer_automation_events_batch(
        &mut self,
        node_id: yinhe_types::ChannelId,
        lane_idx: usize,
        target: &yinhe_types::AutomationTarget,
        moves: &[(u32, u32, f32)],
    ) -> Option<UndoAction> {
        if moves.is_empty() {
            return None;
        }
        let node = self.mixer.node_mut(node_id)?;
        let idx = node
            .automation
            .iter()
            .position(|l| l.target == *target)
            .unwrap_or(lane_idx);
        let lane = node.automation.get_mut(idx)?;
        let (before, after) = move_events_in_lane(lane, target, moves)?;
        self.data.bump_revision();
        Some(UndoAction::MixerAutomation(MixerAutomationDelta {
            node: node_id,
            lane_idx,
            target: target.clone(),
            before,
            after,
        }))
    }

    /// 删除任意 MixerNode lane 上 tick 处的事件。
    pub fn delete_mixer_automation_event(
        &mut self,
        node_id: yinhe_types::ChannelId,
        lane_idx: usize,
        target: &yinhe_types::AutomationTarget,
        tick: u32,
    ) -> Option<UndoAction> {
        let node = self.mixer.node_mut(node_id)?;
        let idx = node
            .automation
            .iter()
            .position(|l| l.target == *target)
            .unwrap_or(lane_idx);
        let lane = node.automation.get_mut(idx)?;
        let before: Vec<AutomationEvent> = lane
            .events
            .iter()
            .filter(|e| e.tick == tick)
            .copied()
            .collect();
        if before.is_empty() {
            return None;
        }
        lane.events.retain(|e| e.tick != tick);
        self.data.bump_revision();
        Some(UndoAction::MixerAutomation(MixerAutomationDelta {
            node: node_id,
            lane_idx,
            target: target.clone(),
            before,
            after: Vec::new(),
        }))
    }

    /// 修改任意 MixerNode lane 上事件的 shape。
    pub fn set_mixer_automation_shape(
        &mut self,
        node_id: yinhe_types::ChannelId,
        lane_idx: usize,
        target: &yinhe_types::AutomationTarget,
        tick: u32,
        shape: yinhe_types::SegmentShape,
    ) -> Option<UndoAction> {
        let node = self.mixer.node_mut(node_id)?;
        let idx = node
            .automation
            .iter()
            .position(|l| l.target == *target)
            .unwrap_or(lane_idx);
        let lane = node.automation.get_mut(idx)?;
        let before: Vec<AutomationEvent> = lane
            .events
            .iter()
            .filter(|e| e.tick == tick)
            .copied()
            .collect();
        if before.is_empty() {
            return None;
        }
        let evt = lane.events.iter_mut().find(|e| e.tick == tick)?;
        if evt.shape == shape {
            return None;
        }
        evt.shape = shape;
        let after = vec![*evt];
        self.data.bump_revision();
        Some(UndoAction::MixerAutomation(MixerAutomationDelta {
            node: node_id,
            lane_idx,
            target: target.clone(),
            before,
            after,
        }))
    }

    /// 删除任意 MixerNode 上的整条 automation lane。
    pub fn remove_mixer_automation_lane(
        &mut self,
        node_id: yinhe_types::ChannelId,
        lane_idx: usize,
    ) -> Option<UndoAction> {
        let node = self.mixer.node_mut(node_id)?;
        if lane_idx >= node.automation.len() {
            return None;
        }
        let lane = node.automation.remove(lane_idx);
        self.data.bump_revision();
        Some(UndoAction::MixerAutomationLane {
            node: node_id,
            lane_idx,
            before: Some(lane),
            after: None,
        })
    }

    /// 删除整条 automation lane。返回 UndoAction（before 含完整 lane 供 undo 恢复）。
    pub fn remove_automation_lane(
        &mut self,
        track_idx: usize,
        lane_idx: usize,
    ) -> Option<UndoAction> {
        let model = Arc::make_mut(&mut self.data.model);
        let track = model.tracks.get_mut(track_idx)?;
        let track = Arc::make_mut(track);
        if lane_idx >= track.automation_lanes.len() {
            return None;
        }
        let lane = track.automation_lanes.remove(lane_idx);
        self.data.bump_revision();
        Some(UndoAction::AutomationLane {
            track_idx,
            lane_idx,
            before: Some(lane),
            after: None,
        })
    }

    /// 移动指定 lane 上 tick=`old_tick` 的事件到 `(new_tick, new_value)`。
    /// 如果 `new_tick` 与同 lane 已有事件冲突，会先移除冲突项。
    ///
    /// 如果 `target` 是 `Tempo`，忽略 `track_idx`/`lane_idx`，直接操作
    /// `conductor.tempo`。
    pub fn move_automation_event(
        &mut self,
        track_idx: usize,
        lane_idx: usize,
        target: &yinhe_types::AutomationTarget,
        old_tick: u32,
        new_tick: u32,
        new_value: f32,
    ) -> Option<UndoAction> {
        let model = Arc::make_mut(&mut self.data.model);
        let (lane, _) = model.automation_lane_mut(track_idx, target)?;

        // 原事件（操作前值）必须进 before，undo 才能恢复；old_tick == new_tick
        // 时 remove + upsert 回同位置，等价于原地改 value。
        let orig = lane.events.iter().find(|e| e.tick == old_tick).copied()?;
        if old_tick == new_tick && orig.value == new_value {
            return None; // 无实际变化：不置脏、不写历史
        }
        lane.remove_at(old_tick)?;
        let mut before = vec![orig];
        let new_evt = AutomationEvent {
            tick: new_tick,
            value: new_value,
            ..orig // 保留原 id/shape
        };
        // 目标 tick 上已有的事件（冲突项）按后写覆盖——必须进 before，
        // 否则 undo 丢失它（增量 delta 的前提：before 覆盖全部被替换项）。
        if let Some(conflict) = lane.upsert(new_evt) {
            before.push(conflict);
        }
        let after = vec![new_evt];

        model.commit_automation(target);
        self.data.bump_revision();
        Some(UndoAction::Automation(AutomationDelta {
            track_idx,
            lane_idx,
            target: target.clone(),
            before,
            after,
        }))
    }

    /// 批量移动多个锚点（一次 undo 快照）。
    ///
    /// `moves = [(old_tick, new_tick, new_value)]`，所有锚点在同一 lane 上。
    /// 先移除所有 old_tick 对应的事件，再按 new_tick 排序后插入，
    /// 避免逐个 move 导致中间状态丢失锚点（如 1→2, 2→3 链式覆盖）。
    pub fn move_automation_events_batch(
        &mut self,
        track_idx: usize,
        lane_idx: usize,
        target: &yinhe_types::AutomationTarget,
        moves: &[(u32, u32, f32)],
    ) -> Option<UndoAction> {
        if moves.is_empty() {
            return None;
        }
        let model = Arc::make_mut(&mut self.data.model);
        let (lane, _) = model.automation_lane_mut(track_idx, target)?;
        let (before, after) = move_events_in_lane(lane, target, moves)?;
        model.commit_automation(target);
        self.data.bump_revision();
        Some(UndoAction::Automation(AutomationDelta {
            track_idx,
            lane_idx,
            target: target.clone(),
            before,
            after,
        }))
    }

    /// 删除指定 lane 上 tick=`tick` 的事件。
    ///
    /// 如果 `target` 是 `Tempo`，忽略 `track_idx`/`lane_idx`，直接操作
    /// `conductor.tempo`。
    pub fn delete_automation_event(
        &mut self,
        track_idx: usize,
        lane_idx: usize,
        target: &yinhe_types::AutomationTarget,
        tick: u32,
    ) -> Option<UndoAction> {
        let model = Arc::make_mut(&mut self.data.model);
        let (lane, _) = model.automation_lane_mut(track_idx, target)?;

        // 增量 delta：before = 被删事件（undo 恢复的唯一信息源）。
        let before: Vec<AutomationEvent> = lane
            .events
            .iter()
            .filter(|e| e.tick == tick)
            .copied()
            .collect();
        if before.is_empty() {
            return None;
        }
        lane.events.retain(|e| e.tick != tick);
        let after = Vec::new();

        model.commit_automation(target);
        self.data.bump_revision();
        Some(UndoAction::Automation(AutomationDelta {
            track_idx,
            lane_idx,
            target: target.clone(),
            before,
            after,
        }))
    }

    /// 修改指定 lane 上 tick=`tick` 的事件的 shape。
    ///
    /// 如果 `target` 是 `Tempo`，忽略 `track_idx`/`lane_idx`，直接操作
    /// `conductor.tempo`。
    pub fn set_automation_shape(
        &mut self,
        track_idx: usize,
        lane_idx: usize,
        target: &yinhe_types::AutomationTarget,
        tick: u32,
        shape: yinhe_types::SegmentShape,
    ) -> Option<UndoAction> {
        let model = Arc::make_mut(&mut self.data.model);
        let (lane, _) = model.automation_lane_mut(track_idx, target)?;

        // 增量 delta：before = 原事件，after = 改后事件（单事件对）。
        let before: Vec<AutomationEvent> = lane
            .events
            .iter()
            .filter(|e| e.tick == tick)
            .copied()
            .collect();
        if before.is_empty() {
            return None;
        }
        let evt = lane.events.iter_mut().find(|e| e.tick == tick)?;
        if evt.shape == shape {
            return None;
        }
        evt.shape = shape;
        let after = vec![*evt];

        model.commit_automation(target);
        self.data.bump_revision();
        Some(UndoAction::Automation(AutomationDelta {
            track_idx,
            lane_idx,
            target: target.clone(),
            before,
            after,
        }))
    }

    /// Apply a batch of automation edits (add / move / cycle-shape).
    ///
    /// Returns a `Vec<UndoAction>` for all successfully applied edits.
    /// The caller is responsible for pushing them to the history stack,
    /// marking the view dirty, and sending `AudioCommand::ReloadNotes`.
    pub fn apply_automation_edits(&mut self, edits: Vec<AutomationEdit>) -> Vec<UndoAction> {
        let mut actions = Vec::new();
        for edit in edits {
            let action = if matches!(
                &edit,
                AutomationEdit::NodeAdd { .. }
                    | AutomationEdit::NodeMove { .. }
                    | AutomationEdit::NodeMoveBatch { .. }
                    | AutomationEdit::NodeCycleShape { .. }
                    | AutomationEdit::NodeSetShape { .. }
                    | AutomationEdit::NodeDelete { .. }
            ) {
                self.apply_node_automation_edit(edit)
            } else {
                self.apply_track_automation_edit(edit)
            };
            if let Some(action) = action {
                actions.push(action);
            }
        }
        actions
    }

    /// 轨道/Conductor 自动化编辑（非 Node* 变体）。
    fn apply_track_automation_edit(&mut self, edit: AutomationEdit) -> Option<UndoAction> {
        match edit {
            AutomationEdit::Add {
                track_idx,
                target,
                tick,
                value,
                shape,
            } => self.put_automation_event_value(track_idx as usize, target, tick, value, shape),
            AutomationEdit::Move {
                track_idx,
                lane_idx,
                target,
                old_tick,
                new_tick,
                new_value,
            } => self.move_automation_event(
                track_idx as usize,
                lane_idx,
                &target,
                old_tick,
                new_tick,
                new_value,
            ),
            AutomationEdit::MoveBatch {
                track_idx,
                lane_idx,
                target,
                moves,
            } => self.move_automation_events_batch(track_idx as usize, lane_idx, &target, &moves),
            AutomationEdit::CycleShape {
                track_idx,
                lane_idx,
                target,
                tick,
            } => {
                let lane = if matches!(target, yinhe_types::AutomationTarget::Tempo) {
                    Some(&self.data.model.conductor.tempo)
                } else {
                    self.data
                        .model
                        .tracks
                        .get(track_idx as usize)
                        .and_then(|t| t.automation_lanes.get(lane_idx))
                };
                let evt = lane.and_then(|l| l.events.iter().find(|e| e.tick == tick));
                let next = evt.map(|evt| next_step_shape(evt.shape))?;
                self.set_automation_shape(track_idx as usize, lane_idx, &target, tick, next)
            }
            AutomationEdit::SetShape {
                track_idx,
                lane_idx,
                target,
                tick,
                shape,
            } => self.set_automation_shape(track_idx as usize, lane_idx, &target, tick, shape),
            AutomationEdit::Delete {
                track_idx,
                lane_idx,
                target,
                tick,
            } => self.delete_automation_event(track_idx as usize, lane_idx, &target, tick),
            _ => None,
        }
    }

    /// 混音节点自动化编辑（Node* 变体）。
    fn apply_node_automation_edit(&mut self, edit: AutomationEdit) -> Option<UndoAction> {
        match edit {
            AutomationEdit::NodeAdd {
                node,
                target,
                tick,
                value,
                shape,
            } => self.put_mixer_automation_event_value(node, target, tick, value, shape),
            AutomationEdit::NodeMove {
                node,
                lane_idx,
                target,
                old_tick,
                new_tick,
                new_value,
            } => self.move_mixer_automation_event(
                node, lane_idx, &target, old_tick, new_tick, new_value,
            ),
            AutomationEdit::NodeMoveBatch {
                node,
                lane_idx,
                target,
                moves,
            } => self.move_mixer_automation_events_batch(node, lane_idx, &target, &moves),
            AutomationEdit::NodeCycleShape {
                node,
                lane_idx,
                target,
                tick,
            } => {
                let lane = self.mixer.node(node).and_then(|node| {
                    node.automation
                        .iter()
                        .find(|lane| lane.target == target)
                        .or_else(|| node.automation.get(lane_idx))
                });
                let evt = lane.and_then(|l| l.events.iter().find(|e| e.tick == tick));
                let next = evt.map(|evt| next_step_shape(evt.shape))?;
                self.set_mixer_automation_shape(node, lane_idx, &target, tick, next)
            }
            AutomationEdit::NodeSetShape {
                node,
                lane_idx,
                target,
                tick,
                shape,
            } => self.set_mixer_automation_shape(node, lane_idx, &target, tick, shape),
            AutomationEdit::NodeDelete {
                node,
                lane_idx,
                target,
                tick,
            } => self.delete_mixer_automation_event(node, lane_idx, &target, tick),
            _ => None,
        }
    }

    /// 对面板选框内的锚点批量应用表达式编辑（Info 面板选框编辑）。
    ///
    /// `ops` 在显示值域输入（Tempo 为 BPM，其余为绑定表上限内的原始值），
    /// 写回 lane 时归一化（除 Tempo）。
    ///
    /// Value 仅改值；Tick 改 tick（保持 value）。加减 uniform 时选框
    /// 跟随平移，乘除/赋值（非 uniform）时选框不动。
    /// 返回单个 UndoAction（AutomationDelta），调用方 push 到 history。
    pub fn apply_anchor_field_edit(
        &mut self,
        panel_idx: usize,
        field: AnchorField,
        ops: &[NumOp],
    ) -> Option<UndoAction> {
        let panel = self.edit.controller_panels.get(panel_idx)?;
        if panel.show_velocity || panel.anchor_sel_rects.is_empty() {
            return None;
        }
        let target = panel.selected_target.clone();
        let (track_idx, lane_idx) = self.locate_anchor_lane(&target)?;

        let events = if matches!(target, AutomationTarget::Tempo) {
            &self.data.model.conductor.tempo.events
        } else {
            &self.data.model.tracks[track_idx as usize].automation_lanes[lane_idx].events
        };
        // lane 存归一化值（Tempo 为 BPM 原值，不归一化）：Info 面板按
        // 显示值输入，这里换算。
        let display_max = target.display_max_or_bound();
        let (moves, uniform_tick, uniform_value) =
            collect_anchor_moves(events, panel, &target, field, ops, display_max);
        if moves.is_empty() {
            return None;
        }

        let action =
            self.move_automation_events_batch(track_idx as usize, lane_idx, &target, &moves)?;

        // 选框跟随：加减 uniform → tick/value 范围平移
        if let Some(dt) = uniform_tick {
            self.edit.offset_anchor_ticks(panel_idx, dt);
        }
        if let Some(dv) = uniform_value {
            self.edit.offset_anchor_values(panel_idx, dv);
        }
        Some(action)
    }

    /// 定位锚点所属的 (track, lane)；Tempo 固定 conductor（0,0）。
    fn locate_anchor_lane(&self, target: &AutomationTarget) -> Option<(u16, usize)> {
        if matches!(target, AutomationTarget::Tempo) {
            return Some((0, 0));
        }
        // 自动化只在主音轨于 PR 可见且不是 Master 时可编辑。
        let track_idx = self
            .edit
            .main_track()
            .filter(|&t| Some(t) != self.edit.track_cache.conductor_idx)
            .filter(|&t| {
                self.edit
                    .track_pianoroll_visible
                    .get(t as usize)
                    .copied()
                    .unwrap_or(false)
            })?;
        let lanes = &self
            .data
            .model
            .tracks
            .get(track_idx as usize)?
            .automation_lanes;
        let lane_idx = yinhe_types::AutomationLane::index_by_target(lanes, target)?;
        Some((track_idx, lane_idx))
    }

    /// AM 变速：把面板选框时间跨度缩放为 `new_span`，选中锚点相对起点等比缩放。
    ///
    /// `anchor_sel_rects` 的 tick 范围同步缩放（value_range 不动）。
    /// 返回单个 UndoAction（AutomationDelta），调用方 push 到 history。
    pub fn rescale_anchor_span(&mut self, panel_idx: usize, new_span: u64) -> Option<UndoAction> {
        let panel = self.edit.controller_panels.get(panel_idx)?;
        if panel.show_velocity || panel.anchor_sel_rects.is_empty() {
            return None;
        }
        let target = panel.selected_target.clone();
        let rects = panel.anchor_sel_rects.clone();

        let mut t0 = f64::INFINITY;
        let mut t1 = f64::NEG_INFINITY;
        for r in &rects {
            t0 = t0.min(r.tick_start.min(r.tick_end));
            t1 = t1.max(r.tick_start.max(r.tick_end));
        }
        let span = (t1 - t0) as u64;
        if span == 0 || new_span == span || new_span == 0 {
            return None;
        }
        let factor = new_span as f64 / span as f64;

        // 定位 lane：与 apply_anchor_field_edit 共用同一份 (track, target) 解析。
        let (track_idx, lane_idx) = self.locate_anchor_lane(&target)?;

        let events = if matches!(target, AutomationTarget::Tempo) {
            &self.data.model.conductor.tempo.events
        } else {
            &self.data.model.tracks[track_idx as usize].automation_lanes[lane_idx].events
        };
        let scale_tick = |t: u32| -> u32 {
            let s = (t0 + (t as f64 - t0) * factor).round();
            if s > u32::MAX as f64 {
                u32::MAX
            } else if s < 0.0 {
                0
            } else {
                s as u32
            }
        };
        let mut moves: Vec<(u32, u32, f32)> = Vec::new();
        for ev in events {
            // 成员态按 id 判定；矩形态回退选框几何。
            if !panel.accepts_anchor(ev) {
                continue;
            }
            let new_tick = scale_tick(ev.tick);
            if new_tick != ev.tick {
                moves.push((ev.tick, new_tick, ev.value));
            }
        }
        if moves.is_empty() {
            return None;
        }
        let action =
            self.move_automation_events_batch(track_idx as usize, lane_idx, &target, &moves)?;

        // 选框 rect 缩放（tick 范围）
        self.edit.scale_anchor_ticks(panel_idx, t0, factor);
        Some(action)
    }
}

/// 在 lane 内批量移动事件，返回 (before, after) 供 undo。
///
/// - 任一源的 old_tick 不存在或重复：整批拒绝，不写入其他目标；
/// - 无实际变化（同 tick 同值）不产生操作；
/// - 同 tick 冲突按输入顺序后写覆盖（不取 max），冲突旧事件进 before；
/// - 批内多个移动落到同一 tick 时也按后者覆盖，仍保留所有被移动旧事件在 before。
fn move_events_in_lane(
    lane: &mut yinhe_types::AutomationLane,
    _target: &yinhe_types::AutomationTarget,
    moves: &[(u32, u32, f32)],
) -> Option<(Vec<AutomationEvent>, Vec<AutomationEvent>)> {
    if moves.is_empty() {
        return None;
    }
    let mut originals: Vec<AutomationEvent> = Vec::with_capacity(moves.len());
    let mut seen_old: HashSet<u32> = HashSet::new();
    for (old_tick, _, _) in moves {
        if !seen_old.insert(*old_tick) {
            return None; // 同一源 tick 重复出现，目标有歧义
        }
        let ev = lane.events.iter().find(|e| e.tick == *old_tick).copied()?;
        originals.push(ev);
    }
    // 过滤无实际变化的 move（同 tick 同值）。
    let mut active: Vec<(usize, u32, u32, f32)> = Vec::new();
    for (i, &(old_tick, new_tick, value)) in moves.iter().enumerate() {
        if old_tick == new_tick && originals[i].value == value {
            continue;
        }
        active.push((i, old_tick, new_tick, value));
    }
    if active.is_empty() {
        return None;
    }
    let old_ticks: HashSet<u32> = active.iter().map(|&(_, old, _, _)| old).collect();
    let mut before: Vec<AutomationEvent> = Vec::new();
    // 所有实际移动的旧事件进 before。
    for &(i, old_tick, _, _) in &active {
        let _ = old_tick;
        before.push(originals[i]);
    }
    // 落在未移动旧事件上的冲突项进 before（将被新移动事件覆盖）。
    let mut conflicts: HashSet<u32> = HashSet::new();
    for &(_, _, new_tick, _) in &active {
        if old_ticks.contains(&new_tick) || !conflicts.insert(new_tick) {
            continue;
        }
        if let Some(ev) = lane.events.iter().find(|e| e.tick == new_tick).copied() {
            before.push(ev);
        }
    }
    // 批内同 new_tick：按输入顺序后写覆盖，沿用该移动事件的 id/shape。
    let mut merged: BTreeMap<u32, AutomationEvent> = BTreeMap::new();
    for (i, _old_tick, new_tick, value) in active {
        let orig = originals[i];
        let evt = AutomationEvent {
            id: orig.id,
            tick: new_tick,
            value,
            shape: orig.shape,
        };
        merged.insert(new_tick, evt);
    }
    // 先移除所有实际移动的旧 tick，再移除冲突 tick，最后插入合并结果。
    lane.events.retain(|e| !old_ticks.contains(&e.tick));
    let new_ticks: HashSet<u32> = merged.keys().copied().collect();
    lane.events.retain(|e| !new_ticks.contains(&e.tick));
    let mut after: Vec<AutomationEvent> = Vec::with_capacity(merged.len());
    let mut out = Vec::with_capacity(lane.events.len() + merged.len());
    let mut old_iter = std::mem::take(&mut lane.events).into_iter().peekable();
    for (new_tick, evt) in merged {
        while old_iter.peek().is_some_and(|e| e.tick < new_tick) {
            if let Some(old) = old_iter.next() {
                out.push(old);
            }
        }
        after.push(evt);
        out.push(evt);
    }
    out.extend(old_iter);
    lane.events = out;
    before.sort_by_key(|e| e.tick);
    Some((before, after))
}

/// Step ↔ Curve 直线（偏移量 0,0,0,0）的形状轮换。
fn next_step_shape(shape: yinhe_types::SegmentShape) -> yinhe_types::SegmentShape {
    match shape {
        yinhe_types::SegmentShape::Step => yinhe_types::SegmentShape::linear_curve(),
        yinhe_types::SegmentShape::Curve { .. } => yinhe_types::SegmentShape::Step,
    }
}

/// 计算选框内锚点的移动量；返回 (moves, uniform tick 增量, uniform value 增量)。
type AnchorMoves = (Vec<(u32, u32, f32)>, Option<i64>, Option<f32>);

fn collect_anchor_moves(
    events: &[AutomationEvent],
    panel: &yinhe_types::AutomationPanelView,
    target: &AutomationTarget,
    field: AnchorField,
    ops: &[NumOp],
    display_max: f32,
) -> AnchorMoves {
    let mut moves: Vec<(u32, u32, f32)> = Vec::new();
    let mut uniform_tick: Option<i64> = None;
    let mut uniform_value: Option<f32> = None;
    for ev in events {
        // 成员态按 id 判定（落点锚点不纳入）；矩形态回退选框几何。
        if !panel.accepts_anchor(ev) {
            continue;
        }
        let (new_tick, new_value) = match field {
            AnchorField::Value => {
                let cur = target.to_display_value(ev.value) as f64;
                let display = apply_ops(ops, cur).clamp(0.0, display_max as f64) as f32;
                (ev.tick, target.from_display_value(display))
            }
            AnchorField::Tick => {
                let t = apply_ops_round(ops, ev.tick as f64).clamp(0.0, u32::MAX as f64) as u32;
                (t, ev.value)
            }
        };
        if new_tick == ev.tick && new_value == ev.value {
            continue;
        }
        moves.push((ev.tick, new_tick, new_value));
        if field == AnchorField::Tick {
            let d = new_tick as i64 - ev.tick as i64;
            match uniform_tick {
                None => uniform_tick = Some(d),
                Some(u) if u != d => uniform_tick = None,
                _ => {}
            }
        } else {
            let d = new_value - ev.value;
            match uniform_value {
                None => uniform_value = Some(d),
                Some(u) if (u - d).abs() > 1e-4 => uniform_value = None,
                _ => {}
            }
        }
    }
    (moves, uniform_tick, uniform_value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;
    use yinhe_core::{ConductorData, TrackData, YinModel};
    use yinhe_types::{
        AnchorSelRect, AutomationEvent, AutomationLane, AutomationPanelView, AutomationTarget,
        SegmentShape, TimeSigEvent,
    };

    fn make_doc_with_anchor() -> Document {
        let model = YinModel {
            conductor: Arc::new(ConductorData {
                tempo: AutomationLane {
                    target: AutomationTarget::Tempo,
                    track: 0,
                    events: vec![AutomationEvent {
                        id: 0,
                        tick: 0,
                        value: 120.0,
                        shape: SegmentShape::Step,
                    }],
                },
                time_sig: vec![TimeSigEvent {
                    tick: 0,
                    numerator: 4,
                    denominator: 2,
                }],
                key_sig: Vec::new(),
                markers: Vec::new(),
                lyrics: Vec::new(),
                chord: Vec::new(),
            }),
            tracks: vec![Arc::new({
                let mut t = TrackData::new(0, 0);
                t.name = "t".to_string();
                t.automation_lanes.push(AutomationLane {
                    target: AutomationTarget::CC { controller: 7 },
                    track: 0,
                    events: vec![
                        AutomationEvent {
                            id: 0,
                            tick: 100,
                            value: 64.0 / 127.0,
                            shape: SegmentShape::Step,
                        },
                        AutomationEvent {
                            id: 0,
                            tick: 200,
                            value: 96.0 / 127.0,
                            shape: SegmentShape::Step,
                        },
                    ],
                });
                t
            })],
            ..Default::default()
        };

        Document {
            data: crate::project_data::ProjectData::new(
                Arc::new(model),
                Default::default(),
                Default::default(),
            ),
            edit: crate::edit_state::EditState {
                track_visible: vec![true],
                track_pianoroll_visible: vec![true],
                track_selected: [0u16].into_iter().collect(),
                controller_panels: vec![AutomationPanelView {
                    show_velocity: false,
                    selected_target: AutomationTarget::CC { controller: 7 },
                    anchor_sel_rects: vec![AnchorSelRect {
                        tick_start: 0.0,
                        tick_end: 250.0,
                        value_range: Some((0.0, 1.0)),
                        include_tick_end: false,
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            },
            history: crate::history::UndoStack::new(),
            file_name: "test".into(),
            file_path: None,
            mixer: Default::default(),
            mixer_dirty: false,
            mixer_revision: 0,
            doc_id: 0,
            density: Default::default(),
            density_pr: Default::default(),
        }
    }

    /// 批量 upsert：同 tick 覆盖，一次 undo 能完整恢复被覆盖的旧事件。
    #[test]
    fn upsert_automation_events_batch_undo_restores_overwritten() {
        let mut doc = make_doc_with_anchor();
        let target = AutomationTarget::CC { controller: 7 };
        let linear = SegmentShape::Curve {
            x1: 0.0,
            y1: 0.0,
            x2: 0.0,
            y2: 0.0,
        };
        let events = vec![
            AutomationEvent {
                id: 0,
                tick: 100,
                value: 0.7,
                shape: linear,
            },
            AutomationEvent {
                id: 0,
                tick: 150,
                value: 0.5,
                shape: linear,
            },
            AutomationEvent {
                id: 0,
                tick: 200,
                value: 0.9,
                shape: linear,
            },
        ];
        let before = doc.capture_snapshot();
        let action = doc
            .upsert_automation_events_batch(0, target.clone(), &events)
            .expect("应写入");
        doc.push_undo(action, "test", before);
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        assert_eq!(lane.events.len(), 3);
        assert!((lane.events[0].value - 0.7).abs() < 1e-6);
        assert!((lane.events[2].value - 0.9).abs() < 1e-6);

        doc.undo();
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        assert_eq!(lane.events.len(), 2, "undo 只恢复原有两个锚点");
        assert!((lane.events[0].value - 64.0 / 127.0).abs() < 1e-6);
        assert!((lane.events[1].value - 96.0 / 127.0).abs() < 1e-6);
    }

    /// 事件列表改已有锚点：允许降低/升高，保留原 id 与 shape。
    #[test]
    fn set_automation_event_value_allows_decrease_and_keeps_shape() {
        let mut doc = make_doc_with_anchor();
        let target = AutomationTarget::CC { controller: 7 };
        let before_id = doc.data.model.tracks[0].automation_lanes[0].events[0].id;
        let before = doc.capture_snapshot();
        let action = doc
            .set_automation_event_value(0, target.clone(), 100, 40.0 / 127.0)
            .expect("降低已有锚点值应成功");
        doc.push_undo(action, "test", before);
        let event = doc.data.model.tracks[0].automation_lanes[0].events[0];
        assert!((event.value - 40.0 / 127.0).abs() < 1e-6);
        assert_eq!(event.id, before_id, "改值保留稳定的锚点 id");
        assert!(matches!(event.shape, SegmentShape::Step), "改值不重置形状");
        assert!(
            doc.set_automation_event_value(0, target.clone(), 100, 40.0 / 127.0)
                .is_none(),
            "值未变化不产生 undo"
        );
        assert!(
            doc.set_automation_event_value(0, target, 999, 0.5)
                .is_none(),
            "不存在的 tick 不新建锚点"
        );
        assert!(doc.undo());
        let event = doc.data.model.tracks[0].automation_lanes[0].events[0];
        assert!((event.value - 64.0 / 127.0).abs() < 1e-6);
    }

    /// 粘贴覆盖同 tick 值时保留旧形状；新 tick 才按插入形状新建。
    #[test]
    fn put_automation_event_value_keeps_existing_shape_and_inserts_new() {
        let mut doc = make_doc_with_anchor();
        let target = AutomationTarget::CC { controller: 7 };
        doc.put_automation_event_value(
            0,
            target.clone(),
            100,
            10.0 / 127.0,
            SegmentShape::linear_curve(),
        )
        .expect("覆盖已有 tick");
        let events = &doc.data.model.tracks[0].automation_lanes[0].events;
        assert_eq!(events.len(), 2);
        assert!((events[0].value - 10.0 / 127.0).abs() < 1e-6);
        assert!(
            matches!(events[0].shape, SegmentShape::Step),
            "覆盖保留旧形状"
        );
        doc.put_automation_event_value(0, target, 300, 0.5, SegmentShape::linear_curve())
            .expect("新 tick 插入");
        let events = &doc.data.model.tracks[0].automation_lanes[0].events;
        assert_eq!(events.len(), 3);
        assert_eq!(events[2].tick, 300);
        assert!(matches!(events[2].shape, SegmentShape::Curve { .. }));
    }

    #[test]
    fn upsert_automation_same_tick_last_write_and_noop() {
        let mut doc = make_doc_with_anchor();
        let target = AutomationTarget::CC { controller: 7 };
        let rev = doc.data.revision;
        // 低值后写覆盖已有高值（不再取 max）。
        assert!(
            doc.upsert_automation_event(
                0,
                target.clone(),
                AutomationEvent {
                    id: 0,
                    tick: 100,
                    value: 0.1,
                    shape: SegmentShape::Step,
                },
            )
            .is_some()
        );
        assert_eq!(doc.data.revision, rev + 1);
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        assert!((lane.events[0].value - 0.1).abs() < 1e-6);
        // 相同值/形状再次写入不是实际变化：不返回 action、不 bump revision。
        let rev = doc.data.revision;
        assert!(
            doc.upsert_automation_event(
                0,
                target.clone(),
                AutomationEvent {
                    id: 0,
                    tick: 100,
                    value: 0.1,
                    shape: SegmentShape::Step,
                },
            )
            .is_none()
        );
        assert_eq!(doc.data.revision, rev, "无变化不置脏");
        // 高值同样后写覆盖。
        assert!(
            doc.upsert_automation_event(
                0,
                target,
                AutomationEvent {
                    id: 0,
                    tick: 100,
                    value: 1.0,
                    shape: SegmentShape::Step,
                },
            )
            .is_some()
        );
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        assert!((lane.events[0].value - 1.0).abs() < 1e-6);
    }

    #[test]
    fn move_automation_onto_occupied_tick_last_write_and_noop() {
        let mut doc = make_doc_with_anchor();
        let target = AutomationTarget::CC { controller: 7 };
        let moved_id = doc.data.model.tracks[0].automation_lanes[0].events[0].id;
        let action = doc
            .move_automation_event(0, 0, &target, 100, 200, 0.1)
            .expect("应移动");
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        assert_eq!(lane.events.len(), 1, "同 tick 必须合并");
        assert!(
            (lane.events[0].value - 0.1).abs() < 1e-6,
            "后写新值覆盖冲突项，不取 max"
        );
        assert_eq!(lane.events[0].id, moved_id, "移动保留源事件 id");
        // undo 必须同时恢复被移动事件与冲突项原值。
        match action {
            UndoAction::Automation(delta) => {
                assert_eq!(delta.before.len(), 2);
                assert_eq!(delta.after.len(), 1);
            }
            _ => panic!("应为 Automation delta"),
        }
        // 同 tick 同值无变化：不写历史/不置脏。
        let rev = doc.data.revision;
        assert!(
            doc.move_automation_event(0, 0, &target, 200, 200, 0.1)
                .is_none()
        );
        assert_eq!(doc.data.revision, rev);
        // 源 tick 消失：停止，不写其他对象。
        assert!(
            doc.move_automation_event(0, 0, &target, 999, 300, 0.5)
                .is_none()
        );
        assert_eq!(doc.data.revision, rev);
        assert_eq!(doc.data.model.tracks[0].automation_lanes[0].events.len(), 1);
    }

    #[test]
    fn batch_move_last_write_rejects_missing_and_identity_noop() {
        let mut doc = make_doc_with_anchor();
        let target = AutomationTarget::CC { controller: 7 };
        let rev = doc.data.revision;
        // 任一源消失整批拒绝（不部分写入）。
        assert!(
            doc.move_automation_events_batch(0, 0, &target, &[(100, 300, 0.2), (999, 400, 0.3)])
                .is_none()
        );
        assert_eq!(doc.data.revision, rev);
        assert_eq!(doc.data.model.tracks[0].automation_lanes[0].events.len(), 2);
        // 空批次/恒等批次无变化。
        assert!(
            doc.move_automation_events_batch(0, 0, &target, &[])
                .is_none()
        );
        assert!(
            doc.move_automation_events_batch(
                0,
                0,
                &target,
                &[(100, 100, 64.0 / 127.0), (200, 200, 96.0 / 127.0)]
            )
            .is_none()
        );
        assert_eq!(doc.data.revision, rev);
        // 同 new_tick 按输入顺序后写覆盖：0.2 后 0.8 → 0.8。
        let before = doc.capture_snapshot();
        let action = doc
            .move_automation_events_batch(0, 0, &target, &[(100, 300, 0.2), (200, 300, 0.8)])
            .expect("移动应成功");
        match &action {
            UndoAction::Automation(delta) => {
                assert_eq!(delta.before.len(), 2);
                assert_eq!(delta.after.len(), 1);
            }
            _ => panic!("应为 Automation delta"),
        }
        doc.push_undo(action, "test", before);
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        assert_eq!(lane.events.len(), 1);
        assert_eq!(lane.events[0].tick, 300);
        assert!(
            (lane.events[0].value - 0.8).abs() < 1e-6,
            "后者覆盖不取 max"
        );
        doc.undo();
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        assert_eq!(lane.events.len(), 2);
        assert_eq!(lane.events[0].tick, 100);
        assert_eq!(lane.events[1].tick, 200);
        // 冲突（目标 tick 已有非移动事件）：新值覆盖并进入 before。
        let action = doc
            .move_automation_events_batch(0, 0, &target, &[(100, 200, 0.05)])
            .expect("冲突移动");
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        assert_eq!(lane.events.len(), 1);
        assert_eq!(lane.events[0].tick, 200);
        assert!((lane.events[0].value - 0.05).abs() < 1e-6);
        match action {
            UndoAction::Automation(delta) => assert_eq!(delta.before.len(), 2),
            _ => panic!("应为 Automation delta"),
        }
    }

    #[test]
    fn apply_add_edits_upsert_existing_tick_and_noop_no_history() {
        let mut doc = make_doc_with_anchor();
        let target = AutomationTarget::CC { controller: 7 };
        let rev = doc.data.revision;
        // 同 tick 的 Add 覆盖已有值（不产生重复锚点），保留原形状/id。
        let before = doc.capture_snapshot();
        let actions = doc.apply_automation_edits(vec![AutomationEdit::Add {
            track_idx: 0,
            target: target.clone(),
            tick: 100,
            value: 0.2,
            shape: SegmentShape::linear_curve(),
        }]);
        assert_eq!(actions.len(), 1);
        assert!(doc.data.revision > rev);
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        assert_eq!(lane.events.len(), 2, "不得产生同 tick 重复锚点");
        assert!((lane.events[0].value - 0.2).abs() < 1e-6);
        assert!(
            matches!(lane.events[0].shape, SegmentShape::Step),
            "覆盖保留原形状"
        );
        assert_eq!(lane.events[1].tick, 200, "旁观锚点不变");
        doc.push_automation_actions(actions, "add", before);
        assert!(doc.undo());
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        assert!((lane.events[0].value - 64.0 / 127.0).abs() < 1e-6);
        assert!(doc.redo());
        // 相同值再次 Add：无实际变化，不产生 action、不 bump revision。
        let rev = doc.data.revision;
        let actions = doc.apply_automation_edits(vec![AutomationEdit::Add {
            track_idx: 0,
            target: target.clone(),
            tick: 100,
            value: 0.2,
            shape: SegmentShape::linear_curve(),
        }]);
        assert!(actions.is_empty());
        assert_eq!(doc.data.revision, rev);
        // 新 tick 插入并按插入形状保存。
        let actions = doc.apply_automation_edits(vec![AutomationEdit::Add {
            track_idx: 0,
            target,
            tick: 300,
            value: 0.7,
            shape: SegmentShape::linear_curve(),
        }]);
        assert_eq!(actions.len(), 1);
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        assert_eq!(lane.events.len(), 3);
        assert_eq!(lane.events[2].tick, 300);
        assert!(matches!(lane.events[2].shape, SegmentShape::Curve { .. }));
    }

    #[test]
    fn put_automation_event_value_same_value_is_noop() {
        let mut doc = make_doc_with_anchor();
        let target = AutomationTarget::CC { controller: 7 };
        let rev = doc.data.revision;
        assert!(
            doc.put_automation_event_value(
                0,
                target,
                100,
                64.0 / 127.0,
                SegmentShape::linear_curve()
            )
            .is_none()
        );
        assert_eq!(doc.data.revision, rev);
        assert_eq!(doc.data.model.tracks[0].automation_lanes[0].events.len(), 2);
    }

    #[test]
    fn batch_upsert_same_tick_last_write_not_max() {
        let mut doc = make_doc_with_anchor();
        let target = AutomationTarget::CC { controller: 7 };
        let action = doc
            .upsert_automation_events_batch(
                0,
                target,
                &[
                    AutomationEvent {
                        id: 0,
                        tick: 100,
                        value: 0.9,
                        shape: SegmentShape::Step,
                    },
                    AutomationEvent {
                        id: 0,
                        tick: 100,
                        value: 0.1,
                        shape: SegmentShape::Step,
                    },
                ],
            )
            .expect("应覆盖");
        assert!(matches!(action, UndoAction::Automation(_)));
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        assert!((lane.events[0].value - 0.1).abs() < 1e-6, "同批后写覆盖");
    }

    #[test]
    fn apply_anchor_field_edit_value_add() {
        let mut doc = make_doc_with_anchor();
        let ops = crate::num_expr::parse_num_expr("+10").unwrap();
        let action = doc
            .apply_anchor_field_edit(0, AnchorField::Value, &ops)
            .expect("should edit");
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        // Info 面板按显示值输入（+10 个 CC 单位），lane 存归一化值。
        assert!((lane.events[0].value - 74.0 / 127.0).abs() < 1e-6);
        assert!((lane.events[1].value - 106.0 / 127.0).abs() < 1e-6);
        assert!(matches!(action, UndoAction::Automation(_)));
    }

    #[test]
    fn apply_anchor_field_edit_value_uniform_moves_rect() {
        let mut doc = make_doc_with_anchor();
        let ops = crate::num_expr::parse_num_expr("-4").unwrap();
        doc.apply_anchor_field_edit(0, AnchorField::Value, &ops);
        let rect = doc.edit.controller_panels[0].anchor_sel_rects[0];
        let dv = -4.0 / 127.0;
        let (lo, hi) = rect.value_range.expect("rect 应有 value_range");
        assert!((lo - dv).abs() < 1e-6);
        assert!((hi - (1.0 + dv)).abs() < 1e-6);
    }

    #[test]
    fn apply_anchor_field_edit_tick_add_moves_rect() {
        let mut doc = make_doc_with_anchor();
        let ops = crate::num_expr::parse_num_expr("+50").unwrap();
        doc.apply_anchor_field_edit(0, AnchorField::Tick, &ops);
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        assert_eq!(lane.events[0].tick, 150);
        assert_eq!(lane.events[1].tick, 250);
        let rect = doc.edit.controller_panels[0].anchor_sel_rects[0];
        assert_eq!(rect.tick_start, 50.0);
        assert_eq!(rect.tick_end, 300.0);
    }

    #[test]
    fn apply_anchor_field_edit_tick_mul_keeps_rect() {
        let mut doc = make_doc_with_anchor();
        let ops = crate::num_expr::parse_num_expr("x2").unwrap();
        doc.apply_anchor_field_edit(0, AnchorField::Tick, &ops);
        // 100→200、200→400：delta 不同 → 选框不动
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        assert_eq!(lane.events[0].tick, 200);
        assert_eq!(lane.events[1].tick, 400);
        let rect = doc.edit.controller_panels[0].anchor_sel_rects[0];
        assert_eq!(rect.tick_start, 0.0);
        assert_eq!(rect.tick_end, 250.0);
    }

    #[test]
    fn apply_anchor_field_edit_no_selection_returns_none() {
        let mut doc = make_doc_with_anchor();
        doc.edit.controller_panels[0].anchor_sel_rects.clear();
        let ops = crate::num_expr::parse_num_expr("+10").unwrap();
        assert!(
            doc.apply_anchor_field_edit(0, AnchorField::Value, &ops)
                .is_none()
        );
    }

    #[test]
    fn rescale_anchor_span_doubles_ticks() {
        let mut doc = make_doc_with_anchor();
        // 跨度 250 → 500（×2）：锚点 100→200，200→400
        doc.rescale_anchor_span(0, 500).expect("should edit");
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        assert_eq!(lane.events[0].tick, 200);
        assert_eq!(lane.events[1].tick, 400);
        let rect = doc.edit.controller_panels[0].anchor_sel_rects[0];
        assert_eq!(rect.tick_start, 0.0);
        assert_eq!(rect.tick_end, 500.0);
    }

    #[test]
    fn rescale_anchor_span_same_span_returns_none() {
        let mut doc = make_doc_with_anchor();
        assert!(doc.rescale_anchor_span(0, 250).is_none());
    }

    #[test]
    fn rescale_anchor_undo_restores_rect() {
        let mut doc = make_doc_with_anchor();
        let before = doc.capture_snapshot();
        let action = doc.rescale_anchor_span(0, 500).expect("should edit");
        doc.push_undo(action, "rescale", before);
        assert!(doc.undo(), "undo 应成功");
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        assert_eq!(lane.events[0].tick, 100, "锚点 tick 恢复");
        let rect = doc.edit.controller_panels[0].anchor_sel_rects[0];
        assert_eq!(rect.tick_start, 0.0, "AM 选框恢复");
        assert_eq!(rect.tick_end, 250.0);
    }

    /// 给 lane 事件分配 id（生产路径由加载/编辑发号；直接构造的模型手动指定）。
    fn assign_lane_ids(doc: &mut Document) {
        let model = Arc::make_mut(&mut doc.data.model);
        let track = Arc::make_mut(&mut model.tracks[0]);
        for (i, e) in track.automation_lanes[0].events.iter_mut().enumerate() {
            e.id = i as u32 + 1;
        }
        model.next_automation_id = 10;
    }

    /// lane 增删后下标会漂移：编辑仍按 (track, target) 命中同一条 lane，
    /// 不能沿用请求里过期的 lane_idx。
    #[test]
    fn lane_editing_survives_index_shift() {
        let mut doc = make_doc_with_anchor(); // [CC7 @idx0]
        assign_lane_ids(&mut doc);
        let cc7 = AutomationTarget::CC { controller: 7 };
        let cc74 = AutomationTarget::CC { controller: 74 };
        let (idx74, _) = doc
            .add_automation_lane(0, cc74.clone())
            .expect("新增 CC74 lane");
        assert_eq!(idx74, 1);
        doc.add_automation_event(
            0,
            cc74.clone(),
            AutomationEvent {
                id: 0,
                tick: 300,
                value: 0.5,
                shape: SegmentShape::Step,
            },
        )
        .expect("写入 CC74 锚点");

        // 删除 CC7（下标 0）后再加回末尾：CC74 从 1 漂到 0，CC7 落到 1。
        doc.remove_automation_lane(0, 0).expect("删除 CC7");
        doc.add_automation_lane(0, cc7.clone())
            .expect("重新加入 CC7");
        let lanes = &doc.data.model.tracks[0].automation_lanes;
        assert_eq!(
            yinhe_types::AutomationLane::index_by_target(lanes, &cc74),
            Some(0)
        );
        assert_eq!(
            yinhe_types::AutomationLane::index_by_target(lanes, &cc7),
            Some(1)
        );

        // 请求携带过期 lane_idx=1：core 必须按 target 落到 CC74（现在在 0）。
        let curved = SegmentShape::Curve {
            x1: 0.1,
            y1: 0.0,
            x2: 0.0,
            y2: 0.0,
        };
        let before = doc.capture_snapshot();
        let actions = doc.apply_automation_edits(vec![AutomationEdit::SetShape {
            track_idx: 0,
            lane_idx: 1,
            target: cc74.clone(),
            tick: 300,
            shape: curved,
        }]);
        assert_eq!(actions.len(), 1, "编辑应命中 CC74");
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        assert_eq!(lane.target, cc74, "过期下标不得改到 CC7");
        assert_eq!(lane.events[0].shape, curved);

        // undo/redo 也按 target 恢复，不按过期下标。
        doc.push_undo(actions.into_iter().next().unwrap(), "shape", before);
        assert!(doc.undo());
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        assert_eq!(lane.events[0].shape, SegmentShape::Step, "撤销恢复原形状");
        assert!(doc.redo());
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        assert_eq!(lane.events[0].shape, curved, "重做回到新形状");
    }

    /// AM 框选与音符一致（半开）：marquee 不选右端锚点；单击的零宽选框选它。
    ///
    /// PR 自动化面板与 AR 展开 lane 共用 `materialize_anchor_pending`，
    /// 因此这一条同时覆盖两个入口。
    #[test]
    fn anchor_rect_is_half_open_unless_point_selected() {
        let mut doc = make_doc_with_anchor(); // 锚点 @100、@200
        assign_lane_ids(&mut doc);
        let lane = doc.data.model.tracks[0].automation_lanes[0].clone();

        let mut marquee = AutomationPanelView {
            show_velocity: false,
            selected_target: AutomationTarget::CC { controller: 7 },
            ..Default::default()
        };
        // 拖拽框选 [100, 200)：右端点 200 属于下一段。
        marquee.anchor_sel_rects = vec![AnchorSelRect {
            tick_start: 100.0,
            tick_end: 200.0,
            value_range: None,
            include_tick_end: false,
        }];
        marquee.materialize_anchor_pending(&lane);
        assert_eq!(marquee.anchor_member_count(), Some(1), "只选左端锚点");

        // 单击锚点产生的零宽选框：显式含右端，选中该 tick。
        let mut point = AutomationPanelView {
            show_velocity: false,
            selected_target: AutomationTarget::CC { controller: 7 },
            ..Default::default()
        };
        point.anchor_sel_rects = vec![AnchorSelRect {
            tick_start: 200.0,
            tick_end: 200.0,
            value_range: None,
            include_tick_end: true,
        }];
        point.materialize_anchor_pending(&lane);
        assert_eq!(point.anchor_member_count(), Some(1), "点选选中该锚点");
    }

    /// 回归：锚点成员态下选框平移到落点后再拖动，不会吸收落点处的锚点。
    /// （修复前逐次按选框几何重收集，落点路人锚点会被一起搬走。）
    #[test]
    fn materialized_anchor_selection_stable_across_moves() {
        let mut doc = make_doc_with_anchor();
        assign_lane_ids(&mut doc);
        // lane: id1@100（被框选）、id2@200（落点路人）。
        // 框选 [100,150) → 物化成员 = {id1}。
        doc.edit.controller_panels[0].anchor_sel_rects = vec![AnchorSelRect {
            tick_start: 100.0,
            tick_end: 150.0,
            value_range: None,
            include_tick_end: false,
        }];
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        doc.edit.controller_panels[0].materialize_anchor_pending(lane);
        assert_eq!(doc.edit.controller_panels[0].anchor_member_count(), Some(1));

        // 拖动提交：id1 100→250（避免与 id2@200 同 tick 覆盖），选框平移到落点。
        let target = AutomationTarget::CC { controller: 7 };
        doc.move_automation_events_batch(0, 0, &target, &[(100, 250, 64.0 / 127.0)])
            .expect("移动应成功");
        // 落点选框扩大覆盖到 id2@200（模拟第二轮拖动时的选框范围）。
        doc.edit.controller_panels[0].anchor_sel_rects[0].tick_start = 150.0;
        doc.edit.controller_panels[0].anchor_sel_rects[0].tick_end = 320.0;

        // 第二次拖动收集：成员态只认 id1，落点选框内的 id2 不得被吸收。
        let lane = &doc.data.model.tracks[0].automation_lanes[0];
        let selected: Vec<u32> = lane
            .events
            .iter()
            .filter(|e| doc.edit.controller_panels[0].accepts_anchor(e))
            .map(|e| e.id)
            .collect();
        assert_eq!(selected, vec![1], "落点选框内的 id2 不得被选中");
        assert!(
            lane.events.iter().any(|e| e.id == 2 && e.tick == 200),
            "id2 应留在原处"
        );
    }

    #[test]
    fn dense_cc_lod_scale_move_undo_redo_keeps_exact_events() {
        let mut doc = make_doc_with_anchor();
        let original: Vec<AutomationEvent> = (0..13u32)
            .map(|i| AutomationEvent {
                id: i + 1,
                tick: 100 + i * 2,
                value: (i as f32 + 1.0) * 7.0 / 127.0,
                shape: if i % 3 == 0 {
                    SegmentShape::from_css_bezier(0.25, 0.1, 0.25, 1.0)
                } else if i % 3 == 1 {
                    SegmentShape::linear_curve()
                } else {
                    SegmentShape::Step
                },
            })
            .collect();
        {
            let model = Arc::make_mut(&mut doc.data.model);
            let track = Arc::make_mut(&mut model.tracks[0]);
            track.automation_lanes[0].events = original.clone();
            model.next_automation_id = 100;
        }
        let target = AutomationTarget::CC { controller: 7 };
        let before = doc.capture_snapshot();
        let actions = doc.apply_automation_edits(vec![AutomationEdit::Move {
            track_idx: 0,
            lane_idx: 0,
            target: target.clone(),
            old_tick: 112,
            new_tick: 333,
            new_value: 0.42,
        }]);
        assert_eq!(actions.len(), 1);
        doc.push_undo(actions.into_iter().next().unwrap(), "dense move", before);

        let moved = doc.data.model.tracks[0].automation_lanes[0].events.clone();
        assert_eq!(moved.len(), original.len());
        assert!(!moved.iter().any(|e| e.tick == 112));
        let new_ev = moved
            .iter()
            .find(|e| e.tick == 333)
            .expect("应移动到新 tick");
        assert_eq!(new_ev.id, original[6].id, "移动保留锚点 id");
        assert!((new_ev.value - 0.42).abs() < 1e-6);
        for ev in original.iter().filter(|e| e.tick != 112) {
            assert!(moved.contains(ev), "无关事件不得被密集编辑误改：{ev:?}");
        }

        assert!(doc.undo());
        let undone = &doc.data.model.tracks[0].automation_lanes[0].events;
        assert_eq!(undone, &original, "undo 应逐事件恢复原始 lane");
        assert!(doc.redo());
        let redone = &doc.data.model.tracks[0].automation_lanes[0].events;
        assert_eq!(
            redone.iter().find(|e| e.tick == 333).map(|e| e.value),
            Some(0.42)
        );
        assert_eq!(redone.len(), original.len());
    }

    #[test]
    fn mixer_gain_lane_lives_on_lc_node_and_undoes() {
        let mut doc = Document::empty();
        let channel = doc.track_channel_id(1).expect("track 1 channel");
        let node = channel;
        let action = doc
            .add_mixer_automation_lane(
                node,
                yinhe_types::AutomationTarget::MixerGain { channel },
                0.75,
            )
            .expect("lane");
        let lane = doc
            .mixer
            .node(node)
            .and_then(|n| n.automation.first())
            .expect("lane");
        assert_eq!(lane.events[0].value, 0.75);

        action.reversed().redo(&mut doc);
        assert!(
            doc.mixer
                .node(node)
                .is_some_and(|n| n.automation.is_empty())
        );
    }
}
