//! 无头界面测试辅助：真实指针事件 + 无障碍节点检查。
//!
//! 指针辅助直接向 `egui_kittest` 注入 `PointerMoved` / `PointerButton`，
//! 走真实的坐标命中与层叠顺序（只按 AccessKit 节点点击测不到覆盖全窗的
//! 遮罩/拖动层）。无障碍节点既供读屏，也成为 Agent 与测试定位控件的稳定入口。
#![cfg(test)]

use eframe::egui::{Event, Modifiers, PointerButton, Pos2};
use egui_kittest::Harness;

fn button_event(pos: Pos2, button: PointerButton, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Modifiers::default(),
    }
}

/// 悬停到指定逻辑坐标。
pub(crate) fn hover_at<State>(harness: &mut Harness<'_, State>, pos: Pos2) {
    harness.event(Event::PointerMoved(pos));
    harness.run();
}

/// 鼠标移出窗口（清除 hover 状态）。
pub(crate) fn pointer_leave<State>(harness: &mut Harness<'_, State>) {
    harness.event(Event::PointerGone);
    harness.run();
}

/// 在指定逻辑坐标左键点击一次（按下 + 抬起）。
pub(crate) fn click_at<State>(harness: &mut Harness<'_, State>, pos: Pos2) {
    click_button_at(harness, pos, PointerButton::Primary);
}

/// 在指定逻辑坐标右键点击一次（按下 + 抬起）。
pub(crate) fn right_click_at<State>(harness: &mut Harness<'_, State>, pos: Pos2) {
    click_button_at(harness, pos, PointerButton::Secondary);
}

/// 在指定逻辑坐标用指定键点击一次。
pub(crate) fn click_button_at<State>(
    harness: &mut Harness<'_, State>,
    pos: Pos2,
    button: PointerButton,
) {
    harness.event(Event::PointerMoved(pos));
    harness.event(button_event(pos, button, true));
    harness.event(button_event(pos, button, false));
    harness.run();
}

/// 在指定逻辑坐标左键双击（两次单击，间隔在 egui 双击时限内）。
pub(crate) fn double_click_at<State>(harness: &mut Harness<'_, State>, pos: Pos2) {
    // 两轮按下/抬起放进同一帧：egui_kittest 默认步长 0.25s，分帧会超过
    // egui 的 0.3s 双击时限；同帧事件时间相同，仍按真实指针事件顺序处理。
    let events = &mut harness.input_mut().events;
    events.push(Event::PointerMoved(pos));
    for _ in 0..2 {
        events.push(button_event(pos, PointerButton::Primary, true));
        events.push(button_event(pos, PointerButton::Primary, false));
    }
    harness.run();
}

/// 从 `from` 按住主键拖动到 `to`（中间分 `steps` 步移动，最后抬起）。
pub(crate) fn drag<State>(harness: &mut Harness<'_, State>, from: Pos2, to: Pos2, steps: usize) {
    let steps = steps.max(1);
    harness.event(Event::PointerMoved(from));
    harness.event(button_event(from, PointerButton::Primary, true));
    for step in 1..=steps {
        let t = step as f32 / steps as f32;
        harness.event(Event::PointerMoved(from + (to - from) * t));
    }
    harness.event(button_event(to, PointerButton::Primary, false));
    harness.run();
}

