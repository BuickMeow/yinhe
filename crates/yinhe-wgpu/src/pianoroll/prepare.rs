use crate::vertex::{MAX_SEL_RECTS, MAX_TRACKS, SelectionUniform, Uniforms};
use yinhe_types::PianoRollView;

/// Render job data: uniforms built on CPU, sent to GPU for upload.
/// Note layers are NOT included - the GPU compute cull path handles notes,
/// and ghost notes are built separately by the caller.
pub struct PianorollRenderJob {
    pub width: u32,
    pub height: u32,
    pub uniforms: Uniforms,
    /// Track colors as `Vec<[f32; 4]>` (RGBA per track).
    /// The GPU storage buffer is allocated dynamically to this length.
    pub track_colors: Vec<[f32; 4]>,
    pub selection: SelectionUniform,
    /// 选中高亮排除表（空 = 禁用；mask 由 `uniforms.exclude_mask` 传入）。
    pub exclude_table: Vec<[u32; 2]>,
    pub build_time: std::time::Duration,
}

/// 把 `Selection` 的矩形转换成 GPU uniform（最多 `MAX_SEL_RECTS` 条）。
pub fn build_selection_uniform(selected: &yinhe_core::Selection) -> SelectionUniform {
    let mut sel_uniform = SelectionUniform {
        rects: [[0; 4]; MAX_SEL_RECTS * 2],
    };
    for (i, rect) in selected.rects.iter().enumerate().take(MAX_SEL_RECTS) {
        let (tick_start, tick_end, key_lo, key_hi, track_lo, track_hi) = *rect;
        // 选区键限制（音阶隐藏键/框选固化键集）编码成「有效键范围 + 音级掩码」：
        // shader 只读矩形 + 掩码即可与 CPU 判定一致。b.z = 12 位音级掩码（0xFFF = 全）。
        let (eff_lo, eff_hi, pc_mask) = match selected.rect_allowed_keys(i) {
            None => (key_lo, key_hi, 0x0FFF_u32),
            Some(keys) => {
                let mut lo = 255u8;
                let mut hi = 0u8;
                let mut mask = 0u32;
                let mut any = false;
                for key in key_lo..=key_hi {
                    if keys.contains(key) {
                        any = true;
                        lo = lo.min(key);
                        hi = hi.max(key);
                        mask |= 1u32 << (key % 12);
                    }
                }
                if any {
                    (lo, hi, mask)
                } else {
                    (key_lo, key_hi, 0)
                }
            }
        };
        sel_uniform.rects[i * 2] = [tick_start, tick_end, eff_lo as u32, eff_hi as u32];
        sel_uniform.rects[i * 2 + 1] = [track_lo as u32, track_hi as u32, pc_mask, 0];
    }
    sel_uniform
}

/// 把 `SelectionFilter` 写进 `Uniforms`（PR 与 AM 力度条共用同一套判定）。
pub fn fill_selection_filter(uniforms: &mut Uniforms, f: &yinhe_core::SelectionFilter) {
    uniforms.filter_key = f.key.map_or(0, |(lo, hi)| lo as u32 | ((hi as u32) << 8));
    uniforms.filter_track = f
        .track
        .map_or(0, |(lo, hi)| lo as u32 | ((hi as u32) << 16));
    uniforms.filter_velocity = f
        .velocity
        .map_or(0, |(lo, hi)| lo as u32 | ((hi as u32) << 8));
    uniforms.filter_gate_lo = f.gate.map_or(0, |(lo, _)| lo);
    uniforms.filter_gate_hi = f.gate.map_or(0, |(_, hi)| hi);
    uniforms.filter_flags = {
        let mut flags = 0u32;
        if f.key.is_some() {
            flags |= 1;
        }
        if f.track.is_some() {
            flags |= 2;
        }
        if f.velocity.is_some() {
            flags |= 4;
        }
        if f.gate.is_some() {
            flags |= 8;
        }
        if f.invert {
            flags |= 16;
        }
        flags
    };
}

