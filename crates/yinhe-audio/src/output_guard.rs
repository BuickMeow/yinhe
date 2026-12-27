//! 最终输出异常数值安全防线。
//!
//! 在引擎主输出（限幅器之前）、导出写盘前与设备回调（监听混入之后）检查
//! 非有限值与溢出级异常采样。坏块**整块静音**并累计诊断，不做 clamp 或
//! 降增益——限幅器在引擎输出之后才生效，若只检查限幅后的样本会把异常尖峰
//! 压成听似正常的爆音而掩盖根因；整块静音也不会改变正常块的波形与响度。
//!
//! 阈值只用于区分「物理上可能的混音幅度」与「数值发散/溢出尖峰」：正常
//! 预限幅峰值最多几十（88 键齐奏 ~18），这里留出极大余量，只拦截如旧版
//! +318 dB 爆音（8.5e15）这类溢出级样本。

use std::sync::atomic::{AtomicU64, Ordering};

/// |sample| 超过该值视为溢出级异常采样（远高于任何正常预限幅混音幅度）。
const ABNORMAL_SAMPLE_LIMIT: f32 = 1.0e6;

/// 单块异常统计（非有限值、溢出级异常幅值分别计数）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct OutputFault {
    pub(crate) non_finite: usize,
    pub(crate) abnormal: usize,
}

impl OutputFault {
    pub(crate) fn is_clean(self) -> bool {
        self.non_finite == 0 && self.abnormal == 0
    }
}

/// 扫描并保护一整块交错输出：发现非有限值或异常幅值即整块清零并返回故障
/// 计数；干净块逐样本原样保留。
pub(crate) fn guard_output_block(samples: &mut [f32]) -> OutputFault {
    let mut non_finite = 0usize;
    let mut abnormal = 0usize;
    for &s in samples.iter() {
        if !s.is_finite() {
            non_finite += 1;
        } else if s.abs() > ABNORMAL_SAMPLE_LIMIT {
            abnormal += 1;
        }
    }
    let fault = OutputFault {
        non_finite,
        abnormal,
    };
    if !fault.is_clean() {
        samples.fill(0.0);
    }
    fault
}

/// 引擎/导出任务本地累计（单线程写入）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct OutputSafetyStats {
    pub(crate) muted_blocks: u64,
    pub(crate) non_finite_samples: u64,
    pub(crate) abnormal_samples: u64,
}

impl OutputSafetyStats {
    pub(crate) fn record(&mut self, fault: OutputFault) {
        if fault.is_clean() {
            return;
        }
        self.muted_blocks = self.muted_blocks.saturating_add(1);
        self.non_finite_samples = self
            .non_finite_samples
            .saturating_add(fault.non_finite as u64);
        self.abnormal_samples = self.abnormal_samples.saturating_add(fault.abnormal as u64);
    }

    pub(crate) fn merge(&mut self, other: Self) {
        self.muted_blocks = self.muted_blocks.saturating_add(other.muted_blocks);
        self.non_finite_samples = self
            .non_finite_samples
            .saturating_add(other.non_finite_samples);
        self.abnormal_samples = self.abnormal_samples.saturating_add(other.abnormal_samples);
    }

    /// `self - base`（单调累计，饱和减）。
    pub(crate) fn since(self, base: Self) -> Self {
        Self {
            muted_blocks: self.muted_blocks.saturating_sub(base.muted_blocks),
            non_finite_samples: self
                .non_finite_samples
                .saturating_sub(base.non_finite_samples),
            abnormal_samples: self.abnormal_samples.saturating_sub(base.abnormal_samples),
        }
    }
}

/// 对外公开的最终输出安全诊断快照。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutputSafetyDiagnostics {
    /// 引擎/导出/实时生产链最终输出被整块静音的块数（限幅前检测），累计。
    pub muted_blocks: u64,
    /// 触发静音的非有限样本数（NaN/±Inf），累计。
    pub non_finite_samples: u64,
    /// 触发静音的溢出级异常幅值样本数，累计。
    pub abnormal_samples: u64,
    /// 设备回调阶段（ring + 监听混入之后）额外捕获并静音的块数，累计。
    pub device_muted_blocks: u64,
    /// 设备回调阶段捕获的非有限样本数，累计。
    pub device_non_finite_samples: u64,
    /// 设备回调阶段捕获的异常幅值样本数，累计。
    pub device_abnormal_samples: u64,
}

impl OutputSafetyDiagnostics {
    /// 任意阶段均未触发安全静音。
    pub const fn is_clean(&self) -> bool {
        self.muted_blocks == 0
            && self.non_finite_samples == 0
            && self.abnormal_samples == 0
            && self.device_muted_blocks == 0
            && self.device_non_finite_samples == 0
            && self.device_abnormal_samples == 0
    }

