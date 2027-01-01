//! 音符 shader 的像素级回归：力度填充高度必须真的改变画出来的像素，
//! 而不只是 shader 能编译。无 GPU 环境自动跳过。

use crate::InstanceRenderer;
use crate::NoteLabelAtlas;
use crate::cull::tests::headless_device;
use crate::vertex::{MAX_SEL_RECTS, NoteInstance, SelectionUniform, Uniforms};
use wgpu::*;

fn read_rgba(
    device: &Device,
    queue: &Queue,
    texture: &Texture,
    width: u32,
    height: u32,
) -> Vec<[u8; 4]> {
    let bytes_per_row = width * 4;
    let aligned_row = bytes_per_row.div_ceil(256) * 256;
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("velocity_fill_readback"),
        size: (aligned_row * height) as u64,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        TexelCopyBufferInfo {
            buffer: &buffer,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(aligned_row),
                rows_per_image: Some(height),
            },
        },
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([enc.finish()]);

    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done2 = done.clone();
    buffer.slice(..).map_async(MapMode::Read, move |_| {
        done2.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    device
        .poll(PollType::wait_indefinitely())
        .expect("poll failed");
    assert!(done.load(std::sync::atomic::Ordering::SeqCst));

    let mapped = buffer.slice(..).get_mapped_range().expect("readback map");
    let mut out = Vec::with_capacity((width * height) as usize);
    for row in 0..height {
        let start = row as usize * aligned_row as usize;
        let row_data = &mapped[start..start + bytes_per_row as usize];
        for px in row_data.as_chunks::<4>().0 {
            out.push(*px);
        }
    }
    drop(mapped);
    buffer.unmap();
    out
}

/// 三种力度显示方式都必须真的改变画出来的像素：
/// 0=底部向上，1=从左向右，2=深浅颜色。
#[test]
fn velocity_fill_modes_change_pixels() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let (width, height) = (200u32, 200u32);
    let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);

    let target = device.create_texture(&TextureDescriptor {
        label: Some("velocity_fill_target"),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());

    // key 60 行落在 y∈[100,120)，key 62 行落在 y∈[60,80)。
    let mut uniforms = Uniforms {
        width: width as f32,
        height: height as f32,
        scroll_x: 0.0,
        scroll_y: 1240.0,
        pixels_per_tick: 2.0,
        key_height: 20.0,
        keyboard_width: 0.0,
        mode: 1,
        note_outline: 1,
        track_count: 1,
        ..Default::default()
    };
    let track_color = [0.2, 0.7, 1.0, 1.0];
    renderer.upload_track_colors(&[track_color]);
    renderer.upload_selection(&SelectionUniform {
        rects: [[0; 4]; MAX_SEL_RECTS * 2],
    });
    renderer.ensure_layers(1);
    renderer.upload_note_layer(0, 0, |out| {
        out.push(NoteInstance {
            start_tick: 0,
            end_tick: 100,
            packed: NoteInstance::pack(60, 0, 64),
        });
        out.push(NoteInstance {
            start_tick: 0,
            end_tick: 100,
            packed: NoteInstance::pack(62, 0, 127),
        });
    });

    let mut render_mode = |mode: u32, unfilled_factor: f32| {
        uniforms.velocity_fill_mode = mode;
        uniforms.unfilled_factor = unfilled_factor;
        renderer.upload_uniforms(uniforms);
        let mut enc = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc, &target_view, width, height);
        queue.submit([enc.finish()]);
        read_rgba(&device, &queue, &target, width, height)
    };

    // 0 = 底部向上：力度 64 的上半暗、下半亮；力度 127 整个内部都亮。
    let pixels = render_mode(0, 0.75);
    let at = |x: u32, y: u32| pixels[(y * width + x) as usize];
    let mid_top = at(100, 105);
    let mid_bottom = at(100, 115);
    let full_top = at(100, 65);
    assert!(
        mid_bottom[2] > 100,
        "底部向上：力度 64 的下半部分应画出来，实际 {mid_bottom:?}"
    );
    assert!(
        mid_bottom[1] > mid_top[1] + 12 && mid_bottom[2] > mid_top[2] + 20,
        "底部向上：下半部分应明显亮于上半部分：top={mid_top:?} bottom={mid_bottom:?}"
    );
    let unfilled_diff = i32::from(full_top[2]) - i32::from(mid_top[2]);
    assert!(
        (20..=80).contains(&unfilled_diff),
        "底部向上：力度 127 顶部应为填充色，且与未填充背景保持适度明暗差：mid_top={mid_top:?} full_top={full_top:?} diff={unfilled_diff}"
    );

    // 未填充亮度由 uniform 控制：设置更低时应更暗，恢复默认后回到原值。
    let darker = render_mode(0, 0.35);
    let dark_top = darker[(105 * width + 100) as usize];
    assert!(
        dark_top[2] + 20 < mid_top[2],
        "降低 unfilled_factor 应让未填充背景变暗：default={mid_top:?} low={dark_top:?}"
    );

    // 1 = 从左向右：力度 64 的左半亮、右半暗；力度 127 左右都亮。
    let pixels = render_mode(1, 0.75);
    let at = |x: u32, y: u32| pixels[(y * width + x) as usize];
    let mid_left = at(50, 110);
    let mid_right = at(150, 110);
    let full_left = at(50, 70);
    let full_right = at(150, 70);
    assert!(
        mid_left[1] > mid_right[1] + 12 && mid_left[2] > mid_right[2] + 20,
        "从左向右：左半部分应明显亮于右半部分：left={mid_left:?} right={mid_right:?}"
    );
    assert!(
        full_left[2] > 150 && full_right[2] > 150,
        "从左向右：力度 127 的左右都应是填充色：left={full_left:?} right={full_right:?}"
    );

    // 2 = 深浅颜色：力度只改整块颜色，不再有高度分界。
    let pixels = render_mode(2, 0.75);
    let at = |x: u32, y: u32| pixels[(y * width + x) as usize];
    let mid_top = at(100, 105);
    let mid_bottom = at(100, 115);
    assert!(
        mid_top[2] > 150 && mid_bottom[2] > 150,
        "深浅颜色：力度 64 的上下都应整体变浅，不能退回暗色未填充体：top={mid_top:?} bottom={mid_bottom:?}"
    );
    assert!(
        mid_top[0].abs_diff(mid_bottom[0]) <= 2,
        "深浅颜色：力度 64 的上下颜色应基本一致：top={mid_top:?} bottom={mid_bottom:?}"
    );
}