/// Build a `PianorollRenderJob` containing uniforms.
///
/// This does the CPU-heavy work (building instances via rayon) without
/// touching any GPU resources. The result can be sent to a render thread
/// for async upload + draw + submit. Ghost notes are NOT included —
/// they are a transient overlay built and uploaded separately.
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub fn build_render_job(
    width: u32,
    height: u32,
    view: &PianoRollView,
    selected: &yinhe_core::Selection,
    track_colors: &[[f32; 4]],
    min_border_width: f32,
    note_outline: bool,
    velocity_fill_mode: u32,
) -> PianorollRenderJob {
    let t = std::time::Instant::now();

    let w = width as f32;
    let h = height as f32;
    let kb_w = view.keyboard_width();
    let kh = view.key_height;
    let ppu = view.base.pixels_per_tick;
    let vertical = view.is_vertical();
    let (tick_origin, rel_time_scroll) = yinhe_types::split_time_scroll(
        if vertical {
            view.base.scroll_y
        } else {
            view.base.scroll_x
        },
        ppu,
    );
    // 时间滚动用视口相对像素；副轴滚动仍是小范围像素值。
    let scroll_x = if vertical {
        view.base.scroll_x as f32
    } else {
        rel_time_scroll
    };
    let scroll_y = if vertical {
        rel_time_scroll
    } else {
        view.base.scroll_y as f32
    };

    // Build track colors — dynamic Vec, no fixed 1MB allocation.
    let track_count = track_colors.len().min(MAX_TRACKS) as u32;
    let tc_colors: Vec<[f32; 4]> = track_colors.iter().take(MAX_TRACKS).copied().collect();

    // Build selection rects uniform
    let sel_rect_count = selected.rects.len().min(MAX_SEL_RECTS) as u32;
    let sel_uniform = build_selection_uniform(selected);

    let mut uniforms = Uniforms {
        width: w,
        height: h,
        scroll_x,
        scroll_y,
        pixels_per_tick: ppu as f32,
        key_height: kh,
        keyboard_width: kb_w,
        mode: 1, // PR notes: tick→pixel + compute rounding in shader
        min_border_width,
        track_count,
        sel_rect_count,
        note_outline: if note_outline { 1 } else { 0 },
        tick_origin,
        lane_height: 0.0,  // PR unused (shader uses key_height)
        value_zoom: 0.0,   // PR unused (automation panel only)
        value_scroll: 0.0, // PR unused (automation panel only)
        orientation: u32::from(view.is_vertical()),
        // 排除表掩码由调用方（egui）按上传的排除表设置；默认禁用。
        exclude_mask: 0,
        // 力度淡化/选中高对比方向：随当前主题暗亮翻转（GPU 主题全局同步）。
        dark_theme: u32::from(yinhe_theme::current_gpu_theme().dark_mode),
        // 音高范围与统一布局表（PR）：GPU 只查表，不再计算折叠公式。
        key_count: view.layout.count as u32,
        key_offset: view.layout.start as u32,
        // 力度显示方式：0=底部向上，1=从左向右，2=深浅颜色。
        velocity_fill_mode,
        // ghost 动画偏移由移动端渲染前写入（build_render_job 默认 0）。
        ..Default::default()
    };
    uniforms.set_pitch_layout(&view.layout);
    fill_selection_filter(&mut uniforms, &selected.filter);

    // Grid lines 已迁移到 egui（widgets::grid_lines），wgpu 只负责 notes 层。

    let build_time = t.elapsed();

    PianorollRenderJob {
        width,
        height,
        uniforms,
        track_colors: tc_colors,
        selection: sel_uniform,
        exclude_table: Vec::new(),
        build_time,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 选区键限制编码为「有效键范围 + 12 位音级掩码」，隐藏键不被 GPU 高亮。
    #[test]
    fn selection_uniform_encodes_hidden_key_mask() {
        let layout = yinhe_types::PitchLayout::new(
            128,
            yinhe_types::WorkingScale::C_MAJOR,
            yinhe_types::ScaleViewMode::Scale,
        );
        let keys = layout.editable_keys();
        let mut sel = yinhe_core::Selection::default();
        sel.set_editable_keys(Some(keys));
        sel.add_rect_track_keys(0, 100, 60, 62, 0, 0, Some(keys));
        let uniform = build_selection_uniform(&sel);
        let a = uniform.rects[0];
        let b = uniform.rects[1];
        assert_eq!((a[2], a[3]), (60, 62));
        let mask = b[2];
        assert!(mask & (1 << 0) != 0, "C 在掩码内");
        assert!(mask & (1 << 2) != 0, "D 在掩码内");
        assert!(mask & (1 << 1) == 0, "C# 被掩码排除");
    }
}
