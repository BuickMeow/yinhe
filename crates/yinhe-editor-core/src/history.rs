//! Undo/redo history using command pattern.
//!
//! Instead of storing full snapshots (which cost O(model) memory per entry),
//! each undo entry stores only the delta — what changed. For note operations
//! this is the before/after state of the affected notes, typically a few
//! hundred bytes instead of hundreds of megabytes.

use std::sync::Arc;

use yinhe_core::Selection;
use yinhe_types::{AutomationEvent, MirinaeRegion, Note};

pub mod apply;
pub mod commit;
#[cfg(test)]
mod tests;

pub use commit::{
    EditSnapshot, PendingEdits, UndoEntry, UndoStack, begin_edit, commit_compression_level,
    commit_ppq, commit_track_name,
};

/// Maximum number of past edits kept in the undo stack.
pub const MAX_DEPTH: usize = 100;

// ---------------------------------------------------------------------------
// Delta types
// ---------------------------------------------------------------------------

/// Before/after state of affected notes for a single operation.
///
/// `before` = notes as they were before the edit (at their original positions).
/// `after`  = notes as they are after the edit (at their new positions).
///
/// For a delete: `before = removed`, `after = []`.
/// For an add:    `before = []`,      `after = added`.
/// For a move:    `before = originals`, `after = moved`.
#[derive(Clone, Debug)]
pub struct NoteDelta {
    pub before: Vec<(Note, u8)>,
    pub after: Vec<(Note, u8)>,
}

/// 组合搬运类操作的副本制 undo delta：`before = moved + deleted + replaced`。
///
/// `after` 由调用方传入（KeepOriginal 被拦时仅真正移动的音符，否则为
/// `new_by_key` 展平）。全被 KeepOriginal 拦下时 `before` 为空，调用方
/// 据此判断无需 undo。
pub(crate) fn compose_move_delta(
    moved_before: Vec<(Note, u8)>,
    deleted_before: Vec<(Note, u8)>,
    replaced_before: Vec<(Note, u8)>,
    after: Vec<(Note, u8)>,
) -> NoteDelta {
    let mut before = moved_before;
    before.extend(deleted_before);
    before.extend(replaced_before);
    NoteDelta { before, after }
}

/// Automation lane before/after snapshot.
///
/// Stores the full event list of the affected lane before and after the edit.
/// Automation lanes typically contain few events (hundreds at most), so
/// full-snapshot undo is simpler and cheaper than per-event deltas.
///
/// `target` 让 `apply_automation_delta` 可以分派到 `track.automation_lanes`
/// 或 `conductor.tempo`：Tempo 走 conductor 路径，其他走 track 路径。
#[derive(Clone, Debug)]
pub struct AutomationDelta {
    pub track_idx: usize,
    pub lane_idx: usize,
    pub target: yinhe_types::AutomationTarget,
    pub before: Vec<AutomationEvent>,
    pub after: Vec<AutomationEvent>,
}

/// 任意 MixerNode 上的自动化增量（LC / Master）。
#[derive(Clone, Debug)]
pub struct MixerAutomationDelta {
    pub node: yinhe_types::ChannelId,
    pub lane_idx: usize,
    pub target: yinhe_types::AutomationTarget,
    pub before: Vec<AutomationEvent>,
    pub after: Vec<AutomationEvent>,
}

/// 事件列表的写入目标。一个变体对应 conductor 或某个 track 上的一个事件列表字段。
///
/// 取消了原先 8 个 `UndoAction` 变体（TimeSig/KeySig/Marker/Lyrics/Chord/
/// ConductorLyrics/ConductorChord/ProgramChange）——它们全是同一模式：
/// "把某事件列表整体替换为 new"。这里用一个 target 枚举 + 一份 old/new 即可表达。
#[derive(Clone, Debug)]
pub enum EventListTarget {
    TimeSig,
    KeySig,
    Marker,
    ConductorLyrics,
    ConductorChord,
    Lyrics {
        track: u16,
    },
    Chord {
        track: u16,
    },
    ProgramChange {
        track: u16,
    },
    /// 原始 SysEx 事件列表（全局稀疏列表；按事件 id 保留会话内身份）。
    SysEx,
}

