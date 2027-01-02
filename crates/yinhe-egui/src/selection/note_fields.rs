//! 普通音符字段行：HUD 与侧栏「选框统计」共用的标签/表达式输入/相对拖动。
//!
//! 只负责显示与收集请求；真正的写入由调用方走 `Document::apply_note_field_edit`
//! 或 `adjust_selected_velocity`（与批处理同一套解析、边界、历史和通知语义）。

use eframe::egui::{self, CursorIcon, Sense, WidgetInfo};
use rust_i18n::t;
use yinhe_editor_core::batch_ops::SelectedNoteSummary;
use yinhe_editor_core::document::note_edit::NoteField;
use yinhe_editor_core::num_expr::{NumOp, parse_num_expr};

use crate::ui_kit::controls;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

/// 一次字段提交请求（输入表达式或相对拖动松手）。
pub(crate) struct NoteFieldEditRequest {
    pub(crate) target: FieldTargetKey,
    pub(crate) field: NoteField,
    pub(crate) ops: Vec<NumOp>,
    /// 相对拖动产生的整数字段增量；0 表示表达式/绝对输入。
    pub(crate) drag_delta: i64,
}

/// 目标身份：文档 + 数据修订 + 选区指纹。切换目标/数据变化后旧输入缓冲自动失效。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct FieldTargetKey {
    pub(crate) doc_id: u64,
    pub(crate) revision: u64,
    pub(crate) selection_hash: u64,
}

impl FieldTargetKey {
    pub(crate) fn from_doc(doc: &yinhe_editor_core::document::Document) -> Self {
        Self {
            doc_id: doc.doc_id,
            revision: doc.data.revision,
            selection_hash: doc.edit.selected.state_hash(),
        }
    }
}

/// 四个普通音符字段的固定展示顺序。
pub(crate) const NOTE_FIELDS: [NoteField; 4] = [
    NoteField::Velocity,
    NoteField::Gate,
    NoteField::Key,
    NoteField::Tick,
];

pub(crate) fn field_label(field: NoteField) -> std::borrow::Cow<'static, str> {
    match field {
        NoteField::Velocity => t!("sel.velocity"),
        NoteField::Gate => t!("sel.gate"),
        NoteField::Key => t!("sel.key"),
        NoteField::Tick => t!("sel.tick"),
    }
}

fn uniform(summary: &SelectedNoteSummary, field: NoteField) -> Option<u32> {
    match field {
        NoteField::Velocity => summary.velocity.map(u32::from),
        NoteField::Gate => summary.gate,
        NoteField::Key => summary.key.map(u32::from),
        NoteField::Tick => summary.tick,
    }
}

fn range(summary: &SelectedNoteSummary, field: NoteField) -> Option<(u32, u32)> {
    match field {
        NoteField::Velocity => summary
            .velocity_range
            .map(|(a, b)| (u32::from(a), u32::from(b))),
        NoteField::Gate => summary.gate_range,
        NoteField::Key => summary.key_range.map(|(a, b)| (u32::from(a), u32::from(b))),
        NoteField::Tick => summary.tick_range,
    }
}

fn clamps(field: NoteField, drag: bool) -> (i64, i64) {
    match field {
        NoteField::Velocity => (if drag { 1 } else { 0 }, 127),
        NoteField::Gate => (1, i64::from(u32::MAX)),
        NoteField::Key => (0, i64::from(yinhe_types::MAX_KEY)),
        NoteField::Tick => (0, i64::from(u32::MAX)),
    }
}

fn shifted(value: i64, delta: i64, field: NoteField, drag: bool) -> i64 {
    let (lo, hi) = clamps(field, drag);
    value.saturating_add(delta).clamp(lo, hi)
}

/// 单个字段的显示文本（已应用可选的相对拖动预览）。返回 (输入文本, 占位文本)。
pub(crate) fn field_display(
    field: NoteField,
    summary: &SelectedNoteSummary,
    delta: i64,
) -> (String, String) {
    if let Some(v) = uniform(summary, field) {
        let text = shifted(i64::from(v), delta, field, delta != 0).to_string();
        return (text, String::new());
    }
    if let Some((lo, hi)) = range(summary, field) {
        let a = shifted(i64::from(lo), delta, field, delta != 0);
        let b = shifted(i64::from(hi), delta, field, delta != 0);
        let text = if a == b {
            a.to_string()
        } else {
            format!("{a}–{b}")
        };
        return (String::new(), text);
    }
    (String::new(), "—".to_string())
}

