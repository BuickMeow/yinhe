//! 应用级剪贴板。
//!
//! 音符与自动化剪贴板都只存「选择范围 + 复制那一刻的结构共享快照」。
//! 音符快照是 `Arc<YinModel>`，自动化快照是 `Vec<Arc<TrackData>>` +
//! `Arc<ConductorData>`：clone 都是 O(1)，未编辑的桶/轨道与源文档
//! 结构共享，不额外占内存；源文档之后的编辑/删除/关闭都不改变粘贴
//! 内容。这正是「选框省内存」与「快照语义」的兼顾：复制 O(1)，
//! 实际数据拷贝推迟到源第一次被编辑时的 copy-on-write。

use std::sync::Arc;

use yinhe_core::{ConductorData, Selection, TrackData, YinModel};
use yinhe_types::{AnchorSelRect, AutomationTarget, MirinaeRegion, Note, SegmentShape};

/// 音符剪贴板的数据来源。
#[derive(Clone)]
pub enum NotesClipboardData {
    /// 同实例复制：模型结构共享快照 + 选区，O(1) 且延迟查询。
    Snapshot {
        snapshot: Arc<YinModel>,
        selection: Box<Selection>,
    },
    /// 从系统剪贴板文件加载的外来数据（已物化）。
    Materialized(Vec<(Note, u8)>),
}

/// 音符剪贴板（可同时包含显式选中的 MIRINAE 区域对象）。
#[derive(Clone)]
pub struct NotesClipboard {
    pub data: NotesClipboardData,
    /// 复制时源工程的 PPQ；旧版跨实例剪贴板文件没有该字段，记为 `None`。
    pub source_ppq: Option<u32>,
    /// 显式选中的区域对象快照（独立 RegionId 空间；粘贴时重新分配 ID）。
    regions: Vec<MirinaeRegion>,
}

impl NotesClipboard {
    /// 同实例复制：音符 O(1) 结构共享快照 + 显式 RegionId 区域克隆；
    /// 源 PPQ 随快照一起固定。
    pub fn from_snapshot(snapshot: Arc<YinModel>, selection: Selection) -> Self {
        let source_ppq = Some(snapshot.meta.ppq).filter(|&p| p > 0);
        let regions: Vec<MirinaeRegion> = selection
            .region_members()
            .iter()
            .filter_map(|id| snapshot.region(*id).cloned())
            .collect();
        Self {
            data: NotesClipboardData::Snapshot {
                snapshot,
                selection: Box::new(selection),
            },
            source_ppq,
            regions,
        }
    }

    /// 跨实例加载：已物化的音符列表；源 PPQ 由文件头/Domino 载荷传入。
    pub fn from_materialized(notes: Vec<(Note, u8)>, source_ppq: Option<u32>) -> Self {
        Self::from_materialized_with_regions(notes, Vec::new(), source_ppq)
    }

    /// 跨实例加载：同时携带已物化的区域对象快照。
    pub fn from_materialized_with_regions(
        notes: Vec<(Note, u8)>,
        regions: Vec<MirinaeRegion>,
        source_ppq: Option<u32>,
    ) -> Self {
        Self {
            data: NotesClipboardData::Materialized(notes),
            source_ppq: source_ppq.filter(|&p| p > 0),
            regions,
        }
    }

    /// 剪贴板里的区域对象快照。
    pub fn regions(&self) -> &[MirinaeRegion] {
        &self.regions
    }

    pub fn has_regions(&self) -> bool {
        !self.regions.is_empty()
    }

    /// 收集选中音符（快照从模型查询，物化数据直接克隆）。
    pub fn collect(&self) -> Vec<(Note, u8)> {
        match &self.data {
            NotesClipboardData::Snapshot {
                snapshot,
                selection,
            } => crate::batch_ops::collect_selected(snapshot, selection.as_ref()),
            NotesClipboardData::Materialized(notes) => notes.clone(),
        }
    }

