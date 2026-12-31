//! Per-track metadata event editing: Lyrics / Chord.
//!
//! 与 `conductor_edit` 同样用全量 before/after 快照，
//! 因为歌词/和弦事件数量极少。
//!
//! popup 层自己用 `record_*_before` / `finalize_*_undo` 管理 undo 快照，
//! 这里只负责修改数据，不返回快照。

use std::sync::Arc;

use super::Document;
use super::event_edit::{track_delete_events, track_insert_event, track_set_event};

impl Document {
    /// 按 `old_tick` 找到 `track.lyrics` 事件并修改其字段。
    /// 未找到对应 tick 的事件时静默返回。
    pub fn set_lyrics_event(&mut self, track: u16, old_tick: u32, new_tick: u32, new_text: String) {
        track_set_event!(self, track, lyrics, old_tick, |event| {
            event.tick = new_tick;
            event.text = new_text;
        });
    }

    /// 按 `old_tick` 找到 `track.chord` 事件并修改其字段。
    /// 未找到对应 tick 的事件时静默返回。
    pub fn set_chord_event(&mut self, track: u16, old_tick: u32, new_tick: u32, new_text: String) {
        track_set_event!(self, track, chord, old_tick, |event| {
            event.tick = new_tick;
            event.text = new_text;
        });
    }

    // ── 批量删除（配合 event browser 多选）──

    /// 删除 `track.lyrics` 中所有 tick 在 `ticks` 集合内的事件。
    pub fn delete_lyrics_events(
        &mut self,
        track: u16,
        ticks: &std::collections::HashSet<u32>,
    ) -> (Vec<yinhe_types::LyricsEvent>, Vec<yinhe_types::LyricsEvent>) {
        track_delete_events!(self, track, lyrics, ticks)
    }

    /// 删除 `track.chord` 中所有 tick 在 `ticks` 集合内的事件。
    pub fn delete_chord_events(
        &mut self,
        track: u16,
        ticks: &std::collections::HashSet<u32>,
    ) -> (Vec<yinhe_types::ChordEvent>, Vec<yinhe_types::ChordEvent>) {
        track_delete_events!(self, track, chord, ticks)
    }

    /// 删除 `track.program_change` 中所有 tick 在 `ticks` 集合内的事件。
    pub fn delete_program_change_events(
        &mut self,
        track: u16,
        ticks: &std::collections::HashSet<u32>,
    ) -> (Vec<yinhe_types::PcEvent>, Vec<yinhe_types::PcEvent>) {
        let model = std::sync::Arc::make_mut(&mut self.data.model);
        let Some(td) = model.tracks.get_mut(track as usize) else {
            return (Vec::new(), Vec::new());
        };
        let td = std::sync::Arc::make_mut(td);
        let before = td.program_change.clone();
        td.program_change.retain(|e| !ticks.contains(&e.tick));
        for tick in ticks {
            yinhe_core::tick_order::remove_all_program_change_tokens(&mut td.tick_orders, *tick);
        }
        let after = td.program_change.clone();
        self.data.bump_revision();
        (before, after)
    }

    // ── 插入新事件（默认值）──

    /// 插入一个 per-track 歌词事件（默认空文本）。
    pub fn insert_lyrics_event(&mut self, track: u16, tick: u32) {
        track_insert_event!(
            self,
            track,
            lyrics,
            yinhe_types::LyricsEvent {
                tick,
                text: String::new(),
            }
        );
    }

    /// 插入一个 per-track 和弦事件（默认空文本）。
    pub fn insert_chord_event(&mut self, track: u16, tick: u32) {
        track_insert_event!(
            self,
            track,
            chord,
            yinhe_types::ChordEvent {
                tick,
                text: String::new(),
            }
        );
    }

    /// 插入一个 Program Change 事件（调用方提供 program；bank 默认 0）。
    pub fn insert_program_change_event(&mut self, track: u16, tick: u32, program: u8) {
        self.insert_program_change_event_full(
            track,
            yinhe_types::PcEvent {
                tick,
                program,
                bank_msb: 0,
                bank_lsb: 0,
            },
        );
    }

