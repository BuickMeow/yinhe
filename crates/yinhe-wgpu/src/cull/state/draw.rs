//! 裁剪结果绘制编码：只读 CPU args/已准备资源，不重建摘要也不改文档状态。

use wgpu::*;

use crate::vertex::Uniforms;

use super::CullState;

impl CullState {
    /// 循环 CPU 缓存的 chunk args 直接 `draw_indexed`（Adreno 回读路径）。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub(crate) fn draw_visible_notes(
        &self,
        pass: &mut RenderPass<'_>,
        note_pipeline: &RenderPipeline,
        bind_group: &BindGroup,
        index_buffer: &Buffer,
        key_lo: u8,
        key_hi: u8,
        uniforms: &Uniforms,
    ) -> (u32, u32) {
        let mut commands = 0u32;
        let mut entries = 0u32;
        pass.set_pipeline(note_pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.set_index_buffer(index_buffer.slice(..), IndexFormat::Uint32);
        for key in key_lo..=key_hi {
            if uniforms.pr_key_hidden(key) {
                continue;
            }
            let chunks = self.raw.draw_args_cpu(key);
            if chunks.is_empty() {
                continue;
            }
            let Some(bg) = self.raw.all_bind_group(key) else {
                continue;
            };
            let Some(layout) = self.workspace.frame_layout(key) else {
                continue;
            };
            let Some((vis_buf, vis_offset, vis_size)) = self.workspace.visible_binding(layout)
            else {
                continue;
            };
            pass.set_bind_group(1, bg, &[]);
            pass.set_vertex_buffer(0, vis_buf.slice(vis_offset..vis_offset + vis_size));
            for &(instance_count, first_instance) in chunks {
                if instance_count > 0 {
                    pass.draw_indexed(0..6, 0, first_instance..first_instance + instance_count);
                    commands += 1;
                    entries += 1;
                }
            }
        }
        (commands, entries)
    }

    /// 桌面间接绘制：每个 key 一次 multi_draw_indexed_indirect，零回读。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub(crate) fn draw_visible_notes_indirect(
        &self,
        pass: &mut RenderPass<'_>,
        note_pipeline: &RenderPipeline,
        bind_group: &BindGroup,
        index_buffer: &Buffer,
        key_lo: u8,
        key_hi: u8,
        uniforms: &Uniforms,
    ) -> (u32, u32) {
        let selected_nonempty = !self.shared.selected_tracks().is_empty();
        let mut commands = 0u32;
        let mut entries = 0u32;
        pass.set_pipeline(note_pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.set_index_buffer(index_buffer.slice(..), IndexFormat::Uint32);
        for key in key_lo..=key_hi {
            if uniforms.pr_key_hidden(key) {
                continue;
            }
            let chunk_count = self.raw.frame_chunks(key);
            if chunk_count == 0 {
                continue;
            }
            let Some(bg) = self.raw.all_bind_group(key) else {
                continue;
            };
            let Some(layout) = self.workspace.frame_layout(key) else {
                continue;
            };
            let Some((vis_buf, vis_offset, vis_size)) = self.workspace.visible_binding(layout)
            else {
                continue;
            };
            let Some((args_buf, args_offset, _)) = self.workspace.args_binding(layout) else {
                continue;
            };
            pass.set_bind_group(1, bg, &[]);
            pass.set_vertex_buffer(0, vis_buf.slice(vis_offset..vis_offset + vis_size));
            if selected_nonempty {
                pass.multi_draw_indexed_indirect(
                    args_buf,
                    args_offset + u64::from(chunk_count) * 20,
                    chunk_count,
                );
                commands += 1;
                entries += chunk_count;
            }
            pass.multi_draw_indexed_indirect(args_buf, args_offset, chunk_count);
            commands += 1;
            entries += chunk_count;
        }
        (commands, entries)
    }

    /// 绘制摘要层：per-key 一次 multi_draw（局部工作区）。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub(crate) fn draw_summary_indirect(
        &self,
        pass: &mut RenderPass<'_>,
        note_pipeline: &RenderPipeline,
        bind_group: &BindGroup,
        index_buffer: &Buffer,
        key_lo: u8,
        key_hi: u8,
        level: usize,
        uniforms: &Uniforms,
    ) -> (u32, u32) {
        let Some(summary) = self.summary_levels.get(level) else {
            return (0, 0);
        };
        let selected_nonempty = !self.shared.selected_tracks().is_empty();
        let mut commands = 0u32;
        let mut entries = 0u32;
        pass.set_pipeline(note_pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.set_index_buffer(index_buffer.slice(..), IndexFormat::Uint32);
        for key in key_lo..=key_hi {
            if uniforms.pr_key_hidden(key) {
                continue;
            }
            let chunk_count = summary.frame_chunks(key);
            if chunk_count == 0 {
                continue;
            }
            let Some(bg) = summary.all_bind_group(key) else {
                continue;
            };
            let Some(layout) = self.workspace.frame_layout(key) else {
                continue;
            };
            let Some((vis_buf, vis_offset, vis_size)) = self.workspace.visible_binding(layout)
            else {
                continue;
            };
            let Some((args_buf, args_offset, _)) = self.workspace.args_binding(layout) else {
                continue;
            };
            pass.set_bind_group(1, bg, &[]);
            pass.set_vertex_buffer(0, vis_buf.slice(vis_offset..vis_offset + vis_size));
            if selected_nonempty {
                pass.multi_draw_indexed_indirect(
                    args_buf,
                    args_offset + u64::from(chunk_count) * 20,
                    chunk_count,
                );
                commands += 1;
                entries += chunk_count;
            }
            pass.multi_draw_indexed_indirect(args_buf, args_offset, chunk_count);
            commands += 1;
            entries += chunk_count;
        }
        (commands, entries)
    }
}
