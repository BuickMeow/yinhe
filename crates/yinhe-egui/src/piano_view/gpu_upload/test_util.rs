//! GPU 上传测试与基准共用的离屏目标/像素差分工具。
//!
//! 只负责尺寸、格式与像素差分；读回统一复用 test_support，期望值和业务断言
//! 留在各自测试。读回调用自带 `device.poll(wait)`，不得放进只统计帧时间的区间。

use wgpu::{Device, Queue, Texture, TextureFormat, TextureUsages, TextureView};

pub(super) fn headless_device() -> Option<(Device, Queue)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = match pollster::block_on(instance.request_adapter(&Default::default())) {
        Ok(adapter) => adapter,
        Err(_) => {
            eprintln!("GUARD_SKIP: 无可用 headless GPU 适配器");
            return None;
        }
    };
    let desc = wgpu::DeviceDescriptor {
        required_features: adapter.features() & wgpu::Features::INDIRECT_FIRST_INSTANCE,
        ..Default::default()
    };
    let (device, queue) = match pollster::block_on(adapter.request_device(&desc)) {
        Ok(pair) => pair,
        Err(_) => {
            eprintln!("GUARD_SKIP: headless GPU 设备创建失败");
            return None;
        }
    };
    Some((device, queue))
}

pub(super) fn make_target(
    device: &Device,
    width: u32,
    height: u32,
    format: TextureFormat,
) -> (Texture, TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("upload_test_target"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    (texture, view)
}

pub(super) fn read_rgba(
    device: &Device,
    queue: &Queue,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<u8> {
    crate::test_support::read_rgba_bytes(device, queue, texture, width, height)
}

pub(super) fn diff_images(a: &[u8], b: &[u8]) -> (usize, usize) {
    let mut bytes = 0usize;
    let mut pixels = 0usize;
    for (pa, pb) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
        if pa != pb {
            pixels += 1;
            bytes += pa.iter().zip(pb).filter(|(x, y)| x != y).count();
        }
    }
    (bytes, pixels)
}