    /// 流式遍历选中音符（不物化全量）：大选区粘贴时先扫一遍范围、
    /// 再扫一遍构建，避免 `collect()` 的 3GB 级中间副本。
    pub fn for_each_note(&self, mut f: impl FnMut(Note, u8)) {
        match &self.data {
            NotesClipboardData::Snapshot {
                snapshot,
                selection,
            } => crate::batch_ops::for_each_selected(snapshot, selection, |n, k| f(*n, k)),
            NotesClipboardData::Materialized(notes) => {
                for (n, k) in notes {
                    f(*n, *k);
                }
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        let notes_empty = match &self.data {
            NotesClipboardData::Snapshot { selection, .. } => selection.is_empty(),
            NotesClipboardData::Materialized(notes) => notes.is_empty(),
        };
        notes_empty && self.regions.is_empty()
    }
}

/// 单个自动化面板复制的内容（物化形态）。
#[derive(Clone, Debug)]
pub struct AutomationClip {
    /// 锚点所属 target。
    pub target: AutomationTarget,
    /// `(tick, value, shape)`，按 tick 升序。
    pub events: Vec<(u32, f32, SegmentShape)>,
}

/// 一个面板的自动化选择范围（复制时的选框 + 可选成员身份）。
#[derive(Clone, Debug)]
pub struct AutomationSelection {
    pub target: AutomationTarget,
    pub sel_rects: Vec<AnchorSelRect>,
    /// 锚点成员位图（按 `AutomationEvent.id`）。`Some` = 成员态（AM 框选
    /// 物化后）：复制按 id 精确筛选，不吸收落点处的其他锚点。
    pub members: Option<yinhe_types::NoteBitset>,
}

/// 自动化剪贴板的数据来源。
#[derive(Clone)]
pub enum AutomationClipboardData {
    /// 同实例复制：轨道 / Conductor 结构共享快照 + 各面板选择范围，O(1)。
    Snapshot {
        tracks: Vec<Arc<TrackData>>,
        conductor: Arc<ConductorData>,
        selections: Vec<AutomationSelection>,
    },
    /// 跨实例加载：已物化的事件。
    Materialized(Vec<AutomationClip>),
}

/// 自动化剪贴板：可同时包含多个面板的选择范围。
#[derive(Clone)]
pub struct AutomationClipboard {
    pub data: AutomationClipboardData,
    /// 复制时源工程的 PPQ；旧版跨实例剪贴板文件没有该字段，记为 `None`。
    pub source_ppq: Option<u32>,
}

impl AutomationClipboard {
    /// 同实例复制：O(1) 的轨道 / Conductor 结构共享快照。
    pub fn from_snapshot(
        tracks: Vec<Arc<TrackData>>,
        conductor: Arc<ConductorData>,
        selections: Vec<AutomationSelection>,
        source_ppq: Option<u32>,
    ) -> Self {
        Self {
            data: AutomationClipboardData::Snapshot {
                tracks,
                conductor,
                selections,
            },
            source_ppq: source_ppq.filter(|&p| p > 0),
        }
    }

    /// 跨实例加载：已物化的事件列表。
    pub fn from_materialized(clips: Vec<AutomationClip>, source_ppq: Option<u32>) -> Self {
        Self {
            data: AutomationClipboardData::Materialized(clips),
            source_ppq: source_ppq.filter(|&p| p > 0),
        }
    }

    /// 物化复制内容：从快照按选择范围筛出各 target 的锚点事件。
    ///
    /// 返回的 clips 按 target 分组、事件按 tick 升序；没有命中锚点的
    /// 选择范围被跳过。
    pub fn collect(&self) -> Vec<AutomationClip> {
        match &self.data {
            AutomationClipboardData::Snapshot {
                tracks,
                conductor,
                selections,
            } => selections
                .iter()
                .filter_map(|sel| {
                    // 成员态按 id 判定；矩形态回退选框几何。
                    let selected_at = |id: u32, tick: u32, value: f32| match &sel.members {
                        Some(bits) => bits.contains(id),
                        None => sel.sel_rects.iter().any(|r| r.contains(tick, value)),
                    };
                    let mut hit: Vec<(u32, f32, SegmentShape)> =
                        if matches!(sel.target, AutomationTarget::Tempo) {
                            conductor
                                .tempo
                                .events
                                .iter()
                                .filter(|e| selected_at(e.id, e.tick, e.value))
                                .map(|e| (e.tick, e.value, e.shape))
                                .collect()
                        } else {
                            tracks
                                .iter()
                                .flat_map(|t| t.automation_lanes.iter())
                                .find(|l| l.target == sel.target)?
                                .events
                                .iter()
                                .filter(|e| selected_at(e.id, e.tick, e.value))
                                .map(|e| (e.tick, e.value, e.shape))
                                .collect()
                        };
                    if hit.is_empty() {
                        return None;
                    }
                    hit.sort_by_key(|(t, _, _)| *t);
                    Some(AutomationClip {
                        target: sel.target.clone(),
                        events: hit,
                    })
                })
                .collect(),
            AutomationClipboardData::Materialized(clips) => clips.clone(),
        }
    }

    pub fn is_empty(&self) -> bool {
        match &self.data {
            AutomationClipboardData::Snapshot { selections, .. } => selections.is_empty(),
            AutomationClipboardData::Materialized(clips) => clips.is_empty(),
        }
    }
}

/// 粘贴放置方式（音符与自动化共用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PasteMode {
    /// 对齐光标（默认）。
    #[default]
    AtCursor,
    /// 原位粘贴：保持源 tick / 轨道坐标，忽略光标与目标轨道。
    AtOriginal,
    /// 时间镜像粘贴：以光标为基准水平翻转内容（tick 轴镜像，value/key 不变）。
    Flipped,
}

/// 剪贴板内容类别（跨 PPQ 提示文案用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardPasteKind {
    Notes,
    Automation,
}

