//! 和弦读数使用播放时间，避免跟随显示器刷新率或 UI 掉帧改变速度。
//! 仅限播放。直接按键、停止、换文档时由宿主清空，原始识别仍可单独调用。

/// 每秒最多分析 25 次。两个连续一致的读数才换标签；极短装饰音不会挤掉和声。
const PERIOD: f64 = 0.040;
/// 候选一直摇摆时及时撤下旧标签，也用于识别大幅跳转。
const HOLD: f64 = 0.240;

#[derive(Default)]
pub struct ChordReadout {
    sampled: Option<f64>,
    confirmed: f64,
    shown: Option<String>,
    pending: Option<Option<String>>,
}

impl ChordReadout {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// 输入播放器的逻辑秒数。暂停或重复绘制同一时刻不重复查 MIDI。
    pub fn sample(
        &mut self,
        seconds: f64,
        analyze: impl FnOnce() -> Option<String>,
    ) -> Option<String> {
        let delta = self.sampled.map(|prev| seconds - prev);
        if delta.is_some_and(|d| (0.0..PERIOD).contains(&d)) {
            return self.shown.clone();
        }
        let next = analyze();
        self.sampled = Some(seconds);
        if delta.is_none_or(|d| !(0.0..=HOLD).contains(&d))
            || self.shown == next
            || self.pending.as_ref() == Some(&next)
        {
            self.shown = next;
            self.confirmed = seconds;
            self.pending = None;
        } else {
            self.pending = Some(next);
            if seconds - self.confirmed >= HOLD {
                self.shown = None;
            }
        }
        self.shown.clone()
    }
}

#[test]
fn ornaments_gaps_and_repeated_frames_do_not_switch_labels() {
    let mut r = ChordReadout::default();
    for (i, label) in [
        Some("C"),
        Some("Cadd9"),
        Some("C"),
        None,
        Some("C"),
        Some("G"),
        Some("G"),
    ]
    .into_iter()
    .enumerate()
    {
        let time = i as f64 * 0.05;
        let shown = r.sample(time, || label.map(str::to_owned));
        assert_eq!(shown.as_deref(), Some(if i < 6 { "C" } else { "G" }));
        assert_eq!(r.sample(time, || panic!("重复帧")), shown);
    }
    assert_eq!(r.sample(0., || Some("Am".into())).as_deref(), Some("Am"));
    assert_eq!(r.sample(3., || None), None);
    r.reset();
    assert_eq!(r.sample(3., || Some("F".into())).as_deref(), Some("F"));
}

#[test]
fn unresolved_sequence_cannot_hold_stale_chord_forever() {
    let mut r = ChordReadout::default();
    r.sample(0., || Some("C".into()));
    for i in 1..=6 {
        r.sample(i as f64 * 0.05, || {
            Some(if i % 2 == 0 { "F" } else { "G" }.into())
        });
    }
    assert_eq!(r.shown, None);
}
