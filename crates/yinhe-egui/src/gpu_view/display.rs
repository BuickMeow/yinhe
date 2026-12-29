//! 循环画布的最终合成：横/纵双轴接缝拆分与覆盖区外 Clamp。

use eframe::egui;

use super::placement::ContentInsets;
use crate::render_context::RenderContext;

/// 单纹理循环覆盖区合成：把当前视口有效内容区映射到已有纹理的循环列。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HorizontalDisplay {
    pub(crate) texture_w: u32,
    pub(crate) texture_h: u32,
    pub(crate) view_w: f32,
    pub(crate) view_h: f32,
    pub(crate) insets: ContentInsets,
    pub(crate) old_anchor_o: f64,
    pub(crate) old_kb_phys: i64,
    pub(crate) covered_c0: i64,
    pub(crate) covered_len: i64,
    pub(crate) ratio: f64,
    pub(crate) cur_o: f64,
    pub(crate) cur_sx: f64,
    pub(crate) old_sy: f64,
    pub(crate) anchor_scroll_y: f32,
    pub(crate) cur_scroll_y: f32,
    pub(crate) covered_r0: i64,
    pub(crate) covered_r_len: i64,
}

impl HorizontalDisplay {
    /// 当前合成在内容区左右两侧的钳制像素宽度与占比（物理像素）。
    pub(crate) fn clamp_metrics(&self) -> (f32, f32, f32) {
        if self.texture_w == 0
            || self.view_w <= 0.0
            || self.view_h <= 0.0
            || self.cur_sx <= 0.0
            || self.ratio <= 0.0
            || self.covered_len <= 0
            || !self.cur_o.is_finite()
            || !self.old_anchor_o.is_finite()
        {
            return (0.0, 0.0, 0.0);
        }
        let m_cur = (f64::from(self.view_w - self.insets.left - self.insets.right)) * self.cur_sx;
        if m_cur <= 0.0 {
            return (0.0, 0.0, 0.0);
        }
        let c0 = self.covered_c0 as f64;
        let c1 = c0 + self.covered_len as f64;
        let p_at = |c: f64| (c + self.old_anchor_o) / self.ratio - self.cur_o;
        let valid_p0 = p_at(c0).clamp(0.0, m_cur);
        let valid_p1 = p_at(c1).clamp(0.0, m_cur);
        let left = valid_p0;
        let right = (m_cur - valid_p1).max(0.0);
        let ratio = ((left + right) / m_cur) as f32;
        (left as f32, right as f32, ratio)
    }

