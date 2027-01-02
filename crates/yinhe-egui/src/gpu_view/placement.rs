//! 纹理仿射变换与内容指纹：PR 平移/缩放合成、渐进任务锚定视口。

use eframe::egui;
use yinhe_wgpu::Uniforms;

use crate::render_context::RenderContext;

/// 固定控制区域（键盘/轨道标题/AM 下拉列）在逻辑坐标中的占位。
///
/// 只有 `[left..view_w-right] × [top..view_h-bottom]` 是有效音乐内容区；
/// 重投影/边缘钳制不得采样或铺满固定控制区域。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ContentInsets {
    pub view_w: f32,
    pub view_h: f32,
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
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

#[derive(Clone, Copy, Debug)]
pub struct AxisOut {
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

/// 把域坐标 `[d_start, d_end]` 线性映射到目标分数与源坐标；源落在
/// `[valid_lo, valid_hi]` 之外时按最近的有效内容列/行对称钳制采样。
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
        // 现有调用方（平移、正比例缩放重投影）均为递增映射；异常输入直接回退。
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

/// 旧纹理逻辑矩形到当前内容区局部坐标的仿射变换（轴对齐）。
///
/// 坐标单位为 egui 逻辑点，原点为内容区左上角。音符在两组视图参数下都是
/// 时间与音高的线性函数，因此平移、缩放视口时旧画面可以临时精确贴合。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TexturePlacement {
    pub min_x: f32,
    pub min_y: f32,
    pub size_x: f32,
    pub size_y: f32,
    pub uv_max_x: f32,
    pub uv_max_y: f32,
    /// 当前视口的逻辑尺寸（与 uniforms.width/height 一致）。
    pub view_w: f32,
    pub view_h: f32,
    /// 旧纹理逻辑尺寸（与 old uniforms.width/height 一致）。
    old_w: f32,
    old_h: f32,
    old_insets: ContentInsets,
    new_insets: ContentInsets,
}

impl TexturePlacement {
    pub(crate) fn identity(view: &ViewParams, uv_max: (f32, f32)) -> Self {
        let insets = view_content_insets(view);
        Self {
            min_x: 0.0,
            min_y: 0.0,
            size_x: view.width,
            size_y: view.height,
            uv_max_x: uv_max.0,
            uv_max_y: uv_max.1,
            view_w: view.width,
            view_h: view.height,
            old_w: view.width,
            old_h: view.height,
            old_insets: insets,
            new_insets: insets,
        }
    }

