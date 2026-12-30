//! 选区成员位图的异步物化。
//!
//! 框选/缩放控制点松手时先把矩形选框交给 Flutter 绘制；成员位图（按 note id）
//! 在后台线程扫描，算完后回到场景。这样大选区不会卡住 UI，同时后续移动/复制
//! 仍使用显式 id 集合，不会把移动后才进入矩形的音符误带进来。
//!
//! 拖动 ghost 不再依赖这里：选区本身（`Selection`）就可以作为隐藏过滤器，
//! 预览时按可见 chunk 扫描模型即可，不需要 by_key 全量缓存。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use yinhe_core::Selection;

use crate::scene::RenderScene;

struct Pending {
    generation: u64,
    original: Selection,
    selection: Selection,
}

/// 异步选区物化的状态：世代号与最近一次完成结果。
///
/// 生产端使用进程内唯一实例；测试使用独立实例，避免并行用例互相推进世代号或取走结果。
#[derive(Clone)]
struct Materializer {
    inner: Arc<Inner>,
}

struct Inner {
    generation: AtomicU64,
    result: Mutex<Option<Pending>>,
}

impl Materializer {
    fn new() -> Self {
        Self {
            inner: Arc::new(Inner {
                generation: AtomicU64::new(0),
                result: Mutex::new(None),
            }),
        }
    }

    /// 历史操作（undo/redo）或选区被替换前作废尚未应用的结果，避免旧数据覆盖新状态。
    fn invalidate(&self) {
        self.inner.generation.fetch_add(1, Ordering::Relaxed);
        // 位图可能有几十 MB：take 出来在锁外析构。
        let stale = self
            .inner
            .result
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        drop(stale);
    }

    /// 安排异步物化当前矩形选区的成员位图。重复调用会让旧任务的结果作废。
    fn schedule(&self, s: &RenderScene) {
        let Some(doc) = s.document.as_ref() else {
            return;
        };
        if doc.edit.selected.is_empty() || doc.edit.selected.has_explicit_members() {
            return;
        }
        let selection = doc.edit.selected.clone();
        let original = selection.clone();
        let model = doc.data.model.clone();
        let generation = self
            .inner
            .generation
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        let state = self.inner.clone();
        std::thread::spawn(move || {
            let mut materialized = selection;
            materialized.materialize_pending(&*model);
            if state.generation.load(Ordering::Relaxed) != generation {
                return;
            }
            if let Ok(mut slot) = state.result.lock() {
                *slot = Some(Pending {
                    generation,
                    original,
                    selection: materialized,
                });
            }
        });
    }

    /// 在渲染/编辑入口应用已完成的结果；选区或模型已经变化时丢弃。
    fn apply_pending(&self, s: &mut RenderScene) {
        let Some(pending) = self
            .inner
            .result
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
        else {
            return;
        };
        if pending.generation != self.inner.generation.load(Ordering::Relaxed) {
            return;
        }
        let Some(doc) = s.document.as_mut() else {
            return;
        };
        // 只有选区输入与排程时完全一致才允许回填：显式单选/清空/筛选/
        // 可编辑键变化都必须让旧物化结果作废，不能只看矩形。
        if !doc
            .edit
            .selected
            .materialization_input_unchanged(&pending.original)
        {
            return;
        }
        doc.edit.selected = pending.selection;
    }
}

fn global() -> &'static Materializer {
    static MATERIALIZER: OnceLock<Materializer> = OnceLock::new();
    MATERIALIZER.get_or_init(Materializer::new)
}

/// 历史操作（undo/redo）或选区被替换前作废尚未应用的结果，避免旧数据覆盖新状态。
pub fn invalidate() {
    global().invalidate();
}

/// 安排异步物化当前矩形选区的成员位图。重复调用会让旧任务的结果作废。
pub fn schedule(s: &RenderScene) {
    global().schedule(s);
}

/// 在渲染/编辑入口应用已完成的结果；选区或模型已经变化时丢弃。
pub fn apply_pending(s: &mut RenderScene) {
    global().apply_pending(s);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use yinhe_core::NoteEvent;

    #[test]
    fn pending_materialization_does_not_override_new_explicit_selection() {
        let materializer = Materializer::new();
        materializer.invalidate();
        let mut doc = yinhe_editor_core::Document::empty();
        doc.add_note(
            1,
            NoteEvent {
                id: 0,
                key: 60,
                start_tick: 0,
                end_tick: 10,
                velocity: 100,
            },
        )
        .unwrap();
        doc.add_note(
            1,
            NoteEvent {
                id: 0,
                key: 60,
                start_tick: 0,
                end_tick: 100,
                velocity: 100,
            },
        )
        .unwrap();
        let short_id = doc.data.model.notes[60]
            .iter()
            .find(|n| n.end_tick == 10)
            .unwrap()
            .id;
        let long_id = doc.data.model.notes[60]
            .iter()
            .find(|n| n.end_tick == 100)
            .unwrap()
            .id;
        doc.edit.selected.add_rect_track(0, 1, 60, 60, 1, 1);
        let mut s = RenderScene {
            num_tracks: doc.data.model.tracks.len(),
            document: Some(doc),
            ..Default::default()
        };
        materializer.schedule(&s);
        // 用户紧接着显式单选短音（矩形与待物化矩形恰好相同）。
        s.document
            .as_mut()
            .unwrap()
            .edit
            .selected
            .set_members([short_id]);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let ready = materializer
                .inner
                .result
                .lock()
                .ok()
                .is_some_and(|slot| slot.is_some());
            if ready {
                break;
            }
            assert!(Instant::now() < deadline, "后台物化应在 2 秒内完成");
            std::thread::sleep(Duration::from_millis(1));
        }
        materializer.apply_pending(&mut s);
        let selected = &s.document.as_ref().unwrap().edit.selected;
        assert!(selected.members_contains(short_id));
        assert!(!selected.members_contains(long_id), "旧物化不得吸回长音");
        assert_eq!(selected.explicit_member_count(), Some(1));
        materializer.invalidate();
    }
}