/// `EventList` 快照中的单个事件项。覆盖所有事件列表类型。
#[derive(Clone, Debug, PartialEq)]
pub enum EventListItem {
    TimeSig(yinhe_types::TimeSigEvent),
    KeySig(yinhe_types::KeySigEvent),
    Marker(yinhe_types::MarkerEvent),
    Lyrics(yinhe_types::LyricsEvent),
    Chord(yinhe_types::ChordEvent),
    ProgramChange(yinhe_types::PcEvent),
    Sysex(yinhe_core::SysexEvent),
}

/// MIRINAE 区域对象集合的增量快照。
///
/// 只包含本次受影响区域：`before` 有而 `after` 没有 = 删除；
/// `after` 有而 `before` 没有 = 新增；同 id 同时存在 = 更新。
#[derive(Clone, Debug)]
pub struct RegionDelta {
    pub before: Vec<MirinaeRegion>,
    pub after: Vec<MirinaeRegion>,
}

/// 事件列表整体替换的 before/after 快照。
#[derive(Clone, Debug)]
pub struct EventListDelta {
    pub target: EventListTarget,
    pub old: Vec<EventListItem>,
    pub new: Vec<EventListItem>,
}

// ---------------------------------------------------------------------------
// Action enum
// ---------------------------------------------------------------------------

