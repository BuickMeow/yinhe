//! 环形增量画布几何：PR / AR 共用的 Toroidal 纹理映射、条带拆分与显示采样。
//!
//! 目标：视口平移时只重绘进入视口的新条带，已绘制像素留在环形纹理中复用；
//! 导出纯几何状态便于单测，不直接持有 GPU 资源（目标纹理由 `RenderContext`
//! 的独立 ring target 提供，渲染由 `InstanceRenderer` 完成）。
//!
//! 坐标约定：
//! - `uniforms` 的 width/height 是逻辑尺寸，目标是物理像素 `viewport_phys`；
//!   缩放 `sx = viewport_phys.x / uniforms.width`。
//! - 规范世界像素坐标 `w = logical_pixel * scale + bias`；物理环形纹理坐标
//!   `p = w mod ring_size`。平移只更新 `bias`，世界坐标不变，旧像素继续有效。
//! - 已绘制区域用规范坐标的整数 texel 矩形记录；新视口需要但未覆盖的矩形
//!   按环边界拆成最多四块物理子矩形，每块携带自己的虚拟 uniforms。

use eframe::egui;
use yinhe_wgpu::Uniforms;

use crate::render_context::RenderContext;

/// 环形纹理在时间轴上的预取余量比例（半个视口）。
fn prefetch_margin(viewport_axis: u32) -> u32 {
    viewport_axis.div_ceil(2)
}

/// 环形目标纹理尺寸：时间轴额外留预取余量，副轴留 4px 边界采样余量。
pub(crate) fn ring_dimensions(
    uniforms: &Uniforms,
    viewport_phys: (u32, u32),
) -> Option<(u32, u32)> {
    if viewport_phys.0 == 0 || viewport_phys.1 == 0 {
        return None;
    }
    let (vw, vh) = viewport_phys;
    let (rw, rh) = if uniforms.orientation == 1 {
        (
            vw.saturating_add(4),
            vh.saturating_add(prefetch_margin(vh)).saturating_add(4),
        )
    } else {
        (
            vw.saturating_add(prefetch_margin(vw)).saturating_add(4),
            vh.saturating_add(4),
        )
    };
    Some((rw, rh))
}

/// 环形画布几何身份：布局/缩放/视口/目标尺寸任一变化都必须重建。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RingKey {
    orientation: u32,
    mode: u32,
    width_bits: u32,
    height_bits: u32,
    ppu_bits: u32,
    key_height_bits: u32,
    keyboard_width_bits: u32,
    key_count: u32,
    key_offset: u32,
    row_count: u32,
    layout_hash: u32,
    lane_height_bits: u32,
    viewport: (u32, u32),
    ring: (u32, u32),
}

impl RingKey {
    fn new(uniforms: &Uniforms, viewport: (u32, u32), ring: (u32, u32)) -> Self {
        Self {
            orientation: uniforms.orientation,
            mode: uniforms.mode,
            width_bits: uniforms.width.to_bits(),
            height_bits: uniforms.height.to_bits(),
            ppu_bits: uniforms.pixels_per_tick.to_bits(),
            key_height_bits: uniforms.key_height.to_bits(),
            keyboard_width_bits: uniforms.keyboard_width.to_bits(),
            key_count: uniforms.key_count,
            key_offset: uniforms.key_offset,
            row_count: uniforms.row_count,
            layout_hash: uniforms.layout_hash,
            lane_height_bits: uniforms.lane_height.to_bits(),
            viewport,
            ring,
        }
    }
}

/// 规范坐标整数 texel 矩形（半开区间）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IntRect {
    pub x0: i64,
    pub x1: i64,
    pub y0: i64,
    pub y1: i64,
}

impl IntRect {
    fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    pub(crate) fn width(&self) -> i64 {
        (self.x1 - self.x0).max(0)
    }

    pub(crate) fn height(&self) -> i64 {
        (self.y1 - self.y0).max(0)
    }
}

/// 一段未覆盖区域对应的物理子矩形与虚拟 uniforms。
#[derive(Clone)]
pub(crate) struct RingPiece {
    /// 目标 ring 纹理上的物理矩形 (x, y, w, h)。
    pub physical: (u32, u32, u32, u32),
    /// 映射到该物理矩形所需的虚拟 uniforms。
    pub virtual_uniforms: Uniforms,
}

/// 一个未覆盖规范矩形对应的 dispatch 组；物理子块共享一次 cull dispatch。
#[derive(Clone)]
pub(crate) struct RingGroup {
    /// 覆盖实际未覆盖（含预取）的规范矩形。
    pub canonical: IntRect,
    /// 该组一次 cull dispatch 使用的虚拟 uniforms。
    pub dispatch_uniforms: Uniforms,
    /// 拆到环边界两侧的物理子块。
    pub pieces: Vec<RingPiece>,
}

/// 一次平移的增量绘制计划；渲染全部 groups 后调用 `commit_pan`。
#[derive(Clone)]
pub(crate) struct RingPanPlan {
    uniforms: Uniforms,
    bias_x: f64,
    bias_y: f64,
    covered: IntRect,
    pub groups: Vec<RingGroup>,
    /// 必需可见区域在时间轴上新增的像素跨度（不含预取）。
    pub exposed_time_px: u32,
    /// 是否因预取超出环容量被拒绝（调用方可回退无预取计划）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub prefetch_clamped: bool,
    /// 本次计划请求的时间轴预取像素（仅运动方向非零时计）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub prefetch_requested_px: u32,
    /// 因环容量上限被截掉的预取像素；占比 = clamped / requested。
    #[cfg_attr(not(test), allow(dead_code))]
    pub prefetch_clamped_px: u32,
}

impl RingPanPlan {
    /// 当前计划是否包含任何未覆盖区域；所有组都需要渲染。
    pub(crate) fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }
}

/// 固定控制区域（键盘/轨道标题/AM 下拉列）在逻辑坐标中的占位。
///
/// 环形纹理只把 `[left..view_w-right] × [top..view_h-bottom]` 视为有效画面；
/// 时间轴不再依赖环形纹理物理边界。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ContentInsets {
    pub view_w: f32,
    pub view_h: f32,
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

pub(crate) fn content_insets(uniforms: &Uniforms) -> ContentInsets {
    content_insets_parts(
        uniforms.orientation,
        uniforms.width,
        uniforms.height,
        uniforms.keyboard_width,
    )
}

pub(crate) fn content_insets_parts(
    orientation: u32,
    width: f32,
    height: f32,
    keyboard_width: f32,
) -> ContentInsets {
    let view_w = width.max(0.0);
    let view_h = height.max(0.0);
    let fixed = keyboard_width.max(0.0);
    if orientation == 1 {
        // 纵向瀑布流：键盘横条固定在底部。
        ContentInsets {
            view_w,
            view_h,
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: fixed.min(view_h),
        }
    } else {
        // 横向：PR 键盘列 / AR 轨道标题 / AM 固定控制列都在左侧。
        ContentInsets {
            view_w,
            view_h,
            left: fixed.min(view_w),
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
        }
    }
}

/// 环形增量画布状态（不含纹理资源）。
#[derive(Clone)]
pub(crate) struct RingState {
    key: Option<RingKey>,
    last: Uniforms,
    bias_x: f64,
    bias_y: f64,
    /// 稳定世界坐标锚点：时间轴世界坐标（origin*ppu + scroll_rel）与副轴滚动。
    anchor_time: f64,
    anchor_aux: f64,
    covered: Option<IntRect>,
}

impl Default for RingState {
    fn default() -> Self {
        Self {
            key: None,
            last: Uniforms::default(),
            bias_x: 0.0,
            bias_y: 0.0,
            anchor_time: 0.0,
            anchor_aux: 0.0,
            covered: None,
        }
    }
}

fn world_anchor(uniforms: &Uniforms) -> (f64, f64) {
    let ppu = f64::from(uniforms.pixels_per_tick);
    let origin = f64::from(uniforms.tick_origin);
    if uniforms.orientation == 1 {
        (
            origin * ppu + f64::from(uniforms.scroll_y),
            f64::from(uniforms.scroll_x),
        )
    } else {
        (
            origin * ppu + f64::from(uniforms.scroll_x),
            f64::from(uniforms.scroll_y),
        )
    }
}

pub(crate) fn same_ring_view(a: &Uniforms, b: &Uniforms) -> bool {
    same_view_uniforms(a, b)
}

fn same_view_uniforms(a: &Uniforms, b: &Uniforms) -> bool {
    pan_compatible(a, b)
        && a.scroll_x.to_bits() == b.scroll_x.to_bits()
        && a.scroll_y.to_bits() == b.scroll_y.to_bits()
        && a.tick_origin == b.tick_origin
}

fn content_bounds(
    uniforms: &Uniforms,
    viewport: (u32, u32),
    bias_x: f64,
    bias_y: f64,
) -> Option<(f64, f64, f64, f64)> {
    let (sx, sy) = scales(uniforms, viewport)?;
    let ins = content_insets(uniforms);
    let content_w = f64::from(ins.view_w - ins.left - ins.right);
    let content_h = f64::from(ins.view_h - ins.top - ins.bottom);
    if content_w <= 0.0 || content_h <= 0.0 {
        return None;
    }
    let x0 = bias_x + f64::from(ins.left) * sx;
    let x1 = x0 + content_w * sx;
    let y0 = bias_y + f64::from(ins.top) * sy;
    let y1 = y0 + content_h * sy;
    if !x0.is_finite()
        || !x1.is_finite()
        || !y0.is_finite()
        || !y1.is_finite()
        || x1 <= x0
        || y1 <= y0
    {
        return None;
    }
    Some((x0, x1, y0, y1))
}

fn content_visible_rect(
    uniforms: &Uniforms,
    viewport: (u32, u32),
    bias_x: f64,
    bias_y: f64,
) -> Option<IntRect> {
    let (x0, x1, y0, y1) = content_bounds(uniforms, viewport, bias_x, bias_y)?;
    let rect = IntRect {
        x0: x0.floor() as i64,
        x1: x1.ceil() as i64,
        y0: y0.floor() as i64,
        y1: y1.ceil() as i64,
    };
    (!rect.is_empty()).then_some(rect)
}

impl RingState {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// 当前环形画面是否与整帧渲染像素对齐。
    ///
    /// 条带始终把世界内容栅格化到规范整数 texel；只有屏幕采样偏移是整数
    /// 物理像素时最终显示才与整帧一致。纯整数像素平移保持精确，不触发补画；
    /// 亚像素偏移才需要停稳后的精确校正。
    pub(crate) fn is_exact(&self) -> bool {
        self.key.is_some()
            && self.covered.is_some()
            && pixel_aligned(self.bias_x)
            && pixel_aligned(self.bias_y)
    }

    /// 当前 uniforms 是否与上一帧完全相同（交互停止检测）。
    pub(crate) fn same_view(&self, uniforms: &Uniforms) -> bool {
        self.key.is_some() && same_view_uniforms(&self.last, uniforms)
    }

    /// 视口静止且当前采样不在整数物理像素上时才需要精确校正。
    pub(crate) fn needs_exact_correction(&self, uniforms: &Uniforms) -> bool {
        self.same_view(uniforms) && !self.is_exact()
    }

    /// 稳定锚点到当前 uniform 的环形 bias（不逐帧累加，无 f64 漂移）。
    fn biases_for(&self, uniforms: &Uniforms, viewport: (u32, u32)) -> Option<(f64, f64)> {
        let (sx, sy) = scales(uniforms, viewport)?;
        let (time, aux) = world_anchor(uniforms);
        let (bx, by) = if uniforms.orientation == 1 {
            (
                sx * (aux - self.anchor_aux),
                -sy * (time - self.anchor_time),
            )
        } else {
            (sx * (time - self.anchor_time), sy * (aux - self.anchor_aux))
        };
        (bx.is_finite() && by.is_finite()).then_some((bx, by))
    }

    /// 从已复制到 ring 顶部（bias=0）的当前完整视口画面建立初始覆盖。
    /// 有效区域只包含固定控制区之外的真实音乐内容。
    pub(crate) fn seed(
        &mut self,
        uniforms: &Uniforms,
        viewport: (u32, u32),
        ring: (u32, u32),
    ) -> bool {
        let Some(expected) = ring_dimensions(uniforms, viewport) else {
            self.reset();
            return false;
        };
        if expected != ring {
            self.reset();
            return false;
        }
        if uniforms.width <= 0.0 || uniforms.height <= 0.0 {
            self.reset();
            return false;
        }
        let Some(covered) = content_visible_rect(uniforms, viewport, 0.0, 0.0) else {
            self.reset();
            return false;
        };
        let (anchor_time, anchor_aux) = world_anchor(uniforms);
        self.key = Some(RingKey::new(uniforms, viewport, ring));
        self.last = *uniforms;
        self.bias_x = 0.0;
        self.bias_y = 0.0;
        self.anchor_time = anchor_time;
        self.anchor_aux = anchor_aux;
        self.covered = Some(covered);
        true
    }

    /// 当前视口内容区的规范坐标范围（用于预览合成边缘钳制）。
    pub(crate) fn preview_display(
        &self,
        uniforms: &Uniforms,
        viewport: (u32, u32),
        ring: (u32, u32),
    ) -> Option<RingDisplay> {
        let key = self.key?;
        let ring_dim = ring_dimensions(uniforms, viewport)?;
        if key != RingKey::new(uniforms, viewport, ring_dim)
            || ring != ring_dim
            || !pan_compatible(&self.last, uniforms)
        {
            return None;
        }
        let (bias_x, bias_y) = self.biases_for(uniforms, viewport)?;
        let covered = self.covered?;
        Some(RingDisplay {
            bias_x,
            bias_y,
            viewport,
            ring,
            valid_canonical: Some(covered),
            insets: content_insets(uniforms),
        })
    }

