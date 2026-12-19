//! PR 音符音名标签图集：用 egui 字体栈把 256 个 MIDI key 的名称栅格化为
//! 一张 R8 覆盖率纹理，并记录每个 key 的墨迹尺寸（em）与 UV。
//!
//! 只在横向 PR 原始层（没有 LOD 摘要）需要时构建；图集缓存在 egui 临时数据里，
//! 按 DPR 命中；上传到 `InstanceRenderer` 后由音符顶点/片元着色器采样。

use std::sync::Arc;

use eframe::egui;
use egui::Color32;
use yinhe_wgpu::{NOTE_LABEL_ATLAS_KEYS, NOTE_LABEL_METRIC_VECS, NoteLabelAtlas};

/// 栅格化参考字号（逻辑点）：与着色器最大标签字号 14 逻辑 px 对齐
/// （1:1 清晰；8~13px 时只缩小 1.1~1.75 倍，双线性采样不糊）。
/// 度量按 `px / (字号 * ppp)` 归一化成 em。
const REF_FONT_LOGICAL: f32 = 14.0;
const ATLAS_COLS: usize = 16;
const ATLAS_ROWS: usize = 16;
/// 图集单元内四周留透明边，避免线性采样时相邻标签串色。
const CELL_PAD_PX: usize = 2;

#[derive(Clone)]
struct CachedAtlas {
    ppp_bits: u32,
    atlas: Arc<NoteLabelAtlas>,
}

struct GlyphCopy {
    dx: i32,
    dy: i32,
    w: usize,
    h: usize,
    sx: usize,
    sy: usize,
}

struct LabelLayout {
    glyphs: Vec<GlyphCopy>,
    min_x: i32,
    min_y: i32,
    width: usize,
    height: usize,
}

/// 确保渲染器持有当前 DPR 的音名图集，并返回当前图集供异步渲染线程按需上传。
/// 同一 DPR 下复用缓存的 `Arc`，渲染线程可按指针去重，不重复上传纹理。
pub(crate) fn ensure_atlas(
    ctx: &egui::Context,
    renderer: &mut yinhe_wgpu::InstanceRenderer,
) -> Option<Arc<NoteLabelAtlas>> {
    let ppp = ctx.pixels_per_point();
    let ppp_bits = ppp.to_bits();
    let uploaded_id = egui::Id::unique("yinhe_note_label_atlas_uploaded_ppp");
    let cache_id = egui::Id::unique("yinhe_note_label_atlas_cache");
    let cached = ctx.data(|d| d.get_temp::<CachedAtlas>(cache_id));
    if renderer.has_note_label_atlas()
        && ctx.data(|d| d.get_temp::<u32>(uploaded_id)) == Some(ppp_bits)
    {
        return cached.filter(|c| c.ppp_bits == ppp_bits).map(|c| c.atlas);
    }
    let atlas = match cached {
        Some(c) if c.ppp_bits == ppp_bits => c.atlas,
        _ => {
            let atlas = Arc::new(build_atlas(ctx, ppp));
            ctx.data_mut(|d| {
                d.insert_temp(
                    cache_id,
                    CachedAtlas {
                        ppp_bits,
                        atlas: atlas.clone(),
                    },
                )
            });
            atlas
        }
    };
    if renderer.upload_note_label_atlas(&atlas) {
        ctx.data_mut(|d| d.insert_temp(uploaded_id, ppp_bits));
        Some(atlas)
    } else {
        None
    }
}

