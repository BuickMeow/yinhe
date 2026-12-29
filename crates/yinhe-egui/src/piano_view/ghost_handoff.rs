//! PR 音符 Ghost 的松手交接状态。
//!
//! 渐进调度器只提供“底图是否已完整呈现当前数据”等呈现事实；预览的保存、
//! 保留、取消与清除全部在这里完成，避免把 Ghost 生命周期塞进 Ring/Detail
//! 状态机。仅在持有 PrRender 的 UI/渲染线程访问。

use std::collections::HashMap;

use yinhe_types::NoteSource;

pub(crate) type GhostNoteTuple = (u32, u32, u8, u16, u8);

/// 本帧底图与手势提供的只读呈现事实。
#[derive(Clone, Copy, Debug)]
pub(crate) struct GhostHandoffFacts {
    pub doc_id: u64,
    /// 底图本帧经渐进/重投影路径显示（不是 Blank/LegacyDraw）。
    pub display_active: bool,
    /// 当前隐藏集合为空（源音符本就显示在底图）。
    pub hidden_empty: bool,
    /// 底图前缓冲已完整呈现本帧数据版本。
    pub front_shows_data: bool,
}

/// 本帧应合成哪一份 Ghost 内容。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GhostHandoffChoice {
    Current,
    Retained,
    None,
}

#[derive(Clone, Debug)]
struct RetainedGhost {
    notes: Vec<GhostNoteTuple>,
    selected: bool,
    source_safe: bool,
}

#[derive(Default)]
pub(crate) struct GhostHandoff {
    doc_id: Option<u64>,
    retained: Option<RetainedGhost>,
    /// 最近一次拖动隐藏的源音符几何（用于 CPU render_thread 取消/恢复时
    /// 在新底图渲染完成前临时补位，避免源音符瞬时空缺）。
    hidden_sources: Vec<GhostNoteTuple>,
    /// 已确认当前显示的底图确实处于隐藏源状态。
    hidden_displayed: bool,
}

impl GhostHandoff {
    pub(crate) fn clear(&mut self) {
        self.retained = None;
        self.hidden_sources.clear();
        self.hidden_displayed = false;
    }

    #[cfg(test)]
    pub(crate) fn has_retained(&self) -> bool {
        self.retained.is_some()
    }

    pub(crate) fn retained(&self) -> Option<(&[GhostNoteTuple], bool)> {
        self.retained
            .as_ref()
            .map(|ghost| (ghost.notes.as_slice(), ghost.selected))
    }

    /// 记录当前拖动隐藏的源音符；仅在可枚举几何且未重复时生效。
    pub(crate) fn remember_hidden_sources(&mut self, hidden: &dyn yinhe_types::HiddenFilter) {
        let mut entries = Vec::new();
        if !hidden.hidden_entries(&mut entries) || entries.is_empty() {
            self.hidden_sources.clear();
            self.hidden_displayed = false;
            return;
        }
        let mut sources = Vec::with_capacity(entries.len());
        for entry in entries {
            if !entry.geometry_valid {
                self.hidden_sources.clear();
                self.hidden_displayed = false;
                return;
            }
            sources.push((
                entry.start_tick,
                entry.end_tick,
                entry.key,
                entry.track,
                entry.velocity,
            ));
        }
        self.hidden_sources = sources;
        self.hidden_displayed = false;
    }

    /// CPU 异步路径取消/恢复时，若旧底图仍隐藏源而恢复帧未完成，
    /// 返回仍存在于模型中的源音符作为临时补位预览（不冒充最新底图）。
    pub(crate) fn source_preview(
        &self,
        midi: Option<&dyn NoteSource>,
    ) -> Option<&[GhostNoteTuple]> {
        if !self.hidden_displayed
            || self.hidden_sources.is_empty()
            || !ghost_notes_match_model(midi, &self.hidden_sources)
        {
            return None;
        }
        Some(&self.hidden_sources)
    }

    /// 消费本帧当前手势预览并推进交接状态。`ghost_notes` 在拖动帧按移动
    /// 语义直接保存，避免大选区逐帧复制；无当前预览时仅在保留内容仍被模型
    /// 接受且底图未追平时继续保留。
    pub(crate) fn update(
        &mut self,
        facts: GhostHandoffFacts,
        ghost_notes: Vec<GhostNoteTuple>,
        ghost_selected: bool,
        midi: Option<&dyn NoteSource>,
    ) -> GhostHandoffChoice {
        if self.doc_id != Some(facts.doc_id) {
            self.doc_id = Some(facts.doc_id);
            self.clear();
        }
        if !facts.display_active {
            self.retained = None;
            return GhostHandoffChoice::None;
        }
        if facts.hidden_empty {
            if facts.front_shows_data {
                self.hidden_displayed = false;
            }
        } else {
            self.hidden_displayed = facts.front_shows_data;
        }
        if !ghost_notes.is_empty() {
            let source_safe = facts.hidden_empty || facts.front_shows_data;
            self.retained = Some(RetainedGhost {
                notes: ghost_notes,
                selected: ghost_selected,
                source_safe,
            });
            return GhostHandoffChoice::Current;
        }
        let retained_valid = self
            .retained
            .as_ref()
            .is_some_and(|ghost| ghost.source_safe && ghost_notes_match_model(midi, &ghost.notes));
        if !retained_valid || facts.front_shows_data {
            self.retained = None;
            return GhostHandoffChoice::None;
        }
        if self.retained.is_some() {
            GhostHandoffChoice::Retained
        } else {
            GhostHandoffChoice::None
        }
    }
}

/// 保留的 Ghost 内容是否已在当前模型中按相同几何/轨道/力度存在（含重复次数）。
///
/// 松手提交后模型包含预览目标；取消、提交被拦或目标变化时则不一致，应立刻
/// 丢弃保留 Ghost，不能把过期预览留在新底图上。
fn ghost_notes_match_model(midi: Option<&dyn NoteSource>, notes: &[GhostNoteTuple]) -> bool {
    let Some(midi) = midi else {
        return false;
    };
    if notes.is_empty() {
        return false;
    }
    let mut needed: HashMap<GhostNoteTuple, usize> = HashMap::new();
    for &note in notes {
        *needed.entry(note).or_insert(0) += 1;
    }
    needed
        .into_iter()
        .all(|((start, end, key, track, velocity), count)| {
            midi.key_notes(key)
                .range(start, start.saturating_add(1))
                .filter(|n| {
                    n.start_tick == start
                        && n.end_tick == end
                        && n.track == track
                        && n.velocity == velocity
                })
                .take(count)
                .count()
                == count
        })
}