    /// 由当前状态生成 ring 显示采样映射。
    pub(crate) fn display(
        &self,
        uniforms: &Uniforms,
        viewport: (u32, u32),
        ring: (u32, u32),
    ) -> Option<RingDisplay> {
        if self.key? != RingKey::new(uniforms, viewport, ring) {
            return None;
        }
        scales(uniforms, viewport)?;
        let covered = self.covered?;
        Some(RingDisplay {
            bias_x: self.bias_x,
            bias_y: self.bias_y,
            viewport,
            ring,
            valid_canonical: Some(covered),
            insets: content_insets(uniforms),
        })
    }

    /// 计算从上次画面平移到 `uniforms` 的增量条带计划。
    ///
    /// `prefetch_px` 是时间轴运动方向额外预取的像素数；为 0 时只生成视口必需
    /// 条带。返回 None 表示布局/缩放/尺寸不兼容或所需区域超出环容量，调用方
    /// 必须回退到完整重绘。
    pub(crate) fn pan_plan(
        &self,
        uniforms: &Uniforms,
        viewport: (u32, u32),
        prefetch_px: u32,
    ) -> Option<RingPanPlan> {
        let key = self.key?;
        let ring_dim = ring_dimensions(uniforms, viewport)?;
        if key != RingKey::new(uniforms, viewport, ring_dim) {
            return None;
        }
        let old = &self.last;
        if !pan_compatible(old, uniforms) {
            return None;
        }
        let (sx, sy) = scales(uniforms, viewport)?;
        let (new_bias_x, new_bias_y) = self.biases_for(uniforms, viewport)?;
        let visible = content_visible_rect(uniforms, viewport, new_bias_x, new_bias_y)?;
        if visible.width() > i64::from(ring_dim.0) || visible.height() > i64::from(ring_dim.1) {
            return None;
        }

        // 时间轴新增跨度：所需内容区间减去已覆盖内容区间（忽略固定控制区）。
        let (td0, td1) = if uniforms.orientation == 1 {
            (visible.y0, visible.y1)
        } else {
            (visible.x0, visible.x1)
        };
        let overlap = self.covered.map_or(0, |c| {
            let (tc0, tc1) = if uniforms.orientation == 1 {
                (c.y0, c.y1)
            } else {
                (c.x0, c.x1)
            };
            (td1.min(tc1) - td0.max(tc0)).max(0)
        });
        let exposed_time_px = ((td1 - td0) - overlap).max(0) as u32;

        // 时间轴运动方向的预取余量。
        let dbx = new_bias_x - self.bias_x;
        let dby = new_bias_y - self.bias_y;
        let dir_x = sign_or_zero(dbx);
        let dir_y = sign_or_zero(dby);
        let time_dir = if uniforms.orientation == 1 {
            dir_y
        } else {
            dir_x
        };
        let mut desired = visible;
        let mut prefetch_clamped = false;
        let mut prefetch_requested_px = 0u32;
        let mut prefetch_applied_px = 0u32;
        if prefetch_px > 0 && time_dir != 0.0 {
            prefetch_requested_px = prefetch_px;
            let mut ask = prefetch_px as i64;
            // 规范坐标可正可负（稳定世界锚点），预取容量只受环周长与当前内容
            // 跨度约束，左右/上下完全对称，不能把 x=0/y=0 当硬边界。
            let room = if uniforms.orientation == 1 {
                i64::from(ring_dim.1) - desired.height()
            } else {
                i64::from(ring_dim.0) - desired.width()
            };
            if ask > room {
                ask = room;
                prefetch_clamped = true;
            }
            if ask > 0 {
                prefetch_applied_px = ask as u32;
                if uniforms.orientation == 1 {
                    if time_dir > 0.0 {
                        desired.y1 += ask;
                    } else {
                        desired.y0 -= ask;
                    }
                } else if time_dir > 0.0 {
                    desired.x1 += ask;
                } else {
                    desired.x0 -= ask;
                }
            }
        }
        let prefetch_clamped_px = prefetch_requested_px.saturating_sub(prefetch_applied_px);
        if desired.width() > i64::from(ring_dim.0) || desired.height() > i64::from(ring_dim.1) {
            return None;
        }

        let mut groups = Vec::new();
        for rect in self.uncovered_rects(desired) {
            if let Some(group) =
                build_ring_group(rect, ring_dim, uniforms, sx, sy, new_bias_x, new_bias_y)?
            {
                groups.push(group);
            }
        }
        let covered = self
            .covered
            .and_then(|old| union_bound_rect(old, desired))
            .filter(|c| c.width() <= i64::from(ring_dim.0) && c.height() <= i64::from(ring_dim.1))
            .unwrap_or(desired);
        Some(RingPanPlan {
            uniforms: *uniforms,
            bias_x: new_bias_x,
            bias_y: new_bias_y,
            covered,
            groups,
            exposed_time_px,
            prefetch_clamped,
            prefetch_requested_px,
            prefetch_clamped_px,
        })
    }

    fn uncovered_rects(&self, desired: IntRect) -> Vec<IntRect> {
        match self.covered {
            Some(c) => rect_difference(desired, c),
            None => vec![desired],
        }
    }

    pub(crate) fn commit_pan(&mut self, plan: RingPanPlan) {
        self.last = plan.uniforms;
        self.bias_x = plan.bias_x;
        self.bias_y = plan.bias_y;
        self.covered = Some(plan.covered);
    }

    /// 把超预算的规范条带沿指定轴一分为二；两个子块写不同物理区域，
    /// 可跨帧分批提交而无需清掉已画部分。PR 音符行边界按 key_height 对齐，
    /// 避免切线落在音符行内部导致两个子块仍重复包含同一批行。
    pub(crate) fn split_group_for_budget_axis(
        &self,
        plan: &RingPanPlan,
        group: &RingGroup,
        viewport: (u32, u32),
        split_x: bool,
    ) -> Option<(RingGroup, RingGroup)> {
        let ring_dim = ring_dimensions(&plan.uniforms, viewport)?;
        let (sx, sy) = scales(&plan.uniforms, viewport)?;
        let rect = group.canonical;
        let (w, h) = (rect.width(), rect.height());
        if split_x && w <= 1 {
            return None;
        }
        if !split_x && h <= 1 {
            return None;
        }
        let axis_aligned_split = |lo: i64, hi: i64, step: f64, origin: f64| -> i64 {
            if plan.uniforms.mode == 1 && step > 1.0 && step.is_finite() && origin.is_finite() {
                let mid = (lo as f64 + hi as f64) * 0.5;
                let k = ((mid - origin) / step).round();
                let cand = (origin + k * step).round() as i64;
                if cand > lo && cand < hi {
                    return cand;
                }
            }
            lo + (hi - lo) / 2
        };
        let (a, b) = if split_x {
            let step = if plan.uniforms.orientation == 1 {
                f64::from(plan.uniforms.key_height) * sx
            } else {
                0.0
            };
            let origin = if plan.uniforms.orientation == 1 {
                -sx * self.anchor_aux
            } else {
                0.0
            };
            let mid = axis_aligned_split(rect.x0, rect.x1, step, origin);
            (IntRect { x1: mid, ..rect }, IntRect { x0: mid, ..rect })
        } else {
            let (step, origin) = if plan.uniforms.orientation == 0 {
                (
                    f64::from(plan.uniforms.key_height) * sy,
                    -sy * self.anchor_aux,
                )
            } else {
                (0.0, 0.0)
            };
            let mid = axis_aligned_split(rect.y0, rect.y1, step, origin);
            (IntRect { y1: mid, ..rect }, IntRect { y0: mid, ..rect })
        };
        let ga = build_ring_group(
            a,
            ring_dim,
            &plan.uniforms,
            sx,
            sy,
            plan.bias_x,
            plan.bias_y,
        )??;
        let gb = build_ring_group(
            b,
            ring_dim,
            &plan.uniforms,
            sx,
            sy,
            plan.bias_x,
            plan.bias_y,
        )??;
        Some((ga, gb))
    }

    /// 时间轴预取余量（像素）：基于当前内容区的可见时间跨度与环容量。
    pub(crate) fn max_prefetch_px(&self, uniforms: &Uniforms, viewport: (u32, u32)) -> u32 {
        let Some((rw, rh)) = ring_dimensions(uniforms, viewport) else {
            return 0;
        };
        let Some((bias_x, bias_y)) = self.biases_for(uniforms, viewport) else {
            return 0;
        };
        let Some(vis) = content_visible_rect(uniforms, viewport, bias_x, bias_y) else {
            return 0;
        };
        if uniforms.orientation == 1 {
            rh.saturating_sub(vis.height() as u32)
        } else {
            rw.saturating_sub(vis.width() as u32)
        }
    }
}

/// 环形纹理显示映射：把当前内容区通过环形偏移采样到 content_rect。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RingDisplay {
    bias_x: f64,
    bias_y: f64,
    viewport: (u32, u32),
    ring: (u32, u32),
    /// 仅显示/钳制在该规范矩形内已绘制内容（有效音乐内容区域）。
    valid_canonical: Option<IntRect>,
    insets: ContentInsets,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct AxisOut {
    pub f0: f64,
    pub f1: f64,
    pub u0: f64,
    pub u1: f64,
}

fn push_const_axis(out: &mut Vec<AxisOut>, fa: f64, fb: f64, sample: f64, modulus: f64) {
    if fb > fa + 1e-12 {
        let u = sample.rem_euclid(modulus) / modulus;
        out.push(AxisOut {
            f0: fa,
            f1: fb,
            u0: u,
            u1: u,
        });
    }
}

/// 把域坐标 `[d_start, d_end]` 线性映射到目标分数与源规范坐标；源落在
/// `[valid_lo, valid_hi]` 之外时按最近的有效内容列/行对称钳制采样。
/// 返回的每一段只包含环内物理 UV，不跨环形物理接缝。
#[allow(clippy::too_many_arguments)]
pub(crate) fn clamped_axis(
    d_start: f64,
    d_end: f64,
    frac_start: f64,
    frac_end: f64,
    src_start: f64,
    src_end: f64,
    valid_lo: f64,
    valid_hi: f64,
    modulus: f64,
    sample_epsilon: f64,
) -> Vec<AxisOut> {
    if !d_start.is_finite()
        || !d_end.is_finite()
        || !frac_start.is_finite()
        || !frac_end.is_finite()
        || !src_start.is_finite()
        || !src_end.is_finite()
        || d_end <= d_start
        || modulus <= 0.0
        || valid_hi <= valid_lo
    {
        return Vec::new();
    }
    let dlen = d_end - d_start;
    let frac = |d: f64| frac_start + (d - d_start) / dlen * (frac_end - frac_start);
    let src = |d: f64| src_start + (d - d_start) / dlen * (src_end - src_start);
    let slope = (src_end - src_start) / dlen;
    if !slope.is_finite() {
        return Vec::new();
    }
    let mid = 0.5 * (valid_lo + valid_hi);
    let eps = if sample_epsilon.is_finite() && sample_epsilon > 0.0 {
        sample_epsilon
    } else {
        0.5
    };
    let sample_lo = if valid_hi - valid_lo > eps * 2.0 {
        valid_lo + eps
    } else {
        mid
    };
    let sample_hi = if valid_hi - valid_lo > eps * 2.0 {
        valid_hi - eps
    } else {
        mid
    };
    let mut out = Vec::new();
    if slope.abs() < 1e-12 {
        let sample = if src_start < valid_lo {
            sample_lo
        } else if src_start > valid_hi {
            sample_hi
        } else {
            src_start
        };
        push_const_axis(&mut out, frac(d_start), frac(d_end), sample, modulus);
        return out;
    }
    if slope < 0.0 {
        // 现有调用方（环平移、正比例缩放重投影）均为递增映射；异常输入直接回退。
        return Vec::new();
    }
    let d_lo = d_start + (valid_lo - src_start) / slope;
    let d_hi = d_start + (valid_hi - src_start) / slope;
    if d_start < d_lo {
        let b = d_end.min(d_lo);
        if b > d_start {
            push_const_axis(&mut out, frac(d_start), frac(b), sample_lo, modulus);
        }
    }
    let mid_a = d_start.max(d_lo);
    let mid_b = d_end.min(d_hi);
    if mid_b > mid_a + 1e-12 {
        let sa = src(mid_a).clamp(valid_lo, valid_hi);
        let sb = src(mid_b).clamp(valid_lo, valid_hi);
        if sb > sa + 1e-12 {
            let inv = |s: f64| d_start + (s - src_start) / slope;
            let mut cur = sa;
            while cur < sb - 1e-12 {
                let p0 = cur.rem_euclid(modulus);
                let seg = (modulus - p0).min(sb - cur);
                if seg <= 1e-12 {
                    break;
                }
                let da = inv(cur).clamp(d_start, d_end);
                let db = inv(cur + seg).clamp(d_start, d_end);
                let fa = frac(da);
                let fb = frac(db);
                if fb > fa + 1e-12 {
                    out.push(AxisOut {
                        f0: fa,
                        f1: fb,
                        u0: p0 / modulus,
                        u1: (p0 + seg) / modulus,
                    });
                }
                cur += seg;
            }
        } else {
            push_const_axis(&mut out, frac(mid_a), frac(mid_b), sa, modulus);
        }
    }
    if d_end > d_hi {
        let a = d_start.max(d_hi);
        if d_end > a {
            push_const_axis(&mut out, frac(a), frac(d_end), sample_hi, modulus);
        }
    }
    out
}

