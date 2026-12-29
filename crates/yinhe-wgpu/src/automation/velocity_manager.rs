//! 力度摘要生命周期管理：摘要、请求身份与覆盖范围作为同一份不可变快照传递。
//!
//! PR 主渲染器负责后台构建并发布 `Arc<VelocitySnapshot>`；AM 渲染器只接收
//! 共享快照。身份信息与摘要内容绑定在一起，避免跨渲染器漏传字段。

use std::sync::Arc;
use std::sync::mpsc;

use crate::layer::layer_cache_key;
use yinhe_core::YinModel;

use super::velocity_summary::{VelocitySummary, VelocityViewWindow};

/// 力度摘要数据键的唯一构造入口：文档身份 + 音符内容指纹 + 可见轨道哈希。
///
/// 摘要生产端与消费端必须共用本函数；显隐哈希只在键内混入一次。
/// 桌面端内容指纹用 `note_geometry_signature`（不受轨名/颜色/混音影响），
/// 切文档时 `doc_id` 隔离旧文档实例；移动端暂沿用 revision 作为内容指纹。
pub fn velocity_data_key(doc_id: u64, content_sig: u64, track_visible_hash: u64) -> u64 {
    crate::layer::layer_cache_key(&[doc_id, content_sig, track_visible_hash])
}

/// 选中轨置顶集合的序无关哈希（生产几何身份与消费端覆盖校验共用）。
pub(crate) fn velocity_track_selection_hash(
    track_selected: &std::collections::HashSet<u16>,
) -> u64 {
    track_selected.iter().fold(0u64, |acc, &t| {
        acc ^ (u64::from(t) + 1).wrapping_mul(0x9e3779b97f4a7c15)
    })
}

/// 力度数据层的几何身份键：数据键 + 选中轨置顶集合。
pub(crate) fn velocity_data_identity(data_key: u64, sel_hash: u64) -> u64 {
    layer_cache_key(&[data_key, sel_hash])
}

/// 一次摘要请求的完整身份：文档/可见轨数据键 + 对齐页窗口。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VelocityRequest {
    pub data_key: u64,
    pub window: VelocityViewWindow,
}

impl VelocityRequest {
    pub fn matches(&self, data_key: u64, window: VelocityViewWindow) -> bool {
        self.data_key == data_key && self.window == window
    }
}

/// 不可变的力度摘要快照：拿到摘要就同时拿到它对应的数据版本与覆盖页。
pub struct VelocitySnapshot {
    data_key: u64,
    window: VelocityViewWindow,
    summary: Arc<VelocitySummary>,
}

impl VelocitySnapshot {
    pub fn new(data_key: u64, window: VelocityViewWindow, summary: VelocitySummary) -> Self {
        Self::from_arc(data_key, window, Arc::new(summary))
    }

    pub fn from_arc(
        data_key: u64,
        window: VelocityViewWindow,
        summary: Arc<VelocitySummary>,
    ) -> Self {
        Self {
            data_key,
            window,
            summary,
        }
    }

    pub fn data_key(&self) -> u64 {
        self.data_key
    }

    pub fn window(&self) -> VelocityViewWindow {
        self.window
    }

    pub fn summary(&self) -> &VelocitySummary {
        &self.summary
    }

    pub fn matches_request(&self, data_key: u64, window: VelocityViewWindow) -> bool {
        self.data_key == data_key && self.window == window
    }
}

/// 力度摘要生命周期：当前有效快照、内容世代与单个后台构建任务。
#[derive(Default)]
pub struct VelocitySummaryManager {
    current: Option<Arc<VelocitySnapshot>>,
    generation: u64,
    pending: Option<(mpsc::Receiver<Arc<VelocitySnapshot>>, VelocityRequest)>,
}