/// 长工程高倍率：shader 用整数 tick 原点做相对坐标，1 亿 tick 附近仍能
/// 准确画到对应像素，不再被 f32 绝对 tick 吞掉。
#[test]
fn note_shader_uses_relative_tick_origin_at_large_tick() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let (width, height) = (200u32, 200u32);
    let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
    let target = device.create_texture(&TextureDescriptor {
        label: Some("large_tick_target"),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());
    let origin = 100_000_000u32;
    let uniforms = Uniforms {
        width: width as f32,
        height: height as f32,
        // origin 取整 tick；相对滚动 40px，音符 [origin+50, origin+110) 映射到 x=[60,180)。
        scroll_x: 40.0,
        scroll_y: 1240.0,
        pixels_per_tick: 2.0,
        key_height: 20.0,
        keyboard_width: 0.0,
        mode: 1,
        tick_origin: origin,
        note_outline: 1,
        track_count: 1,
        ..Default::default()
    };
    renderer.upload_track_colors(&[[0.2, 0.7, 1.0, 1.0]]);
    renderer.upload_selection(&SelectionUniform {
        rects: [[0; 4]; MAX_SEL_RECTS * 2],
    });
    renderer.ensure_layers(1);
    renderer.upload_note_layer(0, 0, |out| {
        out.push(NoteInstance {
            start_tick: origin + 50,
            end_tick: origin + 110,
            packed: NoteInstance::pack(60, 0, 127),
        });
    });
    renderer.upload_uniforms(uniforms);
    let mut enc = device.create_command_encoder(&Default::default());
    renderer.draw(&mut enc, &target_view, width, height);
    queue.submit([enc.finish()]);
    let pixels = read_rgba(&device, &queue, &target, width, height);
    let at = |x: u32, y: u32| pixels[(y * width + x) as usize];
    let inside = at(100, 110);
    let left_outside = at(20, 110);
    assert!(
        inside[2] > 150 && inside[1] > 100,
        "1 亿 tick 处的音符应准确落在 x=60..180，实际内部像素 {inside:?}"
    );
    assert!(
        left_outside[2] < 120,
        "音符左边界外不应被错误的绝对 tick 偏移涂色，实际 {left_outside:?}"
    );
}

/// 音名标签：图集覆盖率真的画到了音符内，且文字放不下时不画。
#[test]
fn note_label_draws_when_fits_and_hides_when_too_wide() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let (width, height) = (200u32, 200u32);
    let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
    let target = device.create_texture(&TextureDescriptor {
        label: Some("note_label_target"),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());

    // 8×8 全不透明覆盖率纹理，指标由测试直接指定。
    let mut atlas = NoteLabelAtlas {
        width: 8,
        height: 8,
        coverage: vec![255u8; 64],
        metrics: vec![[0.0f32; 4]; crate::NOTE_LABEL_METRIC_VECS],
    };
    let set_metrics = |atlas: &mut NoteLabelAtlas, w_em: f32, h_em: f32| {
        atlas.metrics[60 * 2] = [w_em, h_em, 0.0, 0.0];
        atlas.metrics[60 * 2 + 1] = [1.0, 1.0, 0.0, 0.0];
    };
    set_metrics(&mut atlas, 1.0, 0.5); // font=10px 时 10×5px，落在 20px 行高内
    assert!(renderer.upload_note_label_atlas(&atlas));

    let mut uniforms = Uniforms {
        width: width as f32,
        height: height as f32,
        scroll_y: 1240.0,
        pixels_per_tick: 2.0,
        key_height: 20.0,
        mode: 1,
        note_outline: 1,
        track_count: 1,
        note_label_enabled: 1,
        ..Default::default()
    };
    // 暗轨色（WCAG Y < 0.179）→ 标签应为白字，便于和底色区分。
    renderer.upload_track_colors(&[[0.2, 0.2, 0.3, 1.0]]);
    renderer.upload_selection(&SelectionUniform {
        rects: [[0; 4]; MAX_SEL_RECTS * 2],
    });
    renderer.ensure_layers(1);
    renderer.upload_note_layer(0, 0, |out| {
        out.push(NoteInstance {
            start_tick: 0,
            end_tick: 100,
            packed: NoteInstance::pack(60, 0, 127),
        });
    });

    let render = |renderer: &mut InstanceRenderer, uniforms: Uniforms| {
        renderer.upload_uniforms(uniforms);
        let mut enc = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc, &target_view, width, height);
        queue.submit([enc.finish()]);
        read_rgba(&device, &queue, &target, width, height)
    };

    // 能放下：标签中心出现白字。
    let pixels = render(&mut renderer, uniforms);
    let at = |x: u32, y: u32| pixels[(y * width + x) as usize];
    let label_px = at(8, 110);
    assert!(
        label_px[0] > 150 && label_px[1] > 150 && label_px[2] > 150,
        "暗底上的音名标签应为白字，实际 {label_px:?}"
    );

    // 文字过宽（30em = 300px > 音符内宽）→ 不画标签。
    set_metrics(&mut atlas, 30.0, 0.5);
    assert!(renderer.upload_note_label_atlas(&atlas));
    let pixels = render(&mut renderer, uniforms);
    let at = |x: u32, y: u32| pixels[(y * width + x) as usize];
    let center = at(100, 110);
    assert!(
        center[0] < 120 && center[2] < 150,
        "文字放不下时不应有白色标签，实际 {center:?}"
    );

    // 关闭开关（LOD/纵向/移动端路径）→ 即使图集存在也不画。
    set_metrics(&mut atlas, 1.0, 0.5);
    assert!(renderer.upload_note_label_atlas(&atlas));
    uniforms.note_label_enabled = 0;
    let pixels = render(&mut renderer, uniforms);
    let at = |x: u32, y: u32| pixels[(y * width + x) as usize];
    let off_px = at(8, 110);
    assert!(
        off_px[0] < 120 && off_px[2] < 150,
        "note_label_enabled=0 时不应画标签，实际 {off_px:?}"
    );
}