/// What changed — the delta needed to undo/redo an operation.
#[derive(Clone, Debug)]
pub enum UndoAction {
    /// Note-level changes (delete, add, move, resize, duplicate, transpose).
    Notes(NoteDelta),
    /// Automation lane event changes (add/move/delete/shape).
    Automation(AutomationDelta),
    /// Automation lane 结构变化（创建/删除整条 lane）。
    /// before/after 为 None 表示该侧 lane 不存在。
    AutomationLane {
        track_idx: usize,
        lane_idx: usize,
        before: Option<yinhe_types::AutomationLane>,
        after: Option<yinhe_types::AutomationLane>,
    },
    /// 任意 MixerNode 的自动化事件变化。
    MixerAutomation(MixerAutomationDelta),
    /// LC 冻结状态变化。
    Freeze {
        node: yinhe_types::ChannelId,
        before: Option<yinhe_mixer::FrozenAudio>,
        after: Option<yinhe_mixer::FrozenAudio>,
    },
    /// 任意 MixerNode 的自动化 lane 结构变化。
    MixerAutomationLane {
        node: yinhe_types::ChannelId,
        lane_idx: usize,
        before: Option<yinhe_types::AutomationLane>,
        after: Option<yinhe_types::AutomationLane>,
    },
    /// A track name was edited.
    TrackName {
        track_idx: usize,
        old: String,
        new: String,
    },
    /// A track color was edited (source of the ImageToMidi color event). RGBA.
    TrackColor {
        track_idx: usize,
        old: [f32; 4],
        new: [f32; 4],
    },
    /// 音轨信息（名称/端口/通道 + 所属通道的默认乐器）整体编辑。
    TrackInfo {
        track_idx: usize,
        old_name: String,
        new_name: String,
        old_port: u8,
        new_port: u8,
        old_channel: u8,
        new_channel: u8,
        /// Some(ch) = 通道 `ch` 的默认乐器有改动（None = 未改）。
        instrument_channel: Option<u8>,
        instrument_before: Option<yinhe_core::ChannelInstrument>,
        instrument_after: Option<yinhe_core::ChannelInstrument>,
    },
    /// 通道级默认乐器/默认鼓属性变更（MIX 通道属性面板、通道面板）。
    ChannelInstrument {
        channel: u8,
        before: Option<yinhe_core::ChannelInstrument>,
        after: Option<yinhe_core::ChannelInstrument>,
        drum_before: Option<bool>,
        drum_after: Option<bool>,
    },
    /// 工程封面变更（只嵌入最终一张图）。
    Cover {
        old: Option<yinhe_core::CoverArt>,
        new: Option<yinhe_core::CoverArt>,
    },
    /// 歌曲元数据整体编辑（歌名/音乐人/专辑/流派/年份/编号/版权/简介）。
    /// 工程设置对话框一次提交，避免每个字段一条 undo。
    SongInfo {
        old: Box<yinhe_core::SongInfo>,
        new: Box<yinhe_core::SongInfo>,
    },
    ProjectPpq {
        old: u32,
        new: u32,
        rescale: bool,
    },
    /// 工程默认 BPM（无 Tempo 自动化时全曲统一速度）编辑。
    ProjectDefaultBpm {
        old: f32,
        new: f32,
    },
    CompressionLevel {
        old: i32,
        new: i32,
    },
    /// 事件列表整体替换（time_sig / key_sig / marker / lyrics / chord / program_change
    /// 等所有 conductor 级或 per-track 级事件列表共用）。具体目标由 `target` 指定。
    EventList(EventListDelta),
    /// Track structure changed (add/remove/move track).
    /// Stores full before/after track lists (metadata only) and
    /// a remap table: `note_remap[old_track_idx] = new_track_idx` (or u16::MAX if deleted).
    ///
    /// `deleted_notes` 捕获 remove_track 时被物理删除的音符（含其所在 key），
    /// 用于 undo 时把它们插回模型。add_track / move_track 该字段为空。
    /// 不参与 `reversed()` 的 before/after 交换——方向由 `tracks_after` 与
    /// `tracks_before` 的长度差决定（undo remove_track 时 tracks_after 更长，
    /// 此时才需要把 deleted_notes 插回）。
    TrackStructure {
        tracks_before: Vec<Arc<yinhe_core::TrackData>>,
        tracks_after: Vec<Arc<yinhe_core::TrackData>>,
        note_remap: Vec<u16>, // old_track → new_track (u16::MAX = deleted)
        note_remap_inverse: Vec<u16>, // new_track -> old_track (for undo)
        deleted_notes: Vec<(Note, u8)>, // 被 remove_track 删掉的音符（含 key），用于 undo 恢复
        deleted_regions: Vec<yinhe_types::MirinaeRegion>, // 被删轨上的永久区域，用于 undo 恢复
        /// 被删轨上的 SysEx 事件（undo 恢复；含原始显式 id）。
        deleted_sysex: Vec<yinhe_core::SysexEvent>,
    },
    /// MIDI 导入：只存轨道/全局事件快照 + 新增音符的 id 区间。
    ///
    /// 导入的音符 id 是连续分配的，undo 按区间删除即可，不需要为 1 亿音符
    /// 再存一份副本。`undone` = false 是正向（内容已由导入流程写入），
    /// `undone` = true 是反向（删除导入内容）。redo 不提供，见
    /// `Document::undo` 对导入操作清空 redo 栈。
    ImportMidi {
        tracks_before: Vec<Arc<yinhe_core::TrackData>>,
        conductor_before: yinhe_core::ConductorData,
        note_id_start: u32,
        note_id_end: u32,
        note_keys: Vec<u8>,
        undone: bool,
    },
    /// 几何平移类操作（move/transpose）的操作式 undo：不存数据副本，
    /// 存逆操作参数（O(1) 内存，与受影响音符数无关）。
    ///
    /// `selection` = 操作前选区（矩形 + 属性筛选）。redo 在 rects 收集
    /// 音符施加 (+delta)；undo 时 `reversed()` 把 rects 平移到操作后位置
    /// 并取反 delta，在操作后位置收集音符施加 (−delta)——与 redo 共用同一
    /// apply。筛选边界不变，重建选择时保留。
    ///
    /// 前提：操作不触发 tick/key 边界 clamp（触发时生成端回退 `Notes`
    /// 副本制，保证 undo 精确）。栈序保证 undo 时对象集 = 操作刚完成时。
    MoveNotes {
        selection: Selection,
        delta_ticks: i64,
        delta_keys: i32,
    },
    /// 音阶模式按行平移的操作式 undo：与 `MoveNotes` 同构，
    /// 记录手势开始时的布局快照与行差，切调后仍可反向重放。
    MoveNotesRows {
        selection: Selection,
        delta_ticks: i64,
        layout: yinhe_types::PitchLayout,
        delta_rows: i32,
    },
    /// AR 拖动（tick + track 平移）的操作式 undo：与 `MoveNotes` 同构，
    /// 额外支持整轨平移（音符 `track` 字段原地改，不换桶）。
    /// 前提：无 tick clamp、无轨道夹取/跳过 conductor、无目标重叠——
    /// 任一不满足时生成端回退 `Notes` 副本制。
    ArrangeMoveNotes {
        selection: Selection,
        delta_ticks: i64,
        delta_tracks: i32,
    },
    /// 拉伸（resize）的操作式 undo：单边统一偏移（左改 start、右改 end），
    /// 无 clamp、无目标重叠时生效；否则生成端回退 `Notes` 副本制。
    ResizeNotes {
        selection: Selection,
        side: crate::edit_state::ResizeSide,
        delta_ticks: i64,
    },
    /// 镜像翻转（flip）的操作式 undo：两次镜像恒等，自逆操作。
    /// `bounds` = 镜像边界 (t0, t1, kl, kh)（选框整体范围，翻转后不变）。
    /// 前提：音符都在选框内（跨出选框的音符镜像会触发 clamp，生成端
    /// 检测到后回退 `Notes` 副本制）。
    FlipNotes {
        selection: Selection,
        bounds: (u64, u64, u8, u8),
        axis: crate::document::note_edit::FlipAxis,
    },
    /// MIDI Clip v1 整体替换（创建/拆分/合并/重命名/移动/裁剪/删除共用）。
    /// 只保存区间元数据，不涉及音符。
    Clips {
        track_idx: usize,
        before: Vec<yinhe_core::Clip>,
        after: Vec<yinhe_core::Clip>,
    },
    /// 音频片段整体替换（移动/裁剪/分割/复制/删除/增益/淡入淡出/反向
    /// 等全部片段编辑共用）。片段数量少，整轨快照比逐片段 delta 更简单。
    AudioClips {
        track_idx: usize,
        before: Vec<yinhe_core::AudioClip>,
        after: Vec<yinhe_core::AudioClip>,
    },
    /// 混音台参数整体替换（推子/声像/M-S/master/发送/通道增删）。
    /// 参数层无细粒度依赖，整份 `MixerParams` 快照比逐字段 delta 更简单可靠；
    /// 由 UI 层合并为一次拖动/一次点击一条 undo。
    MixerParams {
        before: Box<yinhe_mixer::MixerParams>,
        after: Box<yinhe_mixer::MixerParams>,
    },
    /// AR 轨道头静音位整体替换（一次点击或一次滑动一条 undo）。
    /// 只存 `track_overrides`，不触碰模型/音符；音频 skip mask 由 UI 层同步。
    TrackMute {
        before: Vec<crate::document::TrackOverride>,
        after: Vec<crate::document::TrackOverride>,
    },
    /// 永久 MIRINAE 区域对象的新增/更新/删除（每个完整手势一条）。
    Regions(RegionDelta),
    /// Multiple actions applied atomically (undo/redo as a single step).
    Composite(Vec<UndoAction>),
}

