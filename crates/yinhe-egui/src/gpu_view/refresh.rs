//! 跨视图共享的刷新状态原语。

/// 已同步的离屏目标代次：尺寸重建后第一次看到新代次即判定失效。
#[derive(Default)]
pub(crate) struct TargetEpoch(u64);

impl TargetEpoch {
    /// 同步当前目标代次并返回是否发生变化。
    pub(crate) fn sync(&mut self, generation: u64) -> bool {
        if self.0 == generation {
            return false;
        }
        self.0 = generation;
        true
    }

    pub(crate) fn is_current(&self, generation: u64) -> bool {
        self.0 == generation
    }

    pub(crate) fn reset(&mut self) {
        self.0 = 0;
    }
}
