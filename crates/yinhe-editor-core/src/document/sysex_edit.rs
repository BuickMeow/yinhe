//! SysEx 稀疏事件编辑事务：显式 id 身份、草稿提交、撤销重做与轨道归属。

use std::collections::HashSet;
use std::sync::Arc;

use yinhe_core::SysexEvent;

use crate::history::{EventListDelta, EventListItem, EventListTarget, UndoAction};

use super::Document;

fn sysex_items(events: &[SysexEvent]) -> Vec<EventListItem> {
    events.iter().cloned().map(EventListItem::Sysex).collect()
}

impl Document {
    /// 当前 SysEx 列表快照（包含会话内显式 id，供编辑/草稿基线）。
    pub fn sysex_snapshot(&self) -> Vec<SysexEvent> {
        self.data.model.sysex_events.clone()
    }

    /// 下一个可用 SysEx 会话 id（窗口草稿分配新身份用）。
    pub fn sysex_next_id(&self) -> u32 {
        self.data.model.next_sysex_id.max(1)
    }

    pub fn sysex_event(&self, id: u32) -> Option<&SysexEvent> {
        self.data.model.sysex_events.iter().find(|e| e.id == id)
    }

    /// 用草稿原子替换 SysEx 列表（一次 undo）；校验状态字节与目标轨，
    /// 保留已有 id、为新事件/重复 id 分配新身份，按 (tick, track, id) 排序。
    /// 无实际变化或目标无效返回 None，不触碰模型/版本。
    pub fn apply_sysex_draft(&mut self, mut draft: Vec<SysexEvent>) -> Option<UndoAction> {
        let track_count = self.data.model.tracks.len();
        if draft
            .iter()
            .any(|e| e.track as usize >= track_count || !matches!(e.status, 0xF0 | 0xF7))
        {
            return None;
        }
        let model = Arc::make_mut(&mut self.data.model);
        let old_events = model.sysex_events.clone();
        model.assign_sysex_ids(&mut draft);
        draft.sort_by_key(|e| (e.tick, e.track, e.id));
        if draft == old_events {
            return None;
        }
        model.sysex_events = draft;
        let action = UndoAction::EventList(EventListDelta {
            target: EventListTarget::SysEx,
            old: sysex_items(&old_events),
            new: sysex_items(&model.sysex_events),
        });
        self.data.bump_revision();
        Some(action)
    }

    /// 草稿提交并立即压入历史（一次撤销）；无变化或无效返回 false。
    pub fn commit_sysex_draft_with_undo(&mut self, draft: Vec<SysexEvent>, label: &str) -> bool {
        let snapshot = self.capture_snapshot();
        let Some(action) = self.apply_sysex_draft(draft) else {
            return false;
        };
        self.push_undo(action, label, snapshot);
        true
    }

    /// 新增单个 SysEx（不自动补/删 F7；status 只允许 F0/F7）。
    pub fn add_sysex_event(
        &mut self,
        tick: u32,
        track: u16,
        status: u8,
        data: Vec<u8>,
    ) -> Option<UndoAction> {
        if !matches!(status, 0xF0 | 0xF7) || track as usize >= self.data.model.tracks.len() {
            return None;
        }
        let mut draft = self.sysex_snapshot();
        draft.push(SysexEvent {
            tick,
            track,
            status,
            data,
            id: 0,
        });
        self.apply_sysex_draft(draft)
    }

    /// 按显式 id 修改事件（tick/目标轨/status/原始载荷）；未变化返回 None。
    pub fn update_sysex_event(
        &mut self,
        id: u32,
        tick: u32,
        track: u16,
        status: u8,
        data: Vec<u8>,
    ) -> Option<UndoAction> {
        if !matches!(status, 0xF0 | 0xF7) || track as usize >= self.data.model.tracks.len() {
            return None;
        }
        let mut draft = self.sysex_snapshot();
        let ev = draft.iter_mut().find(|e| e.id == id)?;
        if ev.tick == tick && ev.track == track && ev.status == status && ev.data == data {
            return None;
        }
        ev.tick = tick;
        ev.track = track;
        ev.status = status;
        ev.data = data;
        self.apply_sysex_draft(draft)
    }

