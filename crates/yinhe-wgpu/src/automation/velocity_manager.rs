//! 力度摘要生命周期管理：摘要、请求身份与覆盖范围作为同一份不可变快照传递。
//!
//! PR 主渲染器负责后台构建并发布 `Arc<VelocitySnapshot>`；AM 渲染器只接收
//! 共享快照。身份信息与摘要内容绑定在一起，避免跨渲染器漏传字段。

use std::sync::Arc;
use std::sync::mpsc;

use yinhe_core::YinModel;

use super::velocity_summary::{VelocitySummary, VelocityViewWindow};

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
                    let _ = tx.send(snapshot);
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
}