/// 跨 PPQ 粘贴前检查结果：仅在源/目标 PPQ 不同且当前落点模式会改变音乐时间时产生。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PpqPasteMismatch {
    pub source_ppq: u32,
    pub target_ppq: u32,
    pub kind: ClipboardPasteKind,
    /// 音符数/对象总数或自动化锚点数。
    pub count: usize,
    /// 其中 MIRINAE 区域数量（仅 Notes 类内容可能非零）。
    pub region_count: usize,
    /// 内容最小时钟（音符起点 / 自动化最小 tick）。
    pub min_tick: u32,
    /// 内容最大时钟（音符最大 end_tick / 自动化最大 tick）。
    pub max_tick: u32,
    /// 音符内容是否包含非零时值（gate = end - start）。
    pub has_duration: bool,
}

impl PpqPasteMismatch {
    /// 片段跨度（tick）。
    pub fn span_ticks(self) -> u32 {
        self.max_tick.saturating_sub(self.min_tick)
    }
}

/// 应用级剪贴板内容。音符与自动化互斥：最后一次复制决定内容类型，
/// 粘贴按内容类型分派（不再依赖「当前有无锚点选中」猜测）。
#[derive(Clone, Default)]
pub enum ClipboardContent {
    #[default]
    Empty,
    Notes(NotesClipboard),
    Automation(AutomationClipboard),
}

impl ClipboardContent {
    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    /// 复制时记录的源工程 PPQ。
    pub fn source_ppq(&self) -> Option<u32> {
        match self {
            Self::Empty => None,
            Self::Notes(cb) => cb.source_ppq,
            Self::Automation(cb) => cb.source_ppq,
        }
    }

