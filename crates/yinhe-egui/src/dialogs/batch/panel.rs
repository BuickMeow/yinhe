//! 批处理编辑面板：对当前选框批量改值、变速、翻转（批处理弹窗内容）。

use eframe::egui;
use rust_i18n::t;

use yinhe_editor_core::document::Document;
use yinhe_editor_core::document::automation_edit::AnchorField;
use yinhe_editor_core::document::note_edit::{FlipAxis, NoteField};
use yinhe_editor_core::num_expr::{NumOp, apply_ops, parse_num_expr};
use yinhe_types::TimeSigEvent;
use yinhe_types::time_format::{format_tick_bar_beat_with_time_sig, parse_bar_beat_tick};

use crate::scaling::scaled_font;
use crate::selection::panel::{SelData, SelView, compute_cached, fmt_int, fmt_val};

/// 「批处理」：对选框批量改值（力度/键位/…）、变速、翻转。
pub(super) fn show_batch(ui: &mut egui::Ui, doc: &mut Document) {
    crate::widgets::hint::region_hint(ui, t!("hint.panel.info_batch"));
    let Some(d) = compute_cached(ui.ctx(), doc) else {
        crate::widgets::hint::empty_hint(ui, t!("panel.select_hint").as_ref());
        return;
    };
    let SelData {
        view,
        am_rects,
        summary,
        am,
        t0,
        t1,
        ..
    } = d;

    // 设计稿 `.dialog-body` gap 8：批次字段行间距 8（roomy 控件 32 + 8 = 40 节奏）。
    ui.spacing_mut().item_spacing.y = crate::scaling::scaled_font(ui.ctx(), crate::theme::GAP);

    // ── 编辑区 ──
    match view {
        SelView::Pr | SelView::Ar => {
            // view 判定保证 PR/AR 时 summary 必为 Some（防御性 early-return）。
            let s = match summary {
                Some(s) => s,
                None => return,
            };
            field_row(
                ui,
                "velocity",
                t!("sel.velocity"),
                s.velocity.map(|v| v as f64),
                fmt_int,
                None,
                |ops| {
                    let before = doc.capture_snapshot();
                    if let Some(action) = doc.apply_note_field_edit(NoteField::Velocity, &ops) {
                        doc.push_undo(action, t!("undo.batch_edit").as_ref(), before);
                    }
                },
            );
            field_row(
                ui,
                "gate",
                t!("sel.gate"),
                s.gate.map(|g| g as f64),
                fmt_int,
                None,
                |ops| {
                    let before = doc.capture_snapshot();
                    if let Some(action) = doc.apply_note_field_edit(NoteField::Gate, &ops) {
                        doc.push_undo(action, t!("undo.batch_edit").as_ref(), before);
                    }
                },
            );
            let interval_hint = key_interval_hint(s.key);
            field_row(
                ui,
                "key",
                t!("sel.key"),
                s.key.map(|k| k as f64),
                fmt_int,
                Some(&interval_hint),
                |ops| {
                    let before = doc.capture_snapshot();
                    if let Some(action) = doc.apply_note_field_edit(NoteField::Key, &ops) {
                        doc.push_undo(action, t!("undo.batch_edit").as_ref(), before);
                    }
                },
            );
            field_row(
                ui,
                "tick",
                t!("sel.tick"),
                s.tick.map(|t| t as f64),
                fmt_int,
                None,
                |ops| {
                    let before = doc.capture_snapshot();
                    if let Some(action) = doc.apply_note_field_edit(NoteField::Tick, &ops) {
                        doc.push_undo(action, t!("undo.batch_edit").as_ref(), before);
                    }
                },
            );
        }
        SelView::Am => {
            // 互斥：只有一个面板有选框
            let panel_idx = am_rects[0].0;
            field_row(
                ui,
                "am_value",
                t!("sel.value"),
                am.uniform_value.map(|v| v as f64),
                fmt_val,
                None,
                |ops| {
                    let before = doc.capture_snapshot();
                    if let Some(action) =
                        doc.apply_anchor_field_edit(panel_idx, AnchorField::Value, &ops)
                    {
                        doc.push_undo(action, t!("undo.batch_edit").as_ref(), before);
                    }
                    doc.edit.controller_panels[panel_idx].dirty = true;
                },
            );
            field_row(
                ui,
                "am_tick",
                t!("sel.tick"),
                am.uniform_tick.map(|t| t as f64),
                fmt_int,
                None,
                |ops| {
                    let before = doc.capture_snapshot();
                    if let Some(action) =
                        doc.apply_anchor_field_edit(panel_idx, AnchorField::Tick, &ops)
                    {
                        doc.push_undo(action, t!("undo.batch_edit").as_ref(), before);
                    }
                    doc.edit.controller_panels[panel_idx].dirty = true;
                },
            );
        }
    }

    // ── 变速（时间跨度编辑，可 undo；音符/事件与选框一起缩放） ──
    tempo_heading(ui, t!("sel.tempo_title").as_ref());
    tempo_section(ui, doc, view, t0, t1);

    // ── 翻转（音符镜像；AM 锚点无 key 概念，不显示） ──
    if view != SelView::Am {
        ui.add_space(crate::theme::GAP);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // right_to_left：先放右侧的「水平翻转」，再放左侧的「垂直翻转」。
            let font = crate::scaling::scaled_font(ui.ctx(), crate::theme::BODY_FONT);
            let color = crate::theme::text_primary();
            let flip_h = crate::ui_kit::compat::flat_button_filled_auto(
                ui,
                crate::widgets::icon_text::icon_text(
                    egui_material_icons::icons::ICON_SWAP_HORIZ,
                    t!("sel.flip_horizontal").as_ref(),
                    font,
                    color,
                ),
                true,
            );
            crate::widgets::hint::hover(ui.ctx(), &flip_h, t!("hint.info.flip_horizontal"));
            if flip_h.clicked() {
                let before = doc.capture_snapshot();
                if let Some(action) = doc.flip_selected_notes(FlipAxis::Horizontal) {
                    doc.push_undo(action, t!("undo.flip_horizontal").as_ref(), before);
                }
            }
            ui.add_space(crate::theme::GAP_SM);
            let flip_v = crate::ui_kit::compat::flat_button_filled_auto(
                ui,
                crate::widgets::icon_text::icon_text(
                    egui_material_icons::icons::ICON_SWAP_VERT,
                    t!("sel.flip_vertical").as_ref(),
                    font,
                    color,
                ),
                true,
            );
            crate::widgets::hint::hover(ui.ctx(), &flip_v, t!("hint.info.flip_vertical"));
            if flip_v.clicked() {
                let before = doc.capture_snapshot();
                if let Some(action) = doc.flip_selected_notes(FlipAxis::Vertical) {
                    doc.push_undo(action, t!("undo.flip_vertical").as_ref(), before);
                }
            }
        });
    }
}