    /// 按显式 id 批量删除；目标为空或任一显式 id 已失效则整批拒绝，
    /// 不删除其他事件。全部目标存在时一次操作/一次撤销。
    pub fn delete_sysex_events(&mut self, ids: &[u32]) -> Option<UndoAction> {
        if ids.is_empty() {
            return None;
        }
        let id_set: HashSet<u32> = ids.iter().copied().collect();
        let mut draft = self.sysex_snapshot();
        if id_set.iter().any(|id| !draft.iter().any(|e| e.id == *id)) {
            return None;
        }
        draft.retain(|e| !id_set.contains(&e.id));
        self.apply_sysex_draft(draft)
    }

    /// 批量移动选中事件的时间（delta tick，夹到 0）或目标轨（None=保持原轨）。
    /// 任一 id 不存在或目标轨无效则整批拒绝，不写其他对象。
    pub fn move_sysex_events(
        &mut self,
        ids: &[u32],
        delta_tick: i64,
        target_track: Option<u16>,
    ) -> Option<UndoAction> {
        if ids.is_empty() {
            return None;
        }
        if let Some(track) = target_track
            && track as usize >= self.data.model.tracks.len()
        {
            return None;
        }
        let id_set: HashSet<u32> = ids.iter().copied().collect();
        let mut draft = self.sysex_snapshot();
        let mut changed = false;
        for id in &id_set {
            let ev = draft.iter_mut().find(|e| e.id == *id)?;
            let new_tick = (i64::from(ev.tick) + delta_tick).clamp(0, i64::from(u32::MAX)) as u32;
            let new_track = target_track.unwrap_or(ev.track);
            if new_tick != ev.tick || new_track != ev.track {
                ev.tick = new_tick;
                ev.track = new_track;
                changed = true;
            }
        }
        if !changed {
            return None;
        }
        self.apply_sysex_draft(draft)
    }

    /// 粘贴一组 SysEx 到目标 tick：`target_track = Some` 统一落到该轨，
    /// `None` 保留各事件原轨（仍校验轨道存在）；新分配 id，保留相对 tick 与
    /// status/原始载荷；不做 7-bit 或 F7 修复。任一目标无效整批拒绝。
    pub fn paste_sysex_events(
        &mut self,
        events: &[SysexEvent],
        tick: u32,
        target_track: Option<u16>,
    ) -> Option<UndoAction> {
        let track_count = self.data.model.tracks.len();
        if events.is_empty()
            || target_track.is_some_and(|track| track as usize >= track_count)
            || events.iter().any(|e| {
                !matches!(e.status, 0xF0 | 0xF7)
                    || (target_track.is_none() && e.track as usize >= track_count)
            })
        {
            return None;
        }
        let min_tick = events.iter().map(|e| e.tick).min().unwrap_or(0);
        let mut draft = self.sysex_snapshot();
        for ev in events {
            draft.push(SysexEvent {
                tick: tick.saturating_add(ev.tick.saturating_sub(min_tick)),
                track: target_track.unwrap_or(ev.track),
                status: ev.status,
                data: ev.data.clone(),
                id: 0,
            });
        }
        self.apply_sysex_draft(draft)
    }

    /// 按显式 id 复制选中事件（新 id，可偏移 tick/换轨），一次 undo。
    pub fn duplicate_sysex_events(
        &mut self,
        ids: &[u32],
        delta_tick: i64,
        target_track: Option<u16>,
    ) -> Option<UndoAction> {
        if ids.is_empty() {
            return None;
        }
        if let Some(track) = target_track
            && track as usize >= self.data.model.tracks.len()
        {
            return None;
        }
        let id_set: HashSet<u32> = ids.iter().copied().collect();
        let mut copies = Vec::with_capacity(id_set.len());
        for ev in &self.data.model.sysex_events {
            if id_set.contains(&ev.id) {
                let mut copy = ev.clone();
                copy.id = 0;
                copy.tick = (i64::from(ev.tick) + delta_tick).clamp(0, i64::from(u32::MAX)) as u32;
                if let Some(track) = target_track {
                    copy.track = track;
                }
                copies.push(copy);
            }
        }
        if copies.len() != id_set.len() {
            return None; // 选中目标消失：整批拒绝
        }
        let mut draft = self.sysex_snapshot();
        draft.extend(copies);
        self.apply_sysex_draft(draft)
    }
}