    /// 生成最终合成片段（逻辑目标矩形 + 归一化 UV 矩形），保证只覆盖有效音乐内容区。
    ///
    /// 横向与纵向都按环寻址：规范列 `(c + K) mod P`、规范行 `r mod H`；
    /// 任一轴在物理纹理接缝处拆分片段，覆盖区外按最近有效列/行 Clamp。
    pub(crate) fn pieces(&self, content_rect: egui::Rect) -> Vec<(egui::Rect, egui::Rect)> {
        let mut out = Vec::new();
        if self.texture_w == 0
            || self.texture_h == 0
            || self.view_w <= 0.0
            || self.view_h <= 0.0
            || self.cur_sx <= 0.0
            || self.old_sy <= 0.0
            || self.ratio <= 0.0
            || self.covered_len <= 0
            || self.covered_r_len <= 0
            || !self.cur_o.is_finite()
            || !self.old_anchor_o.is_finite()
            || content_rect.width() <= 0.0
            || content_rect.height() <= 0.0
        {
            return out;
        }
        let ins = self.insets;
        if ins.top > 1e-3 || ins.bottom > 1e-3 {
            return out;
        }
        let p_tex = f64::from(self.texture_w);
        let h_tex = f64::from(self.texture_h);
        let cur_o = self.cur_o;
        let ratio = self.ratio;
        let anchor = self.old_anchor_o;
        let c0 = self.covered_c0 as f64;
        let c1 = c0 + self.covered_len as f64;
        let m_cur = (f64::from(self.view_w - self.insets.left - self.insets.right)) * self.cur_sx;
        if m_cur <= 0.0 {
            return out;
        }
        let c_at = |p: f64| ratio * (p + cur_o) - anchor;
        let p_at = |c: f64| (c + anchor) / ratio - cur_o;
        let valid_p0 = p_at(c0).clamp(0.0, m_cur);
        let valid_p1 = p_at(c1).clamp(0.0, m_cur);
        let x_frac = |p: f64| -> f32 {
            let logical = f64::from(self.insets.left) + p / self.cur_sx;
            (logical / f64::from(self.view_w)) as f32
        };
        let y_frac = |q: f64| -> f32 {
            let cur_sy = h_tex / f64::from(self.view_h);
            let logical = f64::from(self.insets.top) + q / cur_sy;
            (logical / f64::from(self.view_h)) as f32
        };
        // X 方向物理内容坐标片段 -> UV u。
        let mut x_segs: Vec<(f64, f64, f32, f32)> = Vec::new();
        let clamp_u = |canonical_pixel: i64| -> f32 {
            let x = ((canonical_pixel + self.old_kb_phys).rem_euclid(self.texture_w as i64)) as f64;
            ((x + 0.5) / p_tex) as f32
        };
        if valid_p0 > 0.0 {
            let u = clamp_u(self.covered_c0);
            x_segs.push((0.0, valid_p0, u, u));
        }
        if valid_p1 < m_cur {
            let u = clamp_u(self.covered_c0 + self.covered_len - 1);
            x_segs.push((valid_p1, m_cur, u, u));
        }
        if valid_p1 > valid_p0 + 1e-9 {
            let kf = self.old_kb_phys as f64;
            let mut p = valid_p0;
            let mut x_raw = c_at(p) + kf;
            let end_x = c_at(valid_p1) + kf;
            let mut guard = 0;
            while p < valid_p1 - 1e-9 && guard < 8 {
                guard += 1;
                let q = x_raw.rem_euclid(p_tex);
                let remaining_x = end_x - x_raw;
                let take_x = remaining_x.min(p_tex - q).max(0.0);
                if take_x <= 1e-9 {
                    break;
                }
                let p_end = (p + take_x / ratio).min(valid_p1);
                if p_end <= p + 1e-9 {
                    break;
                }
                x_segs.push((
                    p,
                    p_end,
                    (q / p_tex) as f32,
                    ((q + take_x) / p_tex).clamp(0.0, 1.0) as f32,
                ));
                let advanced_px = (p_end - p) * ratio;
                p = p_end;
                x_raw += advanced_px;
            }
        }
        if x_segs.is_empty() {
            let u = clamp_u(self.covered_c0);
            x_segs.push((0.0, m_cur, u, u));
        }
        // Y 方向：当前屏幕物理行 q -> 规范 r = q + d，物理行 = r mod H。
        let d = self.old_sy * f64::from(self.cur_scroll_y - self.anchor_scroll_y);
        let r0 = self.covered_r0 as f64;
        let r1 = r0 + self.covered_r_len as f64;
        let valid_q0 = (r0 - d).clamp(0.0, h_tex);
        let valid_q1 = (r1 - d).clamp(0.0, h_tex);
        let clamp_v = |canonical_row: i64| -> f32 {
            let row = canonical_row.rem_euclid(self.texture_h as i64) as f64;
            ((row + 0.5) / h_tex) as f32
        };
        let mut y_segs: Vec<(f64, f64, f32, f32)> = Vec::new();
        if valid_q0 > 0.0 {
            let v = clamp_v(self.covered_r0);
            y_segs.push((0.0, valid_q0, v, v));
        }
        if valid_q1 < h_tex {
            let v = clamp_v(self.covered_r0 + self.covered_r_len - 1);
            y_segs.push((valid_q1, h_tex, v, v));
        }
        if valid_q1 > valid_q0 + 1e-9 {
            let phys_start = r0.rem_euclid(h_tex);
            let mut q = valid_q0;
            let mut guard = 0;
            while q < valid_q1 - 1e-9 && guard < 8 {
                guard += 1;
                let raw = (phys_start + (q + d - r0)).rem_euclid(h_tex);
                let raw = if raw >= h_tex - 1e-9 { 0.0 } else { raw };
                let remaining = valid_q1 - q;
                let take = remaining.min((h_tex - raw).max(1e-9));
                if take <= 1e-9 {
                    break;
                }
                let q_end = (q + take).min(valid_q1);
                if q_end <= q + 1e-9 {
                    break;
                }
                y_segs.push((
                    q,
                    q_end,
                    (raw / h_tex) as f32,
                    ((raw + take) / h_tex).clamp(0.0, 1.0) as f32,
                ));
                q = q_end;
            }
        }
        if y_segs.is_empty() {
            let v = clamp_v(self.covered_r0);
            y_segs.push((0.0, h_tex, v, v));
        }
        for &(px0, px1, u0, u1) in &x_segs {
            if px1 <= px0 + 1e-9 {
                continue;
            }
            let x0 = content_rect.min.x + x_frac(px0) * content_rect.width();
            let x1 = content_rect.min.x + x_frac(px1) * content_rect.width();
            if x1 <= x0 {
                continue;
            }
            for &(q0, q1, v0, v1) in &y_segs {
                if q1 <= q0 + 1e-9 {
                    continue;
                }
                let y0 = content_rect.min.y + y_frac(q0) * content_rect.height();
                let y1 = content_rect.min.y + y_frac(q1) * content_rect.height();
                if y1 <= y0 {
                    continue;
                }
                let dest = egui::Rect::from_min_max(egui::pos2(x0, y0), egui::pos2(x1, y1));
                let uv = egui::Rect::from_min_max(egui::pos2(u0, v0), egui::pos2(u1, v1));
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
        for (dest, uv) in self.pieces(content_rect) {
            render_ctx.paint_front_placed(painter, content_rect, dest, uv);
        }
    }
}
