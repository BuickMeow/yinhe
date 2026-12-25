//! 音符增删、移调、变速、人性化、合并等编辑动作。

use rust_i18n::t;

use crate::app::App;
use crate::widgets::toast::ToastKind;
use crate::widgets::toast::model::toast_text;

impl App {
    /// Delete all selected objects (notes + MIRINAE regions) from the active document.
    pub(crate) fn delete_selected_notes(&mut self) {
        let deleted = self.with_undo_result(t!("undo.delete_notes").as_ref(), |doc| {
            doc.delete_selected_objects().map(|action| {
                let count = super::history::undo_action_note_count(&action)
                    + super::history::undo_action_region_count(&action);
                (action, count)
            })
        });
        if let Some(count) = deleted {
            self.platform.notifications.push(
                ToastKind::Info,
                toast_text!("toast.delete_done", n = count),
                "",
            );
        }
    }

    /// 右键拖拽擦除：沿路径命中的音符整笔合并为一个 undo 条目。
    pub(crate) fn quick_erase_notes(&mut self, notes: Vec<(u16, u32, u8)>) {
        if notes.is_empty() {
            return;
        }
        self.with_undo(t!("undo.delete_notes").as_ref(), |doc| {
            doc.delete_notes(&notes)
        });
    }

    /// 删除 AR 选中的音频片段；返回是否执行了删除。
    pub(crate) fn delete_selected_audio_clips(&mut self) -> bool {
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return false;
        };
        if self.docs.workspace_mut().documents[idx]
            .edit
            .selected_audio_clips
            .is_empty()
        {
            return false;
        }
        let ids: Vec<(u16, u32)> = self.docs.workspace_mut().documents[idx]
            .edit
            .selected_audio_clips
            .iter()
            .copied()
            .collect();
        let before = self.docs.workspace_mut().documents[idx].capture_snapshot();
        let mut actions = Vec::new();
        for (track, id) in ids {
            if let Some(action) =
                self.docs.workspace_mut().documents[idx].delete_audio_clips(track as usize, &[id])
            {
                actions.push(action);
            }
        }
        self.docs.workspace_mut().documents[idx]
            .edit
            .selected_audio_clips
            .clear();
        if actions.is_empty() {
            return false;
        }
        let action = yinhe_editor_core::history::UndoAction::Composite(actions);
        self.docs.workspace_mut().documents[idx].push_undo(
            action,
            t!("undo.edit_audio").as_ref(),
            before,
        );
        self.notify_audio_model_changed();
        true
    }

    /// Duplicate all selected notes (Ctrl+D / Cmd+D).
    /// New notes are placed after the original selection, offset by the selection duration.
    pub(crate) fn duplicate_selected_notes(&mut self) {
        self.with_undo(t!("undo.duplicate_notes").as_ref(), |doc| {
            doc.duplicate_selected_objects_auto()
        });
    }

    /// Transpose selected notes by `semitones` (e.g. +12 for up an octave, -12 for down).
    /// 明确标注半音/八度的命令保持原有单位；若结果可能超出当前音阶，展开高亮展示。
    pub(crate) fn transpose_selected_notes(&mut self, semitones: i8) {
        let label = if semitones >= 0 {
            t!("undo.transpose_up")
        } else {
            t!("undo.transpose_down")
        };
        let changed = self
            .with_undo_result(label.as_ref(), |doc| {
                doc.transpose_selected(semitones).map(|a| (a, ()))
            })
            .is_some();
        if !changed {
            return;
        }
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let doc = &mut self.docs.workspace_mut().documents[idx];
        if doc.edit.scale_view_mode != yinhe_types::ScaleViewMode::Scale
            || doc.edit.selected.is_empty()
        {
            return;
        }
        let layout = &doc.edit.pianoroll_view.layout;
        let shift = semitones.rem_euclid(12) as u16;
        let mask = layout.working.pitch_classes();
        let mut rotated = 0u16;
        for pc in 0..12u16 {
            if mask & (1u16 << pc) != 0 {
                rotated |= 1u16 << ((pc + shift) % 12);
            }
        }
        if rotated != mask {
            doc.edit.scale_expand_latched = true;
        }
    }

    /// 设置/清除选中区域的非破坏性网格参数。
    pub(crate) fn set_selected_regions_grid(&mut self, grid: Option<yinhe_types::RegionGrid>) {
        self.with_undo(t!("undo.region_edit").as_ref(), |doc| {
            doc.set_selected_regions_grid(grid)
        });
    }

    /// 应用选中区域的力度渐变预设。
    pub(crate) fn apply_selected_regions_velocity_preset(
        &mut self,
        preset: yinhe_editor_core::document::mirinae_edit::RegionVelocityPreset,
    ) {
        self.with_undo(t!("undo.region_edit").as_ref(), |doc| {
            doc.apply_selected_regions_velocity_preset(preset)
        });
    }

    /// 栅格化选中 MIRINAE 区域为普通音符（混合选区保留普通音符身份）。
    pub(crate) fn rasterize_selected_regions(&mut self) {
        self.with_undo(t!("undo.region_rasterize").as_ref(), |doc| {
            doc.rasterize_selected_regions()
        });
    }

    /// 镜像复制选中对象（普通音符 + 区域）到同一外接边界内。
    pub(crate) fn mirror_copy_selected_objects(&mut self, axis: yinhe_editor_core::FlipAxis) {
        self.with_undo(t!("undo.mirror_copy").as_ref(), |doc| {
            doc.duplicate_selected_objects_mirrored(axis)
        });
    }

    /// Flip selected notes horizontally (tick) or vertically (key).
    pub(crate) fn flip_selected_notes(&mut self, axis: yinhe_editor_core::FlipAxis) {
        let label = match axis {
            yinhe_editor_core::FlipAxis::Horizontal => t!("undo.flip_horizontal"),
            yinhe_editor_core::FlipAxis::Vertical => t!("undo.flip_vertical"),
        };
        self.with_undo(label.as_ref(), |doc| doc.flip_selected_objects(axis));
    }

    /// 变速：仅缩放选中音符跨度。
    pub(crate) fn scale_selected_length(&mut self, num: u64, den: u64) {
        self.with_undo(t!("undo.rescale_span").as_ref(), |doc| {
            doc.scale_selected_span(num, den)
        });
    }

    /// 打开音符去重（OR）弹窗：全曲范围，不依赖选区与焦点视图。
    pub(crate) fn open_overlap_remover_dialog(&mut self, ctx: &egui::Context) {
        let Some(idx) = self.docs.workspace().active_doc else {
            return;
        };
        let doc = &self.docs.workspace().documents[idx];
        self.dialogs
            .overlap_remover
            .open(ctx.viewport_id(), doc.doc_id);
    }

    /// OR 弹窗确认：复核文档身份与数据版本后一次应用、一条撤销。
    pub(crate) fn apply_overlap_remover_dialog(
        &mut self,
        doc_id: u64,
        options: yinhe_core::OrOptions,
        expected_revision: u64,
    ) {
        let Some(idx) = self.docs.workspace().index_of_doc(doc_id) else {
            return;
        };
        if self.docs.workspace().active_doc != Some(idx) {
            return;
        }
        if self.docs.workspace().documents[idx].data.revision != expected_revision {
            return;
        }
        let label = t!("undo.overlap_remover");
        self.with_undo(label.as_ref(), |doc| doc.overlap_removal(options));
    }

    /// 打开类人化参数弹窗：作用于当前明确选中的音符。
    pub(crate) fn open_humanize_dialog(&mut self, ctx: &egui::Context) {
        let Some(idx) = self.docs.workspace().active_doc else {
            return;
        };
        let doc = &self.docs.workspace().documents[idx];
        if !yinhe_editor_core::batch_ops::any_selected(&doc.data.model, &doc.edit.selected) {
            return;
        }
        let doc_id = doc.doc_id;
        self.dialogs.humanize.open(ctx.viewport_id(), doc_id, None);
    }

    /// 打开类人化参数弹窗：作用于右键明确指定的单个音符。
    pub(crate) fn open_humanize_dialog_for_note(
        &mut self,
        ctx: &egui::Context,
        target: crate::context_menu_target::NoteTarget,
    ) {
        let Some(idx) = self.docs.workspace().active_doc else {
            return;
        };
        let doc = &self.docs.workspace().documents[idx];
        if !super::timeline_menu::note_target_exists(doc, &target) {
            return;
        }
        let doc_id = doc.doc_id;
        self.dialogs
            .humanize
            .open(ctx.viewport_id(), doc_id, Some(target));
    }

    /// 类人化弹窗确认：按绑定的文档/目标与固定种子执行一次编辑与撤销。
    pub(crate) fn apply_humanize_dialog(
        &mut self,
        doc_id: u64,
        target: Option<crate::context_menu_target::NoteTarget>,
        params: yinhe_editor_core::HumanizeParams,
        seed: u64,
    ) {
        let Some(idx) = self.docs.workspace().index_of_doc(doc_id) else {
            return;
        };
        if self.docs.workspace().active_doc != Some(idx) {
            return;
        }
        let label = t!("undo.humanize");
        if let Some(target) = target {
            let valid = {
                let doc = &self.docs.workspace().documents[idx];
                super::timeline_menu::note_target_exists(doc, &target)
            };
            if !valid {
                return;
            }
            let (selection, sel_rect) = super::timeline_menu::note_target_selection(&target);
            self.with_note_target_undo(label.as_ref(), selection, sel_rect, |doc| {
                doc.humanize_selected_with_seed(params, seed)
                    .map(|action| (action, ()))
            });
        } else {
            self.with_undo(label.as_ref(), |doc| {
                doc.humanize_selected_with_seed(params, seed)
            });
        }
    }

    /// 填缝：把框选内音符终点贴合到同轨道「下一个不同起点」。
    pub(crate) fn fill_gaps_selected_notes(&mut self) {
        self.with_undo(t!("undo.fill_gaps").as_ref(), |doc| {
            doc.fill_gaps_selected()
        });
    }

    /// 合并：把框选内首尾严格相接的同 key 音符合并成一个。
    pub(crate) fn merge_selected_notes(&mut self) {
        self.with_undo(t!("undo.merge_notes").as_ref(), |doc| {
            doc.merge_adjacent_selected()
        });
    }
    /// Add a single note to the given track and record an undo entry.
    pub(crate) fn add_note_with_undo(&mut self, track_idx: u16, note: yinhe_core::NoteEvent) {
        self.with_undo(t!("undo.add_note").as_ref(), |doc| {
            doc.add_note(track_idx, note)
        });
    }

    /// 批量添加音符（刷子绘制）：力度 = 该轨记忆力度，一次落笔一个 undo entry。
    pub(crate) fn add_notes_with_undo(
        &mut self,
        track_idx: u16,
        mut notes: Vec<yinhe_core::NoteEvent>,
    ) {
        if notes.is_empty() {
            return;
        }
        let Some(idx) = self.docs.workspace_mut().active_doc else {
            return;
        };
        let velocity = self.docs.workspace_mut().documents[idx]
            .edit
            .default_velocity(track_idx);
        for n in &mut notes {
            n.velocity = velocity;
        }
        self.with_undo(t!("undo.add_note").as_ref(), |doc| {
            doc.add_notes_batch(track_idx, &notes)
        });
    }

    /// 剪刀确认：按锚点线切割，然后清空线（一个 undo entry）。
    pub(crate) fn scissors_confirm(&mut self) {
        self.with_undo(t!("undo.scissors_split").as_ref(), |doc| {
            doc.split_scissors_line()
        });
        if let Some(idx) = self.docs.workspace_mut().active_doc {
            let doc = &mut self.docs.workspace_mut().documents[idx];
            doc.edit.scissors_line = None;
            doc.edit.pianoroll_view.base.dirty = true;
        }
    }

    /// 网格切割：按当前视图（PR/AR）的量化网格切开选框内音符，
    /// `Auto` 先用该视图的缩放解析出具体网格；然后清空选框（一个 undo entry）。
    /// 无切点时保留选框，方便换档/调框重试。
    pub(crate) fn grid_split_selection(&mut self) {
        let is_pr = self.focus_is_pr_host();
        self.grid_split_selection_mode(is_pr);
    }

    /// PR 网格切割（不依赖焦点视图，供 PR 菜单显式调用）。
    pub(crate) fn grid_split_pr_selection(&mut self) {
        self.grid_split_selection_mode(true);
    }

    fn grid_split_selection_mode(&mut self, is_pr: bool) {
        let changed = self
            .with_undo_result(t!("undo.grid_split").as_ref(), |doc| {
                let action = if is_pr {
                    doc.split_selection_by_grid()
                } else {
                    doc.split_selection_by_grid_arrangement()
                };
                action.map(|action| (action, ()))
            })
            .is_some();
        // 只有真的切到音符才清空选框与选区。
        if changed && let Some(idx) = self.docs.workspace_mut().active_doc {
            let doc = &mut self.docs.workspace_mut().documents[idx];
            doc.edit.sel_rect.clear();
            doc.edit.arr_sel_rect.clear();
            doc.edit.selected.clear();
            doc.edit.pianoroll_view.base.dirty = true;
        }
    }
}