    /// 把旧纹理按内容区映射成钳制后的显示片段：
    ///
    /// - 目标只铺当前视口的有效音乐内容区（排除键盘/轨道标题/AM 控制列）；
    /// - 超出有效内容的一侧按最近的首/末音乐列对称 Clamp，不采样固定控制区
    ///   的透明像素；
    /// - UV 不越出 `uv_max`。
    pub(crate) fn pieces(&self, content_rect: egui::Rect) -> Vec<(egui::Rect, egui::Rect)> {
        if self.size_x <= 0.0
            || self.size_y <= 0.0
            || self.view_w <= 0.0
            || self.view_h <= 0.0
            || self.old_w <= 0.0
            || self.old_h <= 0.0
        {
            return Vec::new();
        }
        let old_ins = self.old_insets;
        let new_ins = self.new_insets;
        let old_valid_x0 = f64::from(old_ins.left);
        let old_valid_x1 = f64::from(old_ins.view_w - old_ins.right);
        let old_valid_y0 = f64::from(old_ins.top);
        let old_valid_y1 = f64::from(old_ins.view_h - old_ins.bottom);
        let new_x0 = f64::from(new_ins.left);
        let new_x1 = f64::from(new_ins.view_w - new_ins.right);
        let new_y0 = f64::from(new_ins.top);
        let new_y1 = f64::from(new_ins.view_h - new_ins.bottom);
        let new_w = f64::from(new_ins.view_w);
        let new_h = f64::from(new_ins.view_h);
        if old_valid_x1 <= old_valid_x0
            || old_valid_y1 <= old_valid_y0
            || new_x1 <= new_x0
            || new_y1 <= new_y0
        {
            return Vec::new();
        }
        let fx0 = new_x0 / new_w;
        let fx1 = 1.0 - f64::from(new_ins.right) / new_w;
        let fy0 = new_y0 / new_h;
        let fy1 = 1.0 - f64::from(new_ins.bottom) / new_h;
        let old_x_at = |new_x: f64| -> f64 {
            (new_x - f64::from(self.min_x)) / f64::from(self.size_x) * f64::from(self.old_w)
        };
        let old_y_at = |new_y: f64| -> f64 {
            (new_y - f64::from(self.min_y)) / f64::from(self.size_y) * f64::from(self.old_h)
        };
        let xs = clamped_axis(
            new_x0,
            new_x1,
            fx0,
            fx1,
            old_x_at(new_x0),
            old_x_at(new_x1),
            old_valid_x0,
            old_valid_x1,
            f64::from(self.old_w),
            1e-4,
        );
        let ys = clamped_axis(
            new_y0,
            new_y1,
            fy0,
            fy1,
            old_y_at(new_y0),
            old_y_at(new_y1),
            old_valid_y0,
            old_valid_y1,
            f64::from(self.old_h),
            1e-4,
        );
        let uvm_x = f64::from(self.uv_max_x);
        let uvm_y = f64::from(self.uv_max_y);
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
                    egui::pos2((x.u0 * uvm_x) as f32, (y.u0 * uvm_y) as f32),
                    egui::pos2((x.u1 * uvm_x) as f32, (y.u1 * uvm_y) as f32),
                );
                if dest.width() > 0.0 && dest.height() > 0.0 {
                    out.push((dest, uv));
                }
            }
        }
        out
    }

    /// 当前有效音乐内容区中，映射到旧纹理有效区之外（将被 Clamp）的面积占比。
    pub(crate) fn clamp_ratio(&self) -> f32 {
        if self.size_x <= 0.0
            || self.size_y <= 0.0
            || self.old_w <= 0.0
            || self.old_h <= 0.0
            || self.view_w <= 0.0
            || self.view_h <= 0.0
            || !self.min_x.is_finite()
            || !self.min_y.is_finite()
            || !self.size_x.is_finite()
            || !self.size_y.is_finite()
        {
            return 1.0;
        }
        let old = self.old_insets;
        let new = self.new_insets;
        let old_x0 = f64::from(old.left);
        let old_x1 = f64::from(old.view_w - old.right);
        let old_y0 = f64::from(old.top);
        let old_y1 = f64::from(old.view_h - old.bottom);
        let new_x0 = f64::from(new.left);
        let new_x1 = f64::from(new.view_w - new.right);
        let new_y0 = f64::from(new.top);
        let new_y1 = f64::from(new.view_h - new.bottom);
        let new_area = (new_x1 - new_x0).max(0.0) * (new_y1 - new_y0).max(0.0);
        if old_x1 <= old_x0 || old_y1 <= old_y0 || new_area <= 0.0 {
            return 1.0;
        }
        let map_x =
            |x: f64| f64::from(self.min_x) + x / f64::from(self.old_w) * f64::from(self.size_x);
        let map_y =
            |y: f64| f64::from(self.min_y) + y / f64::from(self.old_h) * f64::from(self.size_y);
        let ox0 = map_x(old_x0).max(new_x0);
        let ox1 = map_x(old_x1).min(new_x1);
        let oy0 = map_y(old_y0).max(new_y0);
        let oy1 = map_y(old_y1).min(new_y1);
        let covered = (ox1 - ox0).max(0.0) * (oy1 - oy0).max(0.0);
        (1.0 - covered / new_area).clamp(0.0, 1.0) as f32
    }

    /// 当前有效音乐内容区是否完全被旧纹理有效区覆盖（无边界 Clamp 复制）。
    pub(crate) fn covers_valid_area(&self) -> bool {
        if self.size_x <= 0.0
            || self.size_y <= 0.0
            || self.old_w <= 0.0
            || self.old_h <= 0.0
            || self.view_w <= 0.0
            || self.view_h <= 0.0
            || !self.min_x.is_finite()
            || !self.min_y.is_finite()
            || !self.size_x.is_finite()
            || !self.size_y.is_finite()
        {
            return false;
        }
        let old = self.old_insets;
        let new = self.new_insets;
        let old_x0 = f64::from(old.left);
        let old_x1 = f64::from(old.view_w - old.right);
        let old_y0 = f64::from(old.top);
        let old_y1 = f64::from(old.view_h - old.bottom);
        let new_x0 = f64::from(new.left);
        let new_x1 = f64::from(new.view_w - new.right);
        let new_y0 = f64::from(new.top);
        let new_y1 = f64::from(new.view_h - new.bottom);
        if old_x1 <= old_x0 || old_y1 <= old_y0 || new_x1 <= new_x0 || new_y1 <= new_y0 {
            return false;
        }
        let old_x_at = |new_x: f64| -> f64 {
            (new_x - f64::from(self.min_x)) / f64::from(self.size_x) * f64::from(self.old_w)
        };
        let old_y_at = |new_y: f64| -> f64 {
            (new_y - f64::from(self.min_y)) / f64::from(self.size_y) * f64::from(self.old_h)
        };
        let eps = 1e-3;
        old_x_at(new_x0) >= old_x0 - eps
            && old_x_at(new_x1) <= old_x1 + eps
            && old_y_at(new_y0) >= old_y0 - eps
            && old_y_at(new_y1) <= old_y1 + eps
    }

    /// 旧纹理的有效音乐内容区与当前视口有效内容区是否仍有重叠。
    /// 无重叠意味着旧画面已完全失去有效覆盖，继续复用只会整片 Clamp，
    /// 必须立即推进新画面；有重叠时允许移动期间临时重投影旧画面。
    pub(crate) fn has_valid_overlap(&self) -> bool {
        if self.size_x <= 0.0
            || self.size_y <= 0.0
            || self.old_w <= 0.0
            || self.old_h <= 0.0
            || self.view_w <= 0.0
            || self.view_h <= 0.0
            || !self.min_x.is_finite()
            || !self.min_y.is_finite()
            || !self.size_x.is_finite()
            || !self.size_y.is_finite()
        {
            return false;
        }
        let old = self.old_insets;
        let new = self.new_insets;
        let old_x0 = f64::from(old.left);
        let old_x1 = f64::from(old.view_w - old.right);
        let old_y0 = f64::from(old.top);
        let old_y1 = f64::from(old.view_h - old.bottom);
        if old_x1 <= old_x0 || old_y1 <= old_y0 {
            return false;
        }
        let map_x =
            |x: f64| f64::from(self.min_x) + x / f64::from(self.old_w) * f64::from(self.size_x);
        let map_y =
            |y: f64| f64::from(self.min_y) + y / f64::from(self.old_h) * f64::from(self.size_y);
        let new_x0 = f64::from(new.left);
        let new_x1 = f64::from(new.view_w - new.right);
        let new_y0 = f64::from(new.top);
        let new_y1 = f64::from(new.view_h - new.bottom);
        if new_x1 <= new_x0 || new_y1 <= new_y0 {
            return false;
        }
        let eps = 1e-3;
        map_x(old_x1) > new_x0 + eps
            && map_x(old_x0) < new_x1 - eps
            && map_y(old_y1) > new_y0 + eps
            && map_y(old_y0) < new_y1 - eps
    }

    /// 统一的最终合成：有效音乐内容区逐片段显示；缺失边缘对称 Clamp 到
    /// 最近有效内容列/行，不扫描或显示固定控制区域。
    pub(crate) fn paint(
        &self,
        render_ctx: &RenderContext,
        painter: &egui::Painter,
        content_rect: egui::Rect,
    ) {
        for (dest, uv) in self.pieces(content_rect) {
            render_ctx.paint_front_placed(painter, content_rect, dest, uv);
        }
    }
}