/// 应用字段请求到文档（返回 None 表示无变化）。调用方负责 push_undo/通知。
pub(crate) fn apply_request_to_doc(
    doc: &mut yinhe_editor_core::document::Document,
    req: &NoteFieldEditRequest,
) -> Option<yinhe_editor_core::history::UndoAction> {
    if FieldTargetKey::from_doc(doc) != req.target {
        return None;
    }
    if req.drag_delta != 0 {
        if req.field == NoteField::Velocity {
            let delta = req
                .drag_delta
                .clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
            return doc.adjust_selected_velocity(delta);
        }
        return doc.apply_note_field_edit(req.field, &[NumOp::Add(req.drag_delta as f64)]);
    }
    doc.apply_note_field_edit(req.field, &req.ops)
}

/// 同步写入侧栏等非 App 路径：捕获快照 + 一次 undo + 统一修订/视图刷新。
pub(crate) fn commit_request_to_doc(
    doc: &mut yinhe_editor_core::document::Document,
    req: &NoteFieldEditRequest,
    label: &str,
) -> bool {
    let before = doc.capture_snapshot();
    let Some(action) = apply_request_to_doc(doc, req) else {
        return false;
    };
    doc.push_undo(action, label, before);
    doc.finish_history_change();
    true
}

/// 渲染四行字段；返回本帧产生的编辑请求（最多一个字段提交/拖动松手）。
pub(crate) fn show_note_fields(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    summary: &SelectedNoteSummary,
    target: FieldTargetKey,
    enabled: bool,
) -> Option<NoteFieldEditRequest> {
    let mut request = None;
    for field in NOTE_FIELDS {
        if let Some(req) = show_field_row(ui, tokens, field, summary, target, enabled) {
            request = Some(req);
        }
    }
    request
}