    /// 跨 PPQ 粘贴预检。
    ///
    /// 返回 `Some` 表示默认按原 tick 粘贴会改变音乐时间，需要提示；返回 `None`
    /// 包括：PPQ 相同、旧剪贴板不知道源 PPQ，以及粘贴到光标时相对 tick 与 gate
    /// 都为零的纯点内容（如单个/同一 tick 的无 gate 自动化锚点）。
    pub fn ppq_paste_mismatch(&self, target_ppq: u32, mode: PasteMode) -> Option<PpqPasteMismatch> {
        let source_ppq = self.source_ppq()?;
        let target_ppq = target_ppq.max(1);
        if source_ppq == target_ppq {
            return None;
        }
        match self {
            Self::Empty => None,
            Self::Notes(cb) => {
                let mut note_count = 0usize;
                let mut min_start = u32::MAX;
                let mut max_start = 0u32;
                let mut max_end = 0u32;
                let mut has_duration = false;
                cb.for_each_note(|note, _| {
                    note_count += 1;
                    min_start = min_start.min(note.start_tick);
                    max_start = max_start.max(note.start_tick);
                    max_end = max_end.max(note.end_tick);
                    has_duration |= note.end_tick > note.start_tick;
                });
                let mut region_count = 0usize;
                let mut region_min_tick = u32::MAX;
                let mut region_max_tick = 0u32;
                let mut region_span = false;
                for region in cb.regions() {
                    let Some((min_t, max_t, _, _)) = region.geometry.rough_bounds() else {
                        continue;
                    };
                    if !min_t.is_finite() || !max_t.is_finite() {
                        continue;
                    }
                    region_count += 1;
                    let lo = min_t.floor().max(0.0).min(f64::from(u32::MAX)) as u32;
                    let hi = max_t.ceil().max(0.0).min(f64::from(u32::MAX)) as u32;
                    region_min_tick = region_min_tick.min(lo);
                    region_max_tick = region_max_tick.max(hi);
                    region_span |= hi > lo;
                }
                if note_count == 0 && region_count == 0 {
                    return None;
                }
                let count = note_count + region_count;
                let min_tick = if note_count > 0 {
                    min_start.min(region_min_tick)
                } else {
                    region_min_tick
                };
                let max_tick = max_end.max(region_max_tick);
                has_duration |= region_span;
                let affected = match mode {
                    PasteMode::AtOriginal => min_tick > 0 || max_tick > 0,
                    PasteMode::AtCursor | PasteMode::Flipped => {
                        has_duration || max_tick > min_tick || max_start > min_start
                    }
                };
                affected.then_some(PpqPasteMismatch {
                    source_ppq,
                    target_ppq,
                    kind: ClipboardPasteKind::Notes,
                    count,
                    region_count,
                    min_tick,
                    max_tick,
                    has_duration,
                })
            }
            Self::Automation(cb) => {
                let clips = cb.collect();
                let mut count = 0usize;
                let mut min_tick = u32::MAX;
                let mut max_tick = 0u32;
                let mut any_nonzero = false;
                let mut any_span = false;
                for clip in &clips {
                    if clip.events.is_empty() {
                        continue;
                    }
                    let clip_min = clip.events.iter().map(|(t, _, _)| *t).min().unwrap_or(0);
                    let clip_max = clip.events.iter().map(|(t, _, _)| *t).max().unwrap_or(0);
                    min_tick = min_tick.min(clip_min);
                    max_tick = max_tick.max(clip_max);
                    count += clip.events.len();
                    any_nonzero |= clip_max > 0;
                    any_span |= clip_max > clip_min;
                }
                if count == 0 {
                    return None;
                }
                let affected = match mode {
                    PasteMode::AtOriginal => any_nonzero,
                    PasteMode::AtCursor | PasteMode::Flipped => any_span,
                };
                affected.then_some(PpqPasteMismatch {
                    source_ppq,
                    target_ppq,
                    kind: ClipboardPasteKind::Automation,
                    count,
                    region_count: 0,
                    min_tick,
                    max_tick,
                    has_duration: false,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::{AutomationEvent, AutomationLane};

    fn lane(target: AutomationTarget, events: Vec<(u32, f32)>) -> AutomationLane {
        AutomationLane {
            target,
            track: 0,
            events: events
                .into_iter()
                .map(|(tick, value)| AutomationEvent {
                    id: 0,
                    tick,
                    value,
                    shape: SegmentShape::Step,
                })
                .collect(),
        }
    }

    fn rect(tick_start: f64, tick_end: f64) -> AnchorSelRect {
        AnchorSelRect {
            tick_start,
            tick_end,
            value_range: None,
            include_tick_end: false,
        }
    }

    /// 快照剪贴板按各面板选择范围筛选锚点（Tempo 与 CC 各自独立）。
    #[test]
    fn automation_snapshot_collect_filters_by_rects() {
        let cc = AutomationTarget::CC { controller: 74 };
        let mut track = TrackData::new(0, 0);
        track
            .automation_lanes
            .push(lane(cc.clone(), vec![(0, 10.0), (100, 20.0), (200, 30.0)]));
        let tracks = vec![Arc::new(track)];
        let conductor = Arc::new(ConductorData {
            tempo: lane(AutomationTarget::Tempo, vec![(0, 120.0), (500, 140.0)]),
            ..Default::default()
        });
        let selections = vec![
            AutomationSelection {
                members: None,
                target: cc.clone(),
                sel_rects: vec![rect(50.0, 250.0)],
            },
            AutomationSelection {
                members: None,
                target: AutomationTarget::Tempo,
                sel_rects: vec![rect(400.0, 600.0)],
            },
        ];
        let cb = AutomationClipboard::from_snapshot(tracks, conductor, selections, Some(480));

        let clips = cb.collect();
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[0].events.len(), 2, "tick 100/200 命中 CC 选框");
        assert_eq!(clips[0].events[0].0, 100);
        assert_eq!(clips[1].events.len(), 1, "tick 500 命中 Tempo 选框");
        assert_eq!(clips[1].events[0].1, 140.0);
    }

    /// 快照语义：复制后源轨道被 COW 编辑，剪贴板仍是复制时的值。
    #[test]
    fn automation_snapshot_keeps_source_before_edit() {
        let cc = AutomationTarget::CC { controller: 74 };
        let mut track = TrackData::new(0, 0);
        track
            .automation_lanes
            .push(lane(cc.clone(), vec![(100, 20.0)]));
        let tracks = vec![Arc::new(track)];
        let conductor = Arc::new(ConductorData::default());
        let selections = vec![AutomationSelection {
            members: None,
            target: cc,
            sel_rects: vec![rect(0.0, 1000.0)],
        }];
        let cb =
            AutomationClipboard::from_snapshot(tracks.clone(), conductor, selections, Some(480));

        // 模拟文档编辑：Arc::make_mut 触发 COW
        let mut edited = tracks[0].clone();
        Arc::make_mut(&mut edited).automation_lanes[0].events[0].value = 999.0;

        let clips = cb.collect();
        assert_eq!(clips[0].events[0].1, 20.0, "剪贴板应保留复制时的值");
        assert_eq!(edited.automation_lanes[0].events[0].value, 999.0);
    }

    /// 没有锚点命中时该选择范围被跳过。
    #[test]
    fn automation_snapshot_skips_empty_selection() {
        let cc = AutomationTarget::CC { controller: 1 };
        let mut track = TrackData::new(0, 0);
        track
            .automation_lanes
            .push(lane(cc.clone(), vec![(100, 20.0)]));
        let cb = AutomationClipboard::from_snapshot(
            vec![Arc::new(track)],
            Arc::new(ConductorData::default()),
            vec![AutomationSelection {
                members: None,
                target: cc,
                sel_rects: vec![rect(500.0, 600.0)],
            }],
            Some(480),
        );
        assert!(cb.collect().is_empty());
    }

    #[test]
    fn ppq_mismatch_condition_respects_mode_and_span() {
        use super::super::clipboard::{ClipboardPasteKind, PasteMode};
        let note = |start_tick: u32, end_tick: u32| Note {
            id: 0,
            start_tick,
            end_tick,
            velocity: 100,
            track: 0,
        };
        let notes = ClipboardContent::Notes(NotesClipboard::from_materialized(
            vec![(note(480, 480), 60)],
            Some(480),
        ));
        assert_eq!(notes.ppq_paste_mismatch(480, PasteMode::AtCursor), None);
        assert_eq!(
            notes.ppq_paste_mismatch(960, PasteMode::AtCursor),
            None,
            "同 tick、无 gate 的音符粘到光标不改变时间"
        );
        assert_eq!(
            notes.ppq_paste_mismatch(960, PasteMode::AtOriginal),
            Some(PpqPasteMismatch {
                source_ppq: 480,
                target_ppq: 960,
                kind: ClipboardPasteKind::Notes,
                count: 1,
                region_count: 0,
                min_tick: 480,
                max_tick: 480,
                has_duration: false,
            }),
            "原位粘贴保留绝对 tick，跨 PPQ 会改变拍位置"
        );

        let gated = ClipboardContent::Notes(NotesClipboard::from_materialized(
            vec![(note(480, 720), 60)],
            Some(480),
        ));
        let m = gated
            .ppq_paste_mismatch(960, PasteMode::AtCursor)
            .expect("音符 gate 会随 PPQ 缩放");
        assert_eq!(m.kind, ClipboardPasteKind::Notes);
        assert_eq!(m.count, 1);
        assert_eq!(m.span_ticks(), 240);
        assert!(m.has_duration);

        let spaced = ClipboardContent::Notes(NotesClipboard::from_materialized(
            vec![(note(0, 0), 60), (note(240, 240), 62)],
            Some(480),
        ));
        assert!(
            spaced
                .ppq_paste_mismatch(960, PasteMode::AtCursor)
                .is_some(),
            "相对 tick 间隔跨 PPQ 会缩放"
        );

        let unknown = ClipboardContent::Notes(NotesClipboard::from_materialized(
            vec![(note(480, 720), 60)],
            None,
        ));
        assert_eq!(unknown.ppq_paste_mismatch(960, PasteMode::AtCursor), None);

        let target = AutomationTarget::CC { controller: 74 };
        let automation = |events: Vec<(u32, f32, SegmentShape)>| {
            ClipboardContent::Automation(AutomationClipboard::from_materialized(
                vec![AutomationClip {
                    target: target.clone(),
                    events,
                }],
                Some(480),
            ))
        };
        let single = automation(vec![(240, 0.5, SegmentShape::Step)]);
        assert_eq!(
            single.ppq_paste_mismatch(960, PasteMode::AtCursor),
            None,
            "单个无 gate 锚点粘到光标不改变音乐时间"
        );
        assert_eq!(single.ppq_paste_mismatch(960, PasteMode::Flipped), None);
        assert!(
            single
                .ppq_paste_mismatch(960, PasteMode::AtOriginal)
                .is_some()
        );

        let same_tick = automation(vec![
            (240, 0.1, SegmentShape::Step),
            (240, 0.9, SegmentShape::Step),
        ]);
        assert_eq!(same_tick.ppq_paste_mismatch(960, PasteMode::AtCursor), None);

        let spaced = automation(vec![
            (240, 0.1, SegmentShape::Step),
            (480, 0.9, SegmentShape::Step),
        ]);
        let m = spaced
            .ppq_paste_mismatch(960, PasteMode::AtCursor)
            .expect("多 tick 锚点相对间隔会缩放");
        assert_eq!(m.kind, ClipboardPasteKind::Automation);
        assert_eq!(m.count, 2);
        assert_eq!(m.span_ticks(), 240);
        assert!(!m.has_duration);
    }

    #[test]
    fn snapshot_notes_capture_model_ppq() {
        let mut model = YinModel::default();
        model.meta.ppq = 960;
        let selection = Selection::default();
        let cb = NotesClipboard::from_snapshot(Arc::new(model), selection);
        assert_eq!(cb.source_ppq, Some(960));
    }

    #[test]
    fn ppq_mismatch_counts_region_extent_in_shared_time_base() {
        use super::super::clipboard::{ClipboardPasteKind, PasteMode};
        use yinhe_types::{MirinaeRegion, Region, RegionId};
        let note = Note {
            id: 0,
            start_tick: 200,
            end_tick: 300,
            velocity: 100,
            track: 0,
        };
        let geometry = Region::swept_line((0.0, 60.0), (120.0, 60.0), 240.0);
        let region = MirinaeRegion::new(RegionId(1), 0, geometry, 100);
        let cb = ClipboardContent::Notes(NotesClipboard::from_materialized_with_regions(
            vec![(note, 60)],
            vec![region],
            Some(480),
        ));
        let m = cb
            .ppq_paste_mismatch(960, PasteMode::AtCursor)
            .expect("区域跨度会随 PPQ 改变");
        assert_eq!(m.kind, ClipboardPasteKind::Notes);
        assert_eq!(m.count, 2);
        assert_eq!(m.region_count, 1);
        assert_eq!(m.min_tick, 0, "混合基准取音符与区域的最早 tick");
        assert_eq!(m.max_tick, 360, "最大 tick 包含区域右边界");
        assert!(m.has_duration);
    }
}