impl RingDisplay {
    /// 计算 egui 目标矩形/UV 段（内容区排除固定控制区域；缺失边缘按最后
    /// 有效音乐列/行对称钳制，最多再按环接缝拆分）。
    pub(crate) fn pieces(&self, content_rect: egui::Rect) -> Vec<(egui::Rect, egui::Rect)> {
        let (rw, rh) = (f64::from(self.ring.0), f64::from(self.ring.1));
        if rw <= 0.0 || rh <= 0.0 {
            return Vec::new();
        }
        let ins = self.insets;
        if ins.view_w <= 0.0 || ins.view_h <= 0.0 {
            return Vec::new();
        }
        let (vw, vh) = (f64::from(self.viewport.0), f64::from(self.viewport.1));
        let sx = vw / f64::from(ins.view_w);
        let sy = vh / f64::from(ins.view_h);
        let content_w = f64::from(ins.view_w - ins.left - ins.right);
        let content_h = f64::from(ins.view_h - ins.top - ins.bottom);
        if content_w <= 0.0 || content_h <= 0.0 {
            return Vec::new();
        }
        let vis_x0 = self.bias_x + f64::from(ins.left) * sx;
        let vis_x1 = vis_x0 + content_w * sx;
        let vis_y0 = self.bias_y + f64::from(ins.top) * sy;
        let vis_y1 = vis_y0 + content_h * sy;
        if vis_x1 <= vis_x0 || vis_y1 <= vis_y0 {
            return Vec::new();
        }
        let fx0 = f64::from(ins.left) / f64::from(ins.view_w);
        let fx1 = 1.0 - f64::from(ins.right) / f64::from(ins.view_w);
        let fy0 = f64::from(ins.top) / f64::from(ins.view_h);
        let fy1 = 1.0 - f64::from(ins.bottom) / f64::from(ins.view_h);
        let valid = self.valid_canonical.unwrap_or(IntRect {
            x0: vis_x0.floor() as i64,
            x1: vis_x1.ceil() as i64,
            y0: vis_y0.floor() as i64,
            y1: vis_y1.ceil() as i64,
        });
        if valid.x1 <= valid.x0 || valid.y1 <= valid.y0 {
            return Vec::new();
        }
        let xs = clamped_axis(
            vis_x0,
            vis_x1,
            fx0,
            fx1,
            vis_x0,
            vis_x1,
            valid.x0 as f64,
            valid.x1 as f64,
            rw,
            0.5,
        );
        let ys = clamped_axis(
            vis_y0,
            vis_y1,
            fy0,
            fy1,
            vis_y0,
            vis_y1,
            valid.y0 as f64,
            valid.y1 as f64,
            rh,
            0.5,
        );
        let mut out = Vec::new();
        for x in &xs {
            for y in &ys {
                let dest = egui::Rect::from_min_max(
                    egui::pos2(
                        content_rect.min.x + x.f0 as f32 * content_rect.width(),
                        content_rect.min.y + y.f0 as f32 * content_rect.height(),
                    ),
                    egui::pos2(
                        content_rect.min.x + x.f1 as f32 * content_rect.width(),
                        content_rect.min.y + y.f1 as f32 * content_rect.height(),
                    ),
                );
                let uv = egui::Rect::from_min_max(
                    egui::pos2(x.u0 as f32, y.u0 as f32),
                    egui::pos2(x.u1 as f32, y.u1 as f32),
                );
                if dest.width() > 0.0 && dest.height() > 0.0 {
                    out.push((dest, uv));
                }
            }
        }
        out
    }

    pub(crate) fn paint(
        &self,
        render_ctx: &RenderContext,
        painter: &egui::Painter,
        content_rect: egui::Rect,
    ) {
        let pieces = self.pieces(content_rect);
        render_ctx.paint_ring_pieces(painter, content_rect, &pieces);
    }
}

/// 缩放/仿射重投影：把旧环形画布整体仿射贴到新视口（覆盖缩放过渡帧）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RingPlaced {
    display: RingDisplay,
    min_x: f32,
    min_y: f32,
    size_x: f32,
    size_y: f32,
    old_w: f32,
    old_h: f32,
    new_w: f32,
    new_h: f32,
    new_insets: ContentInsets,
}

impl RingDisplay {
    /// 绑定旧视口到新视口的线性贴合参数（由 `texture_placement` 计算）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn placed(
        self,
        min_x: f32,
        min_y: f32,
        size_x: f32,
        size_y: f32,
        old_w: f32,
        old_h: f32,
        new_w: f32,
        new_h: f32,
        new_insets: ContentInsets,
    ) -> RingPlaced {
        RingPlaced {
            display: self,
            min_x,
            min_y,
            size_x,
            size_y,
            old_w,
            old_h,
            new_w,
            new_h,
            new_insets,
        }
    }
}

impl RingPlaced {
    pub(crate) fn pieces(&self, content_rect: egui::Rect) -> Vec<(egui::Rect, egui::Rect)> {
        let d = self.display;
        let (vw, vh) = (f64::from(d.viewport.0), f64::from(d.viewport.1));
        let (rw, rh) = (f64::from(d.ring.0), f64::from(d.ring.1));
        let (ow, oh) = (f64::from(self.old_w), f64::from(self.old_h));
        let (nw, nh) = (f64::from(self.new_w), f64::from(self.new_h));
        if vw <= 0.0
            || vh <= 0.0
            || rw <= 0.0
            || rh <= 0.0
            || ow <= 0.0
            || oh <= 0.0
            || nw <= 0.0
            || nh <= 0.0
            || self.size_x <= 0.0
            || self.size_y <= 0.0
        {
            return Vec::new();
        }
        let old_ins = d.insets;
        let new_ins = self.new_insets;
        let old_sx = vw / f64::from(old_ins.view_w.max(1.0));
        let old_sy = vh / f64::from(old_ins.view_h.max(1.0));
        let old_cx0 = d.bias_x + old_sx * f64::from(old_ins.left);
        let old_cx1 = d.bias_x + old_sx * f64::from(old_ins.view_w - old_ins.right);
        let old_cy0 = d.bias_y + old_sy * f64::from(old_ins.top);
        let old_cy1 = d.bias_y + old_sy * f64::from(old_ins.view_h - old_ins.bottom);
        let Some(covered) = d.valid_canonical else {
            return Vec::new();
        };
        let valid_x0 = (covered.x0 as f64).max(old_cx0);
        let valid_x1 = (covered.x1 as f64).min(old_cx1);
        let valid_y0 = (covered.y0 as f64).max(old_cy0);
        let valid_y1 = (covered.y1 as f64).min(old_cy1);
        if valid_x1 <= valid_x0 || valid_y1 <= valid_y0 {
            return Vec::new();
        }
        let new_l = f64::from(new_ins.left);
        let new_r = f64::from(self.new_w - new_ins.right);
        let new_t = f64::from(new_ins.top);
        let new_b = f64::from(self.new_h - new_ins.bottom);
        if new_r <= new_l || new_b <= new_t {
            return Vec::new();
        }
        let nfx0 = new_l / nw;
        let nfx1 = 1.0 - f64::from(new_ins.right) / nw;
        let nfy0 = new_t / nh;
        let nfy1 = 1.0 - f64::from(new_ins.bottom) / nh;
        let old_x_at = |new_x: f64| -> f64 {
            let old_x = (new_x - f64::from(self.min_x)) / f64::from(self.size_x) * ow;
            d.bias_x + old_x * old_sx
        };
        let old_y_at = |new_y: f64| -> f64 {
            let old_y = (new_y - f64::from(self.min_y)) / f64::from(self.size_y) * oh;
            d.bias_y + old_y * old_sy
        };
        let xs = clamped_axis(
            new_l,
            new_r,
            nfx0,
            nfx1,
            old_x_at(new_l),
            old_x_at(new_r),
            valid_x0,
            valid_x1,
            rw,
            0.5,
        );
        let ys = clamped_axis(
            new_t,
            new_b,
            nfy0,
            nfy1,
            old_y_at(new_t),
            old_y_at(new_b),
            valid_y0,
            valid_y1,
            rh,
            0.5,
        );
        let mut out = Vec::new();
        for x in &xs {
            for y in &ys {
                let dest = egui::Rect::from_min_max(
                    egui::pos2(
                        content_rect.min.x + x.f0 as f32 * content_rect.width(),
                        content_rect.min.y + y.f0 as f32 * content_rect.height(),
                    ),
                    egui::pos2(
                        content_rect.min.x + x.f1 as f32 * content_rect.width(),
                        content_rect.min.y + y.f1 as f32 * content_rect.height(),
                    ),
                );
                let uv = egui::Rect::from_min_max(
                    egui::pos2(x.u0 as f32, y.u0 as f32),
                    egui::pos2(x.u1 as f32, y.u1 as f32),
                );
                if dest.width() > 0.0 && dest.height() > 0.0 {
                    out.push((dest, uv));
                }
            }
        }
        out
    }

    pub(crate) fn paint(
        &self,
        render_ctx: &RenderContext,
        painter: &egui::Painter,
        content_rect: egui::Rect,
    ) {
        let pieces = self.pieces(content_rect);
        render_ctx.paint_ring_pieces(painter, content_rect, &pieces);
    }
}

fn scales(uniforms: &Uniforms, viewport: (u32, u32)) -> Option<(f64, f64)> {
    if uniforms.width <= 0.0
        || uniforms.height <= 0.0
        || !uniforms.width.is_finite()
        || !uniforms.height.is_finite()
    {
        return None;
    }
    Some((
        f64::from(viewport.0) / f64::from(uniforms.width),
        f64::from(viewport.1) / f64::from(uniforms.height),
    ))
}

fn pixel_aligned(v: f64) -> bool {
    (v - v.round()).abs() <= 1e-6
}

fn sign_or_zero(v: f64) -> f64 {
    if v > 0.0 {
        1.0
    } else if v < 0.0 {
        -1.0
    } else {
        0.0
    }
}

/// 调用方预判：两份 uniforms 是否支持纯平移复用（布局/缩放/尺寸一致）。
pub(crate) fn can_ring_pan(old: &Uniforms, new: &Uniforms) -> bool {
    pan_compatible(old, new)
}

fn pan_compatible(old: &Uniforms, new: &Uniforms) -> bool {
    old.mode == new.mode
        && old.orientation == new.orientation
        && old.width.to_bits() == new.width.to_bits()
        && old.height.to_bits() == new.height.to_bits()
        && old.keyboard_width.to_bits() == new.keyboard_width.to_bits()
        && old.pixels_per_tick.to_bits() == new.pixels_per_tick.to_bits()
        && old.key_height.to_bits() == new.key_height.to_bits()
        && old.key_count == new.key_count
        && old.key_offset == new.key_offset
        && old.row_count == new.row_count
        && old.layout_hash == new.layout_hash
        && old.lane_height.to_bits() == new.lane_height.to_bits()
        && old.pixels_per_tick.is_finite()
        && old.pixels_per_tick > 0.0
        && old.key_height.is_finite()
        && old.key_height >= 0.0
}

/// 两矩形并集若仍是单个矩形则返回其外接矩形（用于保留预取余量/旧缓存，
/// 中间无空洞、无“L 形”外接造假）。
fn union_bound_rect(a: IntRect, b: IntRect) -> Option<IntRect> {
    let bx0 = a.x0.min(b.x0);
    let bx1 = a.x1.max(b.x1);
    let by0 = a.y0.min(b.y0);
    let by1 = a.y1.max(b.y1);
    let area = |r: IntRect| r.width() * r.height();
    let inter = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0) * (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0);
    let union_area = area(a) + area(b) - inter;
    let bound = IntRect {
        x0: bx0,
        x1: bx1,
        y0: by0,
        y1: by1,
    };
    (bound.width() * bound.height() == union_area).then_some(bound)
}

/// 矩形差 A \ B，至多拆成 4 个互不重叠的矩形。
pub(crate) fn rect_difference(a: IntRect, b: IntRect) -> Vec<IntRect> {
    let ix0 = a.x0.max(b.x0);
    let ix1 = a.x1.min(b.x1);
    let iy0 = a.y0.max(b.y0);
    let iy1 = a.y1.min(b.y1);
    if ix0 >= ix1 || iy0 >= iy1 {
        return vec![a];
    }
    let mut out = Vec::new();
    if a.x0 < ix0 {
        out.push(IntRect {
            x0: a.x0,
            x1: ix0,
            y0: a.y0,
            y1: a.y1,
        });
    }
    if ix1 < a.x1 {
        out.push(IntRect {
            x0: ix1,
            x1: a.x1,
            y0: a.y0,
            y1: a.y1,
        });
    }
    if a.y0 < iy0 {
        out.push(IntRect {
            x0: ix0,
            x1: ix1,
            y0: a.y0,
            y1: iy0,
        });
    }
    if iy1 < a.y1 {
        out.push(IntRect {
            x0: ix0,
            x1: ix1,
            y0: iy1,
            y1: a.y1,
        });
    }
    out.retain(|r| !r.is_empty());
    out
}

/// 把规范整数区间 [start,end) 按模数拆成物理段：(规范起点, 物理起点, 长度)。
fn split_mod(start: i64, end: i64, modulus: u32) -> Option<Vec<(i64, u32, u32)>> {
    let len = end.checked_sub(start)?;
    if len <= 0 {
        return Some(Vec::new());
    }
    let m = i64::from(modulus);
    if len > m {
        return None;
    }
    let p0 = start.rem_euclid(m);
    let first = (m - p0).min(len) as u32;
    let mut out = vec![(start, p0 as u32, first)];
    let rem = len - i64::from(first);
    if rem > 0 {
        out.push((start + i64::from(first), 0, rem as u32));
    }
    Some(out)
}

#[allow(clippy::too_many_arguments)]
fn split_rect(
    rect: IntRect,
    ring: (u32, u32),
    uniforms: &Uniforms,
    sx: f64,
    sy: f64,
    bias_x: f64,
    bias_y: f64,
    out: &mut Vec<RingPiece>,
) -> Option<()> {
    let xs = split_mod(rect.x0, rect.x1, ring.0)?;
    let ys = split_mod(rect.y0, rect.y1, ring.1)?;
    for (cx0, px, pw) in &xs {
        for (cy0, py, ph) in &ys {
            let virtual_uniforms =
                make_virtual_uniforms(uniforms, sx, sy, bias_x, bias_y, *cx0, *cy0, *pw, *ph)?;
            out.push(RingPiece {
                physical: (*px, *py, *pw, *ph),
                virtual_uniforms,
            });
        }
    }
    Some(())
}

