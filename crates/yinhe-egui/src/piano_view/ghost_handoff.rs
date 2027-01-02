//! PR 音符 Ghost 的按下/移动/松手/取消交接状态。
//!
//! 底图与手势只提供绑定实际采样纹理的呈现事实（[`SourcePresence`] /
//! [`displayed_matches_data`]）；这里按同一组规则决定底图是否已经承担源/目标
//! 呈现、是否需要补位，不用模式标签、线程存在或完整指纹是否相等推断。

#[cfg(test)]
use std::cell::Cell;
use std::collections::HashMap;

use yinhe_types::NoteSource;

use crate::gpu_view::{SourcePresence, displayed_matches_data};

pub(crate) type GhostNoteTuple = (u32, u32, u8, u16, u8);

/// 本帧底图与手势提供的只读呈现事实。
#[derive(Clone, Copy, Debug)]
pub(crate) struct GhostHandoffFacts {
    pub doc_id: u64,
    /// 底图本帧存在合法可展示画面。
    pub display_active: bool,
    /// 当前手势隐藏集合为空（源音符本就应显示在底图）。
    pub hidden_empty: bool,
    /// 底图像素相对当前手势隐藏集合的源可见关系。
    pub source_presence: SourcePresence,
    /// 底图已完整呈现当前数据版本（含隐藏集合），不要求视口相同。
    pub front_shows_data: bool,
    /// 本帧已算过的“保留目标 Ghost 仍全部存在于当前模型”事实，同帧复用。
    pub retained_in_model: bool,
}

/// 本帧应合成哪一份 Ghost 内容。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GhostHandoffChoice {
    /// 当前手势 Ghost（底图已不显示源，或手势本身不隐藏源）。
    Current,
    /// 松手提交后底图尚未追平时保留目标 Ghost。
    Retained,
    /// 取消/恢复后旧底图仍隐藏源，临时补位源音符。
    SourcePreview,
    /// 底图已经显示同一份音符，无须叠加（同位置仅一份）。
    CoveredByBase,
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
    /// 最近一次手势仍在使用的隐藏源音符几何。
    hidden_source_hash: Option<u64>,
    hidden_sources: Option<Vec<GhostNoteTuple>>,
    /// 底图已确认隐藏过这些源，取消恢复前可作为源补位预览。
    hidden_displayed: bool,
    #[cfg(test)]
    map_builds: Cell<u64>,
    #[cfg(test)]
    model_queries: Cell<u64>,
}

impl GhostHandoff {
    pub(crate) fn clear(&mut self) {
        self.retained = None;
        self.hidden_source_hash = None;
        self.hidden_sources = None;
        self.hidden_displayed = false;
    }

    fn release_hidden_sources(&mut self) {
        self.hidden_sources = None;
        self.hidden_source_hash = None;
        self.hidden_displayed = false;
    }

    #[cfg(test)]
    pub(crate) fn has_retained(&self) -> bool {
        self.retained.is_some()
    }

    #[cfg(test)]
    pub(crate) fn profile_stats(&self) -> (u64, u64) {
        (self.map_builds.get(), self.model_queries.get())
    }

    pub(crate) fn retained(&self) -> Option<(&[GhostNoteTuple], bool)> {
        self.retained
            .as_ref()
            .map(|ghost| (ghost.notes.as_slice(), ghost.selected))
    }

    /// 上一帧保留的目标 Ghost 是否已全部被当前模型接受（提交帧、非取消）。
    pub(crate) fn retained_still_in_model(&self, midi: Option<&dyn NoteSource>) -> bool {
        let Some(ghost) = self.retained.as_ref() else {
            return false;
        };
        #[cfg(test)]
        self.model_queries
            .set(self.model_queries.get().saturating_add(1));
        ghost_notes_match_model(midi, &ghost.notes)
    }

    /// 记录当前拖动隐藏的源音符；仅在可枚举几何、未重复且隐藏内容变化时
    /// 更新，避免拖动期间每帧复制隐藏集合。
    pub(crate) fn remember_hidden_sources(&mut self, hidden: &dyn yinhe_types::HiddenFilter) {
        let hash = hidden.hidden_hash();
        if hash != 0 && self.hidden_source_hash == Some(hash) {
            return;
        }
        self.release_hidden_sources();
        let mut fallback = Vec::new();
        let entries = if let Some(slice) = hidden.hidden_entries_slice() {
            slice
        } else {
            if !hidden.hidden_entries(&mut fallback) || fallback.is_empty() {
                return;
            }
            fallback.as_slice()
        };
        if entries.is_empty() || entries.iter().any(|entry| !entry.geometry_valid) {
            return;
        }
        self.hidden_sources = Some(
            entries
                .iter()
                .map(|entry| {
                    (
                        entry.start_tick,
                        entry.end_tick,
                        entry.key,
                        entry.track,
                        entry.velocity,
                    )
                })
                .collect(),
        );
        self.hidden_source_hash = Some(hash);
    }

    /// 取消/恢复时旧底图仍隐藏源而恢复帧未完成：返回模型仍存在的源音符几何。
    pub(crate) fn source_preview(
        &self,
        midi: Option<&dyn NoteSource>,
    ) -> Option<&[GhostNoteTuple]> {
        if !self.hidden_displayed {
            return None;
        }
        let sources = self.hidden_sources.as_deref()?;
        #[cfg(test)]
        self.model_queries
            .set(self.model_queries.get().saturating_add(1));
        ghost_notes_match_model(midi, sources).then_some(sources)
    }