/// 一次撤销/重做实际应用的同步分类。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HistoryChange {
    pub changed: bool,
    /// 本次应用的所有 action 都只改音符（可用轻量 notes 更新）。
    pub notes_only: bool,
}

/// 仅当 action 树中的每个叶子都只改音符时为 true。
///
/// 普通编辑提交与 Undo/Redo 共用这一条判定，避免两条路径的通知范围漂移。
pub fn action_is_notes_only(action: &UndoAction) -> bool {
    match action {
        UndoAction::Notes(_)
        | UndoAction::MoveNotes { .. }
        | UndoAction::MoveNotesRows { .. }
        | UndoAction::ArrangeMoveNotes { .. }
        | UndoAction::ResizeNotes { .. }
        | UndoAction::FlipNotes { .. } => true,
        UndoAction::Composite(actions) => {
            !actions.is_empty() && actions.iter().all(action_is_notes_only)
        }
        _ => false,
    }
}

impl UndoAction {
    /// Return the inverse action (swap before/after, old/new).
    ///
    /// 消耗 self 并用 `mem::swap` 交换 before/after，零克隆。
    /// 调用方应先取出 entry，再 `let rev = action.reversed(); rev.redo(doc);`
    /// 最后把 `rev` move 进对端栈。
    pub fn reversed(self) -> Self {
        match self {
            UndoAction::Notes(mut delta) => {
                std::mem::swap(&mut delta.before, &mut delta.after);
                UndoAction::Notes(delta)
            }
            UndoAction::Automation(mut delta) => {
                std::mem::swap(&mut delta.before, &mut delta.after);
                UndoAction::Automation(delta)
            }
            UndoAction::AutomationLane {
                track_idx,
                lane_idx,
                mut before,
                mut after,
            } => {
                std::mem::swap(&mut before, &mut after);
                UndoAction::AutomationLane {
                    track_idx,
                    lane_idx,
                    before,
                    after,
                }
            }
            UndoAction::MixerAutomation(mut delta) => {
                std::mem::swap(&mut delta.before, &mut delta.after);
                UndoAction::MixerAutomation(delta)
            }
            UndoAction::Freeze {
                node,
                mut before,
                mut after,
            } => {
                std::mem::swap(&mut before, &mut after);
                UndoAction::Freeze {
                    node,
                    before,
                    after,
                }
            }
            UndoAction::MixerAutomationLane {
                node,
                lane_idx,
                mut before,
                mut after,
            } => {
                std::mem::swap(&mut before, &mut after);
                UndoAction::MixerAutomationLane {
                    node,
                    lane_idx,
                    before,
                    after,
                }
            }
            UndoAction::TrackName {
                track_idx,
                mut old,
                mut new,
            } => {
                std::mem::swap(&mut old, &mut new);
                UndoAction::TrackName {
                    track_idx,
                    old,
                    new,
                }
            }
            UndoAction::TrackColor {
                track_idx,
                mut old,
                mut new,
            } => {
                std::mem::swap(&mut old, &mut new);
                UndoAction::TrackColor {
                    track_idx,
                    old,
                    new,
                }
            }
            UndoAction::TrackInfo {
                track_idx,
                mut old_name,
                mut new_name,
                mut old_port,
                mut new_port,
                mut old_channel,
                mut new_channel,
                instrument_channel,
                mut instrument_before,
                mut instrument_after,
            } => {
                std::mem::swap(&mut old_name, &mut new_name);
                std::mem::swap(&mut old_port, &mut new_port);
                std::mem::swap(&mut old_channel, &mut new_channel);
                std::mem::swap(&mut instrument_before, &mut instrument_after);
                UndoAction::TrackInfo {
                    track_idx,
                    old_name,
                    new_name,
                    old_port,
                    new_port,
                    old_channel,
                    new_channel,
                    instrument_channel,
                    instrument_before,
                    instrument_after,
                }
            }
            UndoAction::ChannelInstrument {
                channel,
                mut before,
                mut after,
                mut drum_before,
                mut drum_after,
            } => {
                std::mem::swap(&mut before, &mut after);
                std::mem::swap(&mut drum_before, &mut drum_after);
                UndoAction::ChannelInstrument {
                    channel,
                    before,
                    after,
                    drum_before,
                    drum_after,
                }
            }
            UndoAction::Cover { mut old, mut new } => {
                std::mem::swap(&mut old, &mut new);
                UndoAction::Cover { old, new }
            }
            UndoAction::SongInfo { mut old, mut new } => {
                std::mem::swap(&mut old, &mut new);
                UndoAction::SongInfo { old, new }
            }
            UndoAction::ProjectPpq { old, new, rescale } => UndoAction::ProjectPpq {
                old: new,
                new: old,
                rescale,
            },
            UndoAction::ProjectDefaultBpm { old, new } => {
                UndoAction::ProjectDefaultBpm { old: new, new: old }
            }
            UndoAction::CompressionLevel { old, new } => {
                UndoAction::CompressionLevel { old: new, new: old }
            }
            UndoAction::EventList(mut delta) => {
                std::mem::swap(&mut delta.old, &mut delta.new);
                UndoAction::EventList(delta)
            }
            UndoAction::TrackStructure {
                mut tracks_before,
                mut tracks_after,
                mut note_remap,
                mut note_remap_inverse,
                deleted_notes,
                deleted_regions,
                deleted_sysex,
            } => {
                // 交换前后 + 交换 remap / inverse_remap。
                // deleted_* 不交换：记录 remove_track 删掉的音符/区域/SysEx，
                // 在 undo（tracks_after.len() > tracks_before.len()）时插回。
                std::mem::swap(&mut tracks_before, &mut tracks_after);
                std::mem::swap(&mut note_remap, &mut note_remap_inverse);
                UndoAction::TrackStructure {
                    tracks_before,
                    tracks_after,
                    note_remap,
                    note_remap_inverse,
                    deleted_notes,
                    deleted_regions,
                    deleted_sysex,
                }
            }
            UndoAction::ImportMidi {
                tracks_before,
                conductor_before,
                note_id_start,
                note_id_end,
                note_keys,
                undone,
            } => UndoAction::ImportMidi {
                tracks_before,
                conductor_before,
                note_id_start,
                note_id_end,
                note_keys,
                undone: !undone,
            },
            UndoAction::MoveNotes {
                mut selection,
                delta_ticks,
                delta_keys,
            } => {
                // 逆操作：rects 平移到操作后位置（undo 时音符在此），delta 取反。
                // apply 统一为“在 selection 收集 + 施加 delta”；筛选边界保持。
                selection.offset(delta_ticks, delta_keys);
                UndoAction::MoveNotes {
                    selection,
                    delta_ticks: -delta_ticks,
                    delta_keys: -delta_keys,
                }
            }
            UndoAction::MoveNotesRows {
                mut selection,
                delta_ticks,
                layout,
                delta_rows,
            } => {
                let pitch = yinhe_types::PitchShift::Rows {
                    layout: layout.clone(),
                    delta_rows,
                };
                selection.offset_pitch(delta_ticks, &pitch);
                UndoAction::MoveNotesRows {
                    selection,
                    delta_ticks: -delta_ticks,
                    layout,
                    delta_rows: -delta_rows,
                }
            }
            UndoAction::ArrangeMoveNotes {
                mut selection,
                delta_ticks,
                delta_tracks,
            } => {
                // 逆操作：rects 平移到操作后位置（undo 时音符在此），delta 取反。
                selection.offset_ticks(delta_ticks);
                if delta_tracks != 0 {
                    selection.offset_tracks(delta_tracks);
                }
                UndoAction::ArrangeMoveNotes {
                    selection,
                    delta_ticks: -delta_ticks,
                    delta_tracks: -delta_tracks,
                }
            }
            UndoAction::ResizeNotes {
                mut selection,
                side,
                delta_ticks,
            } => {
                // 逆操作：delta 取反。左拉伸会移动音符起点，搜索范围左缘跟进；
                // 右拉伸只改 end_tick、不改起点，扫描范围保持原矩形即可（不能
                // 随 delta 再平移，否则缩小后右缘会越过成员起点导致撤销找不到）。
                if side == crate::edit_state::ResizeSide::Left {
                    for r in &mut selection.rects {
                        let new_ts = (r.0 as i64 + delta_ticks).max(0) as u32;
                        if new_ts < r.1 {
                            r.0 = new_ts;
                        }
                    }
                }
                UndoAction::ResizeNotes {
                    selection,
                    side,
                    delta_ticks: -delta_ticks,
                }
            }
            // 两次镜像恒等：自逆，原样返回。
            UndoAction::FlipNotes { .. } => self,
            UndoAction::Clips {
                track_idx,
                mut before,
                mut after,
            } => {
                std::mem::swap(&mut before, &mut after);
                UndoAction::Clips {
                    track_idx,
                    before,
                    after,
                }
            }
            UndoAction::AudioClips {
                track_idx,
                mut before,
                mut after,
            } => {
                std::mem::swap(&mut before, &mut after);
                UndoAction::AudioClips {
                    track_idx,
                    before,
                    after,
                }
            }
            UndoAction::MixerParams {
                mut before,
                mut after,
            } => {
                std::mem::swap(&mut before, &mut after);
                UndoAction::MixerParams { before, after }
            }
            UndoAction::TrackMute {
                mut before,
                mut after,
            } => {
                std::mem::swap(&mut before, &mut after);
                UndoAction::TrackMute { before, after }
            }
            UndoAction::Regions(mut delta) => {
                std::mem::swap(&mut delta.before, &mut delta.after);
                UndoAction::Regions(delta)
            }
            UndoAction::Composite(actions) => {
                // Reverse order so that reversed().redo() undoes in reverse order,
                // matching the original undo() semantics.
                UndoAction::Composite(actions.into_iter().rev().map(|a| a.reversed()).collect())
            }
        }
    }
}