impl VelocitySummaryManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&self) -> Option<Arc<VelocitySnapshot>> {
        self.current.clone()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn replace(&mut self, snapshot: Option<Arc<VelocitySnapshot>>) -> bool {
        let changed = match (&self.current, &snapshot) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        };
        if changed {
            self.generation = self.generation.wrapping_add(1);
        }
        self.current = snapshot;
        changed
    }

    /// 共享另一实例构建好的快照（AM 面板只读，不触发构建）。
    pub fn share(&mut self, snapshot: Option<Arc<VelocitySnapshot>>) -> bool {
        self.replace(snapshot)
    }

    pub fn clear(&mut self) {
        self.replace(None);
        self.pending = None;
    }

    /// 推进后台摘要：接收已完成任务并按请求身份校验；必要时启动新任务。
    /// 返回当前有效快照是否变化（供上层请求重绘）。
    pub fn poll(
        &mut self,
        midi: Option<&Arc<YinModel>>,
        track_visible: &[bool],
        request: Option<VelocityRequest>,
    ) -> bool {
        self.poll_with_wake(midi, track_visible, request, None)
    }

    /// 与 [`poll`](Self::poll) 相同，并允许后台构建完成后主动唤醒 UI 重绘。
    pub fn poll_with_wake(
        &mut self,
        midi: Option<&Arc<YinModel>>,
        track_visible: &[bool],
        request: Option<VelocityRequest>,
        wake: Option<super::AutomationCurveWake>,
    ) -> bool {
        let mut changed = false;
        let recv_result = self.pending.as_ref().map(|(rx, _)| rx.try_recv());
        if let Some(result) = recv_result {
            match result {
                Ok(snapshot) => {
                    if let Some((_, pending_request)) = self.pending.take() {
                        // 快照自身携带请求身份；只有它同时匹配发起请求与当前请求
                        // 才允许替换当前数据，过期结果直接丢弃。
                        if Some(pending_request) == request
                            && snapshot
                                .matches_request(pending_request.data_key, pending_request.window)
                        {
                            changed |= self.replace(Some(snapshot));
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pending = None;
                }
            }
        }
        let needs_build = match (request, midi, self.current.as_ref()) {
            (Some(req), Some(_), Some(current)) => {
                !current.matches_request(req.data_key, req.window)
            }
            (Some(_), Some(_), None) => true,
            _ => false,
        };
        if self.pending.is_none()
            && needs_build
            && let (Some(req), Some(model)) = (request, midi)
        {
            let (tx, rx) = mpsc::channel();
            let model = Arc::clone(model);
            let track_visible = track_visible.to_vec();
            let spawned = std::thread::Builder::new()
                .name("yinhe-velocity-summary".into())
                .stack_size(8 * 1024 * 1024)
                .spawn(move || {
                    let summary =
                        VelocitySummary::build_window(model.as_ref(), &track_visible, req.window);
                    let snapshot =
                        Arc::new(VelocitySnapshot::new(req.data_key, req.window, summary));
                    let sent = tx.send(snapshot).is_ok();
                    if sent && let Some(wake) = wake {
                        wake();
                    }
                });
            if spawned.is_ok() {
                self.pending = Some((rx, req));
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation::VelocitySummary;

    fn window() -> VelocityViewWindow {
        VelocitySummary::view_window(0.001, 5_000, 15_000).expect("摘要档")
    }

    fn snapshot(data_key: u64, w: VelocityViewWindow) -> Arc<VelocitySnapshot> {
        Arc::new(VelocitySnapshot::new(
            data_key,
            w,
            VelocitySummary::build(&EmptySource, &[true; 4]),
        ))
    }

    struct EmptySource;
    impl yinhe_types::NoteSource for EmptySource {
        fn key_notes(&self, _key: u8) -> &yinhe_types::NoteBucket {
            static EMPTY: std::sync::LazyLock<yinhe_types::NoteBucket> =
                std::sync::LazyLock::new(yinhe_types::NoteBucket::default);
            &EMPTY
        }
        fn duration(&self) -> f64 {
            0.0
        }
    }

    #[test]
    fn shared_snapshot_keeps_identity_for_consumer() {
        let w = window();
        let produced = snapshot(0x1234, w);
        let mut producer = VelocitySummaryManager::new();
        assert!(producer.share(Some(produced.clone())));
        assert_eq!(producer.snapshot().unwrap().data_key(), 0x1234);

        // 模拟桌面端把同一 Arc 共享给 AM renderer。
        let mut am = VelocitySummaryManager::new();
        assert!(am.share(producer.snapshot()));
        let got = am.snapshot().expect("AM 收到快照");
        assert_eq!(got.data_key(), 0x1234, "身份随摘要一起到达");
        assert_eq!(got.window(), w);
        assert!(got.matches_request(0x1234, w));
        assert!(!got.matches_request(0, w), "不再漏传为 0");
        assert!(!got.matches_request(0x1234, window_with_span(0.001, 3_000_000, 3_100_000)));
    }

    fn window_with_span(ppu: f32, lo: u32, hi: u32) -> VelocityViewWindow {
        VelocitySummary::view_window(ppu, lo, hi).expect("摘要档")
    }

    #[test]
    fn velocity_data_key_isolates_doc_content_and_visibility() {
        let base = velocity_data_key(1, 0x1111, 0b1);
        assert_eq!(base, velocity_data_key(1, 0x1111, 0b1));
        assert_ne!(base, velocity_data_key(2, 0x1111, 0b1), "切文档必须隔离");
        assert_ne!(base, velocity_data_key(1, 0x2222, 0b1), "内容变化必须换键");
        assert_ne!(base, velocity_data_key(1, 0x1111, 0b10), "显隐变化必须换键");
        // 旧实现消费端用 revision 拼键，与内容指纹形态不同。
        let legacy = 0x1111u64 ^ crate::hash_bools(&[true]).rotate_left(32);
        assert_ne!(base, legacy);
    }

    #[test]
    fn stale_summary_completion_does_not_replace_current_or_block_next_request() {
        let model = Arc::new(YinModel::default());
        let visible = [true; 4];
        let mut manager = VelocitySummaryManager::new();
        let old_window = window();
        let new_window = window_with_span(0.001, 10_000, 20_000);
        let old_req = VelocityRequest {
            data_key: 1,
            window: old_window,
        };
        let new_req = VelocityRequest {
            data_key: 2,
            window: new_window,
        };
        manager.poll(Some(&model), &visible, Some(old_req));
        // 旧任务尚未完成时请求切换；旧结果返回必须被拒收，随后启动新任务。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            assert!(std::time::Instant::now() < deadline, "等待新摘要超时");
            manager.poll(Some(&model), &visible, Some(new_req));
            if let Some(snapshot) = manager.snapshot()
                && snapshot.matches_request(new_req.data_key, new_req.window)
            {
                break;
            }
            if let Some(snapshot) = manager.snapshot() {
                assert_ne!(snapshot.data_key(), old_req.data_key);
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        manager.poll(Some(&model), &visible, Some(new_req));
        let current = manager.snapshot().expect("新摘要应已生效");
        assert!(current.matches_request(new_req.data_key, new_req.window));
    }

    #[test]
    fn request_identity_includes_data_key_and_window() {
        let w = window();
        let req = VelocityRequest {
            data_key: 7,
            window: w,
        };
        assert!(req.matches(7, w));
        assert!(!req.matches(8, w));
        assert!(!req.matches(7, window_with_span(0.001, 3_000_000, 3_100_000)));
    }

    #[test]
    fn background_summary_completion_wakes_ui() {
        let model = Arc::new(YinModel::default());
        let visible = [true; 4];
        let w = window();
        let req = VelocityRequest {
            data_key: 9,
            window: w,
        };
        let woke = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let woke2 = Arc::clone(&woke);
        let mut manager = VelocitySummaryManager::new();
        manager.poll_with_wake(
            Some(&model),
            &visible,
            Some(req),
            Some(Box::new(move || {
                woke2.store(true, std::sync::atomic::Ordering::Release);
            })),
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !woke.load(std::sync::atomic::Ordering::Acquire) {
            assert!(
                std::time::Instant::now() < deadline,
                "后台摘要完成后必须主动唤醒 UI"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        // 唤醒回调发生在 worker 发送结果之后，下一次 poll 必须能接收快照。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            manager.poll(Some(&model), &visible, Some(req));
            if manager
                .snapshot()
                .is_some_and(|s| s.matches_request(req.data_key, req.window))
            {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "唤醒后应能采纳摘要");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}
