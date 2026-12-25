//! 纹理仿射变换与内容指纹：PR 平移/缩放合成、渐进任务锚定视口。

use eframe::egui;
use yinhe_wgpu::Uniforms;

use crate::render_context::RenderContext;
use crate::ring_canvas::{ContentInsets, content_insets_parts};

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
    pub(super) fn identity(view: &ViewParams, uv_max: (f32, f32)) -> Self {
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
    pub(super) fn pieces(&self, content_rect: egui::Rect) -> Vec<(egui::Rect, egui::Rect)> {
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
        let xs = crate::ring_canvas::clamped_axis(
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
        let ys = crate::ring_canvas::clamped_axis(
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
pub(super) struct ViewParams {
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) scroll_x: f32,
    pub(super) scroll_y: f32,
    pub(super) pixels_per_tick: f32,
    pub(super) key_height: f32,
    pub(super) keyboard_width: f32,
    pub(super) tick_origin: u32,
    pub(super) orientation: u32,
    pub(super) mode: u32,
    pub(super) key_count: u32,
    pub(super) key_offset: u32,
    pub(super) row_count: u32,
    pub(super) layout_hash: u32,
}

impl ViewParams {
    pub(super) fn from_uniforms(u: &Uniforms) -> Self {
        Self {
            width: u.width,
            height: u.height,
            scroll_x: u.scroll_x,
            scroll_y: u.scroll_y,
            pixels_per_tick: u.pixels_per_tick,
            key_height: u.key_height,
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

    pub(super) fn bits_eq(&self, o: &Self) -> bool {
        self.width.to_bits() == o.width.to_bits()
            && self.height.to_bits() == o.height.to_bits()
            && self.scroll_x.to_bits() == o.scroll_x.to_bits()
            && self.scroll_y.to_bits() == o.scroll_y.to_bits()
            && self.pixels_per_tick.to_bits() == o.pixels_per_tick.to_bits()
            && self.key_height.to_bits() == o.key_height.to_bits()
            && self.keyboard_width.to_bits() == o.keyboard_width.to_bits()
            && self.tick_origin == o.tick_origin
            && self.orientation == o.orientation
            && self.mode == o.mode
            && self.key_count == o.key_count
            && self.key_offset == o.key_offset
            && self.row_count == o.row_count
            && self.layout_hash == o.layout_hash
    }

    /// 平移/缩放旧纹理只在这组布局身份不变时才线性成立；音高布局折叠、横竖切换
    /// 会改变行/轴的对应关系，必须重新渲染而不是硬套旧纹理。
    pub(super) fn transform_compatible(&self, o: &Self) -> bool {
        self.orientation == o.orientation
            && self.mode == o.mode
            && self.key_count == o.key_count
            && self.key_offset == o.key_offset
            && self.row_count == o.row_count
            && self.layout_hash == o.layout_hash
            && self.pixels_per_tick.is_finite()
            && o.pixels_per_tick.is_finite()
            && self.pixels_per_tick > 0.0
            && o.pixels_per_tick > 0.0
            && self.key_height.is_finite()
            && o.key_height.is_finite()
            && self.key_height > 0.0
            && o.key_height > 0.0
            && self.width.is_finite()
            && self.height.is_finite()
            && o.width.is_finite()
            && o.height.is_finite()
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct SceneKey {
    pub(super) view: ViewParams,
}

impl SceneKey {
    pub(super) fn new(u: &Uniforms) -> Self {
        Self {
            view: ViewParams::from_uniforms(u),
        }
    }

    pub(super) fn eq_bits(&self, o: &Self) -> bool {
        self.view.bits_eq(&o.view)
    }
}

fn view_content_insets(v: &ViewParams) -> ContentInsets {
    content_insets_parts(v.orientation, v.width, v.height, v.keyboard_width)
}

/// 计算旧纹理逻辑矩形到当前视口局部坐标的贴合变换。
///
/// `old_uv_max` 是旧纹理物理尺寸被设备上限裁剪后的有效 UV 范围。
pub(super) fn texture_placement(
    old: &ViewParams,
    new: &ViewParams,
    old_uv_max: (f32, f32),
) -> Option<TexturePlacement> {
    if !old.transform_compatible(new) {
        return None;
    }
    let (ax, bx, ay, by) = if old.orientation == 0 {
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
    /// 尺寸、滚动、原点）由 SceneKey 单独处理，不混入内容指纹。
    pub(crate) fn uniforms_content(&mut self, u: &Uniforms) {
        self.u32(u.mode);
        self.f32(u.min_border_width);
        self.u32(u.track_count);
        self.u32(u.sel_rect_count);
        self.u32(u.note_outline);
        self.f32(u.lane_height);
        self.f32(u.value_zoom);
        self.f32(u.value_scroll);
        self.u32(u.filter_key);
        self.u32(u.filter_track);
        self.u32(u.filter_velocity);
        self.u32(u.filter_gate_lo);
        self.u32(u.filter_gate_hi);
        self.u32(u.filter_flags);
        self.u32(u.exclude_mask);
        self.u32(u.dark_theme);
        self.f32(u.ghost_dx);
        self.f32(u.ghost_dy);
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

    pub(crate) fn finish(self) -> u64 {
        self.0
    }
}
