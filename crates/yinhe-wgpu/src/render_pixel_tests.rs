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
    model.rebuild_region_views();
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