#[allow(clippy::too_many_arguments)]
fn build_ring_group(
    rect: IntRect,
    ring_dim: (u32, u32),
    uniforms: &Uniforms,
    sx: f64,
    sy: f64,
    bias_x: f64,
    bias_y: f64,
) -> Option<Option<RingGroup>> {
    let mut pieces = Vec::new();
    split_rect(
        rect,
        ring_dim,
        uniforms,
        sx,
        sy,
        bias_x,
        bias_y,
        &mut pieces,
    )?;
    if pieces.is_empty() {
        return Some(None);
    }
    let dispatch_uniforms = make_virtual_uniforms(
        uniforms,
        sx,
        sy,
        bias_x,
        bias_y,
        rect.x0,
        rect.y0,
        (rect.x1 - rect.x0) as u32,
        (rect.y1 - rect.y0) as u32,
    )?;
    Some(Some(RingGroup {
        canonical: rect,
        dispatch_uniforms,
        pieces,
    }))
}

/// 构造把物理矩形 `(pw,ph)` 映射到 `canonical` 世界区域的虚拟 uniforms。
///
/// 设规范坐标 `w = logical_px * scale + bias`；物理块左上对应规范 `(cx0,cy0)`，
/// 则虚拟视口左上对应完整逻辑坐标 `L0 = (cx0 - bias_x)/sx`、
/// `T0 = (cy0 - bias_y)/sy`。虚拟坐标 = 完整逻辑坐标 - (L0,T0)。
#[allow(clippy::too_many_arguments)]
fn make_virtual_uniforms(
    uniforms: &Uniforms,
    sx: f64,
    sy: f64,
    bias_x: f64,
    bias_y: f64,
    cx0: i64,
    cy0: i64,
    pw: u32,
    ph: u32,
) -> Option<Uniforms> {
    if sx <= 0.0 || sy <= 0.0 || pw == 0 || ph == 0 {
        return None;
    }
    let l0 = (cx0 as f64 - bias_x) / sx;
    let t0 = (cy0 as f64 - bias_y) / sy;
    let mut v = *uniforms;
    v.width = (f64::from(pw) / sx) as f32;
    v.height = (f64::from(ph) / sy) as f32;
    v.pixel_offset_x = -l0 as f32;
    v.pixel_offset_y = -t0 as f32;
    if uniforms.orientation == 1 {
        // 纵向：音高 X，时间 Y。
        v.scroll_x = uniforms.scroll_x + l0 as f32;
        v.scroll_y = uniforms.height - v.height + uniforms.scroll_y - t0 as f32;
        v.keyboard_width = 0.0;
    } else {
        // 横向：世界条带使用独立局部坐标，keyboard_width 固定为 0，
        // 时间轴滚动补偿固定面板偏移，固定控件只在最终显示裁剪。
        let kw = f64::from(uniforms.keyboard_width);
        v.keyboard_width = 0.0;
        v.scroll_x = (f64::from(uniforms.scroll_x) + l0 - kw) as f32;
        v.scroll_y = uniforms.scroll_y + t0 as f32;
    }
    v.strip_mode = 1;
    if !v.width.is_finite()
        || !v.height.is_finite()
        || !v.scroll_x.is_finite()
        || !v.scroll_y.is_finite()
    {
        return None;
    }
    Some(v)
}

/// AR / AM 环形增量画布累计性能快照（基准读取）。
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CanvasPerfSnapshot {
    pub hits: u32,
    pub miss_content: u32,
    pub miss_layout: u32,
    pub miss_correct: u32,
    pub miss_fail: u32,
    pub texture_updates: u32,
}

/// 通用环形增量画布状态（AR / AM 等 CPU 实例层纹理共用）。
#[derive(Default)]
pub(crate) struct CanvasIncremental {
    ring: RingState,
    content_sig: Option<u64>,
    target_generation: u64,
    /// 诊断计数（YIN_PERF 输出/基准读取）。
    pub diag_ring_frames: u32,
    pub diag_ring_seeds: u32,
    pub diag_ring_pieces: u32,
    pub diag_ring_hits: u32,
    pub diag_ring_miss_content: u32,
    pub diag_ring_miss_layout: u32,
    pub diag_ring_miss_correct: u32,
    pub diag_ring_miss_fail: u32,
    pub diag_tex_updates: u32,
}

impl CanvasIncremental {
    pub(crate) fn reset(&mut self) {
        self.ring.reset();
        self.content_sig = None;
    }

    pub(crate) fn invalidate_texture(&mut self) {
        self.reset();
        self.diag_ring_frames = 0;
        self.diag_ring_seeds = 0;
        self.diag_ring_pieces = 0;
        self.diag_ring_hits = 0;
        self.diag_ring_miss_content = 0;
        self.diag_ring_miss_layout = 0;
        self.diag_ring_miss_correct = 0;
        self.diag_ring_miss_fail = 0;
        self.diag_tex_updates = 0;
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn perf_snapshot(&self) -> CanvasPerfSnapshot {
        CanvasPerfSnapshot {
            hits: self.diag_ring_hits,
            miss_content: self.diag_ring_miss_content,
            miss_layout: self.diag_ring_miss_layout,
            miss_correct: self.diag_ring_miss_correct,
            miss_fail: self.diag_ring_miss_fail,
            texture_updates: self.diag_tex_updates,
        }
    }

    /// 尝试环形增量绘制；返回 Some(display) 表示调用方应直接采样 ring。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_incremental(
        &mut self,
        renderer: &mut yinhe_wgpu::InstanceRenderer,
        render_ctx: &mut RenderContext,
        uniforms: &Uniforms,
        viewport: (u32, u32),
        content_sig: u64,
        transient: bool,
        allow_prefetch: bool,
    ) -> Option<RingDisplay> {
        if transient {
            self.reset();
            return None;
        }
        let generation = render_ctx.target_generation();
        if self.target_generation != generation {
            self.reset();
            self.target_generation = generation;
        }
        if self.content_sig != Some(content_sig) {
            self.diag_ring_miss_content = self.diag_ring_miss_content.saturating_add(1);
            return None;
        }
        let Some(dims) = ring_dimensions(uniforms, viewport) else {
            self.diag_ring_miss_layout = self.diag_ring_miss_layout.saturating_add(1);
            return None;
        };
        let Some(ring_size) = render_ctx.ring_size() else {
            self.diag_ring_miss_layout = self.diag_ring_miss_layout.saturating_add(1);
            return None;
        };
        if ring_size != dims {
            self.diag_ring_miss_layout = self.diag_ring_miss_layout.saturating_add(1);
            self.reset();
            return None;
        }
        // 只有亚像素采样偏移在视口停稳后才交回完整绘制校正；整数像素平移
        // 直接复用已经正确的环形像素，不触发整帧重绘。
        if self.ring.needs_exact_correction(uniforms) {
            self.diag_ring_miss_correct = self.diag_ring_miss_correct.saturating_add(1);
            return None;
        }
        let Some(base) = self.ring.pan_plan(uniforms, viewport, 0) else {
            self.diag_ring_miss_layout = self.diag_ring_miss_layout.saturating_add(1);
            return None;
        };
        let mut chosen = base;
        let exposed = chosen.exposed_time_px;
        if allow_prefetch && exposed > 0 {
            let max_pf = self.ring.max_prefetch_px(uniforms, viewport);
            let want = exposed.min(max_pf);
            if want > 0
                && let Some(pf) = self.ring.pan_plan(uniforms, viewport, want)
            {
                chosen = pf;
            }
        }
        if !chosen.groups.is_empty() {
            let target = render_ctx.ring_view()?.clone();
            let mut pieces: Vec<yinhe_wgpu::StripPiece> = Vec::new();
            for group in &chosen.groups {
                for p in &group.pieces {
                    pieces.push((p.physical, p.virtual_uniforms));
                }
            }
            self.diag_ring_pieces = pieces.len() as u32;
            if !renderer.render_direct_strip_group(&target, ring_size, uniforms, &pieces) {
                self.diag_ring_miss_fail = self.diag_ring_miss_fail.saturating_add(1);
                self.reset();
                return None;
            }
            self.diag_tex_updates = self.diag_tex_updates.saturating_add(1);
        } else {
            self.diag_ring_pieces = 0;
        }
        self.ring.commit_pan(chosen);
        self.diag_ring_frames = self.diag_ring_frames.saturating_add(1);
        self.diag_ring_hits = self.diag_ring_hits.saturating_add(1);
        self.ring.display(uniforms, viewport, ring_size)
    }

    /// 增量/预览画面尚未确认精确：调用方应请求下一帧以触发停止后的完整收敛。
    pub(crate) fn needs_repaint(&self) -> bool {
        self.content_sig.is_some() && !self.ring.is_exact()
    }

    /// 完整渲染落到 front 后，把当前视口像素复制到 ring 并建立种子覆盖。
    pub(crate) fn seed_after_full_render(
        &mut self,
        render_ctx: &mut RenderContext,
        uniforms: &Uniforms,
        viewport: (u32, u32),
        content_sig: u64,
        transient: bool,
    ) {
        self.target_generation = render_ctx.target_generation();
        self.content_sig = None;
        if transient {
            self.ring.reset();
            return;
        }
        let Some(dims) = ring_dimensions(uniforms, viewport) else {
            self.ring.reset();
            return;
        };
        let size = if render_ctx.ring_size() == Some(dims) {
            dims
        } else {
            render_ctx.ensure_ring_target(dims.0, dims.1)
        };
        if size != dims {
            self.ring.reset();
            return;
        }
        if !render_ctx.copy_front_to_ring() {
            self.ring.reset();
            return;
        }
        if self.ring.seed(uniforms, viewport, size) {
            self.content_sig = Some(content_sig);
            self.diag_ring_seeds = self.diag_ring_seeds.saturating_add(1);
            self.diag_tex_updates = self.diag_tex_updates.saturating_add(1);
        } else {
            self.ring.reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uniforms() -> Uniforms {
        Uniforms {
            width: 800.0,
            height: 600.0,
            scroll_x: 100.0,
            scroll_y: 200.0,
            pixels_per_tick: 0.1,
            key_height: 12.0,
            keyboard_width: 60.0,
            orientation: 0,
            mode: 1,
            key_count: 128,
            key_offset: 0,
            row_count: 128,
            tick_origin: 1000,
            ..Default::default()
        }
    }

    #[test]
    fn ring_dimensions_reserve_time_axis_prefetch() {
        let u = uniforms();
        let (rw, rh) = ring_dimensions(&u, (1600, 1200)).unwrap();
        assert_eq!(rh, 1204);
        assert_eq!(rw, 1600 + 800 + 4);
        let mut v = u;
        v.orientation = 1;
        let (rw, rh) = ring_dimensions(&v, (1600, 1200)).unwrap();
        assert_eq!(rw, 1604);
        assert_eq!(rh, 1200 + 600 + 4);
    }

    #[test]
    fn pan_plan_only_covers_new_strip_and_updates_bias() {
        let u = uniforms();
        let vp = (1600, 1200);
        let ring = ring_dimensions(&u, vp).unwrap();
        let mut st = RingState::default();
        assert!(st.seed(&u, vp, ring));
        // 视口右移 10 tick = 1px? ppu=0.1 逻辑 px/tick => 100 tick = 10 逻辑 px = 20 物理 px。
        let mut next = u;
        next.scroll_x += 100.0; // 逻辑 +100px；物理 +200px，内容左移，新内容从右侧进入
        let plan = st.pan_plan(&next, vp, 0).unwrap();
        // 新增右侧条带 + 初始拷贝未含的 1px 边界采样余量（至多 4 块）。
        let draw_area: u64 = plan
            .groups
            .iter()
            .flat_map(|g| g.pieces.iter())
            .map(|p| u64::from(p.physical.2) * u64::from(p.physical.3))
            .sum();
        assert!(
            draw_area < 300 * 1300,
            "单轴平移不应整屏重绘，实际绘制面积 {draw_area}"
        );
        assert!((200..=205).contains(&plan.exposed_time_px));
        assert!(
            plan.groups
                .iter()
                .flat_map(|g| g.pieces.iter())
                .any(|p| p.physical.2 <= 210 && p.physical.3 < 1300)
        );
        st.commit_pan(plan);
        // 同一视口再来一帧：无任何新区域，零绘制。
        let repeat = st.pan_plan(&next, vp, 0).unwrap();
        assert!(repeat.is_empty(), "同一视口重复帧不应产生新绘制");
        st.commit_pan(repeat);
    }

    #[test]
    fn prefetch_extends_only_movement_direction_and_respects_ring_capacity() {
        let u = uniforms();
        let vp = (1600, 1200);
        let ring = ring_dimensions(&u, vp).unwrap();
        let mut st = RingState::default();
        st.seed(&u, vp, ring);
        let mut next = u;
        next.scroll_x += 10.0; // 逻辑 +10px，内容左移，右侧前进
        let plan = st.pan_plan(&next, vp, 120).unwrap();
        assert!(!plan.prefetch_clamped);
        assert_eq!(plan.prefetch_requested_px, 120);
        assert_eq!(plan.prefetch_clamped_px, 0);
        let max_x = plan.groups.iter().map(|g| g.canonical.x1).max().unwrap();
        let min_x = plan.groups.iter().map(|g| g.canonical.x0).min().unwrap();
        assert!(max_x >= plan.covered.x1 - 1, "右侧应预取: max_x={max_x}");
        assert!(min_x >= plan.covered.x0, "左侧不应向反方向预取");
        // 向左移动同样沿运动方向预取（负的规范坐标不是边界）。
        let mut left = u;
        left.scroll_x -= 10.0;
        let lplan = st.pan_plan(&left, vp, 120).unwrap();
        assert!(!lplan.prefetch_clamped, "左侧预取不应因负坐标被误判钳制");
        let lmin = lplan.groups.iter().map(|g| g.canonical.x0).min().unwrap();
        assert!(lmin < 120, "左侧应向左预取: lmin={lmin}");
        // 超过环容量应被截断而不是返回超过 ring 的矩形。
        let big = st.pan_plan(&next, vp, 10_000).unwrap();
        assert!(big.prefetch_clamped);
        assert_eq!(big.prefetch_requested_px, 10_000);
        assert!(big.prefetch_clamped_px > 0);
        let applied = big.prefetch_requested_px - big.prefetch_clamped_px;
        assert!(applied > 0 && applied < 10_000);
        assert_eq!(big.covered.width(), i64::from(ring.0));
        assert!(big.covered.height() <= i64::from(ring.1));
    }

    #[test]
    fn vertical_pan_and_diagonal_use_general_rect_difference() {
        let u = uniforms();
        let vp = (1600, 1200);
        let ring = ring_dimensions(&u, vp).unwrap();
        let mut st = RingState::default();
        st.seed(&u, vp, ring);
        let mut moved = u;
        moved.scroll_x += 5.0;
        moved.scroll_y += 7.0;
        let plan = st.pan_plan(&moved, vp, 0).unwrap();
        assert!(!plan.groups.is_empty());
        // 拼接所有子块面积应等于新增区域面积（矩形差无重叠）。
        let area: i64 = plan
            .groups
            .iter()
            .flat_map(|g| g.pieces.iter())
            .map(|p| i64::from(p.physical.2) * i64::from(p.physical.3))
            .sum();
        let expected = (plan.covered.width() * plan.covered.height())
            - (vo::rect_intersection_area(plan.covered, st.covered.unwrap()));
        assert_eq!(area, expected);
        assert!((plan.bias_x - st.bias_x).abs() > 0.0);
        assert!((plan.bias_y - st.bias_y).abs() > 0.0);
    }

    // 备注：测试辅助面积计算避免依赖私有函数。
    mod vo {
        use super::super::IntRect;
        pub(super) fn rect_intersection_area(a: IntRect, b: IntRect) -> i64 {
            let x = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0);
            let y = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0);
            x * y
        }
    }

