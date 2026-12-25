//! PR 渐进调度纯逻辑回归测试。

use super::placement::{TexturePlacement, ViewParams, texture_placement};
use super::*;
use yinhe_wgpu::Uniforms;

fn uniforms(
    orientation: u32,
    ppu: f32,
    scroll_x: f32,
    scroll_y: f32,
    key_height: f32,
    tick_origin: u32,
) -> Uniforms {
    Uniforms {
        width: 800.0,
        height: 600.0,
        scroll_x,
        scroll_y,
        pixels_per_tick: ppu,
        key_height,
        keyboard_width: 60.0,
        tick_origin,
        orientation,
        mode: 1,
        key_count: 128,
        key_offset: 0,
        row_count: 128,
        ..Default::default()
    }
}

fn placement(old: &Uniforms, new: &Uniforms) -> TexturePlacement {
    texture_placement(
        &ViewParams::from_uniforms(old),
        &ViewParams::from_uniforms(new),
        (1.0, 1.0),
    )
    .expect("compatible layout")
}

#[test]
fn identity_view_maps_texture_to_itself() {
    let u = uniforms(0, 0.1, 0.0, 120.0, 12.0, 0);
    let p = placement(&u, &u);
    assert!((p.min_x).abs() < 1e-4);
    assert!((p.min_y).abs() < 1e-4);
    assert!((p.size_x - 800.0).abs() < 1e-3);
    assert!((p.size_y - 600.0).abs() < 1e-3);
}

fn piece_bounds(p: &TexturePlacement) -> (f32, f32, f32, f32) {
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let pieces = p.pieces(rect);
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
    (min_x, max_x, min_y, max_y)
}

#[test]
fn horizontal_pan_shifts_texture_without_rescaling() {
    let old = uniforms(0, 0.1, 10.0, 120.0, 12.0, 0);
    let new = uniforms(0, 0.1, 60.0, 120.0, 12.0, 0);
    let p = placement(&old, &new);
    // 视口右移 50px：旧内容向左贴 50px。
    assert!((p.min_x + 50.0).abs() < 1e-3);
    assert!((p.min_y).abs() < 1e-3);
    assert!((p.size_x - 800.0).abs() < 1e-3);
    assert!((p.size_y - 600.0).abs() < 1e-3);
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let pieces = p.pieces(rect);
    // 只铺音乐内容区：左侧 60px 键盘列不参与，右侧缺失区按最后一列音乐内容 Clamp。
    let (min_x, max_x, min_y, max_y) = piece_bounds(&p);
    assert!((min_x - 60.0).abs() < 0.2, "min_x={min_x}");
    assert!((max_x - 800.0).abs() < 0.2);
    assert!((min_y - 0.0).abs() < 0.2);
    assert!((max_y - 600.0).abs() < 0.2);
    let right_clamp = pieces
        .iter()
        .find(|(d, uv)| d.max.x > 799.0 && uv.width().abs() < 1e-5)
        .expect("右侧应钳制到末列有效音乐像素");
    assert!((right_clamp.1.min.x - 1.0).abs() < 1e-4);
    for (_, uv) in &pieces {
        assert!(uv.min.x >= -1e-5 && uv.max.x <= 1.0 + 1e-5);
        assert!(uv.min.y >= -1e-5 && uv.max.y <= 1.0 + 1e-5);
    }
}

#[test]
fn pan_left_and_vertical_pan_extend_clamped_edges() {
    let old = uniforms(0, 0.1, 60.0, 120.0, 12.0, 0);
    let new = uniforms(0, 0.1, 10.0, 170.0, 12.0, 0);
    let p = placement(&old, &new);
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let pieces = p.pieces(rect);
    let left_clamp = pieces
        .iter()
        .find(|(d, uv)| d.min.x < 61.0 && uv.width().abs() < 1e-5)
        .expect("左侧空白进入音乐区时应钳制到首列有效音乐内容");
    assert!((left_clamp.1.min.x - 60.0 / 800.0).abs() < 1e-4);
    let bottom_clamp = pieces
        .iter()
        .find(|(d, uv)| d.max.y > 599.0 && uv.height().abs() < 1e-5)
        .expect("底部应钳制到末行有效音乐内容");
    assert!((bottom_clamp.1.min.y - 1.0).abs() < 1e-4);
    let (min_x, max_x, min_y, max_y) = piece_bounds(&p);
    assert!((min_x - 60.0).abs() < 0.2);
    assert!((max_x - 800.0).abs() < 0.2);
    assert!((min_y - 0.0).abs() < 0.2);
    assert!((max_y - 600.0).abs() < 0.2);
    for (_, uv) in &pieces {
        assert!(uv.min.x >= -1e-5 && uv.max.x <= 1.0 + 1e-5);
        assert!(uv.min.y >= -1e-5 && uv.max.y <= 1.0 + 1e-5);
    }
}

#[test]
fn pieces_clamp_within_uv_max_without_sampling_outside_capture() {
    let old = uniforms(0, 0.1, 10.0, 120.0, 12.0, 0);
    let new = uniforms(0, 0.1, 60.0, 120.0, 12.0, 0);
    let mut p = placement(&old, &new);
    p.uv_max_x = 0.75;
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let pieces = p.pieces(rect);
    assert!(!pieces.is_empty());
    for (_, uv) in &pieces {
        assert!(uv.min.x >= -1e-5 && uv.max.x <= 0.75 + 1e-5);
        assert!(uv.min.y >= -1e-5 && uv.max.y <= 1.0 + 1e-5);
    }
    let right_clamp = pieces
        .iter()
        .find(|(d, uv)| d.max.x > 799.0 && uv.width().abs() < 1e-5)
        .expect("右侧边缘钳制片段");
    assert!((right_clamp.1.min.x - 0.75).abs() < 1e-4);
}