/// 纵向瀑布流也必须遵守底部向上/从左向右/深浅颜色三种力度样式。
#[test]
fn vertical_velocity_fill_modes_change_pixels() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let (width, height) = (200u32, 200u32);
    let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
    let target = device.create_texture(&TextureDescriptor {
        label: Some("vertical_velocity_target"),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());

    // 纵向：key 60 落在 x∈[0,20)，key 62 落在 x∈[40,60)；两个音符纵向铺满 200px。
    let mut uniforms = Uniforms {
        width: width as f32,
        height: height as f32,
        scroll_x: 1200.0,
        scroll_y: 0.0,
        pixels_per_tick: 2.0,
        key_height: 20.0,
        keyboard_width: 0.0,
        mode: 1,
        orientation: 1,
        note_outline: 1,
        track_count: 1,
        ..Default::default()
    };
    renderer.upload_track_colors(&[[0.2, 0.7, 1.0, 1.0]]);
    renderer.upload_selection(&SelectionUniform {
        rects: [[0; 4]; MAX_SEL_RECTS * 2],
    });
    renderer.ensure_layers(1);
    renderer.upload_note_layer(0, 0, |out| {
        out.push(NoteInstance {
            start_tick: 0,
            end_tick: 100,
            packed: NoteInstance::pack(60, 0, 64),
        });
        out.push(NoteInstance {
            start_tick: 0,
            end_tick: 100,
            packed: NoteInstance::pack(62, 0, 127),
        });
    });

    let mut render_mode = |mode: u32| {
        uniforms.velocity_fill_mode = mode;
        uniforms.unfilled_factor = 0.75;
        renderer.upload_uniforms(uniforms);
        let mut enc = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc, &target_view, width, height);
        queue.submit([enc.finish()]);
        read_rgba(&device, &queue, &target, width, height)
    };

    // 0 = 底部向上：纵向也沿屏幕下方填充；上半暗、下半亮。
    let pixels = render_mode(0);
    let at = |pixels: &[[u8; 4]], x: u32, y: u32| pixels[(y * width + x) as usize];
    let top = at(&pixels, 10, 50);
    let bottom = at(&pixels, 10, 150);
    assert!(
        bottom[1] > top[1] + 12 && bottom[2] > top[2] + 20,
        "纵向底部向上：下半应亮于上半：top={top:?} bottom={bottom:?}"
    );

    // 1 = 从左向右：左半亮、右半暗。
    let pixels = render_mode(1);
    let left = at(&pixels, 5, 100);
    let right = at(&pixels, 16, 100);
    assert!(
        left[1] > right[1] + 12 && left[2] > right[2] + 20,
        "纵向从左向右：左半应亮于右半：left={left:?} right={right:?}"
    );

    // 2 = 深浅颜色：力度只改整块颜色，上下应一致。
    let pixels = render_mode(2);
    let top = at(&pixels, 10, 50);
    let bottom = at(&pixels, 10, 150);
    assert!(
        top[2] > 150 && bottom[2] > 150,
        "纵向深浅颜色：力度 64 上下都应整体变浅：top={top:?} bottom={bottom:?}"
    );
    assert!(
        top[0].abs_diff(bottom[0]) <= 2,
        "纵向深浅颜色：上下颜色应基本一致：top={top:?} bottom={bottom:?}"
    );
}