fn show_field_row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    field: NoteField,
    summary: &SelectedNoteSummary,
    target: FieldTargetKey,
    enabled: bool,
) -> Option<NoteFieldEditRequest> {
    let ctx = ui.ctx().clone();
    let field_key = match field {
        NoteField::Velocity => "velocity",
        NoteField::Gate => "gate",
        NoteField::Key => "key",
        NoteField::Tick => "tick",
    };
    let id_salt = ("edit_hud_field", target, field_key);
    let drag_id = ui.scope_id().with(id_salt).with("drag");

    #[derive(Clone, Copy)]
    struct DragState {
        start_x: f32,
    }

    let mut request = None;
    let row_h = tokens.px(crate::ui_kit::tokens::density::COMPACT_CONTROL_H.max(24.0));
    let label_w = tokens.px(46.0);
    let mut drag_delta = 0i64;
    let mut dragging = false;

    let pointer = ctx.input(|i| i.pointer.clone());
    let mut drag: Option<DragState> = ctx.data(|d| d.get_temp(drag_id));
    if let Some(state) = drag {
        if crate::escape::cancel_gesture_if_requested(&ctx, true) {
            ctx.data_mut(|d| d.remove::<DragState>(drag_id));
            drag = None;
        } else if !pointer.any_down() && !pointer.primary_released() {
            ctx.data_mut(|d| d.remove::<DragState>(drag_id));
            drag = None;
        } else if let Some(pos) = pointer.interact_pos().or_else(|| pointer.hover_pos()) {
            dragging = pointer.any_down() || pointer.primary_released();
            drag_delta = ((pos.x - state.start_x) / tokens.px(4.0)).round() as i64;
        }
    }

    let row = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = tokens.px(6.0);
        // 输入框在 horizontal 子 Ui 内创建，焦点/缓冲 Id 必须用同一 Ui 作用域。
        let te_id = ui.scope_id().with(id_salt);
        let buf_id = te_id.with("buf");
        let label = field_label(field);
        let (label_rect, label_resp) =
            ui.allocate_exact_size(egui::vec2(label_w, row_h), Sense::click_and_drag());
        let label_resp = if enabled {
            label_resp.on_hover_cursor(CursorIcon::ResizeHorizontal)
        } else {
            label_resp
        };
        label_resp
            .widget_info(|| WidgetInfo::labeled(egui::Role::Label, enabled, label.to_string()));
        let label_color = if dragging || label_resp.hovered() {
            tokens.palette.text
        } else {
            tokens.palette.text_2
        };
        let _ = typography::paint_line(
            ui.painter(),
            tokens,
            TypeStyle::Label,
            label_color,
            label.as_ref(),
            label_rect,
            false,
        );
        if enabled && label_resp.drag_started() {
            let start_x = ctx
                .input(|i| {
                    i.pointer
                        .press_origin()
                        .or_else(|| i.pointer.interact_pos())
                        .map(|p| p.x)
                })
                .unwrap_or(label_rect.min.x);
            ctx.data_mut(|d| d.insert_temp(drag_id, DragState { start_x }));
            dragging = true;
            drag_delta = 0;
        }
        if enabled
            && drag.is_some()
            && (label_resp.drag_stopped() || (pointer.primary_released() && drag_delta != 0))
        {
            ctx.data_mut(|d| d.remove::<DragState>(drag_id));
            if drag_delta != 0 {
                request = Some(NoteFieldEditRequest {
                    target,
                    field,
                    ops: vec![NumOp::Add(drag_delta as f64)],
                    drag_delta,
                });
            }
            dragging = false;
            drag_delta = 0;
        }

        let is_editing = enabled && ctx.memory(|m| m.has_focus(te_id));
        let mut text: String = ctx.data(|d| d.get_temp(buf_id).unwrap_or_default());
        let placeholder;
        if dragging {
            // 拖动预览只显示目标值，不回写文档；松手才产生一次提交。
            let (preview, _) = field_display(field, summary, drag_delta);
            text = preview;
            placeholder = String::new();
        } else if is_editing {
            placeholder = if uniform(summary, field).is_some() {
                String::new()
            } else {
                field_display(field, summary, 0).1
            };
        } else {
            let (display, mixed) = field_display(field, summary, 0);
            if text.is_empty() {
                text = display;
            }
            placeholder = mixed;
        }
        let field_width_css = (ui.available_width() / tokens.factor).max(1.0);
        let resp = controls::text_field(
            ui,
            tokens,
            &mut text,
            field_width_css,
            &placeholder,
            id_salt,
            enabled && !dragging,
        );
        resp.widget_info(|| {
            WidgetInfo::labeled(
                egui::Role::TextInput,
                enabled && !dragging,
                label.to_string(),
            )
        });
        ctx.data_mut(|d| d.insert_temp(buf_id, text.clone()));

        if is_editing {
            let escaped = ctx.input(|i| i.key_pressed(egui::Key::Escape));
            if escaped {
                // Esc 只取消最内层编辑：丢弃未提交文本并释放焦点，不提交。
                ctx.memory_mut(|m| m.surrender_focus(te_id));
                ctx.data_mut(|d| d.insert_temp::<String>(buf_id, String::new()));
                ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                text.clear();
            }
            let submit = !escaped
                && (resp.lost_focus()
                    || (resp.has_focus() && ctx.input(|i| i.key_pressed(egui::Key::Enter))));
            if submit {
                let trimmed = text.trim();
                if !trimmed.is_empty()
                    && let Some(ops) = parse_num_expr(trimmed)
                    && !ops.is_empty()
                {
                    request = Some(NoteFieldEditRequest {
                        target,
                        field,
                        ops,
                        drag_delta: 0,
                    });
                }
                ctx.data_mut(|d| d.insert_temp::<String>(buf_id, String::new()));
            }
        }
    });
    let field_id = match field {
        NoteField::Velocity => crate::panel_catalog::FieldId::NoteVelocity,
        NoteField::Gate => crate::panel_catalog::FieldId::NoteGate,
        NoteField::Key => crate::panel_catalog::FieldId::NoteKey,
        NoteField::Tick => crate::panel_catalog::FieldId::NoteTick,
    };
    crate::panel_catalog::publish_field_rect(ui.ctx(), field_id, row.response.rect);
    request
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(velocity: Option<u8>, vrange: (u8, u8)) -> SelectedNoteSummary {
        SelectedNoteSummary {
            count: 2,
            velocity,
            velocity_range: Some(vrange),
            gate: None,
            gate_range: Some((10, 20)),
            key: None,
            key_range: Some((60, 64)),
            tick: None,
            tick_range: Some((0, 100)),
        }
    }

    #[test]
    fn field_display_uses_single_value_or_min_max_range() {
        let uniform = SelectedNoteSummary {
            count: 2,
            velocity: Some(80),
            velocity_range: Some((80, 80)),
            ..Default::default()
        };
        assert_eq!(
            field_display(NoteField::Velocity, &uniform, 0),
            ("80".to_string(), String::new())
        );
        assert_eq!(
            field_display(NoteField::Velocity, &uniform, 10),
            ("90".to_string(), String::new())
        );
        let mixed = summary(None, (40, 80));
        assert_eq!(
            field_display(NoteField::Velocity, &mixed, 0),
            (String::new(), "40–80".to_string())
        );
        assert_eq!(
            field_display(NoteField::Gate, &mixed, 0),
            (String::new(), "10–20".to_string())
        );
        assert_eq!(
            field_display(NoteField::Key, &mixed, 2),
            (String::new(), "62–66".to_string())
        );
        assert_eq!(
            field_display(NoteField::Tick, &mixed, 0),
            (String::new(), "0–100".to_string())
        );
    }

    #[test]
    fn velocity_drag_preview_clamps_at_one_and_127() {
        let one = SelectedNoteSummary {
            count: 1,
            velocity: Some(1),
            velocity_range: Some((1, 1)),
            ..Default::default()
        };
        assert_eq!(
            field_display(NoteField::Velocity, &one, -10).0,
            "1",
            "相对力度拖动下限 1，与 adjust_selected_velocity 一致"
        );
        assert_eq!(field_display(NoteField::Velocity, &one, 200).0, "127");
    }
}
