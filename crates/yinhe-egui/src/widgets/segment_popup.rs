//! 自动化线段右键形状菜单：保持 / 直线 / 曲线三入口。

use eframe::egui;
use rust_i18n::t;

use yinhe_editor_core::document::Document;
use yinhe_types::automation::AutomationEdit;
use yinhe_types::{AutomationTarget, SegmentShape};

use crate::right_panel::automation_undo::push_automation_actions;

#[derive(Clone)]
pub(crate) struct SegmentPopupRequest {
    pub doc_id: u64,
    pub pos: egui::Pos2,
    pub opened_frame: u64,
    pub track_idx: u16,
    pub lane_idx: usize,
    pub target: AutomationTarget,
    pub tick: u32,
}

fn request_id() -> egui::Id {
    egui::Id::unique("yinhe_segment_shape_popup")
}

pub(crate) fn request(ctx: &egui::Context, req: SegmentPopupRequest) {
    ctx.data_mut(|d| d.insert_temp(request_id(), req));
}

pub(crate) fn opened_this_frame(ctx: &egui::Context) -> bool {
    let frame = ctx.cumulative_frame_nr();
    ctx.data(|d| {
        d.get_temp::<SegmentPopupRequest>(request_id())
            .is_some_and(|r| r.opened_frame == frame)
    })
}

fn current_shape(doc: &Document, req: &SegmentPopupRequest) -> Option<SegmentShape> {
    if req.target == AutomationTarget::Tempo {
        return doc
            .data
            .model
            .conductor
            .tempo
            .events
            .iter()
            .find(|e| e.tick == req.tick)
            .map(|e| e.shape);
    }
    let lane = doc
        .data
        .model
        .tracks
        .get(req.track_idx as usize)?
        .automation_lanes
        .get(req.lane_idx)?;
    lane.events
        .iter()
        .find(|e| e.tick == req.tick)
        .map(|e| e.shape)
}

pub(crate) fn show(ctx: &egui::Context, doc: &mut Document) -> bool {
    let Some(req) = ctx.data(|d| d.get_temp::<SegmentPopupRequest>(request_id())) else {
        return false;
    };
    if req.doc_id != doc.doc_id {
        ctx.data_mut(|d| d.remove::<SegmentPopupRequest>(request_id()));
        return false;
    }
    let Some(current) = current_shape(doc, &req) else {
        ctx.data_mut(|d| d.remove::<SegmentPopupRequest>(request_id()));
        return false;
    };
    let row_h = crate::widgets::control::h(ctx);
    let width = crate::scaling::scaled_font(ctx, 150.0);
    let curve_default = SegmentShape::from_css_bezier(0.42, 0.0, 0.58, 1.0);
    let options = [
        (t!("automation.step").to_string(), SegmentShape::Step),
        (
            t!("automation.linear").to_string(),
            SegmentShape::linear_curve(),
        ),
        (t!("automation.curve").to_string(), curve_default),
    ];
    let mut chosen: Option<SegmentShape> = None;
    let shell_close = crate::widgets::object_popup::show_shell(
        ctx,
        egui::Id::unique("yinhe_segment_shape_popup_area"),
        req.pos,
        req.opened_frame,
        width,
        |ui| {
            ui.label(
                egui::RichText::new(t!("anchor.shape").as_ref())
                    .color(crate::theme::text_secondary()),
            );
            ui.add_space(crate::scaling::scaled_font(ui.ctx(), 4.0));
            for (label, shape) in &options {
                if ui
                    .add_sized(
                        [ui.available_width().max(1.0), row_h],
                        crate::widgets::menu::menu_item_button(
                            ui,
                            current == *shape,
                            label.as_str(),
                        ),
                    )
                    .clicked()
                {
                    chosen = Some(*shape);
                }
            }
        },
    );
    let mut changed = false;
    if let Some(shape) = chosen {
        let before = doc.capture_snapshot();
        let actions = doc.apply_automation_edits(vec![AutomationEdit::SetShape {
            track_idx: req.track_idx,
            lane_idx: req.lane_idx,
            target: req.target.clone(),
            tick: req.tick,
            shape,
        }]);
        if !actions.is_empty() {
            push_automation_actions(doc, actions, t!("undo.edit_automation").as_ref(), before);
            doc.edit.pianoroll_view.base.dirty = true;
            changed = true;
        }
        ctx.data_mut(|d| d.remove::<SegmentPopupRequest>(request_id()));
    } else if shell_close {
        ctx.data_mut(|d| d.remove::<SegmentPopupRequest>(request_id()));
    }
    changed
}