    #[test]
    fn display_pieces_wrap_at_ring_seam_without_gaps() {
        let u = uniforms();
        let vp = (1600, 1200);
        let ring = ring_dimensions(&u, vp).unwrap();
        let mut st = RingState::default();
        st.seed(&u, vp, ring);
        // 平移半个视口仿真 bias 跨环接缝。
        let mut moved = u;
        moved.scroll_x += 2000.0;
        let plan = st.pan_plan(&moved, vp, 0).unwrap();
        st.commit_pan(plan);
        let disp = st.display(&moved, vp, ring).unwrap();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let pieces = disp.pieces(rect);
        assert!(
            pieces.len() >= 2,
            "跨环接缝应拆成至少两块: {}",
            pieces.len()
        );
        let max_x = pieces.iter().map(|(d, _)| d.max.x).fold(0.0_f32, f32::max);
        let min_x = pieces
            .iter()
            .map(|(d, _)| d.min.x)
            .fold(f32::INFINITY, f32::min);
        // 左侧键盘列不属于环形内容区，显示片段从 keyboard_width 之后开始。
        assert!((min_x - 60.0).abs() < 1e-3);
        assert!((max_x - 800.0).abs() < 1e-2);
        // UV 都在 0..1。
        for (_, uv) in pieces {
            assert!(uv.min.x >= -1e-5 && uv.max.x <= 1.0 + 1e-5);
            assert!(uv.min.y >= -1e-5 && uv.max.y <= 1.0 + 1e-5);
        }
    }

    #[test]
    fn incompatible_zoom_or_layout_requires_reset() {
        let u = uniforms();
        let vp = (1600, 1200);
        let ring = ring_dimensions(&u, vp).unwrap();
        let mut st = RingState::default();
        st.seed(&u, vp, ring);
        let mut zoom = u;
        zoom.pixels_per_tick *= 1.5;
        assert!(st.pan_plan(&zoom, vp, 0).is_none());
        let mut resized = u;
        resized.width = 1000.0;
        assert!(st.pan_plan(&resized, vp, 0).is_none());
        assert!(st.pan_plan(&u, (800, 600), 0).is_none());
    }

