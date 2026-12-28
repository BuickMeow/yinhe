use wgpu::*;

use crate::resource::TrackedBuffer;
use crate::vertex::Uniforms;

fn depth_attachment<'a>(
    depth: Option<&'a TextureView>,
    clear: bool,
) -> Option<RenderPassDepthStencilAttachment<'a>> {
    depth.map(|view| RenderPassDepthStencilAttachment {
        view,
        depth_ops: Some(Operations {
            load: if clear {
                LoadOp::Clear(1.0)
            } else {
                LoadOp::Load
            },
            store: StoreOp::Store,
        }),
        stencil_ops: None,
    })
}

// Re-export hash utilities from yinhe-types for backward compatibility.
pub use yinhe_types::{hash_bools, hash_f32s, hash_f64s, hash_time_sigs};

/// Create a GPU vertex buffer with memtrace tracking (RAII：Drop 自动注销)。
pub(super) fn create_vertex_buffer(device: &Device, label: &str, size_bytes: u64) -> TrackedBuffer {
    yinhe_memtrace::with_tag(yinhe_memtrace::AllocTag::Gpu, || {
        TrackedBuffer::new(
            device,
            &BufferDescriptor {
                label: Some(label),
                size: size_bytes,
                usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        )
    })
}

/// Round up `required` to the next power-of-two ≥ `min`.
pub(super) fn next_capacity(required: usize, min: usize) -> usize {
    let mut cap = min;
    while cap < required {
        cap *= 2;
    }
    cap
}

/// Write uniforms to GPU only if they differ from the cached value.
/// Returns `true` if the write was performed.
pub(super) fn write_uniforms_if_changed(
    queue: &Queue,
    buffer: &Buffer,
    cached: &mut Option<Uniforms>,
    uniforms: Uniforms,
) -> bool {
    if cached.as_ref().is_some_and(|c| *c == uniforms) {
        return false;
    }
    queue.write_buffer(buffer, 0, bytemuck::bytes_of(&uniforms));
    *cached = Some(uniforms);
    true
}

/// Begin a render pass with the standard pianoroll clear color and set up
/// viewport, pipeline, and bind group (基准/测试用)。
#[cfg(test)]
pub(super) fn begin_pianoroll_pass<'a>(
    encoder: &'a mut CommandEncoder,
    target: &'a TextureView,
    depth: Option<&'a TextureView>,
    pipeline: &'a RenderPipeline,
    bind_group: &'a BindGroup,
    width: u32,
    height: u32,
) -> RenderPass<'a> {
    begin_pianoroll_pass_clear(
        encoder, target, depth, pipeline, bind_group, width, height, true,
    )
}

/// Same pass, optionally loading the existing target content instead of
/// clearing it (bench/prototype overlay passes draw several block-local cull
/// states into one target).
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn begin_pianoroll_pass_clear<'a>(
    encoder: &'a mut CommandEncoder,
    target: &'a TextureView,
    depth: Option<&'a TextureView>,
    pipeline: &'a RenderPipeline,
    bind_group: &'a BindGroup,
    width: u32,
    height: u32,
    clear: bool,
) -> RenderPass<'a> {
    begin_pianoroll_pass_clear_ts(
        encoder, target, depth, pipeline, bind_group, width, height, clear, None,
    )
}

/// 在目标纹理的指定物理矩形内开启保留内容的渲染通道（局部更新）。
#[allow(clippy::too_many_arguments)]
pub(super) fn begin_pianoroll_pass_rect_load_ts<'a>(
    encoder: &'a mut CommandEncoder,
    target: &'a TextureView,
    depth: Option<&'a TextureView>,
    pipeline: &'a RenderPipeline,
    bind_group: &'a BindGroup,
    viewport: (u32, u32),
    scissor: (u32, u32, u32, u32),
    timestamp_writes: Option<RenderPassTimestampWrites<'a>>,
) -> RenderPass<'a> {
    let (x, y, w, h) = scissor;
    let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("pianoroll_rect_pass"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: target,
            resolve_target: None,
            depth_slice: None,
            ops: Operations {
                load: LoadOp::Load,
                store: StoreOp::Store,
            },
        })],
        depth_stencil_attachment: depth_attachment(depth, false),
        timestamp_writes,
        ..Default::default()
    });
    pass.set_viewport(0.0, 0.0, viewport.0 as f32, viewport.1 as f32, 0.0, 1.0);
    pass.set_scissor_rect(x, y, w, h);
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, bind_group, &[]);
    pass
}

/// 同 `begin_pianoroll_pass_clear`，可选写入 RenderPass 时间戳。
#[allow(clippy::too_many_arguments)]
pub(super) fn begin_pianoroll_pass_clear_ts<'a>(
    encoder: &'a mut CommandEncoder,
    target: &'a TextureView,
    depth: Option<&'a TextureView>,
    pipeline: &'a RenderPipeline,
    bind_group: &'a BindGroup,
    width: u32,
    height: u32,
    clear: bool,
    timestamp_writes: Option<RenderPassTimestampWrites<'a>>,
) -> RenderPass<'a> {
    let load = if clear {
        LoadOp::Clear(Color {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        })
    } else {
        LoadOp::Load
    };
    let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("pianoroll_pass"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: target,
            resolve_target: None,
            depth_slice: None,
            ops: Operations {
                load,
                store: StoreOp::Store,
            },
        })],
        depth_stencil_attachment: depth_attachment(depth, clear),
        timestamp_writes,
        ..Default::default()
    });
    pass.set_viewport(0.0, 0.0, width as f32, height as f32, 0.0, 1.0);
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, bind_group, &[]);
    pass
}