#[test]
fn horizontal_zoom_scales_around_anchor_with_origin_switch() {
    // 模拟 split_time_scroll 切换整数原点：old 0.1ppu/scroll 0 → new 0.2ppu/scroll 100
    // 即新视口原点 tick=500、相对滚动 0，tick=0 的屏幕位置从 60 变到 -40。
    let old = uniforms(0, 0.1, 0.0, 0.0, 12.0, 0);
    let new = uniforms(0, 0.2, 0.0, 0.0, 12.0, 500);
    let p = placement(&old, &new);
    assert!((p.min_x - (-60.0 - 100.0)).abs() < 1e-2);
    assert!((p.size_x - 1600.0).abs() < 1e-2);
    // 新旧 y 映射均无偏移。
    assert!(p.min_y.abs() < 1e-3);
}

#[test]
fn vertical_axes_swap_roles() {
    let old = uniforms(1, 0.1, 20.0, 30.0, 12.0, 0);
    let new = uniforms(1, 0.2, 44.0, 30.0, 18.0, 100);
    let p = placement(&old, &new);
    // pitch x：old.x = row*12-20；new.x = row*18-44 = 1.5*old.x + 1.5*20 - 44
    assert!((p.min_x - (30.0 - 44.0)).abs() < 1e-3);
    assert!((p.size_x - 1200.0).abs() < 1e-3);
    // time y：old.y = tick*0.1 - 30；new.y = (tick-100)*0.2 - 30 = 2*old.y + 2*30 - 20 - 30
    assert!((p.min_y - (60.0 - 20.0 - 30.0)).abs() < 1.0);
    assert!((p.size_y - 1200.0).abs() < 1e-2);
}

#[test]
fn incompatible_layout_or_orientation_is_rejected() {
    let old = uniforms(0, 0.1, 0.0, 0.0, 12.0, 0);
    let mut vertical = old;
    vertical.orientation = 1;
    assert!(
        texture_placement(
            &ViewParams::from_uniforms(&old),
            &ViewParams::from_uniforms(&vertical),
            (1.0, 1.0)
        )
        .is_none()
    );
    let mut folded = old;
    folded.layout_hash ^= 1;
    assert!(
        texture_placement(
            &ViewParams::from_uniforms(&old),
            &ViewParams::from_uniforms(&folded),
            (1.0, 1.0)
        )
        .is_none()
    );
    let mut bad_ppu = old;
    bad_ppu.pixels_per_tick = 0.0;
    assert!(
        texture_placement(
            &ViewParams::from_uniforms(&old),
            &ViewParams::from_uniforms(&bad_ppu),
            (1.0, 1.0)
        )
        .is_none()
    );
}

#[test]
fn tick_window_overlap_cancels_only_when_old_job_left_screen() {
    let old = uniforms(0, 0.1, 0.0, 0.0, 12.0, 0);
    let mut moved = old;
    moved.scroll_x = 100.0;
    assert!(tick_spans_overlap(&old, &moved), "小幅平移仍应保留锚定任务");
    let mut far = old;
    far.scroll_x = 100_000.0; // 10 万 tick 之外，窗口无交集
    assert!(!tick_spans_overlap(&old, &far), "旧视口完全离开屏幕应取消");
    let mut vertical_old = uniforms(1, 0.1, 0.0, 0.0, 12.0, 0);
    vertical_old.height = 600.0;
    let mut vertical_new = vertical_old;
    vertical_new.scroll_y = 120.0;
    assert!(tick_spans_overlap(&vertical_old, &vertical_new));
    vertical_new.scroll_y = 1_000_000.0;
    assert!(!tick_spans_overlap(&vertical_old, &vertical_new));
}

#[test]
fn content_signature_changes_when_appearance_changes_but_not_on_pan() {
    let base = uniforms(0, 0.1, 0.0, 100.0, 12.0, 0);
    let mut a = ContentSignature::new();
    a.uniforms_content(&base);
    let mut b = ContentSignature::new();
    let mut panned = base;
    panned.scroll_x = 55.0;
    panned.scroll_y = 210.0;
    panned.pixels_per_tick = 0.25;
    panned.tick_origin = 777;
    b.uniforms_content(&panned);
    let base_hash = a.finish();
    assert_eq!(base_hash, b.finish(), "纯视口平移/缩放不改变内容指纹");

    let mut c = ContentSignature::new();
    let mut changed = base;
    changed.note_outline = 1 - base.note_outline;
    c.uniforms_content(&changed);
    let mut d = ContentSignature::new();
    d.uniforms_content(&base);
    assert_ne!(d.finish(), c.finish());
}

#[test]
fn signature_accumulates_extra_content_fields() {
    let mut a = ContentSignature::new();
    a.u64(7);
    a.f32_slice(&[1.0, 2.0, 3.0]);
    let mut b = ContentSignature::new();
    b.u64(7);
    b.f32_slice(&[1.0, 2.0, 4.0]);
    assert_ne!(a.finish(), b.finish());
}

#[test]
fn view_compatibility_ignores_window_size_but_keeps_layout_identity() {
    let old = uniforms(0, 0.1, 0.0, 0.0, 12.0, 0);
    let mut resized = old;
    resized.width = 1024.0;
    resized.height = 700.0;
    assert!(view_transform_compatible(&old, &resized));
    let mut swapped = old;
    swapped.orientation = 1;
    assert!(!view_transform_compatible(&old, &swapped));
}