/// 影响一张纹理像素映射的视口参数（来自 GPU uniforms）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct ViewParams {
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) scroll_x: f32,
    pub(crate) scroll_y: f32,
    pub(crate) pixels_per_tick: f32,
    pub(crate) key_height: f32,
    /// AR 每行行高（mode==2；PR 为 0）。
    pub(crate) lane_height: f32,
    pub(crate) keyboard_width: f32,
    pub(crate) tick_origin: u32,
    pub(crate) orientation: u32,
    pub(crate) mode: u32,
    pub(crate) key_count: u32,
    pub(crate) key_offset: u32,
    pub(crate) row_count: u32,
    pub(crate) layout_hash: u32,
}

impl ViewParams {
    pub(crate) fn from_uniforms(u: &Uniforms) -> Self {
        Self {
            width: u.width,
            height: u.height,
            scroll_x: u.scroll_x,
            scroll_y: u.scroll_y,
            pixels_per_tick: u.pixels_per_tick,
            key_height: u.key_height,
            lane_height: u.lane_height,
            keyboard_width: u.keyboard_width,
            tick_origin: u.tick_origin,
            orientation: u.orientation,
            mode: u.mode,
            key_count: u.key_count,
            key_offset: u.key_offset,
            row_count: u.row_count,
            layout_hash: u.layout_hash,
        }
    }