/// 变速分组标题：13px 主文字（Dialog 设计稿的 h2）。
fn tempo_heading(ui: &mut egui::Ui, text: &str) {
    let ctx = ui.ctx().clone();
    ui.add_space(crate::scaling::scaled_font(&ctx, crate::theme::GAP));
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), scaled_font(&ctx, 20.0)),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(text)
                        .size(scaled_font(&ctx, crate::theme::SUB_TITLE_FONT))
                        .color(crate::theme::text_primary()),
                )
                .truncate(),
            );
        },
    );
}

/// 表达式输入框的提示函数：输入非法时返回提示文本。
type HintFn = dyn Fn(&str) -> Option<String>;

/// 批量字段编辑行：label + 表达式输入框。
///
/// - 所有选中项字段值相同 → 输入框显示该值
/// - mixed → 输入框为空并显示「—」提示
/// - 输入表达式（`100`/`+2`/`x3/7`…）后 Enter 或失焦应用，应用后清空，
///   下一帧恢复显示当前值
fn field_row(
    ui: &mut egui::Ui,
    key: &str,
    label: impl Into<String>,
    uniform: Option<f64>,
    fmt: impl Fn(f64) -> String,
    hint: Option<&HintFn>,
    on_apply: impl FnOnce(Vec<NumOp>),
) {
    let label = label.into();
    crate::ui_kit::compat::form_row(ui, &label, |ui| {
        let id = ui.scope_id().with(key);
        let buf_id = id.with("buf");
        let is_editing = ui.ctx().memory(|m| m.has_focus(id));
        let mut text: String = ui.ctx().data(|d| d.get_temp(buf_id).unwrap_or_default());
        if !is_editing && text.is_empty() {
            text = uniform.map(&fmt).unwrap_or_default();
        }
        let resp = crate::ui_kit::compat::control_text_input(
            ui,
            &mut text,
            ui.available_width().max(1.0),
            key,
            if uniform.is_none() { Some("—") } else { None },
        );
        // AM 锚点字段与音符字段的输入含义不同，讲解行文案区分。
        let hover_hint = if key.starts_with("am_") {
            t!("hint.info.batch_anchor")
        } else {
            t!("hint.info.batch_field")
        };
        crate::widgets::hint::hover(ui.ctx(), &resp, hover_hint);
        // 实时提示（如 Key 框的音程名）：聚焦且有输入时显示
        if let Some(h) = hint
            && resp.has_focus()
            && !text.trim().is_empty()
            && let Some(s) = h(text.trim())
        {
            ui.label(
                egui::RichText::new(s)
                    .size(crate::scaling::scaled_font(
                        ui.ctx(),
                        crate::theme::BODY_FONT,
                    ))
                    .color(crate::theme::text_secondary()),
            );
        }
        ui.ctx().data_mut(|d| d.insert_temp(buf_id, text.clone()));
        let submit = resp.lost_focus()
            || (resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
        if submit && !text.trim().is_empty() {
            if let Some(ops) = parse_num_expr(&text) {
                on_apply(ops);
            }
            ui.ctx()
                .data_mut(|d| d.insert_temp::<String>(buf_id, String::new()));
        }
    });
}

/// 变速编辑区：tick 数 / bar.beat.tick / 倍率，三框同步（应用后统一刷新）。
///
/// 框 1（tick 数）：支持表达式（赋值/加减乘除）。
/// 框 2（bar.beat.tick）：解析 1-indexed 格式。
/// 框 3（倍率）：数字开头 = 乘法（2 = ×2），`x2`/`*2` = ×2，`/2` = ÷2；不支持加减。
fn tempo_section(ui: &mut egui::Ui, doc: &mut Document, view: SelView, t0: f64, t1: f64) {
    let span = ((t1 - t0).max(1.0)) as u64;
    let ppq = doc.data.model.meta.ppq;
    let ts_events: Vec<TimeSigEvent> = doc.data.model.conductor.time_sig.clone();
    let default_num = ts_events.first().map(|t| t.numerator).unwrap_or(4);
    let default_den = ts_events.first().map(|t| t.denominator).unwrap_or(2);

    // 框 1：tick 数
    let s1 = tempo_field(
        ui,
        "span_ticks",
        t!("sel.span_ticks"),
        span.to_string(),
        |text| {
            let ops = parse_num_expr(text)?;
            let v = apply_ops(&ops, span as f64).round().max(1.0);
            if v > u32::MAX as f64 {
                None
            } else {
                Some(v as u64)
            }
        },
    );

    // 框 2：bar.beat.tick（与时间标尺同一格式）
    let bar_beat =
        format_tick_bar_beat_with_time_sig(span as f64, ppq, &ts_events, default_num, default_den);
    let s2 = tempo_field(
        ui,
        "span_bar_beat",
        t!("sel.span_bar_beat"),
        bar_beat,
        |text| {
            parse_bar_beat_tick(text, ppq, &ts_events, default_num, default_den).map(|v| v.max(1))
        },
    );

    // 框 3：倍率（数字开头 = 乘法）
    let s3 = tempo_field(ui, "span_ratio", t!("sel.ratio"), "1".to_string(), |text| {
        let ops = parse_num_expr(text)?;
        let mut v = span as f64;
        for op in ops {
            match op {
                NumOp::Set(n) => v *= n,
                NumOp::Mul(n) => v *= n,
                NumOp::Div(n) => v /= n,
                NumOp::Add(_) | NumOp::Formula(_) => return None, // 倍率不支持加减/公式
            }
        }
        let v = v.round().max(1.0);
        if v > u32::MAX as f64 {
            None
        } else {
            Some(v as u64)
        }
    });

    // 应用变速（任一框提交）
    if let Some(new_span) = s1.or(s2).or(s3) {
        match view {
            SelView::Pr | SelView::Ar => {
                let before = doc.capture_snapshot();
                if let Some(action) = doc.rescale_selection_span(new_span) {
                    doc.push_undo(action, t!("undo.rescale_span").as_ref(), before);
                }
            }
            SelView::Am => {
                // 互斥：只有一个面板有选框（与编辑区同一来源）
                let panel_idx = doc
                    .edit
                    .controller_panels
                    .iter()
                    .position(|p| !p.show_velocity && !p.anchor_sel_rects.is_empty());
                if let Some(panel_idx) = panel_idx {
                    let before = doc.capture_snapshot();
                    if let Some(action) = doc.rescale_anchor_span(panel_idx, new_span) {
                        doc.push_undo(action, t!("undo.rescale_span").as_ref(), before);
                        doc.edit.controller_panels[panel_idx].dirty = true;
                    }
                }
            }
        }
        // 各输入框在提交时已自行清空缓冲，下帧恢复显示新跨度。
    }
}

/// 变速输入框：显示当前值；输入后 Enter/失焦应用，返回解析出的新跨度。
fn tempo_field(
    ui: &mut egui::Ui,
    key: &str,
    label: impl Into<String>,
    display: String,
    parse: impl Fn(&str) -> Option<u64>,
) -> Option<u64> {
    let label = label.into();
    let mut result = None;
    crate::ui_kit::compat::form_row(ui, &label, |ui| {
        let id = ui.scope_id().with(key);
        let buf_id = id.with("buf");
        let is_editing = ui.ctx().memory(|m| m.has_focus(id));
        let mut text: String = ui.ctx().data(|d| d.get_temp(buf_id).unwrap_or_default());
        if !is_editing && text.is_empty() {
            text = display;
        }
        let resp = crate::ui_kit::compat::control_text_input(
            ui,
            &mut text,
            ui.available_width().max(1.0),
            key,
            None,
        );
        crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.info.tempo_field"));
        ui.ctx().data_mut(|d| d.insert_temp(buf_id, text.clone()));
        let submit = resp.lost_focus()
            || (resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
        if submit && !text.trim().is_empty() {
            if let Some(v) = parse(text.trim()) {
                result = Some(v);
            }
            ui.ctx()
                .data_mut(|d| d.insert_temp::<String>(buf_id, String::new()));
        }
    });
    result
}

/// Key 编辑输入的音程提示：解析输入文本，计算最终变化量并显示音程名。
///
/// - 变化量绝对值 1..=12 显示音程名，>12 或 0 不显示
/// - 负值为下行（如 -2 → 大二度（下行））
/// - 有 uniform key 时按当前值计算（支持赋值/链式）；无基准时仅纯加减可判定
/// - 乘除运算无音程意义，不显示
fn key_interval_hint(uniform_key: Option<u8>) -> impl Fn(&str) -> Option<String> {
    move |text| {
        let ops = parse_num_expr(text)?;
        let delta = if let Some(cur) = uniform_key {
            apply_ops(&ops, cur as f64) - cur as f64
        } else {
            // 无基准：仅纯加减可判定
            let mut d = 0.0;
            for op in &ops {
                match op {
                    NumOp::Add(n) => d += n,
                    _ => return None,
                }
            }
            d
        };
        if delta.fract() != 0.0 {
            return None;
        }
        let d = delta.round() as i32;
        if d == 0 || d.abs() > 12 {
            return None;
        }
        let name = match d.abs() {
            1 => t!("sel.interval.1"),
            2 => t!("sel.interval.2"),
            3 => t!("sel.interval.3"),
            4 => t!("sel.interval.4"),
            5 => t!("sel.interval.5"),
            6 => t!("sel.interval.6"),
            7 => t!("sel.interval.7"),
            8 => t!("sel.interval.8"),
            9 => t!("sel.interval.9"),
            10 => t!("sel.interval.10"),
            11 => t!("sel.interval.11"),
            12 => t!("sel.interval.12"),
            _ => return None,
        };
        if d < 0 {
            Some(t!("sel.interval_down", name = name).to_string())
        } else {
            Some(name.to_string())
        }
    }
}
