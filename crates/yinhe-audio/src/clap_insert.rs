//! CLAP 处理器 → 混音台 insert 的适配器。
//!
//! 生命周期约定（线程模型见 yinhe-clap 模块文档）：
//! - UI/管理线程：`ClapPluginInstance` 加载、`activate()` 产出 `ClapProcessor`；
//! - 渲染线程：本适配器持有处理器跑 `process`（旁通为 Arc 原子标志，无需命令往返）；
//! - 回收：渲染线程经 return 通道退回 → UI 线程 downcast 拿回 →
//!   `ClapPluginInstance::deactivate()`。`owner` 是混音器机架分配的槽位 id，
//!   用于把退回的处理器匹配回原实例。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use yinhe_clap::ClapProcessor;
use yinhe_mixer::InsertProcessor;

pub struct ClapInsert {
    processor: ClapProcessor,
    /// 旁通标志：UI 写、渲染线程读（无锁）。
    bypass: Arc<AtomicBool>,
    /// 机架槽位 id（回收匹配用）。
    owner: u64,
    /// 运行期超时熔断标志（渲染线程标记，宿主轮询后旁通）。
    watchdog: Arc<yinhe_mixer::insert_timeout::InsertWatchdog>,
}

impl ClapInsert {
    pub fn new(
        processor: ClapProcessor,
        bypass: Arc<AtomicBool>,
        owner: u64,
        watchdog: Arc<yinhe_mixer::insert_timeout::InsertWatchdog>,
    ) -> Self {
        Self {
            processor,
            bypass,
            owner,
            watchdog,
        }
    }

    /// 拆回部件（回收路径：processor 交还实例 deactivate）。
    pub fn into_parts(self) -> (ClapProcessor, Arc<AtomicBool>, u64) {
        (self.processor, self.bypass, self.owner)
    }
}

impl InsertProcessor for ClapInsert {
    fn max_block_frames(&self) -> usize {
        yinhe_mixer::InstrumentProcessor::max_block_frames(&self.processor)
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        if self.bypass.load(Ordering::Relaxed) {
            return;
        }
        // 效果器处理失败（插件回调返回错误）：静默旁通这一块，
        // 比 panic 杀渲染线程（丢未保存工程）好——记日志留给诊断。
        let started = Instant::now();
        let result = self.processor.process_effect(left, right, &[], None);
        self.watchdog.measure(started.elapsed());
        if let Err(e) = result {
            tracing::warn!(target: "clap-insert", "insert 处理失败，本块旁通: {e}");
        }
    }

    fn set_param(&mut self, id: u32, value: f64) {
        self.processor.set_param(id, value);
    }

    fn reset(&mut self) {
        self.processor.reset();
    }

    fn flush_pending_params(&mut self, position_samples: u64) {
        self.processor.flush_pending_params(position_samples);
    }

    fn latency_samples(&self) -> u32 {
        self.processor.latency_samples()
    }

    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}
