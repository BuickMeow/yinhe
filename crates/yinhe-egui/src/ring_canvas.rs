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
pub(crate) struct RingPiece {
    /// 目标 ring 纹理上的物理矩形 (x, y, w, h)。
    pub physical: (u32, u32, u32, u32),
    /// 映射到该物理矩形所需的虚拟 uniforms。
    pub virtual_uniforms: Uniforms,
}

/// 一个未覆盖规范矩形对应的 dispatch 组；物理子块共享一次 cull dispatch。
pub(crate) struct RingGroup {
    /// 覆盖实际未覆盖（含预取）的规范矩形。
    #[cfg_attr(not(test), allow(dead_code))]
    pub canonical: IntRect,
    /// 该组一次 cull dispatch 使用的虚拟 uniforms。
    pub dispatch_uniforms: Uniforms,
    /// 拆到环边界两侧的物理子块。
    pub pieces: Vec<RingPiece>,
}

/// 一次平移的增量绘制计划；渲染全部 groups 后调用 `commit_pan`。
pub(crate) struct RingPanPlan {
    uniforms: Uniforms,
    bias_x: f64,
    bias_y: f64,
    covered: IntRect,
    direction_x: f64,
    direction_y: f64,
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

/// 环形增量画布状态（不含纹理资源）。
#[derive(Clone)]
pub(crate) struct RingState {
    key: Option<RingKey>,
    last: Uniforms,
    bias_x: f64,
    bias_y: f64,
    covered: Option<IntRect>,
    direction_x: f64,
    direction_y: f64,
}

impl Default for RingState {
    fn default() -> Self {
        Self {
            key: None,
            last: Uniforms::default(),
            bias_x: 0.0,
            bias_y: 0.0,
            covered: None,
            direction_x: 0.0,
            direction_y: 0.0,
        }
    }
}

impl RingState {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// 从已复制到 ring 顶部（bias=0）的当前完整视口画面建立初始覆盖。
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
        self.key = Some(RingKey::new(uniforms, viewport, ring));
        self.last = *uniforms;
        self.bias_x = 0.0;
        self.bias_y = 0.0;
        self.covered = Some(IntRect {
            x0: 0,
            x1: i64::from(viewport.0),
            y0: 0,
            y1: i64::from(viewport.1),
        });
        self.direction_x = 0.0;
        self.direction_y = 0.0;
        true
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
        let (dx, dy) = logical_pan_delta(old, uniforms)?;
        let new_bias_x = self.bias_x - dx * sx;
        let new_bias_y = self.bias_y - dy * sy;
        if !new_bias_x.is_finite() || !new_bias_y.is_finite() {
            return None;
        }
        let (vx0, vx1) = texel_span(new_bias_x, f64::from(viewport.0));
        let (vy0, vy1) = texel_span(new_bias_y, f64::from(viewport.1));
        let visible = IntRect {
            x0: vx0,
            x1: vx1,
            y0: vy0,
            y1: vy1,
        };
        if visible.width() > i64::from(ring_dim.0) || visible.height() > i64::from(ring_dim.1) {
            return None;
        }

        // 时间轴新增跨度：所需时间区间减去已覆盖时间区间（忽略副轴 padding 条）。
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

        // 时间轴运动方向的预测余量。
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
            if uniforms.orientation == 1 {
                let room_lo = desired.y0; // 向负方向最大可扩到 0? 环可占满长度，只受 ring_dim 限制
                let room_hi = i64::from(ring_dim.1) - (desired.y1 - desired.y0);
                let max_ext = if time_dir > 0.0 { room_hi } else { room_lo };
                if ask > max_ext {
                    ask = max_ext;
                    prefetch_clamped = true;
                }
                if ask > 0 {
                    prefetch_applied_px = ask as u32;
                    if time_dir > 0.0 {
                        desired.y1 += ask;
                    } else {
                        desired.y0 -= ask;
                    }
                }
            } else {
                let room_lo = desired.x0;
                let room_hi = i64::from(ring_dim.0) - (desired.x1 - desired.x0);
                let max_ext = if time_dir > 0.0 { room_hi } else { room_lo };
                if ask > max_ext {
                    ask = max_ext;
                    prefetch_clamped = true;
                }
                if ask > 0 {
                    prefetch_applied_px = ask as u32;
                    if time_dir > 0.0 {
                        desired.x1 += ask;
                    } else {
                        desired.x0 -= ask;
                    }
                }
            }
        }
        let prefetch_clamped_px = prefetch_requested_px.saturating_sub(prefetch_applied_px);
        if desired.width() > i64::from(ring_dim.0) || desired.height() > i64::from(ring_dim.1) {
            return None;
        }