    #[test]
    fn virtual_uniforms_map_piece_to_same_world_geometry() {
        let u = uniforms();
        let vp = (1600, 1200);
        let ring = ring_dimensions(&u, vp).unwrap();
        let mut st = RingState::default();
        st.seed(&u, vp, ring);
        let mut moved = u;
        moved.scroll_x += 50.0;
        let plan = st.pan_plan(&moved, vp, 0).unwrap();
        assert!(!plan.groups.is_empty());
        for piece in plan.groups.iter().flat_map(|g| g.pieces.iter()) {
            let v = &piece.virtual_uniforms;
            // 物理子块宽高换算回逻辑尺寸必须一致（scale 不变）。
            let sx = f64::from(vp.0) / f64::from(moved.width);
            let sy = f64::from(vp.1) / f64::from(moved.height);
            assert!((f64::from(v.width) * sx - f64::from(piece.physical.2)).abs() < 0.5);
            assert!((f64::from(v.height) * sy - f64::from(piece.physical.3)).abs() < 0.5);
            assert_eq!(v.mode, moved.mode);
            assert!(v.keyboard_width.is_finite());
        }
    }
    /// 端到端 GPU 测试：普通整帧渲染 vs 种子+环形条带补边后显示采样结果一致。
    #[test]
    fn gpu_incremental_strip_matches_full_render() {
        use wgpu::*;
        use yinhe_wgpu::{InstanceRenderer, NoteInstance};
        let instance = Instance::default();
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            return;
        };
        let desc = DeviceDescriptor {
            required_features: adapter.features() & Features::INDIRECT_FIRST_INSTANCE,
            ..Default::default()
        };
        let Some((device, queue)) = pollster::block_on(adapter.request_device(&desc)).ok() else {
            return;
        };
        let format = TextureFormat::Rgba8Unorm;
        let vp = (800u32, 600u32);
        let make_tex = |w: u32, h: u32| {
            device.create_texture(&TextureDescriptor {
                label: Some("ring_test_tex"),
                size: Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format,
                usage: TextureUsages::RENDER_ATTACHMENT
                    | TextureUsages::COPY_SRC
                    | TextureUsages::COPY_DST
                    | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        };
        let read = |tex: &Texture, w: u32, h: u32| -> Vec<[u8; 4]> {
            let bpr = w * 4;
            let align = COPY_BYTES_PER_ROW_ALIGNMENT;
            let padded = bpr.div_ceil(align) * align;
            let buf = device.create_buffer(&BufferDescriptor {
                label: Some("ring_read"),
                size: u64::from(padded * h),
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut enc = device.create_command_encoder(&Default::default());
            enc.copy_texture_to_buffer(
                TexelCopyTextureInfo {
                    texture: tex,
                    mip_level: 0,
                    origin: Origin3d::ZERO,
                    aspect: TextureAspect::All,
                },
                TexelCopyBufferInfo {
                    buffer: &buf,
                    layout: TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded),
                        rows_per_image: Some(h),
                    },
                },
                Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
            queue.submit([enc.finish()]);
            let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let d2 = done.clone();
            buf.slice(..).map_async(MapMode::Read, move |_| {
                d2.store(true, std::sync::atomic::Ordering::Release)
            });
            let _ = device.poll(PollType::wait_indefinitely());
            assert!(done.load(std::sync::atomic::Ordering::Acquire));
            let view = buf.slice(..).get_mapped_range().unwrap();
            let mut out = vec![[0u8; 4]; (w * h) as usize];
            for y in 0..h as usize {
                for x in 0..w as usize {
                    let o = y * padded as usize + x * 4;
                    out[y * w as usize + x] = [view[o], view[o + 1], view[o + 2], view[o + 3]];
                }
            }
            drop(view);
            buf.unmap();
            out
        };

        let base_u = Uniforms {
            width: 400.0,
            height: 300.0,
            scroll_x: 50.0,
            scroll_y: 1140.0,
            pixels_per_tick: 1.0,
            key_height: 20.0,
            keyboard_width: 40.0,
            mode: 1,
            key_count: 128,
            key_offset: 0,
            row_count: 128,
            ..Default::default()
        };
        let mut pan_u = base_u;
        pan_u.scroll_x += 168.0; // 逻辑移动 168px，跨过 PPU 缩放后 336 物理像素
        let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
        let notes: Vec<NoteInstance> = (0..300u32)
            .map(|i| NoteInstance {
                start_tick: 100 + i * 9,
                end_tick: 100 + i * 9 + 5,
                packed: NoteInstance::pack(60, 0, 100),
            })
            .collect();
        renderer.begin_streaming_cull_upload();
        assert!(renderer.stream_upload_key_raw(60, &notes, 0));
        renderer.upload_track_colors(&[[0.8, 0.2, 0.2, 1.0]]);
        renderer.upload_track_mask(&[true]);
        renderer.upload_track_selected(&std::collections::HashSet::new());

        let tex_a = make_tex(vp.0, vp.1);
        let tex_b = make_tex(vp.0, vp.1);
        renderer.upload_uniforms(base_u);
        renderer.draw(
            &mut device.create_command_encoder(&Default::default()),
            &tex_a.create_view(&Default::default()),
            vp.0,
            vp.1,
        );
        renderer.upload_uniforms(pan_u);
        renderer.draw(
            &mut device.create_command_encoder(&Default::default()),
            &tex_b.create_view(&Default::default()),
            vp.0,
            vp.1,
        );
        let _ = device.poll(PollType::wait_indefinitely());

        let ring_size = ring_dimensions(&base_u, vp).unwrap();
        let ring_tex = make_tex(ring_size.0, ring_size.1);
        let ring_view = ring_tex.create_view(&Default::default());
        // 种子：把整帧 A 复制到 ring 顶部（bias=0）。
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_texture(
            TexelCopyTextureInfo {
                texture: &tex_a,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            TexelCopyTextureInfo {
                texture: &ring_tex,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            Extent3d {
                width: vp.0,
                height: vp.1,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([enc.finish()]);
        let mut st = RingState::default();
        assert!(st.seed(&base_u, vp, ring_size));
        let plan = st.pan_plan(&pan_u, vp, 0).unwrap();
        assert!(!plan.is_empty(), "平移应产生需要补画的条带");
        for group in &plan.groups {
            let work = renderer.progressive_visible_work_for(
                yinhe_wgpu::ProgressiveLayer::Raw,
                &group.dispatch_uniforms,
            );
            let mut cursor = yinhe_wgpu::ProgressiveCursor::default();
            let segments = work.next_batch(&mut cursor, u64::MAX);
            let pieces: Vec<_> = group
                .pieces
                .iter()
                .map(|p| (p.physical, p.virtual_uniforms))
                .collect();
            let ok = renderer.render_progressive_strip_group(
                &ring_view,
                ring_size,
                yinhe_wgpu::ProgressiveLayer::Raw,
                &group.dispatch_uniforms,
                &pan_u,
                &segments,
                &pieces,
                yinhe_wgpu::ProgressivePhase::Both,
            );
            assert!(ok, "环形条带渲染失败");
        }
        st.commit_pan(plan);
        let _ = device.poll(PollType::wait_indefinitely());

        let disp = st.display(&pan_u, vp, ring_size).unwrap();
        let content = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0));
        let pieces = disp.pieces(content);
        assert!(!pieces.is_empty());
        let ring_px = read(&ring_tex, ring_size.0, ring_size.1);
        let full_px = read(&tex_b, vp.0, vp.1);
        let sample_ring = |x: u32, y: u32| -> [u8; 4] {
            let center = egui::pos2(x as f32 + 0.5, y as f32 + 0.5);
            for (dest, uv) in &pieces {
                if dest.contains(center) {
                    let fx = (center.x - dest.min.x) / dest.width();
                    let fy = (center.y - dest.min.y) / dest.height();
                    let u = uv.min.x + fx * uv.width();
                    let v = uv.min.y + fy * uv.height();
                    let rx = ((u * ring_size.0 as f32).floor() as u32).min(ring_size.0 - 1);
                    let ry = ((v * ring_size.1 as f32).floor() as u32).min(ring_size.1 - 1);
                    return ring_px[(ry * ring_size.0 + rx) as usize];
                }
            }
            [0, 0, 0, 0]
        };
        let mut mismatches = 0usize;
        let mut visible = 0usize;
        for y in 0..300u32 {
            // 键盘列 x < keyboard_width(40pt) 由 egui 绘制覆盖，不参与纹理画面比较。
            for x in 40..400u32 {
                let get = sample_ring(x, y);
                let bx = ((x * 2) + 1).min(vp.0 - 1);
                let by = ((y * 2) + 1).min(vp.1 - 1);
                let want = full_px[(by * vp.0 + bx) as usize];
                let opaque = want[3] > 0 || get[3] > 0;
                if opaque {
                    visible += 1;
                    if (get[0] as i32 - want[0] as i32).abs() > 24
                        || (get[1] as i32 - want[1] as i32).abs() > 24
                        || (get[3] as i32 - want[3] as i32).abs() > 24
                    {
                        mismatches += 1;
                    }
                }
            }
        }
        assert!(visible > 100, "测试画面应有可见音符: {visible}");
        assert!(
            mismatches * 50 <= visible,
            "环形增量画面与整帧渲染偏差过大: mismatches={mismatches} visible={visible}"
        );
    }
    /// 直接层（AR/AM 曲线）条带渲染：曲线实例像素坐标经 pixel_offset 平移到物理子块。
    #[test]
    fn gpu_direct_strip_matches_full_curve_render() {
        use wgpu::*;
        use yinhe_wgpu::InstanceRenderer;
        use yinhe_wgpu::vertex::CurveInstance;
        let instance = Instance::default();
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            return;
        };
        let Some((device, queue)) =
            pollster::block_on(adapter.request_device(&DeviceDescriptor::default())).ok()
        else {
            return;
        };
        let format = TextureFormat::Rgba8Unorm;
        let vp = (800u32, 300u32);
        let make_tex = |w: u32, h: u32| {
            device.create_texture(&TextureDescriptor {
                label: Some("direct_ring_test"),
                size: Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format,
                usage: TextureUsages::RENDER_ATTACHMENT
                    | TextureUsages::COPY_SRC
                    | TextureUsages::COPY_DST
                    | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        };
        let read = |tex: &Texture, w: u32, h: u32| -> Vec<[u8; 4]> {
            let bpr = w * 4;
            let padded = bpr.div_ceil(COPY_BYTES_PER_ROW_ALIGNMENT) * COPY_BYTES_PER_ROW_ALIGNMENT;
            let buf = device.create_buffer(&BufferDescriptor {
                label: Some("direct_ring_read"),
                size: u64::from(padded * h),
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut enc = device.create_command_encoder(&Default::default());
            enc.copy_texture_to_buffer(
                TexelCopyTextureInfo {
                    texture: tex,
                    mip_level: 0,
                    origin: Origin3d::ZERO,
                    aspect: TextureAspect::All,
                },
                TexelCopyBufferInfo {
                    buffer: &buf,
                    layout: TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded),
                        rows_per_image: Some(h),
                    },
                },
                Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
            queue.submit([enc.finish()]);
            let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let d2 = done.clone();
            buf.slice(..).map_async(MapMode::Read, move |_| {
                d2.store(true, std::sync::atomic::Ordering::Release)
            });
            let _ = device.poll(PollType::wait_indefinitely());
            let view = buf.slice(..).get_mapped_range().unwrap();
            let mut out = vec![[0u8; 4]; (w * h) as usize];
            for y in 0..h as usize {
                for x in 0..w as usize {
                    let o = y * padded as usize + x * 4;
                    out[y * w as usize + x] = [view[o], view[o + 1], view[o + 2], view[o + 3]];
                }
            }
            drop(view);
            buf.unmap();
            out
        };
        let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
        let base_u = Uniforms {
            width: 400.0,
            height: 150.0,
            scroll_x: 50.0,
            scroll_y: 0.0,
            pixels_per_tick: 1.0,
            keyboard_width: 40.0,
            mode: 0,
            velocity_marker_radius: 3.0,
            velocity_line_width: 1.0,
            ..Default::default()
        };
        let mut pan_u = base_u;
        pan_u.scroll_x += 168.0;
        let upload_lines = |r: &mut InstanceRenderer, shift: f32| {
            r.upload_curve_layer(0, 0, |out| {
                for i in 0..12u32 {
                    let x = 50.0 + i as f32 * 29.0 + shift;
                    out.push(CurveInstance::line(
                        x,
                        15.0,
                        x,
                        135.0,
                        3.0,
                        [0.9, 0.3, 0.2, 1.0],
                    ));
                }
            });
        };
        renderer.upload_track_colors(&[[0.8, 0.2, 0.2, 1.0]]);
        upload_lines(&mut renderer, 0.0);
        renderer.upload_uniforms(base_u);
        let tex_a = make_tex(vp.0, vp.1);
        let tex_b = make_tex(vp.0, vp.1);
        let view_a = tex_a.create_view(&Default::default());
        let view_b = tex_b.create_view(&Default::default());
        let mut enc_a = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc_a, &view_a, vp.0, vp.1);
        queue.submit([enc_a.finish()]);
        // B 帧：曲线实例按当前视口重新烘焙（内容左移 168pt），先渲染整帧基线。
        upload_lines(&mut renderer, -168.0);
        renderer.upload_uniforms(pan_u);
        let mut enc_b = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc_b, &view_b, vp.0, vp.1);
        queue.submit([enc_b.finish()]);
        let _ = device.poll(PollType::wait_indefinitely());

        let ring_size = ring_dimensions(&base_u, vp).unwrap();
        let ring_tex = make_tex(ring_size.0, ring_size.1);
        let ring_view = ring_tex.create_view(&Default::default());
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_texture(
            TexelCopyTextureInfo {
                texture: &tex_a,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            TexelCopyTextureInfo {
                texture: &ring_tex,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            Extent3d {
                width: vp.0,
                height: vp.1,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([enc.finish()]);
        let mut st = RingState::default();
        assert!(st.seed(&base_u, vp, ring_size));
        let plan = st.pan_plan(&pan_u, vp, 0).unwrap();
        assert!(!plan.is_empty());
        let pieces: Vec<yinhe_wgpu::StripPiece> = plan
            .groups
            .iter()
            .flat_map(|g| g.pieces.iter())
            .map(|p| (p.physical, p.virtual_uniforms))
            .collect();
        assert!(renderer.render_direct_strip_group(&ring_view, ring_size, &pan_u, &pieces));
        st.commit_pan(plan);
        let _ = device.poll(PollType::wait_indefinitely());

        let disp = st.display(&pan_u, vp, ring_size).unwrap();
        let content = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 150.0));
        let pieces = disp.pieces(content);
        let ring_px = read(&ring_tex, ring_size.0, ring_size.1);
        let full_px = read(&tex_b, vp.0, vp.1);
        let mut mismatches = 0usize;
        let mut visible = 0usize;
        for y in 0..150u32 {
            // 左侧 40 逻辑点为固定控制列，不参与音乐内容比对。
            for x in 40..400u32 {
                let center = egui::pos2(x as f32 + 0.5, y as f32 + 0.5);
                let mut get = [0u8; 4];
                for (dest, uv) in &pieces {
                    if dest.contains(center) {
                        let u = uv.min.x + (center.x - dest.min.x) / dest.width() * uv.width();
                        let v = uv.min.y + (center.y - dest.min.y) / dest.height() * uv.height();
                        let rx = ((u * ring_size.0 as f32).floor() as u32).min(ring_size.0 - 1);
                        let ry = ((v * ring_size.1 as f32).floor() as u32).min(ring_size.1 - 1);
                        get = ring_px[(ry * ring_size.0 + rx) as usize];
                        break;
                    }
                }
                let bx = ((x * 2) + 1).min(vp.0 - 1);
                let by = ((y * 2) + 1).min(vp.1 - 1);
                let want = full_px[(by * vp.0 + bx) as usize];
                if want[3] > 0 || get[3] > 0 {
                    visible += 1;
                    if (get[0] as i32 - want[0] as i32).abs() > 24
                        || (get[3] as i32 - want[3] as i32).abs() > 24
                    {
                        mismatches += 1;
                    }
                }
            }
        }
        assert!(visible > 200);
        assert!(
            mismatches * 50 <= visible,
            "直接层环形条带与整帧偏差过大: mismatches={mismatches} visible={visible}"
        );
    }

    // ── 正确性回归辅助：真实 GPU 端到端逐像素对照 ──

    fn test_device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        let desc = wgpu::DeviceDescriptor {
            required_features: adapter.features() & wgpu::Features::INDIRECT_FIRST_INSTANCE,
            ..Default::default()
        };
        pollster::block_on(adapter.request_device(&desc)).ok()
    }

    fn test_texture(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ring_correctness_tex"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
    }

    fn read_test_texture(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tex: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> Vec<[u8; 4]> {
        let bpr = width * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded = bpr.div_ceil(align) * align;
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ring_correctness_read"),
            size: u64::from(padded * height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([enc.finish()]);
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let d2 = done.clone();
        buf.slice(..).map_async(wgpu::MapMode::Read, move |_| {
            d2.store(true, std::sync::atomic::Ordering::Release)
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        assert!(done.load(std::sync::atomic::Ordering::Acquire));
        let view = buf.slice(..).get_mapped_range().unwrap();
        let mut out = vec![[0u8; 4]; (width * height) as usize];
        for y in 0..height as usize {
            for x in 0..width as usize {
                let o = y * padded as usize + x * 4;
                out[y * width as usize + x] = [view[o], view[o + 1], view[o + 2], view[o + 3]];
            }
        }
        drop(view);
        buf.unmap();
        out
    }

    struct RingGpuHarness {
        device: wgpu::Device,
        queue: wgpu::Queue,
        renderer: yinhe_wgpu::InstanceRenderer,
        vp: (u32, u32),
        full_tex: wgpu::Texture,
        full_view: wgpu::TextureView,
        ring_tex: wgpu::Texture,
        ring_view: wgpu::TextureView,
        ring_size: (u32, u32),
    }

    impl RingGpuHarness {
        fn new(
            notes: &[yinhe_wgpu::NoteInstance],
            base: &Uniforms,
            vp: (u32, u32),
        ) -> Option<Self> {
            let (device, queue) = test_device()?;
            let mut renderer = yinhe_wgpu::InstanceRenderer::new(
                device.clone(),
                queue.clone(),
                wgpu::TextureFormat::Rgba8Unorm,
            );
            renderer.begin_streaming_cull_upload();
            assert!(renderer.stream_upload_key_raw(60, notes, 0));
            renderer.upload_track_colors(&[[0.8, 0.2, 0.2, 1.0]]);
            renderer.upload_track_mask(&[true]);
            renderer.upload_track_selected(&std::collections::HashSet::new());
            let ring_size = ring_dimensions(base, vp)?;
            let full_tex = test_texture(&device, vp.0, vp.1);
            let full_view = full_tex.create_view(&Default::default());
            let ring_tex = test_texture(&device, ring_size.0, ring_size.1);
            let ring_view = ring_tex.create_view(&Default::default());
            Some(Self {
                device,
                queue,
                renderer,
                vp,
                full_tex,
                full_view,
                ring_tex,
                ring_view,
                ring_size,
            })
        }

        fn poll_wait(&self) {
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        }

        fn render_full(&mut self, uniforms: &Uniforms) -> Vec<[u8; 4]> {
            self.renderer.upload_uniforms(*uniforms);
            let mut enc = self.device.create_command_encoder(&Default::default());
            self.renderer
                .draw(&mut enc, &self.full_view, self.vp.0, self.vp.1);
            self.poll_wait();
            read_test_texture(
                &self.device,
                &self.queue,
                &self.full_tex,
                self.vp.0,
                self.vp.1,
            )
        }

        fn seed_from_full(&mut self, uniforms: &Uniforms, state: &mut RingState) {
            let _full = self.render_full(uniforms);
            let mut enc = self.device.create_command_encoder(&Default::default());
            enc.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.full_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &self.ring_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: self.vp.0,
                    height: self.vp.1,
                    depth_or_array_layers: 1,
                },
            );
            self.queue.submit([enc.finish()]);
            self.poll_wait();
            assert!(state.seed(uniforms, self.vp, self.ring_size));
        }

        fn apply_plan(
            &mut self,
            state: &mut RingState,
            uniforms: &Uniforms,
            prefetch_px: u32,
        ) -> bool {
            let Some(plan) = state.pan_plan(uniforms, self.vp, prefetch_px) else {
                return false;
            };
            for group in &plan.groups {
                let work = self.renderer.progressive_visible_work_for(
                    yinhe_wgpu::ProgressiveLayer::Raw,
                    &group.dispatch_uniforms,
                );
                let mut cursor = yinhe_wgpu::ProgressiveCursor::default();
                let segments = work.next_batch(&mut cursor, u64::MAX);
                let pieces: Vec<yinhe_wgpu::StripPiece> = group
                    .pieces
                    .iter()
                    .map(|p| (p.physical, p.virtual_uniforms))
                    .collect();
                let ok = self.renderer.render_progressive_strip_group(
                    &self.ring_view,
                    self.ring_size,
                    yinhe_wgpu::ProgressiveLayer::Raw,
                    &group.dispatch_uniforms,
                    uniforms,
                    &segments,
                    &pieces,
                    yinhe_wgpu::ProgressivePhase::Both,
                );
                if !ok {
                    return false;
                }
            }
            state.commit_pan(plan);
            self.poll_wait();
            true
        }

        /// 模拟停止后的精确收敛：整帧精确重绘到 ring 顶部并重新 seed。
        fn exact_into_ring(&mut self, uniforms: &Uniforms, state: &mut RingState) -> bool {
            self.renderer.upload_uniforms(*uniforms);
            let mut enc = self.device.create_command_encoder(&Default::default());
            self.renderer
                .draw(&mut enc, &self.ring_view, self.vp.0, self.vp.1);
            self.poll_wait();
            state.seed(uniforms, self.vp, self.ring_size)
        }

        fn ring_display_pixels(&self) -> Vec<[u8; 4]> {
            read_test_texture(
                &self.device,
                &self.queue,
                &self.ring_tex,
                self.ring_size.0,
                self.ring_size.1,
            )
        }

        /// 将 ring 显示片段按逻辑像素采样，与独立整帧渲染逐物理像素比对。
        fn compare_full(
            &self,
            state: &RingState,
            uniforms: &Uniforms,
            full_px: &[[u8; 4]],
        ) -> (usize, usize) {
            let ring_px = self.ring_display_pixels();
            let display = state
                .display(uniforms, self.vp, self.ring_size)
                .expect("ring display");
            let content_rect = egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(uniforms.width, uniforms.height),
            );
            let pieces = display.pieces(content_rect);
            let sx = f64::from(self.vp.0) / f64::from(uniforms.width);
            let sy = f64::from(self.vp.1) / f64::from(uniforms.height);
            let ins = content_insets(uniforms);
            let px0 = (f64::from(ins.left) * sx).ceil() as u32;
            let py0 = (f64::from(ins.top) * sy).ceil() as u32;
            let px1 = ((f64::from(uniforms.width) - f64::from(ins.right)) * sx).floor() as u32;
            let py1 = ((f64::from(uniforms.height) - f64::from(ins.bottom)) * sy).floor() as u32;
            let mut mismatches = 0usize;
            let mut visible = 0usize;
            for py in py0..py1.min(self.vp.1) {
                for px in px0..px1.min(self.vp.0) {
                    let logical = egui::pos2(
                        (f64::from(px) + 0.5) as f32 / sx as f32,
                        (f64::from(py) + 0.5) as f32 / sy as f32,
                    );
                    let mut get = [0u8; 4];
                    for (dest, uv) in &pieces {
                        if dest.contains(logical) {
                            let fx = (logical.x - dest.min.x) / dest.width();
                            let fy = (logical.y - dest.min.y) / dest.height();
                            let u = uv.min.x + fx * uv.width();
                            let v = uv.min.y + fy * uv.height();
                            let rx = ((u * self.ring_size.0 as f32).floor() as u32)
                                .min(self.ring_size.0 - 1);
                            let ry = ((v * self.ring_size.1 as f32).floor() as u32)
                                .min(self.ring_size.1 - 1);
                            get = ring_px[(ry * self.ring_size.0 + rx) as usize];
                            break;
                        }
                    }
                    let want = full_px[(py * self.vp.0 + px) as usize];
                    if want[3] > 0 || get[3] > 0 {
                        visible += 1;
                        if (i32::from(get[0]) - i32::from(want[0])).abs() > 24
                            || (i32::from(get[1]) - i32::from(want[1])).abs() > 24
                            || (i32::from(get[2]) - i32::from(want[2])).abs() > 24
                            || (i32::from(get[3]) - i32::from(want[3])).abs() > 24
                        {
                            mismatches += 1;
                        }
                    }
                }
            }
            (mismatches, visible)
        }
    }

    fn one_note(start_tick: u32, end_tick: u32) -> Vec<yinhe_wgpu::NoteInstance> {
        vec![yinhe_wgpu::NoteInstance {
            start_tick,
            end_tick,
            packed: yinhe_wgpu::NoteInstance::pack(60, 0, 100),
        }]
    }

    fn ring_test_uniforms(scroll_x: f32) -> Uniforms {
        Uniforms {
            width: 400.0,
            height: 300.0,
            scroll_x,
            scroll_y: 1140.0,
            pixels_per_tick: 1.0,
            key_height: 20.0,
            keyboard_width: 40.0,
            mode: 1,
            key_count: 128,
            key_offset: 0,
            row_count: 128,
            ..Default::default()
        }
    }

    fn assert_pixels_match(
        harness: &RingGpuHarness,
        state: &RingState,
        u: &Uniforms,
        full: &[[u8; 4]],
        ctx: &str,
    ) {
        let (mismatches, visible) = harness.compare_full(state, u, full);
        assert!(visible > 0, "{ctx}: 内容区应有可见音符");
        assert!(
            mismatches * 50 <= visible,
            "{ctx}: 环形画面与整帧偏差过大 mismatches={mismatches} visible={visible}"
        );
    }

    #[test]
    fn content_rect_excludes_fixed_controls() {
        let horizontal = ring_test_uniforms(50.0);
        let vp = (800, 600);
        let ring = ring_dimensions(&horizontal, vp).unwrap();
        let mut st = RingState::default();
        assert!(st.seed(&horizontal, vp, ring));
        let covered = st.covered.unwrap();
        // 键盘宽 40 逻辑点 × 2 倍缩放 = 左侧 80 物理像素不属于有效音乐内容。
        assert_eq!(covered.x0, 80);
        assert_eq!(covered.x1, 800);
        assert_eq!((covered.y0, covered.y1), (0, 600));
        let disp = st.display(&horizontal, vp, ring).unwrap();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0));
        let pieces = disp.pieces(rect);
        let min_x = pieces
            .iter()
            .map(|(d, _)| d.min.x)
            .fold(f32::INFINITY, f32::min);
        assert!((min_x - 40.0).abs() < 1e-3, "显示从音乐区左缘开始: {min_x}");

        // 纵向瀑布流：键盘固定在底部。
        let mut vertical = horizontal;
        vertical.orientation = 1;
        let vring = ring_dimensions(&vertical, vp).unwrap();
        let mut vst = RingState::default();
        assert!(vst.seed(&vertical, vp, vring));
        let vcov = vst.covered.unwrap();
        assert_eq!(vcov.x0, 0);
        assert_eq!(vcov.x1, 800);
        assert_eq!(vcov.y1, 600 - 80);
        assert_eq!(vcov.y0, 0);
    }

    #[test]
    fn left_right_pan_replan_symmetric_and_redraw_old_keyboard_region() {
        let base = ring_test_uniforms(50.0);
        let vp = (800, 600);
        let ring = ring_dimensions(&base, vp).unwrap();
        for delta in [1.0f32, 10.0, 30.0] {
            let mut left = RingState::default();
            assert!(left.seed(&base, vp, ring));
            let mut lu = base;
            lu.scroll_x -= delta; // 视口向左：内容右移，左侧从键盘区域进入音乐区
            let lp = left.pan_plan(&lu, vp, 0).unwrap();
            let l_area: i64 = lp
                .groups
                .iter()
                .flat_map(|g| g.pieces.iter())
                .map(|p| i64::from(p.physical.2) * i64::from(p.physical.3))
                .sum();
            let l_exposed = (delta * 2.0 * 600.0).round() as i64;
            assert!(
                (l_area - l_exposed).abs() <= 2400,
                "左移 {delta} 应补画约 {l_exposed} 面积，实际 {l_area}"
            );
            let lmin = lp.groups.iter().map(|g| g.canonical.x0).min().unwrap();
            assert!(
                lmin < 80,
                "左移应把旧键盘下方的规范区域当未覆盖重画: lmin={lmin}"
            );

            let mut right = RingState::default();
            assert!(right.seed(&base, vp, ring));
            let mut ru = base;
            ru.scroll_x += delta;
            let rp = right.pan_plan(&ru, vp, 0).unwrap();
            let r_area: i64 = rp
                .groups
                .iter()
                .flat_map(|g| g.pieces.iter())
                .map(|p| i64::from(p.physical.2) * i64::from(p.physical.3))
                .sum();
            assert!(
                (r_area - l_area).abs() <= 2400,
                "左右移动 {delta} 绘制面积应近似对称: left={l_area} right={r_area}"
            );
            let rmax = rp.groups.iter().map(|g| g.canonical.x1).max().unwrap();
            assert!(rmax > 800, "右移应从右侧补画新内容: rmax={rmax}");
        }
    }

    #[test]
    fn world_anchor_prevents_accumulated_drift_and_converges() {
        let base = ring_test_uniforms(50.0);
        let vp = (800, 600);
        let ring = ring_dimensions(&base, vp).unwrap();
        let mut st = RingState::default();
        assert!(st.seed(&base, vp, ring));
        assert!(st.is_exact());
        // 1000 次左右往返后回到原点：bias 不得漂移，状态回到与初始同视口。
        for _ in 0..500 {
            let mut u = base;
            u.scroll_x += 1.0;
            let _ = st.pan_plan(&u, vp, 0).unwrap();
            let p = st.pan_plan(&u, vp, 0).unwrap();
            st.commit_pan(p);
            let p = st.pan_plan(&base, vp, 0).unwrap();
            st.commit_pan(p);
        }
        assert!(st.bias_x.abs() < 1e-9, "往返后 bias 漂移 {}", st.bias_x);
        assert!(st.bias_y.abs() < 1e-9);
        assert!(
            st.is_exact(),
            "整数物理像素平移后复用像素仍然精确，不应触发整帧重绘"
        );
        assert!(!st.needs_exact_correction(&base));
        // 亚像素偏移才需要停稳后的精确校正。
        let mut frac = base;
        frac.scroll_x += 0.1;
        let p = st.pan_plan(&frac, vp, 0).unwrap();
        st.commit_pan(p);
        assert!(!st.is_exact(), "亚像素偏移后采样网格未对齐");
        assert!(st.same_view(&frac));
        assert!(st.needs_exact_correction(&frac));
        // 0.1px/帧连续移动：直接公式与一次性跳跃结果一致。
        let mut step_st = RingState::default();
        assert!(step_st.seed(&base, vp, ring));
        for i in 1..=100 {
            let mut u = base;
            u.scroll_x = base.scroll_x + i as f32 * 0.1;
            let p = step_st.pan_plan(&u, vp, 0).unwrap();
            step_st.commit_pan(p);
        }
        let mut jump = RingState::default();
        assert!(jump.seed(&base, vp, ring));
        let mut target = base;
        target.scroll_x = base.scroll_x + 10.0;
        let p = jump.pan_plan(&target, vp, 0).unwrap();
        jump.commit_pan(p);
        assert!(
            (step_st.bias_x - jump.bias_x).abs() < 1e-4,
            "逐帧 0.1px 不应累积误差: step={} jump={}",
            step_st.bias_x,
            jump.bias_x
        );
        // 精确收敛后恢复 exact，用于停止后不再刷新。
        assert!(jump.seed(&target, vp, ring));
        assert!(jump.is_exact());
        assert!(jump.same_view(&target));
    }

    #[test]
    fn preview_display_clamps_symmetrically_to_valid_music_edges() {
        let base = ring_test_uniforms(50.0);
        let vp = (800, 600);
        let ring = ring_dimensions(&base, vp).unwrap();
        let mut st = RingState::default();
        assert!(st.seed(&base, vp, ring));
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0));
        for delta in [-30.0f32, 30.0] {
            let mut u = base;
            u.scroll_x += delta;
            let disp = st.preview_display(&u, vp, ring).unwrap();
            let pieces = disp.pieces(rect);
            let min_x = pieces
                .iter()
                .map(|(d, _)| d.min.x)
                .fold(f32::INFINITY, f32::min);
            let max_x = pieces
                .iter()
                .map(|(d, _)| d.max.x)
                .fold(f32::NEG_INFINITY, f32::max);
            assert!((min_x - 40.0).abs() < 1e-2, "左侧键盘区不外溢: {min_x}");
            assert!((max_x - 400.0).abs() < 1e-2, "右侧铺满内容区: {max_x}");
            // 缺失的一侧应有等宽 UV（钳制到首/末有效音乐列），不能采样到键盘透明像素。
            let has_clamped = pieces.iter().any(|(_, uv)| (uv.width()).abs() < 1e-6);
            assert!(has_clamped, "delta={delta} 预览应在有效内容边缘做 Clamp");
            for (_, uv) in &pieces {
                assert!(uv.min.x >= -1e-5 && uv.max.x <= 1.0 + 1e-5);
                assert!(uv.min.y >= -1e-5 && uv.max.y <= 1.0 + 1e-5);
            }
        }
        // 纵向瀑布流：时间轴上下对称 Clamp，底部固定键盘条不显示。
        let mut vbase = base;
        vbase.orientation = 1;
        vbase.scroll_x = 0.0;
        vbase.scroll_y = 0.0;
        vbase.pixels_per_tick = 0.1;
        vbase.tick_origin = 0;
        let vring = ring_dimensions(&vbase, vp).unwrap();
        let mut vst = RingState::default();
        assert!(vst.seed(&vbase, vp, vring));
        for delta in [-20.0f32, 20.0] {
            let mut u = vbase;
            u.tick_origin = 20;
            u.scroll_y = delta; // 世界时间偏移
            let disp = vst.preview_display(&u, vp, vring).unwrap();
            let pieces = disp.pieces(rect);
            let min_y = pieces
                .iter()
                .map(|(d, _)| d.min.y)
                .fold(f32::INFINITY, f32::min);
            let max_y = pieces
                .iter()
                .map(|(d, _)| d.max.y)
                .fold(f32::NEG_INFINITY, f32::max);
            // 键盘 40 逻辑点高固定在底部：内容只到 y=260。
            assert!((min_y - 0.0).abs() < 1e-2, "delta={delta} min_y={min_y}");
            assert!((max_y - 260.0).abs() < 1e-2, "delta={delta} max_y={max_y}");
            assert!(pieces.iter().any(|(_, uv)| uv.height().abs() < 1e-6));
            for (_, uv) in &pieces {
                assert!(uv.min.y >= -1e-5 && uv.max.y <= 1.0 + 1e-5);
            }
        }
    }

    #[test]
    fn gpu_single_note_left_right_and_stop_convergence_match_full_render() {
        let base = ring_test_uniforms(50.0);
        let vp = (800, 600);
        let Some(mut harness) = RingGpuHarness::new(&one_note(100, 400), &base, vp) else {
            return;
        };
        let mut state = RingState::default();
        harness.seed_from_full(&base, &mut state);
        // 从左到右逐步移动，每一步都与独立整帧渲染逐像素对照（单音符）。
        let steps = [-1.0f32, -10.0, -30.0, 30.0, 10.0, 1.0];
        let mut scroll = base.scroll_x;
        for delta in steps {
            scroll += delta;
            let mut u = base;
            u.scroll_x = scroll;
            assert!(
                harness.apply_plan(&mut state, &u, 0),
                "pan plan failed at {scroll}"
            );
            let full = harness.render_full(&u);
            assert_pixels_match(
                &harness,
                &state,
                &u,
                &full,
                &format!("single note scroll={scroll}"),
            );
            assert!(
                state.is_exact(),
                "整数逻辑像素平移后应保持精确: scroll={scroll}"
            );
        }
        // 停止后（视口回到最后一个位置）：精确收敛重绘，再与整帧逐像素对照。
        let mut last = base;
        last.scroll_x = scroll;
        let full = harness.render_full(&last);
        assert!(harness.exact_into_ring(&last, &mut state));
        assert!(state.is_exact());
        let after_exact = harness.render_full(&last);
        assert_pixels_match(
            &harness,
            &state,
            &last,
            &after_exact,
            "single note exact convergence",
        );
        assert_eq!(full, after_exact);
    }

    #[test]
    fn gpu_single_note_bounce_subpixel_and_seam_crossing_match_full_render() {
        // 长音符跨越视口，验证左右边缘 Clamp、1000 次往返、0.1px/帧与跨环接缝。
        let base = ring_test_uniforms(50.0);
        let vp = (800, 600);
        let Some(mut harness) = RingGpuHarness::new(&one_note(0, 2000), &base, vp) else {
            return;
        };
        let mut state = RingState::default();
        harness.seed_from_full(&base, &mut state);
        // 0.1px/帧。
        for i in 1..=24 {
            let mut u = base;
            u.scroll_x = base.scroll_x + i as f32 * 0.1;
            assert!(harness.apply_plan(&mut state, &u, 0));
            if i % 6 == 0 {
                let full = harness.render_full(&u);
                assert_pixels_match(&harness, &state, &u, &full, &format!("subpixel step {i}"));
            }
        }
        // 跨环接缝往返：每次右移 30px 跨过 bias≈1200 物理像素接缝，再三步回测。
        let mut u = base;
        for _ in 0..20 {
            u.scroll_x += 30.0;
            assert!(harness.apply_plan(&mut state, &u, 0));
        }
        let full = harness.render_full(&u);
        assert_pixels_match(&harness, &state, &u, &full, "cross seam right");
        for _ in 0..20 {
            u.scroll_x -= 30.0;
            assert!(harness.apply_plan(&mut state, &u, 0));
        }
        assert!((u.scroll_x - base.scroll_x).abs() < 1e-4);
        let full = harness.render_full(&u);
        assert_pixels_match(&harness, &state, &u, &full, "cross seam back");
        // 1000 次左右往返后回到原点。
        for _ in 0..500 {
            let mut r = base;
            r.scroll_x += 1.0;
            assert!(harness.apply_plan(&mut state, &r, 0));
            assert!(harness.apply_plan(&mut state, &base, 0));
        }
        let full = harness.render_full(&base);
        assert_pixels_match(&harness, &state, &base, &full, "1000 bounce back to origin");
        assert!((state.bias_x).abs() < 1e-9);
        assert!(harness.exact_into_ring(&base, &mut state));
        assert!(state.is_exact());
        let full = harness.render_full(&base);
        assert_pixels_match(&harness, &state, &base, &full, "after exact convergence");
    }
    #[test]
    fn vertical_anchor_tracks_tick_origin_and_clamps_content() {
        let mut base = ring_test_uniforms(0.0);
        base.orientation = 1;
        base.width = 400.0;
        base.height = 300.0;
        base.pixels_per_tick = 0.1;
        base.scroll_x = 0.0;
        base.scroll_y = 0.0;
        base.tick_origin = 0;
        let vp = (800u32, 600u32);
        let ring = ring_dimensions(&base, vp).unwrap();
        let mut st = RingState::default();
        assert!(st.seed(&base, vp, ring));
        // 时间滚动 2 逻辑像素 = 20 tick（跨 tick_origin 切换）：78 行的 bias 应为 -4 物理像素。
        let mut moved = base;
        moved.tick_origin = 20;
        moved.scroll_y = 0.0;
        let plan = st.pan_plan(&moved, vp, 0).unwrap();
        assert!((plan.bias_y + 4.0).abs() < 1e-4, "bias_y={}", plan.bias_y);
        // 纵向键盘条固定在底部，有效内容 y 范围不含底部 40 逻辑点（80 物理像素）。
        let visible = content_visible_rect(&moved, vp, plan.bias_x, plan.bias_y).unwrap();
        assert!(
            (-5..=-4).contains(&visible.y0) && (515..=516).contains(&visible.y1),
            "有效区域应恰为键盘上方 260 逻辑点内容: {visible:?}"
        );
        assert!((visible.height() - 520).abs() <= 1);
        let covered = plan.covered;
        assert!(
            covered.y1 <= 520,
            "覆盖并入旧画面不得越过原底边: {covered:?}"
        );
    }

    #[test]
    fn zoom_reprojection_clamps_to_content_and_restores() {
        let base = ring_test_uniforms(50.0);
        let vp = (800u32, 600u32);
        let ring = ring_dimensions(&base, vp).unwrap();
        let mut st = RingState::default();
        assert!(st.seed(&base, vp, ring));
        let display = st.display(&base, vp, ring).unwrap();
        let mut zoom = base;
        zoom.pixels_per_tick = 2.0;
        // 缩放 2x 并让旧画面左缘落到新内容区右移位置，触发左侧 Clamp。
        let placed = display.placed(
            80.0,
            -150.0,
            800.0,
            600.0,
            400.0,
            300.0,
            400.0,
            300.0,
            content_insets(&zoom),
        );
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0));
        let pieces = placed.pieces(rect);
        assert!(!pieces.is_empty());
        let min_x = pieces
            .iter()
            .map(|(d, _)| d.min.x)
            .fold(f32::INFINITY, f32::min);
        let max_x = pieces
            .iter()
            .map(|(d, _)| d.max.x)
            .fold(f32::NEG_INFINITY, f32::max);
        let min_y = pieces
            .iter()
            .map(|(d, _)| d.min.y)
            .fold(f32::INFINITY, f32::min);
        let max_y = pieces
            .iter()
            .map(|(d, _)| d.max.y)
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            (min_x - 40.0).abs() < 1e-2,
            "重投影不覆盖左侧控制区: {min_x}"
        );
        assert!((max_x - 400.0).abs() < 1e-2);
        assert!((min_y - 0.0).abs() < 1e-2);
        assert!((max_y - 300.0).abs() < 1e-2);
        assert!(pieces.iter().any(|(_, uv)| uv.width().abs() < 1e-6));
        for (_, uv) in &pieces {
            assert!(uv.min.x >= -1e-5 && uv.max.x <= 1.0 + 1e-5);
            assert!(uv.min.y >= -1e-5 && uv.max.y <= 1.0 + 1e-5);
        }
        // 缩放不兼容环形平移，必须回退完整重绘；恢复原倍率后 seed 重新精确。
        assert!(st.pan_plan(&zoom, vp, 0).is_none());
        let mut restored = RingState::default();
        assert!(restored.seed(&base, vp, ring));
        assert!(restored.is_exact());
    }
    #[test]
    fn incremental_canvas_requests_repaint_until_exact_seed() {
        let base = ring_test_uniforms(50.0);
        let vp = (800u32, 600u32);
        let ring = ring_dimensions(&base, vp).unwrap();
        let mut canvas = CanvasIncremental::default();
        assert!(!canvas.needs_repaint());
        canvas.content_sig = Some(7);
        assert!(canvas.ring.seed(&base, vp, ring));
        assert!(!canvas.needs_repaint(), "精确种子画面静止时不再请求刷新");
        let mut moved = base;
        moved.scroll_x += 10.0;
        let plan = canvas.ring.pan_plan(&moved, vp, 0).unwrap();
        canvas.ring.commit_pan(plan);
        assert!(!canvas.needs_repaint(), "整数像素平移精确，不应请求重绘");
        assert!(canvas.ring.same_view(&moved));
        assert!(canvas.ring.is_exact());
        assert!(!canvas.ring.needs_exact_correction(&moved));
        // 亚像素移动后停稳才需要校正。
        let mut frac = moved;
        frac.scroll_x += 0.1;
        let plan = canvas.ring.pan_plan(&frac, vp, 0).unwrap();
        canvas.ring.commit_pan(plan);
        assert!(
            canvas.needs_repaint(),
            "亚像素移动后必须请求下一帧继续/收敛"
        );
        assert!(canvas.ring.same_view(&frac));
        assert!(!canvas.ring.is_exact(), "亚像素偏移采样网格未对齐");
        assert!(canvas.ring.needs_exact_correction(&frac));
        assert!(canvas.ring.seed(&frac, vp, ring));
        assert!(!canvas.needs_repaint(), "停止并完整重绘 seed 后收敛");
    }
    #[test]
    fn gpu_ar_direct_note_strip_excludes_left_panel_and_matches_full_render() {
        let Some((device, queue)) = test_device() else {
            return;
        };
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let vp = (800u32, 300u32);
        let base_u = Uniforms {
            width: 400.0,
            height: 150.0,
            scroll_x: 50.0,
            scroll_y: 150.0,
            pixels_per_tick: 1.0,
            keyboard_width: 40.0,
            mode: 2,
            lane_height: 400.0,
            track_count: 1,
            key_count: 128,
            key_offset: 0,
            row_count: 128,
            ..Default::default()
        };
        let mut pan_u = base_u;
        pan_u.scroll_x -= 30.0; // 向左移动，旧键盘区进入音乐区
        let mut renderer = yinhe_wgpu::InstanceRenderer::new(device.clone(), queue.clone(), format);
        renderer.upload_track_colors(&[[0.2, 0.8, 0.3, 1.0]]);
        renderer.upload_track_mask(&[true]);
        renderer.upload_track_selected(&std::collections::HashSet::new());
        renderer.ensure_layers(1);
        renderer.upload_track_offsets(&[0.0]);
        renderer.upload_row_heights(&[400.0]);
        let notes = one_note(100, 180);
        renderer.upload_note_layer(0, 1, |out| out.extend_from_slice(&notes));
        let tex_a = test_texture(&device, vp.0, vp.1);
        let tex_b = test_texture(&device, vp.0, vp.1);
        let view_a = tex_a.create_view(&Default::default());
        let view_b = tex_b.create_view(&Default::default());
        renderer.upload_uniforms(base_u);
        let mut enc_a = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc_a, &view_a, vp.0, vp.1);
        queue.submit([enc_a.finish()]);
        renderer.upload_uniforms(pan_u);
        let mut enc_b = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc_b, &view_b, vp.0, vp.1);
        queue.submit([enc_b.finish()]);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());

        let ring_size = ring_dimensions(&base_u, vp).unwrap();
        let ring_tex = test_texture(&device, ring_size.0, ring_size.1);
        let ring_view = ring_tex.create_view(&Default::default());
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex_a,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: &ring_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: vp.0,
                height: vp.1,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([enc.finish()]);
        let mut state = RingState::default();
        assert!(state.seed(&base_u, vp, ring_size));
        let plan = state.pan_plan(&pan_u, vp, 0).unwrap();
        assert!(!plan.is_empty());
        let pieces: Vec<yinhe_wgpu::StripPiece> = plan
            .groups
            .iter()
            .flat_map(|g| g.pieces.iter())
            .map(|p| (p.physical, p.virtual_uniforms))
            .collect();
        assert!(renderer.render_direct_strip_group(&ring_view, ring_size, &pan_u, &pieces));
        state.commit_pan(plan);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());

        let ring_px = read_test_texture(&device, &queue, &ring_tex, ring_size.0, ring_size.1);
        let full_px = read_test_texture(&device, &queue, &tex_b, vp.0, vp.1);
        let disp = state.display(&pan_u, vp, ring_size).unwrap();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 150.0));
        let pieces = disp.pieces(rect);
        let sx = f64::from(vp.0) / f64::from(base_u.width);
        let sy = f64::from(vp.1) / f64::from(base_u.height);
        let mut mismatches = 0usize;
        let mut visible = 0usize;
        for py in 0..vp.1 {
            for px in (f64::from(base_u.keyboard_width) * sx).ceil() as u32..vp.0 {
                let logical = egui::pos2(
                    (f64::from(px) + 0.5) as f32 / sx as f32,
                    (f64::from(py) + 0.5) as f32 / sy as f32,
                );
                let mut get = [0u8; 4];
                for (dest, uv) in &pieces {
                    if dest.contains(logical) {
                        let fx = (logical.x - dest.min.x) / dest.width();
                        let fy = (logical.y - dest.min.y) / dest.height();
                        let u = uv.min.x + fx * uv.width();
                        let v = uv.min.y + fy * uv.height();
                        let rx = ((u * ring_size.0 as f32).floor() as u32).min(ring_size.0 - 1);
                        let ry = ((v * ring_size.1 as f32).floor() as u32).min(ring_size.1 - 1);
                        get = ring_px[(ry * ring_size.0 + rx) as usize];
                        break;
                    }
                }
                let want = full_px[(py * vp.0 + px) as usize];
                if want[3] > 0 || get[3] > 0 {
                    visible += 1;
                    if (i32::from(get[0]) - i32::from(want[0])).abs() > 24
                        || (i32::from(get[1]) - i32::from(want[1])).abs() > 24
                        || (i32::from(get[3]) - i32::from(want[3])).abs() > 24
                    {
                        mismatches += 1;
                    }
                }
            }
        }
        assert!(visible > 50, "AR 直接层应有可见音符: visible={visible}");
        assert!(
            mismatches * 50 <= visible,
            "AR 直接层环形条带与整帧偏差过大: mismatches={mismatches} visible={visible}"
        );
    }
    #[test]
    fn gpu_left_prefetch_strip_not_clipped_by_keyboard() {
        let base = ring_test_uniforms(50.0);
        let vp = (800u32, 600u32);
        // 音符初始全部位于键盘列下方（raw_x=-10..25，键盘右缘 40），只有向左
        // 预取的条带能把世界内容真正画进环里，随后移动才应正常显示。
        let Some(mut harness) = RingGpuHarness::new(&one_note(0, 35), &base, vp) else {
            return;
        };
        let mut state = RingState::default();
        harness.seed_from_full(&base, &mut state);
        let mut u = base;
        u.scroll_x -= 30.0; // 视口向更早 tick 移动 30px
        let exposed = state.pan_plan(&u, vp, 0).unwrap().exposed_time_px;
        assert!(exposed > 0);
        assert!(harness.apply_plan(&mut state, &u, exposed));
        let full = harness.render_full(&u);
        assert_pixels_match(&harness, &state, &u, &full, "left prefetch first frame");
        // 再向左 10px：上一帧预取覆盖区进入可见音乐区，不能再被键盘宽度裁掉。
        let mut u2 = base;
        u2.scroll_x -= 40.0;
        assert!(harness.apply_plan(&mut state, &u2, 0));
        let full = harness.render_full(&u2);
        let (mismatches, visible) = harness.compare_full(&state, &u2, &full);
        assert!(visible > 50, "预取音符应进入可见区: visible={visible}");
        assert!(
            mismatches * 50 <= visible,
            "左侧预取条带被键盘裁剪或丢失: mismatches={mismatches} visible={visible}"
        );
    }
}