    /// 同一布局映射（不含滚动/缩放等投影参数）：宽高、键盘宽、行布局字段
    /// 完全按位一致，供环形画布判定布局兼容，避免再维护一份字段镜像。
    fn layout_identity_eq(&self, o: &Self) -> bool {
        self.orientation == o.orientation
            && self.mode == o.mode
            && self.key_count == o.key_count
            && self.key_offset == o.key_offset
            && self.row_count == o.row_count
            && self.layout_hash == o.layout_hash
    }

    pub(crate) fn same_layout(&self, o: &Self) -> bool {
        self.width.to_bits() == o.width.to_bits()
            && self.height.to_bits() == o.height.to_bits()
            && self.keyboard_width.to_bits() == o.keyboard_width.to_bits()
            && self.key_height.to_bits() == o.key_height.to_bits()
            && self.lane_height.to_bits() == o.lane_height.to_bits()
            && self.layout_identity_eq(o)
    }

    pub(crate) fn bits_eq(&self, o: &Self) -> bool {
        self.same_layout(o)
            && self.scroll_x.to_bits() == o.scroll_x.to_bits()
            && self.scroll_y.to_bits() == o.scroll_y.to_bits()
            && self.pixels_per_tick.to_bits() == o.pixels_per_tick.to_bits()
            && self.tick_origin == o.tick_origin
    }

    /// 把该视口的投影参数写回一份绘制 uniforms（样式/内容字段沿用目标帧）。
    /// 用于旧纹理仍按原投影重画、再通过 [`TexturePlacement`] 重投影到当前视口。
    pub(crate) fn apply_to_uniforms(&self, u: &mut Uniforms) {
        u.width = self.width;
        u.height = self.height;
        u.scroll_x = self.scroll_x;
        u.scroll_y = self.scroll_y;
        u.pixels_per_tick = self.pixels_per_tick;
        u.key_height = self.key_height;
        u.lane_height = self.lane_height;
        u.keyboard_width = self.keyboard_width;
        u.tick_origin = self.tick_origin;
        u.orientation = self.orientation;
        u.mode = self.mode;
        u.key_count = self.key_count;
        u.key_offset = self.key_offset;
        u.row_count = self.row_count;
        u.layout_hash = self.layout_hash;
    }

    /// 平移/缩放旧纹理只在这组布局身份不变时才线性成立；音高布局折叠、横竖切换
    /// 会改变行/轴的对应关系，必须重新渲染而不是硬套旧纹理。
    /// 最新视口是否保持同一投影比例/音高布局。纯平移允许继续锚定任务，
    /// 任何缩放（时间轴 ppu、行高或键盘宽度）都意味着旧渐进画面已不能满足
    /// 当前请求的精确像素，应让最新视口优先。
    pub(crate) fn same_projection_scale(&self, o: &Self) -> bool {
        self.pixels_per_tick.to_bits() == o.pixels_per_tick.to_bits()
            && self.key_height.to_bits() == o.key_height.to_bits()
            && self.keyboard_width.to_bits() == o.keyboard_width.to_bits()
    }