fn build_atlas(ctx: &egui::Context, ppp: f32) -> NoteLabelAtlas {
    let font_id = egui::FontId::proportional(REF_FONT_LOGICAL);
    let labels: Vec<String> = (0..NOTE_LABEL_ATLAS_KEYS as u16)
        .map(|key| yinhe_types::key_name(key as u8))
        .collect();

    let (layouts, font_image) = ctx.fonts_mut(|fonts| {
        let galleys: Vec<_> = labels
            .iter()
            .map(|label| fonts.layout_no_wrap(label.clone(), font_id.clone(), Color32::WHITE))
            .collect();
        let image = fonts.image();
        let layouts: Vec<LabelLayout> = galleys
            .iter()
            .map(|galley| {
                let mut glyphs = Vec::new();
                for row in &galley.rows {
                    for glyph in &row.glyphs {
                        let uv = glyph.uv_rect;
                        if uv.is_nothing() {
                            continue;
                        }
                        let w = (uv.max[0] - uv.min[0]) as usize;
                        let h = (uv.max[1] - uv.min[1]) as usize;
                        if w == 0 || h == 0 || w > 1024 || h > 1024 {
                            continue;
                        }
                        let x = (row.pos.x + glyph.pos.x + uv.offset.x) * ppp;
                        let y = (row.pos.y + glyph.pos.y + uv.offset.y) * ppp;
                        glyphs.push(GlyphCopy {
                            dx: x.round() as i32,
                            dy: y.round() as i32,
                            w,
                            h,
                            sx: uv.min[0] as usize,
                            sy: uv.min[1] as usize,
                        });
                    }
                }
                let min_x = glyphs.iter().map(|g| g.dx).min().unwrap_or(0);
                let min_y = glyphs.iter().map(|g| g.dy).min().unwrap_or(0);
                let max_x = glyphs
                    .iter()
                    .map(|g| g.dx + g.w as i32)
                    .max()
                    .unwrap_or(min_x);
                let max_y = glyphs
                    .iter()
                    .map(|g| g.dy + g.h as i32)
                    .max()
                    .unwrap_or(min_y);
                LabelLayout {
                    glyphs,
                    min_x,
                    min_y,
                    width: (max_x - min_x).max(0) as usize,
                    height: (max_y - min_y).max(0) as usize,
                }
            })
            .collect();
        (layouts, image)
    });

    let max_w = layouts.iter().map(|l| l.width).max().unwrap_or(0);
    let max_h = layouts.iter().map(|l| l.height).max().unwrap_or(0);
    if max_w == 0 || max_h == 0 || font_image.resolution() == [0, 0] {
        return NoteLabelAtlas::default();
    }
    let cell_w = max_w + CELL_PAD_PX * 2;
    let cell_h = max_h + CELL_PAD_PX * 2;
    let atlas_w = cell_w * ATLAS_COLS;
    let atlas_h = cell_h * ATLAS_ROWS;
    let mut coverage = vec![0u8; atlas_w * atlas_h];
    let mut metrics = vec![[0.0f32; 4]; NOTE_LABEL_METRIC_VECS];
    let px_em = REF_FONT_LOGICAL * ppp;
    let img_w = font_image.resolution()[0];
    let img_h = font_image.resolution()[1];
    let inv_w = 1.0 / atlas_w as f32;
    let inv_h = 1.0 / atlas_h as f32;

    for (key, layout) in layouts.iter().enumerate() {
        if layout.width == 0 || layout.height == 0 {
            continue;
        }
        let col = key % ATLAS_COLS;
        let row = key / ATLAS_COLS;
        let ink_x0 = col * cell_w + CELL_PAD_PX;
        let ink_y0 = row * cell_h + CELL_PAD_PX + (max_h - layout.height) / 2;
        for glyph in &layout.glyphs {
            let dst_x0 = ink_x0 + (glyph.dx - layout.min_x) as usize;
            let dst_y0 = ink_y0 + (glyph.dy - layout.min_y) as usize;
            for gy in 0..glyph.h {
                let sy = glyph.sy + gy;
                if sy >= img_h {
                    break;
                }
                let dy = dst_y0 + gy;
                if dy >= atlas_h {
                    break;
                }
                for gx in 0..glyph.w {
                    let sx = glyph.sx + gx;
                    if sx >= img_w {
                        break;
                    }
                    let dx = dst_x0 + gx;
                    if dx >= atlas_w {
                        break;
                    }
                    let alpha = font_image[(sx, sy)].a();
                    if alpha > 0 {
                        let dst = &mut coverage[dy * atlas_w + dx];
                        *dst = (*dst).max(alpha);
                    }
                }
            }
        }
        let width_em = layout.width as f32 / px_em;
        let height_em = layout.height as f32 / px_em;
        metrics[key * 2] = [
            width_em,
            height_em,
            ink_x0 as f32 * inv_w,
            ink_y0 as f32 * inv_h,
        ];
        metrics[key * 2 + 1] = [
            (ink_x0 + layout.width) as f32 * inv_w,
            (ink_y0 + layout.height) as f32 * inv_h,
            0.0,
            0.0,
        ];
    }

    NoteLabelAtlas {
        width: atlas_w as u32,
        height: atlas_h as u32,
        coverage,
        metrics,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atlas_builds_valid_metrics_with_trimmed_ink() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, crate::fonts::WEIGHT_MEDIUM, "zh-CN");
        let atlas = build_atlas(&ctx, 1.0);
        assert!(atlas.is_valid(), "图集尺寸/像素/度量长度必须合法");
        let c4 = atlas.metrics[60 * 2];
        let cs4 = atlas.metrics[61 * 2];
        assert!(c4[0] > 0.2 && c4[0] < 5.0, "C4 em 宽异常: {c4:?}");
        assert!(c4[1] > 0.2 && c4[1] < 2.0, "C4 em 高异常: {c4:?}");
        assert!(cs4[0] > c4[0], "C#4 应比 C4 宽: C4={c4:?} C#4={cs4:?}");
        let nonzero = atlas.coverage.iter().filter(|&&p| p > 0).count();
        assert!(nonzero > 1000, "图集应有可见字形像素，实际 {nonzero}");
    }
}
