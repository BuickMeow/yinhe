use yinhe_types::MAX_KEY;

use super::EditState;

impl EditState {
    /// 音轨结构变化后重映射所有 `(track_idx, target)` 键
    pub fn remap_am_track_keys(&mut self, remap: impl Fn(u16) -> Option<u16> + Copy) {
        let remap_entry =
            |(t, target): (u16, yinhe_types::AutomationTarget)| remap(t).map(|nt| (nt, target));
        self.arr_am_ms = std::mem::take(&mut self.arr_am_ms)
            .into_iter()
            .filter_map(|(k, v)| remap_entry(k).map(|nk| (nk, v)))
            .collect();
        self.arr_am_views = std::mem::take(&mut self.arr_am_views)
            .into_iter()
            .filter_map(|(k, v)| remap_entry(k).map(|nk| (nk, v)))
            .collect();
        self.arr_am_selected = std::mem::take(&mut self.arr_am_selected)
            .into_iter()
            .filter_map(remap_entry)
            .collect();
    }

    /// 音符选框整体 tick 平移
    pub fn offset_sel_ticks(&mut self, dt: i64) {
        self.selected.offset_ticks(dt);
        self.offset_view_rects_ticks(dt);
    }

    /// 只平移视图选框（`sel_rect` / `arr_sel_rect` / `chan_ar_sel`），
    /// 不动 `selected` 成员矩形。用于 duplicate 这类内部已平移成员的操作。
    pub fn offset_view_rects_ticks(&mut self, dt: i64) {
        for r in &mut self.sel_rect.rects {
            r.0 += dt as f64;
            r.1 += dt as f64;
        }
        for r in &mut self.arr_sel_rect {
            r.0 += dt as f64;
            r.1 += dt as f64;
        }
        for r in &mut self.chan_ar_sel {
            r.t_start += dt as f64;
            r.t_end += dt as f64;
        }
    }

    /// 音符选框整体 key 平移，同步更新 auto_vertical 标记
    pub fn offset_sel_keys(&mut self, dk: i32) {
        self.selected.offset(0, dk);
        let still_vertical: Vec<bool> = self
            .sel_rect
            .rects
            .iter()
            .zip(&self.sel_rect.auto_vertical)
            .map(|(r, &auto)| {
                let kl = (r.2 as i32 + dk).clamp(0, MAX_KEY as i32) as u8;
                let kh = (r.3 as i32 + dk).clamp(0, MAX_KEY as i32) as u8;
                auto && kl == 0 && kh == MAX_KEY
            })
            .collect();
        for r in &mut self.sel_rect.rects {
            r.2 = (r.2 as i32 + dk).clamp(0, MAX_KEY as i32) as u8;
            r.3 = (r.3 as i32 + dk).clamp(0, MAX_KEY as i32) as u8;
        }
        self.sel_rect.auto_vertical = still_vertical;
    }

    /// 音符选框 tick 终点统一平移（gate 加减用，起点不动）
    pub fn offset_sel_te(&mut self, dt: i64) {
        for r in &mut self.sel_rect.rects {
            r.1 = (r.1 + dt as f64).max(r.0 + 1.0);
        }
        for r in &mut self.arr_sel_rect {
            r.1 = (r.1 + dt as f64).max(r.0 + 1.0);
        }
        for r in &mut self.chan_ar_sel {
            r.t_end = (r.t_end + dt as f64).max(r.t_start + 1.0);
        }
        for r in &mut self.selected.rects {
            let new_te = (r.1 as i64 + dt).max(r.0 as i64 + 1) as u32;
            r.1 = new_te;
        }
    }

    /// 音符选框 tick 范围相对 t0 等比缩放
    pub fn scale_sel_ticks(&mut self, t0: u64, factor: f64) {
        let t0 = t0 as f64;
        let scale_f = |a: f64, b: f64| -> (f64, f64) {
            crate::document::note_edit::scale_selection_tick_pair(t0, factor, a, b)
        };
        for r in &mut self.selected.rects {
            let (nts, nte) = scale_f(f64::from(r.0), f64::from(r.1));
            r.0 = nts as u32;
            r.1 = nte as u32;
        }
        if let Some((ts, te, kl, kh, tl, th)) = self.selected.member_scan_rect() {
            let (nts, nte) = scale_f(f64::from(ts), f64::from(te));
            self.selected
                .set_member_scan_rect(Some((nts as u32, nte as u32, kl, kh, tl, th)));
        }
        for r in &mut self.sel_rect.rects {
            let (nts, nte) = scale_f(r.0, r.1);
            r.0 = nts;
            r.1 = nte;
        }
        for r in &mut self.arr_sel_rect {
            let (nts, nte) = scale_f(r.0, r.1);
            r.0 = nts;
            r.1 = nte;
        }
        for r in &mut self.chan_ar_sel {
            let (nts, nte) = scale_f(r.t_start, r.t_end);
            r.t_start = nts;
            r.t_end = nte;
        }
    }

    /// AM 选框 tick 范围平移
    pub fn offset_anchor_ticks(&mut self, panel_idx: usize, dt: i64) {
        if let Some(panel) = self.controller_panels.get_mut(panel_idx) {
            for r in &mut panel.anchor_sel_rects {
                r.tick_start += dt as f64;
                r.tick_end += dt as f64;
            }
        }
    }

    /// AM 选框 value 范围平移
    pub fn offset_anchor_values(&mut self, panel_idx: usize, dv: f32) {
        if let Some(panel) = self.controller_panels.get_mut(panel_idx) {
            for r in &mut panel.anchor_sel_rects {
                if let Some((lo, hi)) = &mut r.value_range {
                    *lo += dv;
                    *hi += dv;
                }
            }
        }
    }

    /// AM 选框 tick 范围相对 t0 等比缩放
    pub fn scale_anchor_ticks(&mut self, panel_idx: usize, t0: f64, factor: f64) {
        if let Some(panel) = self.controller_panels.get_mut(panel_idx) {
            for r in &mut panel.anchor_sel_rects {
                let ts = r.tick_start.min(r.tick_end);
                let te = r.tick_start.max(r.tick_end);
                let nts = (t0 + (ts - t0) * factor).round();
                let nte = (t0 + (te - t0) * factor).round().max(nts + 1.0);
                r.tick_start = nts;
                r.tick_end = nte;
            }
        }
    }

    /// 自由变换提交后同步选中集合与 PR 选框的时间/音高范围。
    /// `time = (anchor_tick, factor)`，`pitch = (anchor_key, factor)`。
    pub fn transform_sel_bounds(&mut self, time: Option<(f64, f64)>, pitch: Option<(f32, f32)>) {
        use crate::document::note_edit::map_transform_rect;
        for r in &mut self.selected.rects {
            let mapped =
                map_transform_rect((f64::from(r.0), f64::from(r.1), r.2, r.3), time, pitch);
            r.0 = mapped.0 as u32;
            r.1 = mapped.1 as u32;
            r.2 = mapped.2;
            r.3 = mapped.3;
        }
        if let Some((ts, te, kl, kh, tl, th)) = self.selected.member_scan_rect() {
            let mapped = map_transform_rect((f64::from(ts), f64::from(te), kl, kh), time, pitch);
            self.selected.set_member_scan_rect(Some((
                mapped.0 as u32,
                mapped.1 as u32,
                mapped.2,
                mapped.3,
                tl,
                th,
            )));
        }
        for r in &mut self.sel_rect.rects {
            *r = map_transform_rect(*r, time, pitch);
        }
    }
}
