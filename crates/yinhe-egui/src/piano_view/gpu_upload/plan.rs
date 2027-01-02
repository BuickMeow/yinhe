//! 上传决策：只根据跨帧同步状态、修订/掩码变化与增量日志覆盖计算本轮动作。
//!
//! 这里不持有 GPU 资源也不执行写入；真实执行与失败回退在 `gpu_upload::upload`。
//! 状态区分两类版本：
//! - `mask_tv_hash`：已写入 GPU `track_mask` 的轨道显隐哈希；
//! - `done_*`：已完整提交到 GPU 的原始层/摘要层版本（key、revision、hidden）。
//!
//! 掩码可以先写入，但只有一次上传真正成功后才更新 `done_*`。

use std::sync::Arc;

use yinhe_editor_core::history::NoteDelta;
use yinhe_types::KEY_COUNT;
use yinhe_wgpu::IncrementalKeyEdit;

use super::edit_delta;
use crate::gpu_view::{PresentedContent, PresentedTexture, ViewParams};

pub(crate) type HiddenKeyMask = [u64; KEY_COUNT / 64];

/// CPU 窗口异步路径当前实际显示的纹理元数据（与 RenderContext 显示目标绑定）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct CpuDisplayedFrame {
    pub content: PresentedContent,
    pub scene: ViewParams,
    pub viewport: (u32, u32),
    pub uv_max: (f32, f32),
    pub target_generation: u64,
    pub hidden_keys: HiddenKeyMask,
    /// 生成该纹理时实际使用的 LOD 摘要块（None = Raw）。
    pub lod_block: Option<u32>,
    /// 生成该像素的 RenderJob 指纹（仅用于判断新提交是否带来新画面）。
    pub content_key: u64,
    /// 实际采样纹理所属的暂存目标 token 与发布 epoch。
    pub target_token: u64,
    pub target_epoch: u64,
}

impl CpuDisplayedFrame {
    pub(crate) fn presented(&self, current_generation: u64) -> PresentedTexture {
        debug_assert!(self.target_token != 0 && self.target_epoch != 0);
        PresentedTexture {
            content: self.content,
            scene: self.scene,
            uv_max: self.uv_max,
            current_target: self.target_generation == current_generation,
        }
    }
}

/// 跨帧上传同步状态：已写入的 mask 与已完成的原始/摘要版本分开记录。
#[derive(Clone, Debug)]
pub(crate) struct UploadSyncState {
    /// 已写入 GPU `track_mask` 的 `track_visible` hash。
    pub mask_tv_hash: u64,
    /// 最近一次完整提交到 GPU 的 note key（revision ^ tv_hash ^ hidden_hash）。
    pub done_key: u64,
    /// 最近一次完整提交的 revision。
    pub done_revision: u64,
    /// 最近一次完整提交的 hidden hash。
    pub done_hidden_hash: u64,
    /// 最近一次完整提交时 hidden_notes 按 key 的位图（用于恢复时新旧并集）。
    pub done_hidden_keys: HiddenKeyMask,
    /// 最近一次完整提交时各 key 的区域派生版本；用于区分区域变化与普通
    /// 音符增量日志，区域参与变化的 key 不能只应用普通音符增量。
    pub done_region_revisions: [u64; KEY_COUNT],
    /// 已写入 GPU 原始层隐藏标记的条目（支持枚举的 HiddenFilter 才记录）。
    /// None = 来源不支持枚举，隐藏变化回退整键重建。Arc 快照使未变化帧
    /// 零拷贝复用，只有隐藏集合真正变化时才新建。
    pub done_hidden_entries: Option<Arc<[yinhe_types::HiddenNoteEntry]>>,
    /// 当前 GPU 原始层已包含哪些轨道的音符（隐藏轨道也保留，避免反复重传）。
    /// 初始只上传可见轨；切到从未上传的轨道时增量重建其有音符的 key。
    pub uploaded_tracks: Vec<bool>,
    /// 上一次实际渲染使用的裁剪模式（`use_gpu_cull`）。`None` 表示尚未渲染或
    /// 文档切换刚重置同步状态；只在 `Some(prev) != current` 时执行一次模式切换清理。
    pub render_mode: Option<bool>,
    /// CPU 异步路径当前显示纹理内容事实；首次提交或切文档/换模式后为空。
    pub cpu_display: Option<CpuDisplayedFrame>,
    /// CPU 异步路径渲染线程当前目标 `(token, generation, doc_id)`，仅变化时更新。
    pub cpu_staging_target: Option<(u64, u64, u64)>,
}