    pub(crate) fn transform_compatible(&self, o: &Self) -> bool {
        let pitch_ok = if self.mode == 1 {
            self.key_height.is_finite()
                && o.key_height.is_finite()
                && self.key_height > 0.0
                && o.key_height > 0.0
        } else if self.mode == 2 {
            // AR 行高按比例缩放：逻辑行映射由 row_count/layout_hash 保证，
            // 旧/新行高必须有效才可按 ay = 新行高/旧行高 重投影。
            self.lane_height.is_finite()
                && o.lane_height.is_finite()
                && self.lane_height > 0.0
                && o.lane_height > 0.0
        } else {
            true
        };
        self.layout_identity_eq(o)
            && self.pixels_per_tick.is_finite()
            && o.pixels_per_tick.is_finite()
            && self.pixels_per_tick > 0.0
            && o.pixels_per_tick > 0.0
            && pitch_ok
            && self.width.is_finite()
            && self.height.is_finite()
            && o.width.is_finite()
            && o.height.is_finite()
    }

    /// 旧视口画面映射到当前视口的统一入口：同视口直接恒等放置，
    /// 可变换布局按仿射重投影，不兼容返回 None（由调用方决定 Blank/重建）。
    pub(crate) fn placement_to(
        &self,
        current: &Self,
        uv_max: (f32, f32),
    ) -> Option<TexturePlacement> {
        if self.bits_eq(current) {
            Some(TexturePlacement::identity(current, uv_max))
        } else {
            texture_placement(self, current, uv_max)
        }
    }
}

fn view_content_insets(v: &ViewParams) -> ContentInsets {
    content_insets_parts(v.orientation, v.width, v.height, v.keyboard_width)
}

/// 计算旧纹理逻辑矩形到当前视口局部坐标的贴合变换。
///
/// `old_uv_max` 是旧纹理物理尺寸被设备上限裁剪后的有效 UV 范围。
pub(crate) fn texture_placement(
    old: &ViewParams,
    new: &ViewParams,
    old_uv_max: (f32, f32),
) -> Option<TexturePlacement> {
    if !old.transform_compatible(new) {
        return None;
    }
    let (ax, bx, ay, by) = if old.mode == 2 {
        if old.orientation != 0 {
            return None;
        }
        // AR：时间轴 X 按 ppu 缩放；纵向行高等比缩放时按局部坐标
        // ay = 新行高/旧行高 重投影，再按旧 scroll_y 锚点换算位移。
        let ax = f64::from(new.pixels_per_tick) / f64::from(old.pixels_per_tick);
        let bx = f64::from(new.keyboard_width) * (1.0 - ax)
            + (f64::from(old.tick_origin) - f64::from(new.tick_origin))
                * f64::from(new.pixels_per_tick)
            + f64::from(old.scroll_x) * ax
            - f64::from(new.scroll_x);
        let ay = f64::from(new.lane_height) / f64::from(old.lane_height);
        let by = f64::from(old.scroll_y) * ay - f64::from(new.scroll_y);
        (ax, bx, ay, by)
    } else if old.orientation == 0 {
        // 横向：时间沿 X，音高沿 Y。
        let ax = f64::from(new.pixels_per_tick) / f64::from(old.pixels_per_tick);
        let bx = f64::from(new.keyboard_width) * (1.0 - ax)
            + (f64::from(old.tick_origin) - f64::from(new.tick_origin))
                * f64::from(new.pixels_per_tick)
            + f64::from(old.scroll_x) * ax
            - f64::from(new.scroll_x);
        let ay = f64::from(new.key_height) / f64::from(old.key_height);
        let by = f64::from(old.scroll_y) * ay - f64::from(new.scroll_y);
        (ax, bx, ay, by)
    } else {
        // 纵向：音高沿 X，时间沿 Y。
        let ax = f64::from(new.key_height) / f64::from(old.key_height);
        let bx = f64::from(old.scroll_x) * ax - f64::from(new.scroll_x);
        let ay = f64::from(new.pixels_per_tick) / f64::from(old.pixels_per_tick);
        let by = (f64::from(old.tick_origin) - f64::from(new.tick_origin))
            * f64::from(new.pixels_per_tick)
            + f64::from(old.scroll_y) * ay
            - f64::from(new.scroll_y);
        (ax, bx, ay, by)
    };
    let size_x = f64::from(old.width) * ax;
    let size_y = f64::from(old.height) * ay;
    if !ax.is_finite()
        || !ay.is_finite()
        || !bx.is_finite()
        || !by.is_finite()
        || !size_x.is_finite()
        || !size_y.is_finite()
        || ax <= 0.0
        || ay <= 0.0
    {
        return None;
    }
    Some(TexturePlacement {
        min_x: bx as f32,
        min_y: by as f32,
        size_x: size_x as f32,
        size_y: size_y as f32,
        uv_max_x: old_uv_max.0,
        uv_max_y: old_uv_max.1,
        view_w: new.width,
        view_h: new.height,
        old_w: old.width,
        old_h: old.height,
        old_insets: view_content_insets(old),
        new_insets: view_content_insets(new),
    })
}

