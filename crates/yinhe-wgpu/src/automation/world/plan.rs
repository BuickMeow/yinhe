//! 自动化曲线分页窗口与 LOD 选择。

pub const AUTOMATION_LOD_BLOCKS: [u32; 7] = [4096, 1024, 256, 64, 16, 4, 2];
/// LOD 桶在屏幕上的最大宽度（像素）。
pub const AUTOMATION_LOD_MAX_PX: f32 = 2.0;
/// 分页目标像素宽（用于量化 tile_ticks，实际宽度在约 181~362px 间）。
const TILE_TARGET_PX: f32 = 256.0;
/// 快照预取窗口在当前可见页左右各多覆盖的页数。
const PREFETCH_PAGES: u64 = 2;
/// 世界路径贝塞尔曲线单段最多采样点数。
pub(super) const MAX_CURVE_SAMPLES: usize = 512;
/// 自动化曲线的分页窗口（绝对 tick，`tick_hi` 为开区间端点）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutomationCurveWindow {
    pub tick_lo: u32,
    pub tick_hi: u32,
    /// 0 = 原始事件；否则为 LOD 桶宽 tick。
    pub lod_block: u32,
    pub tile_ticks: u32,
}

impl AutomationCurveWindow {
    /// 按当前可见 tick 范围与 ppu 规划对齐分页窗口。
    pub fn plan(visible_lo: u32, visible_hi: u32, ppu: f32) -> Self {
        let visible_hi = visible_hi.max(visible_lo.saturating_add(1));
        let ppu = if ppu.is_finite() && ppu > 0.0 {
            ppu
        } else {
            0.15
        };
        let tile_ticks = tile_ticks_for_ppu(ppu);
        let tile = u64::from(tile_ticks);
        let first_page = u64::from(visible_lo) / tile;
        let last_page = u64::from(visible_hi.saturating_sub(1)) / tile;
        let start_page = first_page.saturating_sub(PREFETCH_PAGES);
        let end_page = (last_page + 1).saturating_add(PREFETCH_PAGES);
        let max_tick = u64::from(u32::MAX);
        let tick_lo = (start_page.saturating_mul(tile)).min(max_tick) as u32;
        let tick_hi = (end_page.saturating_mul(tile))
            .min(max_tick)
            .max((u64::from(tick_lo) + 1).min(max_tick)) as u32;
        Self {
            tick_lo,
            tick_hi,
            lod_block: lod_block_for_ppu(ppu),
            tile_ticks,
        }
    }

    /// 快照窗口是否完整覆盖当前可见 tick 范围。
    pub fn covers(&self, visible_lo: u32, visible_hi: u32) -> bool {
        self.tick_lo <= visible_lo && self.tick_hi >= visible_hi
    }
}

fn tile_ticks_for_ppu(ppu: f32) -> u32 {
    let target = (TILE_TARGET_PX / ppu.max(1e-9)).max(1.0);
    let exp = target.log2().round().clamp(0.0, 27.0) as u32;
    1u32 << exp
}

fn lod_block_for_ppu(ppu: f32) -> u32 {
    AUTOMATION_LOD_BLOCKS
        .iter()
        .copied()
        .find(|&block| block as f32 * ppu <= AUTOMATION_LOD_MAX_PX)
        .unwrap_or(0)
}

/// 一次自动化曲线快照请求的轻量计划：身份哈希 + 分页窗口。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutomationCurvePlan {
    /// 不含视口平移/缩放的所有输入身份（数据/布局/选区/工具/颜色/主题等）。
    pub identity: u64,
    pub visible_lo: u32,
    pub visible_hi: u32,
    pub window: AutomationCurveWindow,
}

impl AutomationCurvePlan {
    pub fn new(identity: u64, visible_lo: u32, visible_hi: u32, ppu: f32) -> Self {
        let visible_hi = visible_hi.max(visible_lo.saturating_add(1));
        Self {
            identity,
            visible_lo,
            visible_hi,
            window: AutomationCurveWindow::plan(visible_lo, visible_hi, ppu),
        }
    }

    pub fn covers_visible(&self, window: &AutomationCurveWindow) -> bool {
        window.covers(self.visible_lo, self.visible_hi)
    }
}