    /// 插入一个完整 PcEvent（保留调用方给的 Bank 缺省/显式值）。
    pub fn insert_program_change_event_full(&mut self, track: u16, event: yinhe_types::PcEvent) {
        let model = std::sync::Arc::make_mut(&mut self.data.model);
        let Some(td) = model.tracks.get_mut(track as usize) else {
            return;
        };
        let td = std::sync::Arc::make_mut(td);
        let tick = event.tick;
        td.program_change.push(event);
        td.program_change.sort_by_key(|e| e.tick);
        let ordinal = td
            .program_change
            .iter()
            .filter(|e| e.tick == tick)
            .count()
            .saturating_sub(1) as u16;
        yinhe_core::tick_order::insert_program_change_token(&mut td.tick_orders, tick, ordinal);
        self.data.bump_revision();
    }

    /// 按 `old_tick` 找到 `track.program_change` 事件并修改其 tick / program。
    /// 未找到对应 tick 的事件时静默返回。bank_msb / bank_lsb 保持不变。
    pub fn set_program_change_event(
        &mut self,
        track: u16,
        old_tick: u32,
        new_tick: u32,
        new_program: u8,
    ) {
        let model = std::sync::Arc::make_mut(&mut self.data.model);
        let Some(td) = model.tracks.get_mut(track as usize) else {
            return;
        };
        let td = std::sync::Arc::make_mut(td);
        let Some(idx) = td.program_change.iter().position(|e| e.tick == old_tick) else {
            return;
        };
        let old_ordinal = td.program_change[..idx]
            .iter()
            .filter(|e| e.tick == old_tick)
            .count() as u16;
        td.program_change[idx].tick = new_tick;
        td.program_change[idx].program = new_program;
        td.program_change.sort_by_key(|e| e.tick);
        if old_tick != new_tick {
            yinhe_core::tick_order::remove_program_change_token(
                &mut td.tick_orders,
                old_tick,
                old_ordinal,
            );
            let new_ordinal = td
                .program_change
                .iter()
                .filter(|e| e.tick == new_tick)
                .count()
                .saturating_sub(1) as u16;
            yinhe_core::tick_order::insert_program_change_token(
                &mut td.tick_orders,
                new_tick,
                new_ordinal,
            );
        }
        self.data.bump_revision();
    }

    /// 按显式身份（tick + 同 tick 第 `occurrence` 条）替换 PC 事件（含 Bank）。
    /// 找不到目标返回 false；值完全相同时不置脏。
    pub fn replace_program_change_event(
        &mut self,
        track: u16,
        old_tick: u32,
        occurrence: u16,
        new_event: yinhe_types::PcEvent,
    ) -> bool {
        let model = std::sync::Arc::make_mut(&mut self.data.model);
        let Some(td) = model.tracks.get_mut(track as usize) else {
            return false;
        };
        let td = std::sync::Arc::make_mut(td);
        let Some(idx) = td
            .program_change
            .iter()
            .enumerate()
            .filter(|(_, e)| e.tick == old_tick)
            .nth(usize::from(occurrence))
            .map(|(i, _)| i)
        else {
            return false;
        };
        if td.program_change[idx] == new_event {
            return false;
        }
        let old_ordinal = td.program_change[..idx]
            .iter()
            .filter(|e| e.tick == old_tick)
            .count() as u16;
        let move_tick = new_event.tick != old_tick;
        if move_tick {
            // 换 tick 时把该 PC 追加到目标 tick 末尾，身份顺序可按模型确定。
            td.program_change.remove(idx);
            let new_tick = new_event.tick;
            let insert_at = td.program_change.partition_point(|e| e.tick <= new_tick);
            td.program_change.insert(insert_at, new_event);
        } else {
            td.program_change[idx] = new_event;
        }
        td.program_change.sort_by_key(|e| e.tick);
        if move_tick {
            yinhe_core::tick_order::remove_program_change_token(
                &mut td.tick_orders,
                old_tick,
                old_ordinal,
            );
            let new_ordinal = td
                .program_change
                .iter()
                .filter(|e| e.tick == new_event.tick)
                .count()
                .saturating_sub(1) as u16;
            yinhe_core::tick_order::insert_program_change_token(
                &mut td.tick_orders,
                new_event.tick,
                new_ordinal,
            );
        }
        self.data.bump_revision();
        true
    }
}