impl Default for UploadSyncState {
    fn default() -> Self {
        Self {
            mask_tv_hash: 0,
            done_key: 0,
            done_revision: 0,
            done_hidden_hash: 0,
            done_hidden_keys: [0; KEY_COUNT / 64],
            done_region_revisions: [0; KEY_COUNT],
            done_hidden_entries: None,
            uploaded_tracks: Vec::new(),
            render_mode: None,
            cpu_display: None,
            cpu_staging_target: None,
        }
    }
}

impl UploadSyncState {
    /// 真实模式切换时复位 GPU 上传版本/显隐快照/轨道记录，保留当前模式标记；
    /// 避免切换后沿用旧增量日志或旧版本（CPU 期间日志可能已清空）。
    pub(crate) fn reset_for_mode_switch(&mut self, mode: bool) {
        *self = Self {
            render_mode: Some(mode),
            ..Self::default()
        };
    }

    /// 清除 CPU 路径显示/暂存记录（切文档、模式切换或目标失效）。
    pub(crate) fn clear_cpu_presentation(&mut self) {
        self.cpu_display = None;
        self.cpu_staging_target = None;
    }

    /// 整轮上传（含摘要/显隐重建）全部成功后提交版本。
    pub(crate) fn commit(
        &mut self,
        note_key: u64,
        revision: u64,
        hidden_hash: u64,
        hidden_mask: HiddenKeyMask,
        hidden_entries: Option<Arc<[yinhe_types::HiddenNoteEntry]>>,
        uploaded_tracks: Vec<bool>,
    ) {
        self.done_key = note_key;
        self.done_revision = revision;
        self.done_hidden_hash = hidden_hash;
        self.done_hidden_keys = hidden_mask;
        self.done_hidden_entries = hidden_entries;
        self.uploaded_tracks = uploaded_tracks;
    }
}

/// 本轮实际执行的原始层动作；摘要动作由 `rebuild_all_summaries` 与动作本身携带。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UploadAction {
    /// note_key 命中已完成版本：只允许 mask 同步，保留未消费日志。
    Skip,
    /// 无 MIDI 源或仅版本号/显隐变化：无需写原始层；摘要是否重建看标志。
    MarkOnly,
    /// cull 尚未就绪或需要兜底：全量流式上传。
    Full,
    /// 按受影响 key 整键重建（含摘要）。
    DirtyKeys(HiddenKeyMask),
    /// 增量日志完整覆盖脏 key：原始区间 + 摘要脏块增量更新。
    Incremental,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UploadPlan {
    /// 需要把当前 `track_visible` 写入 GPU mask。
    pub write_track_mask: bool,
    /// 本轮动作。
    pub action: UploadAction,
    /// `Incremental` 时的合并编辑输入（其他动作为空）。
    pub edits: Vec<IncrementalKeyEdit>,
    /// 动作完成后是否需要用当前显隐重建全部保留档摘要（显隐变化且 LOD 开）。
    pub rebuild_all_summaries: bool,
    /// 诊断：本轮判定结果对应的变化位（也用于决策表测试）。
    pub tv_changed: bool,
    pub hidden_changed: bool,
    pub revision_changed: bool,
}

pub(crate) struct PlanInput<'a> {
    pub cull_was_ready: bool,
    pub midi_present: bool,
    pub note_key_value: u64,
    pub tv_hash: u64,
    pub hidden_hash: u64,
    pub revision: u64,
    pub lod_enabled: bool,
    pub note_revisions: &'a [u64; KEY_COUNT],
    pub uploaded_revisions: &'a [u64; KEY_COUNT],
    /// 当前区域派生版本（数据源不提供区域时为 None，按全零处理）。
    pub region_revisions: Option<&'a [u64; KEY_COUNT]>,
    pub pending_deltas: &'a [NoteDelta],
    pub hidden_mask: HiddenKeyMask,
    /// 本轮首次变为可见、尚未上传音符的轨道所覆盖的 key 位图。
    pub new_visible_key_mask: HiddenKeyMask,
    pub sync: &'a UploadSyncState,
}