// ── ContentSignature ──

/// 内容指纹累加器：用于区分「视口变化」与「数据/样式变化」。
pub(crate) struct ContentSignature(u64);

impl ContentSignature {
    pub(crate) fn new() -> Self {
        // FNV-1a 64 初值；跨帧稳定即可，不需要密码学强度。
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn write_u64(&mut self, v: u64) {
        for b in v.to_le_bytes() {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    pub(crate) fn u64(&mut self, v: u64) {
        self.write_u64(v);
    }

    pub(crate) fn u32(&mut self, v: u32) {
        self.write_u64(u64::from(v));
    }

    pub(crate) fn bool(&mut self, v: bool) {
        self.write_u64(u64::from(v));
    }

    pub(crate) fn f32(&mut self, v: f32) {
        self.write_u64(u64::from(v.to_bits()));
    }

    #[cfg(test)]
    pub(crate) fn f32_slice(&mut self, values: &[f32]) {
        self.write_u64(values.len() as u64);
        for &v in values {
            self.f32(v);
        }
    }

    /// 把影响音符外观/数据的 uniform 字段写进指纹；视口变换字段（位置、缩放、
    /// 尺寸、滚动、原点）由 ViewParams 单独处理，不混入内容指纹。
    fn uniforms_style_core(&mut self, u: &Uniforms) {
        self.u32(u.mode);
        self.f32(u.min_border_width);
        self.u32(u.track_count);
        self.u32(u.note_outline);
        self.f32(u.lane_height);
        self.f32(u.value_zoom);
        self.f32(u.value_scroll);
        self.u32(u.dark_theme);
        self.u32(u.key_count);
        self.u32(u.key_offset);
        self.u32(u.row_count);
        self.u32(u.layout_hash);
        self.u32(u.note_label_enabled);
        self.u32(u.velocity_fill_mode);
        self.f32(u.velocity_marker_radius);
        self.f32(u.velocity_line_width);
        self.f32(u.unfilled_factor);
        for row in u.row_map {
            for v in row {
                self.u32(v);
            }
        }
    }

    pub(crate) fn uniforms_content(&mut self, u: &Uniforms) {
        self.uniforms_style_core(u);
        self.u32(u.sel_rect_count);
        self.u32(u.filter_key);
        self.u32(u.filter_track);
        self.u32(u.filter_velocity);
        self.u32(u.filter_gate_lo);
        self.u32(u.filter_gate_hi);
        self.u32(u.filter_flags);
        self.u32(u.exclude_mask);
    }

    /// 与 `uniforms_content` 相同范围内、排除选区相关字段后的非局部样式指纹。
    ///
    /// 选区矩形/属性筛选/排除表由独立的选区样式指纹承担，用于判断一次
    /// 样式变化能否只重绘受影响 key 行；其余视觉参数变化仍需整帧重建。
    pub(crate) fn uniforms_style_nonlocal(&mut self, u: &Uniforms) {
        self.uniforms_style_core(u);
    }

    pub(crate) fn finish(self) -> u64 {
        self.0
    }
}