        let mut groups = Vec::new();
        for rect in self.uncovered_rects(desired) {
            let mut pieces = Vec::new();
            split_rect(
                rect,
                ring_dim,
                uniforms,
                sx,
                sy,
                new_bias_x,
                new_bias_y,
                &mut pieces,
            )?;
            if pieces.is_empty() {
                continue;
            }
            let dispatch_uniforms = make_virtual_uniforms(
                uniforms,
                sx,
                sy,
                new_bias_x,
                new_bias_y,
                rect.x0,
                rect.y0,
                (rect.x1 - rect.x0) as u32,
                (rect.y1 - rect.y0) as u32,
                true,
            )?;
            groups.push(RingGroup {
                canonical: rect,
                dispatch_uniforms,
                pieces,
            });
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
            direction_x: dir_x,
            direction_y: dir_y,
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
        self.direction_x = plan.direction_x;
        self.direction_y = plan.direction_y;
    }

    /// 时间轴预取余量（像素）。
    pub(crate) fn max_prefetch_px(&self, uniforms: &Uniforms, viewport: (u32, u32)) -> u32 {
        let Some((rw, rh)) = ring_dimensions(uniforms, viewport) else {
            return 0;
        };
        if scales(uniforms, viewport).is_none() {
            return 0;
        }
        let (vx0, vx1) = texel_span(self.bias_x, f64::from(viewport.0));
        let (vy0, vy1) = texel_span(self.bias_y, f64::from(viewport.1));
        let vis_w = (vx1 - vx0) as u32;
        let vis_h = (vy1 - vy0) as u32;
        if uniforms.orientation == 1 {
            rh.saturating_sub(vis_h)
        } else {
            rw.saturating_sub(vis_w)
        }
    }

    /// 平移尚未提交/因 GPU 忙未补条带时的临时显示：按新视口 bias 采样旧覆盖区，
    /// 未覆盖的新条带留空（不显示环形回绕的陈旧像素）。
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
        let (sx, sy) = scales(uniforms, viewport)?;
        let (dx, dy) = logical_pan_delta(&self.last, uniforms)?;
        let bias_x = self.bias_x - dx * sx;
        let bias_y = self.bias_y - dy * sy;
        let covered = self.covered?;
        Some(RingDisplay {
            bias_x,
            bias_y,
            viewport,
            ring,
            valid_canonical: Some(covered),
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
        Some(RingDisplay {
            bias_x: self.bias_x,
            bias_y: self.bias_y,
            viewport,
            ring,
            valid_canonical: None,
        })
    }
}

/// 环形纹理显示映射：把当前视口通过环形偏移采样到 content_rect。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RingDisplay {
    bias_x: f64,
    bias_y: f64,
    viewport: (u32, u32),
    ring: (u32, u32),
    /// 仅显示该规范矩形内已绘制内容（预览未补条带时用）。
    valid_canonical: Option<IntRect>,
}