    /// 所有阶段被静音的总块数。
    pub const fn total_muted_blocks(&self) -> u64 {
        self.muted_blocks.saturating_add(self.device_muted_blocks)
    }
}

/// 渲染线程 → UI 线程的共享诊断；设备回调只写 device_* 字段。
#[derive(Default)]
pub(crate) struct OutputSafetyShared {
    muted_blocks: AtomicU64,
    non_finite_samples: AtomicU64,
    abnormal_samples: AtomicU64,
    device_muted_blocks: AtomicU64,
    device_non_finite_samples: AtomicU64,
    device_abnormal_samples: AtomicU64,
}

impl OutputSafetyShared {
    /// 渲染线程发布引擎/实时生产链的累计统计（覆盖写，仅渲染线程调用）。
    pub(crate) fn store_render(&self, stats: OutputSafetyStats) {
        self.muted_blocks
            .store(stats.muted_blocks, Ordering::Relaxed);
        self.non_finite_samples
            .store(stats.non_finite_samples, Ordering::Relaxed);
        self.abnormal_samples
            .store(stats.abnormal_samples, Ordering::Relaxed);
    }

    /// 设备回调捕获坏块（音频线程只做原子累加，不分配不阻塞）。
    pub(crate) fn record_device(&self, fault: OutputFault) {
        if fault.is_clean() {
            return;
        }
        self.device_muted_blocks.fetch_add(1, Ordering::Relaxed);
        if fault.non_finite > 0 {
            self.device_non_finite_samples
                .fetch_add(fault.non_finite as u64, Ordering::Relaxed);
        }
        if fault.abnormal > 0 {
            self.device_abnormal_samples
                .fetch_add(fault.abnormal as u64, Ordering::Relaxed);
        }
    }

    pub(crate) fn load(&self) -> OutputSafetyDiagnostics {
        OutputSafetyDiagnostics {
            muted_blocks: self.muted_blocks.load(Ordering::Relaxed),
            non_finite_samples: self.non_finite_samples.load(Ordering::Relaxed),
            abnormal_samples: self.abnormal_samples.load(Ordering::Relaxed),
            device_muted_blocks: self.device_muted_blocks.load(Ordering::Relaxed),
            device_non_finite_samples: self.device_non_finite_samples.load(Ordering::Relaxed),
            device_abnormal_samples: self.device_abnormal_samples.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_block_is_untouched() {
        let orig = [0.0, 0.5, -0.25, 18.0, -3.5];
        let mut buf = orig;
        let fault = guard_output_block(&mut buf);
        assert!(fault.is_clean());
        assert_eq!(buf, orig, "干净块必须逐样本保持原样");
    }

    #[test]
    fn non_finite_block_is_silenced_and_counted() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut buf = [0.5, bad, -0.25, 0.75, 0.0, bad];
            let fault = guard_output_block(&mut buf);
            assert_eq!(fault.non_finite, 2);
            assert_eq!(fault.abnormal, 0);
            assert!(buf.iter().all(|&v| v == 0.0), "坏块必须整块静音: {bad}");
        }
    }

    #[test]
    fn abnormal_finite_block_is_silenced_and_counted() {
        // 旧版爆音级样本 8.5e15 是有限值，也必须拦截。
        let mut buf = [0.25, 8.5e15, -0.5, 2.0e6, 0.1, -0.1];
        let fault = guard_output_block(&mut buf);
        assert_eq!(fault.non_finite, 0);
        assert_eq!(fault.abnormal, 2);
        assert!(buf.iter().all(|&v| v == 0.0));
    }

    #[test]
    fn stats_and_shared_snapshot_roundtrip() {
        let mut stats = OutputSafetyStats::default();
        stats.record(OutputFault {
            non_finite: 2,
            abnormal: 1,
        });
        stats.record(OutputFault {
            non_finite: 0,
            abnormal: 3,
        });
        assert_eq!(stats.muted_blocks, 2);
        assert_eq!(stats.non_finite_samples, 2);
        assert_eq!(stats.abnormal_samples, 4);

        let shared = OutputSafetyShared::default();
        shared.store_render(stats);
        shared.record_device(OutputFault {
            non_finite: 1,
            abnormal: 5,
        });
        let d = shared.load();
        assert!(!d.is_clean());
        assert_eq!(d.muted_blocks, 2);
        assert_eq!(d.device_muted_blocks, 1);
        assert_eq!(d.total_muted_blocks(), 3);
        assert_eq!(d.non_finite_samples, 2);
        assert_eq!(d.abnormal_samples, 4);
        assert_eq!(d.device_non_finite_samples, 1);
        assert_eq!(d.device_abnormal_samples, 5);
        assert!(OutputSafetyDiagnostics::default().is_clean());
    }
}
