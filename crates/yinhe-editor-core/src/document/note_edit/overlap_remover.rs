//! 全曲音符去重（Overlap Remover）编辑内核适配：只读分析与一次性写回。
//!
//! 算法本体在 `yinhe_core::overlap_remover`，与 MIDI 导出共用。
//! 分析阶段不触发 `Arc::make_mut`、不分配计划副本、不需要选区；
//! 应用阶段只触达实际发生变化的 key 桶，并生成 O(K) 的副本制撤销数据。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use yinhe_core::{
    OrCommand, OrInput, OrOptions, OrStats, YinModel, analyze_overlap_remover, run_overlap_remover,
};
use yinhe_types::Note;

use crate::document::Document;
use crate::history::{NoteDelta, UndoAction};

fn input_for(note: &Note, routes: &[(u8, u8)]) -> OrInput {
    let (port, channel) = routes.get(note.track as usize).copied().unwrap_or((0, 0));
    OrInput {
        handle: note.id,
        track: note.track,
        port,
        channel,
        start_tick: note.start_tick,
        end_tick: note.end_tick,
        velocity: note.velocity,
    }
}

fn routes_of(model: &YinModel) -> Vec<(u8, u8)> {
    model.tracks.iter().map(|t| (t.port, t.channel)).collect()
}

/// 只读分析（可在后台线程对 `Arc<YinModel>` 快照调用）。
pub fn analyze_overlap_removal_on_model(model: &YinModel, opts: OrOptions) -> OrStats {
    analyze_overlap_removal_on_model_cancellable(model, opts, &AtomicBool::new(false))
        .unwrap_or_default()
}

/// 可取消的只读分析：每个 key 桶开始前检查取消标志，取消返回 None。
pub fn analyze_overlap_removal_on_model_cancellable(
    model: &YinModel,
    opts: OrOptions,
    cancel: &AtomicBool,
) -> Option<OrStats> {
    let routes = routes_of(model);
    let mut total = OrStats::default();
    for bucket in &model.notes {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let stats = analyze_overlap_remover(bucket.iter().map(|n| input_for(n, &routes)), opts);
        total.original += stats.original;
        total.removed += stats.removed;
        total.modified += stats.modified;
        total.added += stats.added;
    }
    total.after = total.original - total.removed + total.added;
    Some(total)
}

#[derive(Default)]
struct BucketPlan {
    removed: HashSet<u32>,
    modified: HashMap<u32, (u32, u32)>,
    added: Vec<(u32, u32, u32)>,
}

impl BucketPlan {
    fn is_empty(&self) -> bool {
        self.removed.is_empty() && self.modified.is_empty() && self.added.is_empty()
    }
}

impl Document {
    /// 全曲分析当前参数将产生的变化统计；只读，不修改模型与 revision。
    pub fn analyze_overlap_removal(&self, opts: OrOptions) -> OrStats {
        analyze_overlap_removal_on_model(&self.data.model, opts)
    }

    /// 全曲执行 OR：一次操作、一条副本制撤销。返回 `None` 表示无变化。
    pub fn overlap_removal(&mut self, opts: OrOptions) -> Option<UndoAction> {
        let routes = routes_of(&self.data.model);

        // Phase 1（只读）：逐 key 桶流式运行共享算法，收集命令。
        let mut plans: HashMap<u8, BucketPlan> = HashMap::new();
        for key in 0u8..=yinhe_types::MAX_KEY {
            let bucket = &self.data.model.notes[key as usize];
            if bucket.is_empty() {
                continue;
            }
            let plan = plans.entry(key).or_default();
            let mut sink = |cmd: OrCommand| match cmd {
                OrCommand::Keep { .. } => {}
                OrCommand::Remove { handle } => {
                    plan.removed.insert(handle);
                }
                OrCommand::Modify {
                    handle,
                    start_tick,
                    end_tick,
                } => {
                    plan.modified.insert(handle, (start_tick, end_tick));
                }
                OrCommand::AddSegment {
                    source,
                    start_tick,
                    end_tick,
                } => {
                    plan.added.push((source, start_tick, end_tick));
                }
            };
            run_overlap_remover(
                bucket.iter().map(|n| input_for(n, &routes)),
                opts,
                &mut sink,
            );
        }
        plans.retain(|_, plan| !plan.is_empty());
        if plans.is_empty() {
            return None;
        }

        // 收集被命令引用的原音符属性，并检查新 id 容量。
        let mut originals: HashMap<u32, Note> = HashMap::new();
        let mut added_count: u64 = 0;
        for (&key, plan) in &plans {
            added_count += plan.added.len() as u64;
            let mut needed_ids: HashSet<u32> = plan.removed.clone();
            needed_ids.extend(plan.modified.keys().copied());
            needed_ids.extend(plan.added.iter().map(|&(source, _, _)| source));
            let bucket = &self.data.model.notes[key as usize];
            for note in bucket.iter() {
                if needed_ids.contains(&note.id) {
                    originals.insert(note.id, *note);
                }
            }
        }
        if added_count > 0
            && added_count > u64::from(u32::MAX.saturating_sub(self.data.model.next_note_id))
        {
            return None;
        }

        // Phase 2（写回）：只触达有变化的 key 桶。
        let model = Arc::make_mut(&mut self.data.model);
        let first_new_id = if added_count > 0 {
            model.alloc_note_id_range(added_count as u32)?
        } else {
            0
        };
        let mut next_new_id = first_new_id;
        let mut before: Vec<(Note, u8)> = Vec::new();
        let mut after: Vec<(Note, u8)> = Vec::new();

        for (&key, plan) in &plans {
            let mut updates: HashMap<u32, Note> = HashMap::new();
            for &id in &plan.removed {
                if let Some(orig) = originals.get(&id) {
                    before.push((*orig, key));
                }
            }
            for (&id, &(new_start, new_end)) in &plan.modified {
                let Some(orig) = originals.get(&id) else {
                    continue;
                };
                let mut updated = *orig;
                updated.start_tick = new_start;
                updated.end_tick = new_end;
                before.push((*orig, key));
                after.push((updated, key));
                updates.insert(id, updated);
            }
            let mut additions: Vec<Note> = Vec::with_capacity(plan.added.len());
            for &(source, new_start, new_end) in &plan.added {
                let Some(src) = originals.get(&source) else {
                    continue;
                };
                let mut seg = *src;
                seg.id = next_new_id;
                next_new_id = next_new_id.saturating_add(1);
                seg.start_tick = new_start;
                seg.end_tick = new_end;
                additions.push(seg);
                after.push((seg, key));
            }

            let bucket = Arc::make_mut(&mut model.notes[key as usize]);
            if !updates.is_empty() {
                bucket.update_matching(
                    |n| updates.contains_key(&n.id),
                    |n| {
                        if let Some(updated) = updates.get(&n.id) {
                            *n = *updated;
                        }
                    },
                );
            }
            if !plan.removed.is_empty() {
                bucket.remove_by_ids(&plan.removed);
            }
            if !additions.is_empty() {
                bucket.insert_batch_sorted(additions);
            }
            if !updates.is_empty() || !plan.removed.is_empty() || !plan.added.is_empty() {
                bucket.sort();
                model.mark_dirty(key);
            }
        }
        model.rebuild_dirty();
        self.data.bump_revision();
        Some(UndoAction::Notes(NoteDelta { before, after }))
    }
}
