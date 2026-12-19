//! 裁剪结果绘制编码：只读 CPU args/已准备缓冲，不重建摘要也不改文档状态。

use wgpu::*;

use crate::vertex::Uniforms;

use super::CullState;

impl CullState {
    /// Draw the culled notes：循环 CPU 缓存的 chunk args 直接 `draw_indexed`。
    /// chunks 按输入（=tick）顺序写入，draw 顺序相同，z-order 帧间确定。
    ///
    /// Per-key bind group (@group(1)) is set before each key's draw so the
    /// vertex shader can indirect-read that key's `all_instances` from the
    /// 4-byte visible index. 4 顶点 + 共享 index buffer（顶点 -33%）。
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
        let local_workspace = self.shared.local_workspace();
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
            if local_workspace {
                let Some(layout) = self.workspace.frame_layout(key) else {
                    continue;
                };
                let Some((vis_buf, vis_offset, vis_size)) = self.workspace.visible_binding(layout)
                else {
                    continue;
                };
                pass.set_bind_group(1, bg, &[]);
                pass.set_vertex_buffer(0, vis_buf.slice(vis_offset..vis_offset + vis_size));
            } else {
                let Some(vis_buf) = self.raw.visible_buffer(key) else {
                    continue;
                };
                pass.set_bind_group(1, bg, &[]);
                pass.set_vertex_buffer(0, vis_buf.slice(..));
            }
            // Adreno 驱动的 draw_indexed_indirect 整体失效（真机实测），
            // 用 CPU 读回的 args 直接 draw。instances range 的 start 即
            // first_instance（顶点流索引 = start + instance_index），与
            // indirect args 的语义一致，且属 wgpu 核心行为，无需任何 feature。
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

    /// 桌面间接绘制：零回读，每个 key 一次 `multi_draw_indexed_indirect`。
    ///
    /// cull shader 每帧从 args[0] 开始按 chunk 顺序写入本帧 dispatch 的
    /// chunk args（相对 workgroup id），因此 `[0, frame_chunk_counts[key])`
    /// 是连续的、可直接一次提交。逐 chunk 的 `draw_indexed_indirect` 循环在
    /// 全曲视图下会产生约 39 万次命令录制（实测 50ms/帧），multi_draw
    /// 按 key 合并为 128 次（实测 0.02ms），GPU 执行时间不变。
    ///
    /// 安全性：`multi_draw_indexed_indirect` 要求 `INDIRECT_EXECUTION`
    /// downlevel flag；而本路径的 cull dispatch（`dispatch_workgroups_indirect`）
    /// 本身已要求该 flag，故不需要额外能力探测。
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
        let local_workspace = self.shared.local_workspace();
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
            if local_workspace {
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
                pass.multi_draw_indexed_indirect(args_buf, args_offset, chunk_count);
                commands += 1;
                entries += chunk_count;
                if selected_nonempty {
                    pass.multi_draw_indexed_indirect(
                        args_buf,
                        args_offset + u64::from(chunk_count) * 20,
                        chunk_count,
                    );
                    commands += 1;
                    entries += chunk_count;
                }
            } else {
                let Some(vis_buf) = self.raw.visible_buffer(key) else {
                    continue;
                };
                let Some(args_buf) = self.raw.draw_args_buffer(key) else {
                    continue;
                };
                pass.set_bind_group(1, bg, &[]);
                pass.set_vertex_buffer(0, vis_buf.slice(..));
                pass.multi_draw_indexed_indirect(args_buf, 0, chunk_count);
                commands += 1;
                entries += chunk_count;
                if selected_nonempty {
                    pass.multi_draw_indexed_indirect(
                        args_buf,
                        u64::from(chunk_count) * 20,
                        chunk_count,
                    );
                    commands += 1;
                    entries += chunk_count;
                }
            }
        }
        (commands, entries)
    }

    /// 绘制摘要层：per-key 一次 multi_draw（与原始层 indirect 路径相同）。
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
        let local_workspace = self.shared.local_workspace();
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
            pass.set_bind_group(1, bg, &[]);
            if local_workspace {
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
                pass.set_vertex_buffer(0, vis_buf.slice(vis_offset..vis_offset + vis_size));
                pass.multi_draw_indexed_indirect(args_buf, args_offset, chunk_count);
                commands += 1;
                entries += chunk_count;
                if selected_nonempty {
                    pass.multi_draw_indexed_indirect(
                        args_buf,
                        args_offset + u64::from(chunk_count) * 20,
                        chunk_count,
                    );
                    commands += 1;
                    entries += chunk_count;
                }
            } else {
                let Some(vis_buf) = summary.visible_buffer(key) else {
                    continue;
                };
                let Some(args_buf) = summary.draw_args_buffer(key) else {
                    continue;
                };
                pass.set_vertex_buffer(0, vis_buf.slice(..));
                pass.multi_draw_indexed_indirect(args_buf, 0, chunk_count);
                commands += 1;
                entries += chunk_count;
                if selected_nonempty {
                    pass.multi_draw_indexed_indirect(
                        args_buf,
                        u64::from(chunk_count) * 20,
                        chunk_count,
                    );
                    commands += 1;
                    entries += chunk_count;
                }
            }
        }
        (commands, entries)
    }
}