/// 区域生成音符通过双流进入 PR 实例并真实画到 GPU 像素上，
/// 而不是只停留在数据层计数。
#[test]
fn region_note_from_model_renders_to_pixels() {
    use std::sync::Arc;
    use yinhe_core::{ProjectMeta, TrackData, YinModel};
    use yinhe_types::{MirinaeRegion, Region, RegionId};

    let Some((device, queue)) = headless_device() else {
        return;
    };
    let mut model = YinModel {
        tracks: vec![Arc::new(TrackData::new(0, 0))],
        meta: ProjectMeta {
            ppq: 480,
            ..Default::default()
        },
        ..Default::default()
    };
    model.rebuild();
    let geometry = Region::swept_line((0.0, 62.0), (480.0, 64.0), 120.0);
    let slots = geometry.note_slots(480);
    assert_eq!(slots.first().copied(), Some((62, 0, 120)));
    assert!(model.insert_region(MirinaeRegion::new(RegionId(1), 0, geometry, 90)));
    model.bump_region_revision();
    model.rebuild_region_stats();
    assert_eq!(model.note_count, 0, "区域音符不写回权威桶");

    let hidden = std::collections::HashSet::new();
    let instances = crate::pianoroll::build_key_notes(&model, 62, &hidden, &[true]);
    assert_eq!(instances.len(), 1);
    assert_eq!(instances[0].velocity(), 90);

    let format = TextureFormat::Rgba8UnormSrgb;
    let (width, height) = (200u32, 200u32);
    let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
    let target = device.create_texture(&TextureDescriptor {
        label: Some("region_note_target"),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());
    let uniforms = Uniforms {
        width: width as f32,
        height: height as f32,
        scroll_x: 0.0,
        scroll_y: 1240.0,
        pixels_per_tick: 0.5,
        key_height: 20.0,
        keyboard_width: 0.0,
        mode: 1,
        note_outline: 1,
        track_count: 1,
        ..Default::default()
    };
    renderer.upload_track_colors(&[[0.2, 0.7, 1.0, 1.0]]);
    renderer.upload_selection(&SelectionUniform {
        rects: [[0; 4]; MAX_SEL_RECTS * 2],
    });
    renderer.ensure_layers(1);
    renderer.upload_note_layer(0, 0, |out| out.extend_from_slice(&instances));
    renderer.upload_uniforms(uniforms);
    let mut enc = device.create_command_encoder(&Default::default());
    renderer.draw(&mut enc, &target_view, width, height);
    queue.submit([enc.finish()]);
    let pixels = read_rgba(&device, &queue, &target, width, height);
    let inside = pixels[(70 * width + 20) as usize];
    let outside = pixels[(70 * width + 100) as usize];
    assert!(
        inside[2] > 150 && inside[1] > 100,
        "区域音符应画出到 key62 行 x=0..60，实际内部像素 {inside:?}"
    );
    assert!(
        outside[2] < 120,
        "区域音符范围外不应被涂色，实际外部像素 {outside:?}"
    );
}

// ── 力度圆点抗锯齿像素回归 ────────────────────────────────────────────────
//
// 独立参考：直接按片元着色器的圆形 SDF 公式计算覆盖率
// `1 - smoothstep(r - 0.5, r + 0.5, d)`。测试逐像素比较 Rgba8 目标 alpha，
// 不仅检查圆心，还检查四周抗锯齿环是否完整落在顶点 quad 内。

fn velocity_circle_coverage(x: f32, y: f32, cx: f32, cy: f32, r: f32) -> f32 {
    let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
    let t = ((d - (r - 0.5)) / 1.0).clamp(0.0, 1.0);
    1.0 - t * t * (3.0 - 2.0 * t)
}

#[allow(clippy::too_many_arguments)]
fn render_velocity_dots_for_pixels(
    device: &Device,
    queue: &Queue,
    logical_w: u32,
    logical_h: u32,
    dpi: f32,
    ppu: f32,
    scroll_x: f32,
    keyboard_width: f32,
    value_zoom: f32,
    value_scroll: f32,
    selected: bool,
    dots: &[(u32, u8)],
) -> (Vec<[u8; 4]>, u32, u32) {
    let format = TextureFormat::Rgba8UnormSrgb;
    let phys_w = (logical_w as f32 * dpi).round() as u32;
    let phys_h = (logical_h as f32 * dpi).round() as u32;
    let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
    let mut sel_rects = [[0u32; 4]; MAX_SEL_RECTS * 2];
    if selected {
        sel_rects[0] = [0, u32::MAX, 0, 127];
        sel_rects[1] = [0, 0, 0x0FFF, 0];
    }
    let uniforms = Uniforms {
        width: logical_w as f32,
        height: logical_h as f32,
        scroll_x,
        scroll_y: 0.0,
        pixels_per_tick: ppu,
        keyboard_width,
        mode: 0,
        track_count: 1,
        sel_rect_count: u32::from(selected),
        value_zoom,
        value_scroll,
        velocity_marker_radius: 3.0,
        velocity_line_width: 1.0,
        dark_theme: 1,
        ..Default::default()
    };
    renderer.upload_track_colors(&[[0.8, 0.5, 0.2, 1.0]]);
    renderer.upload_selection(&SelectionUniform { rects: sel_rects });
    renderer.upload_selection_exclude(&[]);
    renderer.upload_uniforms(uniforms);
    renderer.ensure_layers(1);
    let reserved = if selected { 4 | 1 } else { 4 };
    renderer.upload_velocity_layer(0, 0, |out| {
        out.extend(
            dots.iter()
                .map(|&(tick, velocity)| crate::vertex::VelocityBarInstance {
                    tick,
                    length: 0,
                    packed: crate::vertex::VelocityBarInstance::pack(0, velocity, 60),
                    reserved,
                }),
        );
    });
    let target = device.create_texture(&TextureDescriptor {
        label: Some("velocity_dot_aa_target"),
        size: Extent3d {
            width: phys_w,
            height: phys_h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let mut enc = device.create_command_encoder(&Default::default());
    renderer.draw(&mut enc, &view, phys_w, phys_h);
    queue.submit([enc.finish()]);
    let pixels = read_rgba(device, queue, &target, phys_w, phys_h);
    (pixels, phys_w, phys_h)
}

#[test]
fn velocity_dot_quad_covers_full_antialias_footprint() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let logical_w = 220u32;
    let dots: &[(u32, u8)] = &[(11, 1), (44, 33), (77, 64), (110, 96), (143, 127)];
    let ppu = 1.27f32;
    let keyboard_width = 0.0f32;
    let base_radius = 3.0f32;
    // 覆盖普通/选中、DPI 1/1.25/2、面板高度 40/100/140、纵向缩放/滚动。
    let configs = [
        (false, 1.0f32, 100u32, 0.0f32, 1.0f32, 0.0f32),
        (true, 1.0f32, 100u32, 13.7f32, 1.0f32, 0.0f32),
        (false, 2.0f32, 40u32, 0.0f32, 1.0f32, 0.0f32),
        (true, 2.0f32, 80u32, 0.0f32, 1.0f32, 0.0f32),
        (false, 1.25f32, 140u32, 0.0f32, 1.7f32, 18.0f32),
        (true, 1.25f32, 140u32, 8.4f32, 1.7f32, 18.0f32),
    ];
    for (selected, dpi, logical_h, scroll_x, value_zoom, value_scroll) in configs {
        let (pixels, phys_w, phys_h) = render_velocity_dots_for_pixels(
            &device,
            &queue,
            logical_w,
            logical_h,
            dpi,
            ppu,
            scroll_x,
            keyboard_width,
            value_zoom,
            value_scroll,
            selected,
            dots,
        );
        let scale_x = logical_w as f32 / phys_w as f32;
        let scale_y = logical_h as f32 / phys_h as f32;
        let pad = yinhe_types::velocity_axis_pad(base_radius);
        let usable = (logical_h as f32 - pad * 2.0).max(0.0);
        let r = if selected {
            base_radius * 1.25
        } else {
            base_radius
        };
        let mut checked = 0usize;
        let mut max_diff = 0.0f32;
        let mut worst = None;
        for &(tick, velocity) in dots {
            let cx = keyboard_width - scroll_x + tick as f32 * ppu;
            let t = (velocity.max(1) as f32 - 1.0 - value_scroll) * value_zoom / 126.0;
            let cy = pad + (1.0 - t) * usable;
            let x0 = ((cx - r - 1.5) / scale_x).floor().max(0.0) as u32;
            let x1 = (((cx + r + 1.5) / scale_x).ceil() as u32).min(phys_w - 1);
            let y0 = ((cy - r - 1.5) / scale_y).floor().max(0.0) as u32;
            let y1 = (((cy + r + 1.5) / scale_y).ceil() as u32).min(phys_h - 1);
            for py in y0..=y1 {
                for px in x0..=x1 {
                    let lx = (px as f32 + 0.5) * scale_x;
                    let ly = (py as f32 + 0.5) * scale_y;
                    let expected = velocity_circle_coverage(lx, ly, cx, cy, r);
                    let actual = pixels[(py * phys_w + px) as usize][3] as f32 / 255.0;
                    let diff = (expected - actual).abs();
                    checked += 1;
                    if diff > max_diff {
                        max_diff = diff;
                        worst = Some((tick, velocity, px, py, expected, actual));
                    }
                }
            }
        }
        assert!(checked > 0);
        assert!(
            max_diff <= 3.0 / 255.0,
            "selected={selected} dpi={dpi} h={logical_h} zoom={value_zoom} scroll={value_scroll} \
             圆点 alpha 与独立 SDF 参考不符: max_diff={max_diff:.4} worst={worst:?}"
        );
    }
}

/// 圆点 quad 扩大后 gate 横线仍精确止于音符终点；仅圆点实例不画横线。
#[test]
fn velocity_gate_line_keeps_endpoint_after_dot_quad_expansion() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let logical_w = 120u32;
    let logical_h = 100u32;
    let ppu = 1.0f32;
    let render = |instances: &[crate::vertex::VelocityBarInstance]| -> Vec<[u8; 4]> {
        let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
        let uniforms = Uniforms {
            width: logical_w as f32,
            height: logical_h as f32,
            pixels_per_tick: ppu,
            keyboard_width: 0.0,
            track_count: 1,
            velocity_marker_radius: 3.0,
            velocity_line_width: 1.0,
            ..Default::default()
        };
        renderer.upload_track_colors(&[[0.8, 0.5, 0.2, 1.0]]);
        renderer.upload_selection(&SelectionUniform {
            rects: [[0; 4]; MAX_SEL_RECTS * 2],
        });
        renderer.upload_selection_exclude(&[]);
        renderer.upload_uniforms(uniforms);
        renderer.ensure_layers(1);
        renderer.upload_velocity_layer(0, 0, |out| out.extend_from_slice(instances));
        let target = device.create_texture(&TextureDescriptor {
            label: Some("velocity_gate_target"),
            size: Extent3d {
                width: logical_w,
                height: logical_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let mut enc = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc, &view, logical_w, logical_h);
        queue.submit([enc.finish()]);
        read_rgba(&device, &queue, &target, logical_w, logical_h)
    };
    // tick=20 → cx=20；length=50 → gate 终点 x=70；vel=63 → cy≈50.734，
    // 顶缘抗锯齿落在像素行 47（旧 quad 顶缘 47.734 会裁掉该行中心 47.5）。
    let combined = crate::vertex::VelocityBarInstance {
        tick: 20,
        length: 50,
        packed: crate::vertex::VelocityBarInstance::pack(0, 63, 60),
        reserved: 0,
    };
    let px = render(&[combined]);
    let at = |x: u32, y: u32| px[(y * logical_w + x) as usize];
    assert!(at(50, 50)[3] > 200, "gate 中段应绘制");
    assert!(at(69, 50)[3] > 200, "gate 终点前一像素应绘制");
    assert_eq!(at(70, 50)[3], 0, "gate 不得被圆点 quad 留白拉长到终点之外");
    // 圆点顶部抗锯齿（旧 quad 外）必须出现像素。
    assert!(
        at(20, 47)[3] > 0,
        "圆点顶部抗锯齿不应被 quad 裁掉，实际 {:?}",
        at(20, 47)
    );

    // dot_only：即使 length 很长也不应绘制 gate 横线。
    let dot_only = crate::vertex::VelocityBarInstance {
        reserved: 4,
        ..combined
    };
    let px = render(&[dot_only]);
    let at = |x: u32, y: u32| px[(y * logical_w + x) as usize];
    assert_eq!(at(50, 50)[3], 0, "dot_only 不得画 gate 横线");
    assert!(at(20, 50)[3] > 0, "dot_only 仍应画圆点");

    // line_only：真实力度层把横线拆成 reserved=2 的独立实例，虽然 gate_px=0，
    // 仍必须按原始 length 画到音符终点；不能退化为起点零长度。
    let line_only = crate::vertex::VelocityBarInstance {
        reserved: 2,
        ..combined
    };
    let px = render(&[line_only]);
    let at = |x: u32, y: u32| px[(y * logical_w + x) as usize];
    assert!(
        at(50, 50)[3] > 200 && at(69, 50)[3] > 200,
        "line_only 横线应覆盖圆点起点到 gate 终点：x50={:?} x69={:?}",
        at(50, 50),
        at(69, 50)
    );
    assert_eq!(at(70, 50)[3], 0, "line_only 横线不得越过音符终点");
    assert_eq!(
        at(20, 48)[3],
        0,
        "line_only 不应绘制圆点（y=48 位于圆点内、横线抗锯齿范围外）"
    );
}

fn ghost_alpha_reference(x: f32, y: f32, cx: f32, cy: f32, r: f32, selected: bool) -> f32 {
    let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
    let fill = (1.0 - {
        let t = ((d - (r - 0.5)) / 1.0).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }) * 0.9;
    let stroke = (1.0 - (d - r).abs()).clamp(0.0, 1.0);
    let mut alpha = stroke + fill * (1.0 - stroke);
    if selected {
        let ring = (1.25 - (d - (r + 1.0)).abs()).clamp(0.0, 1.0);
        alpha = ring + alpha * (1.0 - ring);
    }
    alpha
}

/// 选中 Ghost 外环在 velocity=1/127 与面板边界相交时仍完整落入可视区；
/// 面板轴留白覆盖外环支撑范围，不能被面板边界裁掉。
#[test]
fn velocity_ghost_selected_ring_not_clipped_at_panel_edges() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let logical_w = 120u32;
    let base = pack_velocity_rgba([0.8, 0.5, 0.2, 1.0]);
    let ring = pack_velocity_rgba([1.0, 1.0, 1.0, 1.0]);
    for dpi in [1.0f32, 2.0] {
        for logical_h in [40u32, 80, 100] {
            for velocity in [1u8, 127] {
                for selected in [false, true] {
                    let phys_w = (logical_w as f32 * dpi).round() as u32;
                    let phys_h = (logical_h as f32 * dpi).round() as u32;
                    let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
                    let panel = yinhe_types::AutomationPanelView {
                        panel_height: logical_h as f32,
                        show_velocity: true,
                        ..Default::default()
                    };
                    let cx = 40.37f32;
                    let cy = panel.velocity_to_y(
                        yinhe_types::VELOCITY_MARKER_RADIUS_DESKTOP,
                        f32::from(velocity),
                    );
                    let radius = yinhe_types::velocity_marker_radius(
                        yinhe_types::VELOCITY_MARKER_RADIUS_DESKTOP,
                        selected,
                    );
                    let overlay = renderer
                        .prepare_immediate_velocity_overlay(
                            &panel,
                            logical_w,
                            logical_h,
                            0.0,
                            yinhe_types::VELOCITY_MARKER_RADIUS_DESKTOP,
                            (phys_w, phys_h),
                            (0, 0),
                            |out| {
                                out.push(crate::vertex::VelocityGhostInstance {
                                    center: [cx, cy],
                                    line_to: [cx, cy],
                                    radius,
                                    color: base,
                                    ring_color: ring,
                                    flags: if selected {
                                        crate::vertex::VelocityGhostInstance::FLAG_SELECTED
                                    } else {
                                        0
                                    },
                                });
                            },
                        )
                        .expect("Ghost overlay");
                    let target = device.create_texture(&TextureDescriptor {
                        label: Some("velocity_ghost_edge_target"),
                        size: Extent3d {
                            width: phys_w,
                            height: phys_h,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: TextureDimension::D2,
                        format,
                        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
                        view_formats: &[],
                    });
                    let view = target.create_view(&Default::default());
                    let mut enc = device.create_command_encoder(&Default::default());
                    {
                        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("velocity_ghost_edge_pass"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &view,
                                resolve_target: None,
                                depth_slice: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        overlay.paint(&mut pass);
                    }
                    queue.submit([enc.finish()]);
                    let pixels = read_rgba(&device, &queue, &target, phys_w, phys_h);
                    let scale_x = logical_w as f32 / phys_w as f32;
                    let scale_y = logical_h as f32 / phys_h as f32;
                    let mut max_diff = 0.0f32;
                    let mut worst = None;
                    for py in 0..phys_h {
                        for px in 0..phys_w {
                            let lx = (px as f32 + 0.5) * scale_x;
                            let ly = (py as f32 + 0.5) * scale_y;
                            let expected = ghost_alpha_reference(lx, ly, cx, cy, radius, selected);
                            let actual = pixels[(py * phys_w + px) as usize][3] as f32 / 255.0;
                            let diff = (expected - actual).abs();
                            if diff > max_diff {
                                max_diff = diff;
                                worst = Some((px, py, expected, actual));
                            }
                        }
                    }
                    assert!(
                        max_diff <= 3.0 / 255.0,
                        "dpi={dpi} h={logical_h} vel={velocity} selected={selected}                          外环在面板边界被裁切或 alpha 不符: max_diff={max_diff:.4} worst={worst:?}"
                    );
                }
            }
        }
    }
}

/// 拖动 Ghost 的圆点/选中外环同样按完整 SDF 覆盖并匹配独立参考。
#[test]
fn velocity_ghost_dot_and_selected_ring_match_sdf_reference() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let logical_w = 120u32;
    let logical_h = 80u32;
    let base = pack_velocity_rgba([0.8, 0.5, 0.2, 1.0]);
    let ring = pack_velocity_rgba([1.0, 1.0, 1.0, 1.0]);
    for (dpi, selected) in [
        (1.0f32, false),
        (1.0f32, true),
        (2.0f32, false),
        (2.0f32, true),
    ] {
        let phys_w = (logical_w as f32 * dpi).round() as u32;
        let phys_h = (logical_h as f32 * dpi).round() as u32;
        let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
        let panel = yinhe_types::AutomationPanelView {
            panel_height: logical_h as f32,
            show_velocity: true,
            ..Default::default()
        };
        let radius = if selected { 3.75 } else { 3.0 };
        let cx = 40.37f32;
        let cy = 35.61f32;
        let overlay = renderer
            .prepare_immediate_velocity_overlay(
                &panel,
                logical_w,
                logical_h,
                0.0,
                3.0,
                (phys_w, phys_h),
                (0, 0),
                |out| {
                    out.push(crate::vertex::VelocityGhostInstance {
                        center: [cx, cy],
                        line_to: [cx, cy],
                        radius,
                        color: base,
                        ring_color: ring,
                        flags: if selected {
                            crate::vertex::VelocityGhostInstance::FLAG_SELECTED
                        } else {
                            0
                        },
                    });
                },
            )
            .expect("Ghost overlay");
        let target = device.create_texture(&TextureDescriptor {
            label: Some("velocity_ghost_aa_target"),
            size: Extent3d {
                width: phys_w,
                height: phys_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("velocity_ghost_aa_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            overlay.paint(&mut pass);
        }
        queue.submit([enc.finish()]);
        let pixels = read_rgba(&device, &queue, &target, phys_w, phys_h);
        let scale_x = logical_w as f32 / phys_w as f32;
        let scale_y = logical_h as f32 / phys_h as f32;
        let mut max_diff = 0.0f32;
        let mut worst = None;
        for py in 0..phys_h {
            for px in 0..phys_w {
                let lx = (px as f32 + 0.5) * scale_x;
                let ly = (py as f32 + 0.5) * scale_y;
                let expected = ghost_alpha_reference(lx, ly, cx, cy, radius, selected);
                let actual = pixels[(py * phys_w + px) as usize][3] as f32 / 255.0;
                let diff = (expected - actual).abs();
                if diff > max_diff {
                    max_diff = diff;
                    worst = Some((px, py, expected, actual));
                }
            }
        }
        assert!(
            max_diff <= 3.0 / 255.0,
            "Ghost dpi={dpi} selected={selected} alpha 与独立 SDF 参考不符: \
             max_diff={max_diff:.4} worst={worst:?}"
        );
    }
}

fn pack_velocity_rgba(rgba: [f32; 4]) -> u32 {
    crate::pack_rgba(rgba[0], rgba[1], rgba[2], rgba[3])
}

/// 共享 Selection 成员态链路：PR GPU 只高亮成员（同矩形内非成员由排除表
/// 剔除），AM 选中力度层只包含同一批成员。验证 AM 框选后 PR/AM 同步。
#[test]
fn pr_gpu_highlight_and_am_selected_overlay_share_explicit_members() {
    use std::sync::Arc;
    use yinhe_core::{NoteEvent, Selection, TrackData, YinModel};
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let (width, height) = (200u32, 200u32);
    let mut model = YinModel {
        tracks: vec![Arc::new(TrackData::new(0, 0))],
        ..Default::default()
    };
    model.load_track_notes(vec![vec![
        NoteEvent {
            id: 0,
            start_tick: 0,
            end_tick: 100,
            key: 60,
            velocity: 30,
        },
        NoteEvent {
            id: 0,
            start_tick: 0,
            end_tick: 100,
            key: 62,
            velocity: 100,
        },
        NoteEvent {
            id: 0,
            start_tick: 0,
            end_tick: 100,
            key: 64,
            velocity: 30,
        },
    ]]);
    model.rebuild();
    let id_of = |key: u8| -> u32 {
        model.notes[key as usize]
            .range(0, 1)
            .next()
            .expect("音符")
            .id
    };
    let (id_a, id_b, id_c) = (id_of(60), id_of(62), id_of(64));
    // 与 AM 力度框选写入形态一致：扫描矩形覆盖 tick × 全键 × 目标轨，
    // 真实成员由显式位图确定；B 与 A/C 同样落在矩形内但不是成员。
    let mut selected = Selection::default();
    selected.add_rect_track(0, 101, 0, yinhe_types::MAX_KEY, 0, 0);
    selected.set_members([id_a, id_c]);
    let exclude = yinhe_core::build_selection_exclude_set(&model, &selected);
    assert!(exclude.contains(&yinhe_core::exclude_key(0, 62, 0)));
    let (table, mask) = yinhe_core::build_exclude_table_gpu(&exclude);

    let render_pr = |use_selection: bool| -> Vec<[u8; 4]> {
        let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
        let mut uniforms = Uniforms {
            width: width as f32,
            height: height as f32,
            scroll_x: 0.0,
            scroll_y: 1240.0,
            pixels_per_tick: 2.0,
            key_height: 20.0,
            keyboard_width: 0.0,
            mode: 1,
            note_outline: 1,
            track_count: 1,
            dark_theme: 1,
            ..Default::default()
        };
        renderer.upload_track_colors(&[[0.15, 0.35, 0.75, 1.0]]);
        if use_selection {
            renderer.upload_selection(&crate::pianoroll::build_selection_uniform(&selected));
            renderer.upload_selection_exclude(&table);
            uniforms.sel_rect_count = 1;
            uniforms.exclude_mask = mask;
        } else {
            renderer.upload_selection(&SelectionUniform {
                rects: [[0; 4]; MAX_SEL_RECTS * 2],
            });
            renderer.upload_selection_exclude(&[]);
        }
        renderer.upload_uniforms(uniforms);
        renderer.ensure_layers(1);
        renderer.upload_note_layer(0, 0, |out| {
            for key in [60u8, 62, 64] {
                out.push(NoteInstance {
                    start_tick: 0,
                    end_tick: 100,
                    packed: NoteInstance::pack(key, 0, 127),
                });
            }
        });
        let target = device.create_texture(&TextureDescriptor {
            label: Some("pr_selection_shared_target"),
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let mut enc = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc, &view, width, height);
        queue.submit([enc.finish()]);
        read_rgba(&device, &queue, &target, width, height)
    };
    let base_px = render_pr(false);
    let sel_px = render_pr(true);
    let brightness = |p: [u8; 4]| u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2]);
    let base_at = |x: u32, y: u32| base_px[(y * width + x) as usize];
    let sel_at = |x: u32, y: u32| sel_px[(y * width + x) as usize];
    // key60 y≈110、key62 y≈70、key64 y≈30，x=100 在音符内部。
    let (a_y, b_y, c_y) = (110u32, 70u32, 30u32);
    assert!(
        brightness(sel_at(100, a_y)) > brightness(base_at(100, a_y)) + 30,
        "成员 A 应在 PR GPU 高亮：base={:?} sel={:?}",
        base_at(100, a_y),
        sel_at(100, a_y)
    );
    assert!(
        brightness(sel_at(100, c_y)) > brightness(base_at(100, c_y)) + 30,
        "成员 C 应在 PR GPU 高亮：base={:?} sel={:?}",
        base_at(100, c_y),
        sel_at(100, c_y)
    );
    assert_eq!(
        sel_at(100, b_y),
        base_at(100, b_y),
        "同矩形内非成员 B 必须被排除表从 PR 高亮剔除"
    );

    // 同一 Selection 在 AM 选中力度覆盖层只生成 A/C 两个圆点，B 不入选。
    let mut bars = Vec::new();
    let view = yinhe_types::AutomationPanelView {
        panel_height: 100.0,
        show_velocity: true,
        ..Default::default()
    };
    crate::build_selected_velocity_bars(&mut bars, 200.0, &model, &view, &[true; 4], &selected);
    let dots: Vec<_> = bars
        .iter()
        .filter(|b| b.reserved & 4 != 0 && b.key() != 0)
        .collect();
    assert_eq!(dots.len(), 2, "AM 选中覆盖层只应生成成员 A/C 圆点");
    assert!(dots.iter().any(|b| b.key() == 60));
    assert!(dots.iter().any(|b| b.key() == 64));
    assert!(
        !dots.iter().any(|b| b.key() == 62),
        "非成员 B 不得进入 AM 选中层"
    );
    assert!(!selected.members_contains(id_b));
}