impl RingDisplay {
    /// 计算 egui 目标矩形/UV 片段（最多 4 块，处理 x/y 环接缝）。
    pub(crate) fn pieces(&self, content_rect: egui::Rect) -> Vec<(egui::Rect, egui::Rect)> {
        let (vw, vh) = (f64::from(self.viewport.0), f64::from(self.viewport.1));
        let (rw, rh) = (f64::from(self.ring.0), f64::from(self.ring.1));
        if vw <= 0.0 || vh <= 0.0 || rw <= 0.0 || rh <= 0.0 {
            return Vec::new();
        }
        let vis_x0 = self.bias_x;
        let vis_y0 = self.bias_y;
        let mut draw_x0 = vis_x0;
        let mut draw_x1 = vis_x0 + vw;
        let mut draw_y0 = vis_y0;
        let mut draw_y1 = vis_y0 + vh;
        if let Some(valid) = self.valid_canonical {
            draw_x0 = draw_x0.max(valid.x0 as f64);
            draw_x1 = draw_x1.min(valid.x1 as f64);
            draw_y0 = draw_y0.max(valid.y0 as f64);
            draw_y1 = draw_y1.min(valid.y1 as f64);
        }
        if draw_x1 <= draw_x0 || draw_y1 <= draw_y0 {
            return Vec::new();
        }
        // 连续规范区间 -> 相对可见视口起点的偏移、物理段、长度。
        let split_x = split_visible_range(draw_x0, draw_x1, rw);
        let split_y = split_visible_range(draw_y0, draw_y1, rh);
        let mut out = Vec::new();
        for (cx0, cw, px) in split_x {
            let frac_x0 = (cx0 - vis_x0) / vw;
            let frac_x1 = (cx0 + cw - vis_x0) / vw;
            for &(cy0, ch, py) in &split_y {
                let frac_y0 = (cy0 - vis_y0) / vh;
                let frac_y1 = (cy0 + ch - vis_y0) / vh;
                let dest = egui::Rect::from_min_max(
                    egui::pos2(
                        content_rect.min.x + frac_x0 as f32 * content_rect.width(),
                        content_rect.min.y + frac_y0 as f32 * content_rect.height(),
                    ),
                    egui::pos2(
                        content_rect.min.x + frac_x1 as f32 * content_rect.width(),
                        content_rect.min.y + frac_y1 as f32 * content_rect.height(),
                    ),
                );
                let uv = egui::Rect::from_min_max(
                    egui::pos2((px / rw) as f32, (py / rh) as f32),
                    egui::pos2(((px + cw) / rw) as f32, ((py + ch) / rh) as f32),
                );
                out.push((dest, uv));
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
        {
            return Vec::new();
        }
        let sx_old = vw / ow;
        let sy_old = vh / oh;
        // 旧视口连续逻辑范围 [0,ow] 映射到规范坐标 [bias, bias+vw]。
        let split_x = split_visible_range(d.bias_x, d.bias_x + vw, rw);
        let split_y = split_visible_range(d.bias_y, d.bias_y + vh, rh);
        let mut out = Vec::new();
        for (canon_x0, cw, px) in split_x {
            let old_x0 = (canon_x0 - d.bias_x) / sx_old;
            let old_x1 = old_x0 + cw / sx_old;
            let dest_x0 = f64::from(self.min_x) + old_x0 / ow * f64::from(self.size_x);
            let dest_x1 = f64::from(self.min_x) + old_x1 / ow * f64::from(self.size_x);
            let frac_x0 = dest_x0 / nw;
            let frac_x1 = dest_x1 / nw;
            for &(canon_y0, ch, py) in &split_y {
                let old_y0 = (canon_y0 - d.bias_y) / sy_old;
                let old_y1 = old_y0 + ch / sy_old;
                let dest_y0 = f64::from(self.min_y) + old_y0 / oh * f64::from(self.size_y);
                let dest_y1 = f64::from(self.min_y) + old_y1 / oh * f64::from(self.size_y);
                let frac_y0 = dest_y0 / nh;
                let frac_y1 = dest_y1 / nh;
                let dest = egui::Rect::from_min_max(
                    egui::pos2(
                        content_rect.min.x + frac_x0 as f32 * content_rect.width(),
                        content_rect.min.y + frac_y0 as f32 * content_rect.height(),
                    ),
                    egui::pos2(
                        content_rect.min.x + frac_x1 as f32 * content_rect.width(),
                        content_rect.min.y + frac_y1 as f32 * content_rect.height(),
                    ),
                );
                let uv = egui::Rect::from_min_max(
                    egui::pos2((px / rw) as f32, (py / rh) as f32),
                    egui::pos2(((px + cw) / rw) as f32, ((py + ch) / rh) as f32),
                );
                out.push((dest, uv));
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

/// 连续规范区间 `[start, end)` 按模数拆成物理段：`(规范起点, 长度, 物理起点)`。
fn split_visible_range(start: f64, end: f64, modulus: f64) -> Vec<(f64, f64, f64)> {
    if end <= start || modulus <= 0.0 {
        return Vec::new();
    }
    let len = end - start;
    let p0 = start.rem_euclid(modulus);
    let first = (modulus - p0).min(len).max(0.0);
    let mut out = Vec::new();
    if first > 0.0 {
        out.push((start, first, p0));
    }
    let rem = len - first;
    if rem > 0.0 {
        out.push((start + first, rem, 0.0));
    }
    out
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

/// 连续可见区间 [origin, origin+len] 最近邻采样会触及的整数 texel 范围。
fn texel_span(origin: f64, len: f64) -> (i64, i64) {
    let start = origin.floor() as i64;
    let end = (origin + len).ceil() as i64;
    (start, end.max(start + 1))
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

/// 纯平移时同一世界点在新旧视口中的逻辑像素差 `(new - old)`。
fn logical_pan_delta(old: &Uniforms, new: &Uniforms) -> Option<(f64, f64)> {
    let ppu = f64::from(new.pixels_per_tick);
    if !ppu.is_finite() || ppu <= 0.0 {
        return None;
    }
    let origin_delta = f64::from(new.tick_origin) - f64::from(old.tick_origin);
    let scroll_dx = f64::from(new.scroll_x) - f64::from(old.scroll_x);
    let scroll_dy = f64::from(new.scroll_y) - f64::from(old.scroll_y);
    if new.orientation == 1 {
        // 纵向：时间沿 Y，音高沿 X。
        let dx = -scroll_dx;
        let dy = -origin_delta * ppu + scroll_dy;
        Some((dx, dy))
    } else {
        // 横向：时间沿 X，音高沿 Y（PR / AR 同公式）。
        let dx = -scroll_dx - origin_delta * ppu;
        let dy = -scroll_dy;
        Some((dx, dy))
    }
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
            let virtual_uniforms = make_virtual_uniforms(
                uniforms, sx, sy, bias_x, bias_y, *cx0, *cy0, *pw, *ph, false,
            )?;
            out.push(RingPiece {
                physical: (*px, *py, *pw, *ph),
                virtual_uniforms,
            });
        }
    }
    Some(())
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
    clamp_keyboard_for_cull: bool,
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
        // 横向：时间 X（左侧键盘列裁剪按 L0 平移），音高 Y。
        let kw = f64::from(uniforms.keyboard_width);
        let kw_virtual = kw - l0;
        let kw_prime = if clamp_keyboard_for_cull {
            kw_virtual.max(0.0)
        } else {
            kw_virtual
        };
        v.keyboard_width = kw_prime as f32;
        v.scroll_x = (kw_prime - kw + f64::from(uniforms.scroll_x) + l0) as f32;
        v.scroll_y = uniforms.scroll_y + t0 as f32;
    }
    if !v.width.is_finite()
        || !v.height.is_finite()
        || !v.scroll_x.is_finite()
        || !v.scroll_y.is_finite()
    {
        return None;
    }
    Some(v)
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
            return None;
        }
        let dims = ring_dimensions(uniforms, viewport)?;
        let ring_size = render_ctx.ring_size()?;
        if ring_size != dims {
            self.reset();
            return None;
        }
        let base = self.ring.pan_plan(uniforms, viewport, 0)?;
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
                self.reset();
                return None;
            }
        } else {
            self.diag_ring_pieces = 0;
        }
        self.ring.commit_pan(chosen);
        self.diag_ring_frames = self.diag_ring_frames.saturating_add(1);
        self.ring.display(uniforms, viewport, ring_size)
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
        // 超过环容量应被截断而不是返回超过 ring 的矩形。
        let big = st.pan_plan(&next, vp, 10_000).unwrap();
        assert!(big.prefetch_clamped);
        assert_eq!(big.prefetch_requested_px, 10_000);
        assert!(big.prefetch_clamped_px > 0);
        assert_eq!(
            big.prefetch_requested_px - big.prefetch_clamped_px,
            big.covered.width() as u32 - 1600
        );
        assert!(big.covered.width() <= i64::from(ring.0));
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
        assert!((min_x - 0.0).abs() < 1e-3);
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
                    let x = 30.0 + i as f32 * 31.0 + shift;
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
            for x in 0..400u32 {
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
}