/// 无头 GPU 渲染状态（离屏像素测试/基准共用；无适配器时返回 None 跳过）。
pub(crate) fn headless_render_state() -> Option<std::sync::Arc<eframe::egui_wgpu::RenderState>> {
    use eframe::egui_wgpu::{RenderState, Renderer, RendererOptions};
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.flags = wgpu::InstanceFlags::from_build_config()
        .difference(wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL);
    let instance = wgpu::Instance::new(desc);
    let adapter = match pollster::block_on(instance.request_adapter(&Default::default())) {
        Ok(adapter) => adapter,
        Err(_) => {
            eprintln!("GUARD_SKIP: 无可用 headless GPU 适配器");
            return None;
        }
    };
    let mut required = adapter.features() & wgpu::Features::INDIRECT_FIRST_INSTANCE;
    if adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
        required |= wgpu::Features::TIMESTAMP_QUERY;
        if adapter
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS)
        {
            required |= wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
        }
    }
    let device_desc = wgpu::DeviceDescriptor {
        required_features: required,
        required_limits: wgpu::Limits {
            max_texture_dimension_2d: 8192,
            max_storage_buffers_per_shader_stage: 16,
            ..wgpu::Limits::default()
        },
        ..Default::default()
    };
    let (device, queue) = match pollster::block_on(adapter.request_device(&device_desc)) {
        Ok(pair) => pair,
        Err(_) => {
            eprintln!("GUARD_SKIP: headless GPU 设备创建失败");
            return None;
        }
    };
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let renderer = Renderer::new(&device, format, RendererOptions::default());
    Some(std::sync::Arc::new(RenderState {
        adapter,
        available_adapters: Vec::new(),
        instance,
        device,
        queue,
        target_format: format,
        renderer: std::sync::Arc::new(eframe::egui::epaint::mutex::RwLock::new(renderer)),
    }))
}

/// 同步读回 RGBA8 纹理像素（256B 行对齐；读回等待自带 poll）。
pub(crate) fn read_rgba_bytes(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let bytes_per_row = width * 4;
    let aligned_row = bytes_per_row.div_ceil(256) * 256;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test_readback"),
        size: u64::from(aligned_row) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(aligned_row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([enc.finish()]);
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done2 = done.clone();
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |_| {
        done2.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(done.load(std::sync::atomic::Ordering::SeqCst));
    let mapped = buffer.slice(..).get_mapped_range().expect("readback map");
    let mut out = Vec::with_capacity((width * height * 4) as usize);
    for row in 0..height {
        let start = row as usize * aligned_row as usize;
        out.extend_from_slice(&mapped[start..start + bytes_per_row as usize]);
    }
    drop(mapped);
    buffer.unmap();
    out
}

/// 同步读回 RGBA8 纹理像素为逐像素数组。
pub(crate) fn read_rgba(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<[u8; 4]> {
    read_rgba_bytes(device, queue, texture, width, height)
        .as_chunks::<4>()
        .0
        .to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Rect, Sense, vec2};
    use egui_kittest::Harness;

    struct St {
        rect: Rect,
        left: usize,
        right: usize,
        double: usize,
        dragged: bool,
        hovered: bool,
    }

    impl Default for St {
        fn default() -> Self {
            Self {
                rect: Rect::NOTHING,
                left: 0,
                right: 0,
                double: 0,
                dragged: false,
                hovered: false,
            }
        }
    }

    fn harness() -> Harness<'static, St> {
        Harness::builder()
            .with_size(vec2(200.0, 120.0))
            .build_ui_state(
                |ui, st: &mut St| {
                    let (rect, resp) =
                        ui.allocate_exact_size(vec2(80.0, 40.0), Sense::click_and_drag());
                    st.rect = rect;
                    st.hovered = resp.hovered();
                    if resp.clicked_by(PointerButton::Primary) {
                        st.left += 1;
                    }
                    if resp.secondary_clicked() {
                        st.right += 1;
                    }
                    if resp.double_clicked() {
                        st.double += 1;
                    }
                    st.dragged |= resp.dragged();
                },
                St::default(),
            )
    }

    #[test]
    fn pointer_helpers_cover_all_buttons_drag_and_double_click() {
        let mut h = harness();
        h.run();
        let center = h.state().rect.center();

        hover_at(&mut h, center);
        assert!(h.state().hovered, "悬停应命中控件");
        pointer_leave(&mut h);
        assert!(!h.state().hovered, "移出窗口应清除悬停");

        click_at(&mut h, center);
        assert_eq!(h.state().left, 1, "左键点击应命中");

        right_click_at(&mut h, center);
        assert_eq!(h.state().right, 1, "右键点击应命中");

        double_click_at(&mut h, center);
        assert_eq!(h.state().double, 1, "双击应产生 double_clicked");

        let from = h.state().rect.left_top() + vec2(10.0, 20.0);
        let to = h.state().rect.right_bottom() - vec2(10.0, 20.0);
        drag(&mut h, from, to, 4);
        assert!(h.state().dragged, "拖动应产生 dragged");
    }
}