    fn ghost_matches_sources(&self, ghost_notes: &[GhostNoteTuple]) -> bool {
        let Some(sources) = self.hidden_sources.as_deref() else {
            return false;
        };
        if ghost_notes.is_empty() || ghost_notes.len() != sources.len() {
            return false;
        }
        #[cfg(test)]
        self.map_builds.set(self.map_builds.get().saturating_add(1));
        let mut src: HashMap<GhostNoteTuple, usize> = HashMap::new();
        for &note in sources {
            *src.entry(note).or_insert(0) += 1;
        }
        for &note in ghost_notes {
            let Some(count) = src.get_mut(&note) else {
                return false;
            };
            if *count == 0 {
                return false;
            }
            *count -= 1;
        }
        src.values().all(|&count| count == 0)
    }

    /// 消费本帧当前手势预览并推进交接状态。所有事实一次判定：底图法律性、
    /// 完整性、隐藏版本与当前手势；返回本次唯一应合成的 Ghost 来源。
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
        let ghost_active = !ghost_notes.is_empty();
        let base_hides_sources = match facts.source_presence {
            SourcePresence::Current => !facts.hidden_empty,
            SourcePresence::StaleHidesSources => true,
            SourcePresence::StaleShowsSources
            | SourcePresence::Incomplete
            | SourcePresence::Unavailable => false,
        };
        let base_shows_sources = match facts.source_presence {
            SourcePresence::Current => facts.hidden_empty,
            SourcePresence::StaleShowsSources => true,
            SourcePresence::StaleHidesSources
            | SourcePresence::Incomplete
            | SourcePresence::Unavailable => false,
        };
        // 没有合法底图时仍保留当前手势的直接交互 Ghost；但不得把未完成/缺失
        // 底图当成已隐藏源或可靠采样，因此标记 source_safe=false，提交后不沿用。
        if !facts.display_active {
            self.retained = if ghost_active {
                Some(RetainedGhost {
                    notes: ghost_notes,
                    selected: ghost_selected,
                    source_safe: false,
                })
            } else {
                None
            };
            return if ghost_active {
                GhostHandoffChoice::Current
            } else {
                GhostHandoffChoice::None
            };
        }
        if facts.hidden_empty && facts.source_presence == SourcePresence::Current {
            self.hidden_displayed = false;
            self.release_hidden_sources();
        } else if base_hides_sources {
            self.hidden_displayed = true;
        }

        if ghost_active {
            let source_safe = facts.hidden_empty || base_hides_sources;
            // 底图仍显示同一组音符时，底图本身就是唯一一份；不能叠加深色 Ghost。
            // 只有底图可能显示源且确实有隐藏源表时才建表比较，避免每帧建表。
            let same = base_shows_sources
                && self.hidden_sources.is_some()
                && self.ghost_matches_sources(&ghost_notes);
            self.retained = Some(RetainedGhost {
                notes: ghost_notes,
                selected: ghost_selected,
                source_safe,
            });
            if same {
                return GhostHandoffChoice::CoveredByBase;
            }
            return GhostHandoffChoice::Current;
        }

        let retained_valid = self
            .retained
            .as_ref()
            .is_some_and(|ghost| ghost.source_safe && facts.retained_in_model);
        if !retained_valid || facts.front_shows_data {
            self.retained = None;
        } else if self.retained.is_some() {
            return GhostHandoffChoice::Retained;
        }

        // 取消/恢复：当前不再隐藏源，但旧底图仍隐藏源；模型中的源需要补位到
        // 新底图完成。该规则与具体渲染模式无关。
        if facts.hidden_empty
            && facts.source_presence == SourcePresence::StaleHidesSources
            && self.hidden_sources.is_some()
            && ghost_notes_match_model(midi, self.hidden_sources.as_deref().unwrap_or(&[]))
        {
            self.hidden_displayed = true;
            return GhostHandoffChoice::SourcePreview;
        }
        GhostHandoffChoice::None
    }

    /// 使用共享事实判断底图是否已追平当前数据（供调用方断言/诊断）。
    #[allow(dead_code)]
    pub(crate) fn base_matches_data(
        displayed: Option<&crate::gpu_view::PresentedTexture>,
        current: &crate::gpu_view::PresentedContent,
    ) -> bool {
        displayed_matches_data(displayed, current)
    }
}

/// 保留的 Ghost 内容是否已在当前模型中按相同几何/轨道/力度存在（含重复次数）。
/// 普通音符与区域生成音符同查合并流：区域拖动提交后生成音符只存在于区域流，
/// 只查普通桶会误判未保留，松手帧底图追平前出现空窗。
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
            midi.key_notes_all_in_range(key, start, start.saturating_add(1))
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

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_core::{TrackData, YinModel};
    use yinhe_types::{MirinaeRegion, Region, RegionId};

    #[test]
    fn ghost_match_includes_region_generated_notes() {
        let mut model = YinModel::default();
        model.meta.ppq = 480;
        model.tracks = vec![std::sync::Arc::new(TrackData::new(0, 0))];
        let geometry = Region::swept_line((0.0, 60.0), (480.0, 62.0), 240.0);
        let region = MirinaeRegion::new(RegionId(1), 0, geometry, 90);
        let slots = region.note_slots(480);
        assert!(!slots.is_empty());
        assert!(model.insert_region(region));
        model.bump_region_revision();
        model.rebuild_region_stats();
        let midi = Some(&model as &dyn NoteSource);
        let generated: Vec<GhostNoteTuple> = slots
            .iter()
            .map(|&(key, start, end)| (start, end, key, 0, 90))
            .collect();
        assert!(
            ghost_notes_match_model(midi, &generated),
            "区域生成音符应能在模型中命中（含区域流）"
        );
        let mut missing = generated.clone();
        missing[0].1 += 1;
        assert!(
            !ghost_notes_match_model(midi, &missing),
            "长度不一致的条目不应命中"
        );
        assert!(!ghost_notes_match_model(midi, &[]));
        assert!(!ghost_notes_match_model(None, &generated));
    }
}