pub(crate) fn hidden_key_mask(hidden_notes: &dyn yinhe_types::HiddenFilter) -> HiddenKeyMask {
    hidden_notes.key_mask()
}

pub(crate) fn mask_union(a: &HiddenKeyMask, b: &HiddenKeyMask) -> HiddenKeyMask {
    core::array::from_fn(|i| a[i] | b[i])
}

pub(crate) fn plan_upload(input: &PlanInput<'_>) -> UploadPlan {
    let tv_changed = input.tv_hash != input.sync.mask_tv_hash;
    let hidden_changed = input.hidden_hash != input.sync.done_hidden_hash;
    let revision_changed = input.revision != input.sync.done_revision;
    let region_dirty: [bool; KEY_COUNT] = core::array::from_fn(|key| {
        input
            .region_revisions
            .is_some_and(|revs| revs[key] != input.sync.done_region_revisions[key])
    });
    let region_dirty_any = region_dirty.iter().any(|&dirty| dirty);
    let write_track_mask = tv_changed;
    let skip =
        input.cull_was_ready && !region_dirty_any && input.note_key_value == input.sync.done_key;
    let base = |action, edits, rebuild_all_summaries| UploadPlan {
        write_track_mask,
        action,
        edits,
        rebuild_all_summaries,
        tv_changed,
        hidden_changed,
        revision_changed,
    };
    if skip {
        return base(UploadAction::Skip, Vec::new(), false);
    }
    if !input.midi_present {
        return base(UploadAction::MarkOnly, Vec::new(), false);
    }
    if !input.cull_was_ready {
        return base(UploadAction::Full, Vec::new(), false);
    }

    let mut dirty_rev = [false; KEY_COUNT];
    if revision_changed {
        for key in 0..KEY_COUNT {
            if input.note_revisions[key] != input.uploaded_revisions[key] {
                dirty_rev[key] = true;
            }
        }
    }
    let dirty_any = dirty_rev.iter().any(|&d| d) || region_dirty_any;

    let mut action = UploadAction::MarkOnly;
    let mut edits = Vec::new();
    let new_visible_keys_any = input.new_visible_key_mask.iter().any(|&w| w != 0);
    if hidden_changed || revision_changed || region_dirty_any || new_visible_keys_any {
        // 纯音符编辑且日志完整覆盖脏 key 才走增量；显隐变化、同时切轨或
        // 区域内容变化时必须整键重建：普通音符增量日志不包含区域音符，
        // 混合编辑同一 key 若只套增量会把区域留在旧位置。
        // 隐藏变化 + 编辑同帧：纯隐藏（无增量日志或日志不完整）会在下面退回
        // DirtyKeys；有关闭 LOD 且日志覆盖时由 upload 层校验隐藏清空覆盖后
        // 走增量，避免手势提交帧整键重建。隐藏集合仍非空时摘要增量构建
        // 不包含 hidden 过滤，必须保守走整键重建。
        let hidden_known_empty = input.hidden_mask.iter().all(|&w| w == 0);
        let try_incremental = hidden_known_empty
            && !new_visible_keys_any
            && !(tv_changed && input.lod_enabled)
            && !region_dirty_any
            && (revision_changed || hidden_changed);
        let mut incremental_done = false;
        if try_incremental {
            let coalesced = edit_delta::coalesce(input.pending_deltas);
            let uncovered = dirty_rev
                .iter()
                .zip(coalesced.touched.iter())
                .any(|(&d, &t)| d && !t);
            let touched_any = coalesced.touched.iter().any(|&t| t);
            if !uncovered && !coalesced.edits.is_empty() && (dirty_any || touched_any) {
                action = UploadAction::Incremental;
                edits = coalesced.edits;
                incremental_done = true;
            }
        }
        if !incremental_done && (hidden_changed || dirty_any || new_visible_keys_any) {
            // 旧隐藏 key ∪ 新隐藏 key ∪ revision 脏 key ∪ 区域脏 key ∪ 新可见轨 key。
            let mut affected = if hidden_changed {
                mask_union(&input.hidden_mask, &input.sync.done_hidden_keys)
            } else {
                [0u64; KEY_COUNT / 64]
            };
            for (i, &w) in input.new_visible_key_mask.iter().enumerate() {
                affected[i] |= w;
            }
            for (key, (&dirty, &region)) in dirty_rev.iter().zip(region_dirty.iter()).enumerate() {
                if dirty || region {
                    affected[key / 64] |= 1u64 << (key % 64);
                }
            }
            action = UploadAction::DirtyKeys(affected);
        }
    }
    let rebuild_all_summaries = tv_changed && input.lod_enabled;
    base(action, edits, rebuild_all_summaries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::Note;

    fn note(id: u32, start: u32) -> Note {
        Note {
            id,
            start_tick: start,
            end_tick: start + 10,
            velocity: 100,
            track: 0,
        }
    }

    fn delta(after: Vec<(Note, u8)>) -> NoteDelta {
        NoteDelta {
            before: vec![],
            after,
        }
    }

    fn base_input<'a>(
        sync: &'a UploadSyncState,
        revisions: &'a [u64; KEY_COUNT],
        uploaded: &'a [u64; KEY_COUNT],
        pending: &'a [NoteDelta],
    ) -> PlanInput<'a> {
        PlanInput {
            cull_was_ready: true,
            midi_present: true,
            note_key_value: 0x1234,
            tv_hash: 7,
            hidden_hash: 9,
            revision: 3,
            lod_enabled: true,
            note_revisions: revisions,
            uploaded_revisions: uploaded,
            region_revisions: None,
            pending_deltas: pending,
            hidden_mask: [0; KEY_COUNT / 64],
            new_visible_key_mask: [0; KEY_COUNT / 64],
            sync,
        }
    }

    fn done_state(_revisions: &[u64; KEY_COUNT]) -> UploadSyncState {
        UploadSyncState {
            mask_tv_hash: 7,
            done_key: 0x1234,
            done_revision: 3,
            done_hidden_hash: 9,
            done_hidden_keys: [0; KEY_COUNT / 64],
            done_region_revisions: [0; KEY_COUNT],
            done_hidden_entries: None,
            uploaded_tracks: Vec::new(),
            render_mode: None,
            cpu_display: None,
            cpu_staging_target: None,
        }
    }

    #[test]
    fn skip_frame_only_allows_mask_sync() {
        let revs = [0u64; KEY_COUNT];
        let sync = done_state(&revs);
        let plan = plan_upload(&base_input(&sync, &revs, &revs, &[]));
        assert_eq!(plan.action, UploadAction::Skip);
        assert!(!plan.write_track_mask);
        assert!(!plan.rebuild_all_summaries);
        let mut tv_changed = base_input(&sync, &revs, &revs, &[]);
        tv_changed.tv_hash = 8;
        // 极端 hash 碰撞：note_key 仍命中已同步版本，只允许写 mask 并跳过数据。
        let plan = plan_upload(&tv_changed);
        assert_eq!(plan.action, UploadAction::Skip);
        assert!(plan.write_track_mask);
    }

    #[test]
    fn visibility_change_without_edit_rebuilds_summaries_only() {
        let revs = [0u64; KEY_COUNT];
        let sync = done_state(&revs);
        let mut input = base_input(&sync, &revs, &revs, &[]);
        input.tv_hash = 8;
        input.revision = 4;
        input.note_key_value = 0x2234;
        let plan = plan_upload(&input);
        assert_eq!(plan.action, UploadAction::MarkOnly);
        assert!(plan.write_track_mask);
        assert!(plan.tv_changed);
        assert!(plan.rebuild_all_summaries);
    }

    #[test]
    fn hidden_change_uses_key_255_and_both_hidden_masks() {
        let revs = [0u64; KEY_COUNT];
        let mut sync = done_state(&revs);
        sync.done_hidden_keys[255 / 64] |= 1u64 << (255 % 64);
        let mut input = base_input(&sync, &revs, &revs, &[]);
        input.hidden_hash = 10;
        input.hidden_mask[0] |= 1;
        input.hidden_mask[255 / 64] |= 1u64 << (255 % 64);
        input.note_key_value = 0x3334;
        let plan = plan_upload(&input);
        match plan.action {
            UploadAction::DirtyKeys(mask) => {
                assert!(mask[0] & 1 != 0, "新隐藏 key 0 纳入");
                assert!(
                    mask[255 / 64] & (1u64 << (255 % 64)) != 0,
                    "恢复/变化 key 255 纳入"
                );
            }
            other => panic!("期望 DirtyKeys，实际 {other:?}"),
        }
        // 恢复旧隐藏 key：sync 中旧隐藏位仍进入并集，即使当前 hidden 为空。
        input.hidden_mask = [0; KEY_COUNT / 64];
        let plan = plan_upload(&input);
        match plan.action {
            UploadAction::DirtyKeys(mask) => {
                assert!(mask[255 / 64] & (1u64 << (255 % 64)) != 0);
            }
            other => panic!("恢复期望 DirtyKeys，实际 {other:?}"),
        }
    }

    #[test]
    fn coalesced_net_zero_move_and_undo_stays_incremental_without_writes() {
        let mut uploaded = [0u64; KEY_COUNT];
        uploaded[5] = 1;
        let mut revisions = uploaded;
        revisions[5] = 3;
        let mut sync = done_state(&uploaded);
        sync.done_revision = 4;
        sync.done_key = 0xCAFE;
        let a = note(1, 10);
        let b = note(1, 30);
        // 移动后又撤销：同一音符 before/after 链闭合，合并净变化为空。
        let pending = vec![
            NoteDelta {
                before: vec![(a, 5)],
                after: vec![(b, 5)],
            },
            NoteDelta {
                before: vec![(b, 5)],
                after: vec![(a, 5)],
            },
        ];
        let input = PlanInput {
            revision: 5,
            note_key_value: 0xBEEF,
            ..base_input(&sync, &revisions, &uploaded, &pending)
        };
        let plan = plan_upload(&input);
        assert_eq!(plan.action, UploadAction::Incremental);
        assert_eq!(plan.edits.len(), 1, "日志覆盖的 key 仍需更新已上传修订");
        assert!(plan.edits[0].old_notes.is_empty());
        assert!(plan.edits[0].new_notes.is_empty());

        // 同样的修订差异但没有日志：不能按空净变化跳过，必须重建脏 key。
        let missing_log = PlanInput {
            revision: 5,
            note_key_value: 0xBEEF,
            ..base_input(&sync, &revisions, &uploaded, &[])
        };
        assert!(matches!(
            plan_upload(&missing_log).action,
            UploadAction::DirtyKeys(_)
        ));
    }

    #[test]
    fn complete_log_runs_incremental_and_missing_log_falls_back_by_key() {
        let mut uploaded = [0u64; KEY_COUNT];
        uploaded[5] = 1;
        uploaded[255] = 1;
        let mut revisions = uploaded;
        revisions[5] = 2;
        revisions[255] = 2;
        let mut sync = done_state(&uploaded);
        sync.done_revision = 4;
        sync.mask_tv_hash = 7;
        sync.done_key = 0xCAFE;
        let pending = vec![delta(vec![(note(1, 10), 5), (note(2, 20), 255)])];
        let input = PlanInput {
            revision: 5,
            note_key_value: 0xBEEF,
            ..base_input(&sync, &revisions, &uploaded, &pending)
        };
        let plan = plan_upload(&input);
        assert_eq!(plan.action, UploadAction::Incremental);
        assert_eq!(plan.edits.len(), 2);
        assert!(plan.edits.iter().any(|e| e.key == 5));
        assert!(plan.edits.iter().any(|e| e.key == 255));
        assert!(!plan.rebuild_all_summaries);

        // 缺少 key 255 日志 → 退回整键重建并覆盖两个脏 key。
        let pending_partial = vec![delta(vec![(note(1, 10), 5)])];
        let input = PlanInput {
            revision: 5,
            note_key_value: 0xBEEF,
            ..base_input(&sync, &revisions, &uploaded, &pending_partial)
        };
        match plan_upload(&input).action {
            UploadAction::DirtyKeys(mask) => {
                assert!(mask[5 / 64] & (1u64 << 5) != 0);
                assert!(mask[255 / 64] & (1u64 << (255 % 64)) != 0);
            }
            other => panic!("缺日志期望 DirtyKeys，实际 {other:?}"),
        }
    }

    #[test]
    fn same_frame_edit_and_visibility_uses_dirty_union_then_summaries() {
        let mut uploaded = [0u64; KEY_COUNT];
        uploaded[5] = 1;
        let mut revisions = uploaded;
        revisions[5] = 2;
        let mut sync = done_state(&uploaded);
        sync.done_revision = 4;
        sync.done_key = 0xCAFE;
        let pending = vec![delta(vec![(note(1, 10), 5)])];
        let mut input = base_input(&sync, &revisions, &uploaded, &pending);
        input.revision = 5;
        input.tv_hash = 8;
        input.hidden_hash = 10;
        input.hidden_mask[6 / 64] |= 1u64 << 6;
        input.note_key_value = 0xBEEF;
        let plan = plan_upload(&input);
        match plan.action {
            UploadAction::DirtyKeys(mask) => {
                assert!(mask[5 / 64] & (1u64 << 5) != 0, "编辑 key");
                assert!(mask[6 / 64] & (1u64 << 6) != 0, "隐藏 key");
            }
            other => panic!("期望 DirtyKeys，实际 {other:?}"),
        }
        assert!(
            plan.rebuild_all_summaries,
            "显隐变化且 LOD 开必须重建全部摘要"
        );
    }

    #[test]
    fn not_ready_requires_full_and_missing_midi_marks_only() {
        let revs = [0u64; KEY_COUNT];
        let sync = UploadSyncState::default();
        let mut input = base_input(&sync, &revs, &revs, &[]);
        input.cull_was_ready = false;
        assert_eq!(plan_upload(&input).action, UploadAction::Full);
        // 即使 note_key 与 done_key 相同，cull 未就绪也绝不跳过。
        input.note_key_value = sync.done_key;
        assert_eq!(plan_upload(&input).action, UploadAction::Full);
        input.midi_present = false;
        assert_eq!(plan_upload(&input).action, UploadAction::MarkOnly);
    }

    #[test]
    fn region_revision_change_without_delta_rebuilds_only_dirty_keys() {
        let mut uploaded = [0u64; KEY_COUNT];
        uploaded[62] = 1;
        let mut revisions = uploaded;
        revisions[62] = 2; // 旧区域 key 被清理
        revisions[70] = 1; // 新区域 key 新出现
        let mut sync = done_state(&uploaded);
        sync.done_revision = 4;
        sync.done_key = 0xCAFE;
        let input = PlanInput {
            revision: 5,
            note_key_value: 0xBEEF,
            ..base_input(&sync, &revisions, &uploaded, &[])
        };
        match plan_upload(&input).action {
            UploadAction::DirtyKeys(mask) => {
                assert!(
                    mask[62 / 64] & (1u64 << 62) != 0,
                    "旧区域 key 62 需重传清理"
                );
                assert!(
                    mask[70 / 64] & (1u64 << (70 % 64)) != 0,
                    "新区域 key 70 需重传绘制"
                );
                assert!(mask[60 / 64] & (1u64 << 60) == 0, "未变化 key 不应重传");
            }
            other => panic!("区域变化无增量日志应退回按 key 重建，实际 {other:?}"),
        }
    }

    #[test]
    fn mixed_raw_and_region_edit_on_same_key_forces_dirty_key_rebuild() {
        let mut uploaded = [0u64; KEY_COUNT];
        uploaded[62] = 1;
        let mut revisions = uploaded;
        revisions[62] = 2;
        let region_revs = {
            let mut revs = [0u64; KEY_COUNT];
            revs[62] = 1;
            revs
        };
        let mut sync = done_state(&uploaded);
        sync.done_revision = 4;
        sync.done_key = 0xCAFE;
        // 同一 key 既有普通音符增量日志，又有区域内容变化。
        let pending = vec![delta(vec![(note(1, 10), 62)])];
        let input = PlanInput {
            revision: 5,
            note_key_value: 0xBEEF,
            region_revisions: Some(&region_revs),
            ..base_input(&sync, &revisions, &uploaded, &pending)
        };
        match plan_upload(&input).action {
            UploadAction::DirtyKeys(mask) => {
                assert!(
                    mask[62 / 64] & (1u64 << 62) != 0,
                    "混合编辑的 key 必须整键重建，不能只套普通音符增量"
                );
            }
            other => panic!("混合编辑期望 DirtyKeys，实际 {other:?}"),
        }

        // 只有区域变化（无普通音符日志）同样只标脏受影响 key。
        let mut region_only = [0u64; KEY_COUNT];
        region_only[70] = 1;
        let input = PlanInput {
            revision: 5,
            note_key_value: 0xBEEF,
            region_revisions: Some(&region_only),
            ..base_input(&sync, &revisions, &uploaded, &[])
        };
        match plan_upload(&input).action {
            UploadAction::DirtyKeys(mask) => {
                assert!(mask[62 / 64] & (1u64 << 62) != 0);
                assert!(mask[70 / 64] & (1u64 << 6) != 0);
                assert!(mask[60 / 64] & (1u64 << 60) == 0);
            }
            other => panic!("区域变化期望 DirtyKeys，实际 {other:?}"),
        }
    }

    #[test]
    fn tv_change_lod_disabled_does_not_rebuild_summaries() {
        let revs = [0u64; KEY_COUNT];
        let sync = done_state(&revs);
        let mut input = base_input(&sync, &revs, &revs, &[]);
        input.tv_hash = 8;
        input.revision = 4;
        input.lod_enabled = false;
        input.note_key_value = 0x5555;
        let plan = plan_upload(&input);
        assert_eq!(plan.action, UploadAction::MarkOnly);
        assert!(!plan.rebuild_all_summaries);
        assert!(plan.write_track_mask);
    }

    #[test]
    fn new_visible_track_rebuilds_only_its_keys() {
        let revisions = [0u64; KEY_COUNT];
        let uploaded = [0u64; KEY_COUNT];
        let sync = done_state(&revisions);
        let mut input = base_input(&sync, &revisions, &uploaded, &[]);
        input.tv_hash = 8;
        input.revision = 4;
        input.note_key_value = 0x2234;
        input.lod_enabled = false;
        input.new_visible_key_mask[70 / 64] |= 1u64 << (70 % 64);
        let plan = plan_upload(&input);
        match plan.action {
            UploadAction::DirtyKeys(mask) => {
                assert_eq!(mask[70 / 64], 1u64 << (70 % 64));
            }
            other => panic!("期望仅重建新可见轨 key，实际 {other:?}"),
        }
        assert!(!plan.rebuild_all_summaries);
        // 同一帧也有音符增量时不得走增量（会漏掉新可见轨 key）。
        let mut pending = vec![delta(vec![(note(1, 10), 5)])];
        let mut edited_revisions = revisions;
        edited_revisions[5] = 1;
        let mut input2 = base_input(&sync, &edited_revisions, &uploaded, &pending);
        input2.tv_hash = 8;
        input2.revision = 4;
        input2.note_key_value = 0x2234;
        input2.lod_enabled = false;
        input2.new_visible_key_mask[70 / 64] |= 1u64 << (70 % 64);
        let plan2 = plan_upload(&input2);
        match plan2.action {
            UploadAction::DirtyKeys(mask) => {
                assert!(mask[70 / 64] & (1u64 << (70 % 64)) != 0);
                assert!(mask[5 / 64] & (1u64 << 5) != 0);
            }
            other => panic!("期望联合脏 key，实际 {other:?}"),
        }
        pending.clear();
    }
}
