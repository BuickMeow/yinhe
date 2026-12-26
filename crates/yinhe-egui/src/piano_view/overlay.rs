use eframe::egui;
use egui_material_icons::icons::ICON_CHECK;

/// 与 shader `mix(base_color, fade_target, fade)` 对应的 sRGB 颜色混合。
fn mix_color(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| egui::lerp(f32::from(x)..=f32::from(y), t).round() as u8;
    egui::Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

use yinhe_types::{PianoRollView, TimeSigEvent};

use super::types::RULER_H;
use crate::widgets::selection_actions::{BarButton, SelectionAction};

type ClipResizeReq = (u16, u32, u32, u32);
/// 钢琴键点击/拖动产生的选择请求；由调用方结合当前编辑轨落地到文档。
pub(crate) enum KeySelectReq {
    Select(u8, u8),
    Clear,
}
type OverlayOutcome = (
    Option<SelectionAction>,
    Option<crate::widgets::event_rows_edit::EventRowEdit>,
    Option<ClipResizeReq>,
    Option<KeySelectReq>,
);

/// 覆盖层绘制：背景、音阶背景、网格线、wgpu 纹理、键盘、游标、选框、标尺。
///
/// 抽取自 `piano_view.rs` 570-842 行（现 276-548 段），保持原绘制顺序与坐标系：
/// content_rect 含键盘列、music_rect 为纯音乐区（横向不含 kb_w）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_overlays(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    content_rect: egui::Rect,
    music_rect: egui::Rect,
    rect: egui::Rect,
    view: &mut PianoRollView,
    event_rows: &mut yinhe_types::EventRowsState,
    playback: &mut yinhe_editor_core::PlaybackState,
    is_playing: bool,
    event_rows_rect: egui::Rect,
    conductor: Option<&yinhe_core::ConductorData>,
    clip_row: Option<&super::types::ClipRowView>,
    clip_mode: bool,
    kh: f32,
    kb_w: f32,
    content_opacity: f32,
    midi: Option<&dyn yinhe_types::NoteSource>,
    tpb: Option<u32>,
    grid_rect: egui::Rect,
    cull_ready: bool,
    render_ctx: &mut crate::render_context::RenderContext,
    pianoroll: &mut yinhe_wgpu::InstanceRenderer,
    pw: u32,
    ph: u32,
    paint_plan: &super::progressive::PaintPlan,
    playing_keys: &[Option<u16>; yinhe_types::KEY_COUNT],
    track_colors: &[[f32; 4]],
    velocity_ghost_notes: &[super::types::VelocityGhostNote],
    velocity_fill_mode: u32,
    note_unfilled_factor: f32,
    note_outline: bool,
    cursor_tick: &mut Option<f64>,
    effective_tool: crate::widgets::tools_panel::Tool,
    sel_rect: &mut yinhe_editor_core::edit_state::SelRectState,
    quantize: yinhe_editor_core::quantize::QuantizePreset,
    ppq: u32,
    bar_line_data: Option<(u32, u8, u8, &[TimeSigEvent])>,
    selected: &mut yinhe_core::Selection,
    region: Option<&yinhe_editor_core::region::Region>,
    model_regions: Option<&yinhe_core::YinModel>,
    active_region_id: Option<yinhe_types::RegionId>,
    region_preview: Option<(f64, f64)>,
    hovered_region: Option<yinhe_types::RegionId>,
    track_visible: &[bool],
    scissors_line: Option<&yinhe_editor_core::edit_state::AnchorLine>,
    write_track: Option<u16>,
) -> OverlayOutcome {
    // 兼容任务要求的形参（部分由 midi 派生，此处透传占位，避免未使用警告）
    let _ = tpb;
    let _ = grid_rect;

    // ── Background（app_bg 一层，不透明不叠加；条纹/色块自行叠上）──
    painter.rect_filled(content_rect, 0.0, crate::theme::canvas_white_row());

    // ── 背景：工作调式/显示模式色带 + 八度或主音分组线 ──
    super::bg::paint(painter, content_rect, kb_w, kh, view, content_opacity);

    // ── Grid lines (drawn by egui before wgpu texture) ──
    // 代替原 wgpu grid layer，与 time_ruler 共用 MIN_SPACING 阈值。
    // grid_lines::paint_grid_lines
    if let Some(midi) = midi
        && let Some(tpb_val) = midi.ticks_per_beat()
    {
        let (def_num, def_den) = midi.time_sig_default();
        let sig_events = midi.time_sig_events();
        let grid_rect_computed = if view.is_vertical() {
            content_rect
        } else {
            egui::Rect::from_min_max(
                egui::pos2(
                    content_rect.min.x + view.keyboard_width(),
                    content_rect.min.y,
                ),
                content_rect.max,
            )
        };
        crate::widgets::grid_lines::paint_grid_lines(
            painter,
            grid_rect_computed,
            &view.base,
            tpb_val,
            def_num,
            def_den,
            sig_events,
            &crate::widgets::grid_lines::GridColors::from_theme(),
            view.orientation(),
        );
    }

    // Paint wgpu content into the content_rect (notes only — grid moved to egui)
    // render_ctx::paint
    if cull_ready {
        use super::progressive::PaintPlan;
        match paint_plan {
            PaintPlan::LegacyDraw => {
                render_ctx.paint(
                    pianoroll,
                    pw,
                    ph,
                    "pianoroll_frame",
                    painter,
                    content_rect,
                    true,
                );
            }
            PaintPlan::Preview(placement) => {
                placement.paint(render_ctx, painter, content_rect);
            }
            PaintPlan::Horizontal(display) => {
                display.paint(render_ctx, painter, content_rect);
            }
            PaintPlan::HorizontalPieces(pieces) => {
                for (norm_dest, uv) in pieces {
                    let dest = egui::Rect::from_min_max(
                        egui::pos2(
                            content_rect.min.x + norm_dest.min.x * content_rect.width(),
                            content_rect.min.y + norm_dest.min.y * content_rect.height(),
                        ),
                        egui::pos2(
                            content_rect.min.x + norm_dest.max.x * content_rect.width(),
                            content_rect.min.y + norm_dest.max.y * content_rect.height(),
                        ),
                    );
                    render_ctx.paint_front_placed(painter, content_rect, dest, *uv);
                }
            }
            PaintPlan::Blank => {}
        }
    } else {
        render_ctx.paint_texture_only(pw, ph, painter, content_rect);
    }

    // ── Keyboard (drawn by egui on top of the wgpu texture) ──
    // 横向 = 左侧键盘列；纵向 = 底部横键盘条（高 = kb_w）。
    // keyboard::paint
    let keyboard_rect_computed = if view.is_vertical() {
        let content_right_x = rect.max.x - crate::widgets::scrollbar::SCROLLBAR_W;
        let kb_bottom = rect.max.y - crate::widgets::scrollbar::SCROLLBAR_H;
        egui::Rect::from_min_max(
            egui::pos2(content_rect.min.x, kb_bottom - kb_w),
            egui::pos2(content_right_x, kb_bottom),
        )
    } else {
        egui::Rect::from_min_max(
            egui::pos2(content_rect.min.x, content_rect.min.y),
            egui::pos2(content_rect.min.x + kb_w, content_rect.max.y),
        )
    };
    // 键盘高亮直接跟随 PR 当前选框：选框清除/移动时键色同步消失/跟随，
    // 不再单独维护一份 key_select 状态。
    let select_ranges: Vec<(u8, u8)> = sel_rect
        .effective_rects()
        .iter()
        .map(|r| (r.2, r.3))
        .collect();
    super::keyboard::paint(
        painter,
        keyboard_rect_computed,
        kb_w,
        kh,
        view,
        super::keyboard::KeyHighlights {
            playing: playing_keys,
            select: &select_ranges,
            track_colors,
        },
    );

    // 在琴键上单击/拖拽 → 选中该音域内当前轨的全部音符；双击 / 再点同一键取消。
    let mut key_select_req = None;
    let keys_resp = ui.interact(
        keyboard_rect_computed,
        ui.scope_id().with("pr_key_select"),
        egui::Sense::click_and_drag(),
    );
    #[derive(Clone, Copy)]
    struct KeyMenuCtx {
        doc: crate::context_menu_target::MenuDocIdentity,
        key: u8,
        track: Option<u16>,
    }
    let key_menu_id = ui.scope_id().with("pr_key_menu_ctx");
    let keyboard_blocked = crate::view_interaction::pointer_over_popup(ui.ctx());
    if !keyboard_blocked
        && keys_resp.secondary_clicked()
        && let Some(pos) = ui.input(|i| i.pointer.hover_pos())
        && !crate::view_interaction::overlay_at(ui.ctx(), pos)
    {
        let local = if view.is_vertical() {
            pos.x - keyboard_rect_computed.min.x
        } else {
            pos.y - keyboard_rect_computed.min.y
        };
        let ctx = KeyMenuCtx {
            doc: crate::context_menu_target::active_doc_identity(ui.ctx()),
            key: view.cross_px_to_key(local),
            track: write_track,
        };
        ui.data_mut(|d| d.insert_temp(key_menu_id, ctx));
    }
    if let Some(ctx) = ui.data(|d| d.get_temp::<KeyMenuCtx>(key_menu_id))
        && let Some(action) = crate::widgets::context_menu::show_for_response(&keys_resp, || {
            use crate::arrange::context_menu::{TimelineCommand, TimelineMenuAction};
            use crate::widgets::context_menu::{Menu, MenuItem};
            let mut menu = Menu::new();
            menu.item(
                MenuItem::new(
                    rust_i18n::t!("menu.select_pitch"),
                    TimelineMenuAction::new(
                        ctx.doc,
                        TimelineCommand::PrSelectKey {
                            track: ctx.track.unwrap_or(0),
                            key: ctx.key,
                        },
                    ),
                )
                .enabled(ctx.track.is_some()),
            );
            menu.separator();
            menu.item(
                MenuItem::new(
                    rust_i18n::t!("menu.select_none"),
                    TimelineMenuAction::new(ctx.doc, TimelineCommand::Deselect),
                )
                .action_id(yinhe_editor_core::shortcuts::ACTION_DESELECT),
            );
            menu
        })
    {
        crate::arrange::context_menu::queue_actions(ui.ctx(), [action]);
    }
    if keyboard_blocked {
        // 弹层打开期间不响应琴键点击/双击，避免关闭弹层的一次点击顺手改选区。
    } else if keys_resp.double_clicked() {
        key_select_req = Some(KeySelectReq::Clear);
    } else if let Some(pos) = keys_resp.interact_pointer_pos() {
        let local = if view.is_vertical() {
            pos.x - keyboard_rect_computed.min.x
        } else {
            pos.y - keyboard_rect_computed.min.y
        };
        let key = view.cross_px_to_key(local);
        let anchor_id = ui.scope_id().with("pr_key_anchor");
        if keys_resp.clicked() || keys_resp.drag_started() {
            let selection_is_this_key = !sel_rect.rects.is_empty()
                && sel_rect.rects.iter().all(|r| r.2 == key && r.3 == key);
            if keys_resp.clicked() && !keys_resp.drag_started() && selection_is_this_key {
                key_select_req = Some(KeySelectReq::Clear);
            } else {
                ui.data_mut(|d| d.insert_temp(anchor_id, key));
                key_select_req = Some(KeySelectReq::Select(key, key));
            }
        } else if keys_resp.dragged() {
            let anchor = ui.data_mut(|d| d.get_temp::<u8>(anchor_id)).unwrap_or(key);
            let range = (anchor.min(key), anchor.max(key));
            key_select_req = Some(KeySelectReq::Select(range.0, range.1));
        }
    }

    // 纵向：底部键盘条上滚轮/触控板缩放音高轴（横向由 handle_input 的左区处理）。
    if view.is_vertical() {
        keyboard_zoom(ui, view, keyboard_rect_computed, content_rect);
    }

    // ── Playback cursor (drawn by egui on top of the wgpu texture) ──
    // line_segment
    if let Some(ct) = *cursor_tick {
        let kb_w_cur = view.keyboard_width();
        let w = content_rect.width();
        let h = content_rect.height();
        if view.is_vertical() {
            let cy_local = view.tick_to_main_px(ct);
            if (0.0..=h).contains(&cy_local) {
                let cy = content_rect.min.y + cy_local;
                painter.line_segment(
                    [
                        egui::pos2(content_rect.min.x, cy),
                        egui::pos2(content_rect.max.x, cy),
                    ],
                    egui::Stroke::new(crate::theme::CURSOR_WIDTH, crate::theme::accent()),
                );
            }
        } else if kb_w_cur <= w {
            let cx_local = view.tick_to_x(ct);
            if (kb_w_cur..=w).contains(&cx_local) {
                let cx = content_rect.min.x + cx_local;
                painter.line_segment(
                    [
                        egui::pos2(cx, content_rect.min.y),
                        egui::pos2(cx, content_rect.max.y),
                    ],
                    egui::Stroke::new(crate::theme::CURSOR_WIDTH, crate::theme::accent()),
                );
            }
        }
    }

    // ── 力度拖动 ghost：PR 下缘拖动的实时力度预览 ──
    // 与音符 shader 使用同一套力度显示设置（底部向上 / 从左向右 / 颜色淡化，
    // 未填充亮度与描边），横纵向 PR 一致；不再写死成半透明或固定比例。
    for &(start, end, key, track, velocity) in velocity_ghost_notes {
        let local = crate::selection::drag::music_sel_to_pixel_rect(
            view,
            f64::from(start),
            f64::from(end),
            key,
            key,
        );
        let rect = egui::Rect::from_min_max(
            local.min + content_rect.min.to_vec2(),
            local.max + content_rect.min.to_vec2(),
        )
        .intersect(music_rect);
        if !rect.is_positive() {
            continue;
        }
        let color = track_colors
            .get(track as usize)
            .copied()
            .map(|c| crate::theme::rgba_to_color32((c[0], c[1], c[2], c[3])))
            .unwrap_or_else(crate::theme::accent);
        let frac = f32::from(velocity.clamp(1, 127)) / 127.0;
        // 先用接近行背景的实色盖住原音符，避免旧音符透出来干扰预览。
        painter.rect_filled(rect, 0.0, crate::theme::island_bg().gamma_multiply(0.92));
        let unfilled = color.gamma_multiply(note_unfilled_factor.clamp(0.0, 1.0));
        let border = if note_outline {
            color.gamma_multiply(0.4)
        } else {
            unfilled
        };
        if velocity_fill_mode == 2 {
            // 深浅颜色：整块按力度淡化到亮/暗极（与 shader MAX_FILL_FADE 一致）。
            let fade = (1.0 - frac) * 0.5;
            let target = if crate::theme::dark_mode() {
                egui::Color32::BLACK
            } else {
                egui::Color32::WHITE
            };
            painter.rect_filled(rect, 0.0, mix_color(color, target, fade));
        } else {
            painter.rect_filled(rect, 0.0, unfilled);
            let fill_rect = if velocity_fill_mode == 1 {
                // 从左向右。
                egui::Rect::from_min_max(
                    rect.min,
                    egui::pos2(rect.min.x + rect.width() * frac, rect.max.y),
                )
            } else {
                // 底部向上（默认；横纵向 PR 都按屏幕方向）。
                egui::Rect::from_min_max(
                    egui::pos2(rect.min.x, rect.max.y - rect.height() * frac),
                    rect.max,
                )
            };
            painter.rect_filled(fill_rect, 0.0, color);
        }
        if note_outline || velocity_fill_mode != 2 {
            painter.rect_stroke(
                rect,
                0.0,
                egui::Stroke::new(1.0, border),
                egui::StrokeKind::Inside,
            );
        }
    }

    // ── 永久 MIRINAE 区域对象轮廓：选中高亮整圈；非激活区域只画轮廓/首锚点环 ──
    if let Some(model) = model_regions {
        let is_line = effective_tool == crate::widgets::tools_panel::Tool::Line;
        if effective_tool.is_selection_tool() || is_line {
            super::region_objects::paint_regions(
                painter,
                content_rect,
                view,
                model,
                selected,
                track_visible,
                if is_line { active_region_id } else { None },
                region_preview,
                hovered_region,
            );
        }
    }

    // ── Draw selection box on TOP of GPU content ──
    let mut sel_action = None;
    // marquee::draw_marquee_box
    if effective_tool.is_selection_tool() {
        let vertical = effective_tool == crate::widgets::tools_panel::Tool::SelectVertical;
        super::marquee::draw_marquee_box(
            ui,
            content_rect,
            music_rect,
            view,
            quantize,
            ppq,
            bar_line_data,
            "sel_drag",
            crate::theme::contrast_fg(),
            crate::theme::contrast_fg(),
            vertical,
        );
    } else if effective_tool == crate::widgets::tools_panel::Tool::Eraser {
        super::marquee::draw_marquee_box(
            ui,
            content_rect,
            music_rect,
            view,
            quantize,
            ppq,
            bar_line_data,
            "eraser_drag",
            crate::theme::danger(),
            crate::theme::danger(),
            false,
        );
    }

    // ── 锚点线工具（直线/剪刀）：线、锚点与生成/切割位置预览 ──
    match effective_tool {
        crate::widgets::tools_panel::Tool::Line => {
            if let Some(region) = region {
                super::region_tool::paint(
                    ui,
                    painter,
                    content_rect,
                    view,
                    region,
                    super::region_tool::is_drawing(ui),
                    ui.input(|i| i.pointer.hover_pos()),
                );
            }
        }
        crate::widgets::tools_panel::Tool::Scissors => {
            if let Some(line) = scissors_line {
                super::anchor_line::paint_line(
                    painter,
                    content_rect,
                    view,
                    line,
                    crate::theme::accent(),
                );
                let cuts = yinhe_editor_core::quantize::line_cuts(
                    line.start,
                    line.end,
                    quantize,
                    ppq,
                    bar_line_data,
                );
                super::anchor_line::paint_scissors_cuts(painter, content_rect, view, &cuts);
            }
        }
        _ => {}
    }
    // 已提交的持久选框：任意工具下均保持可见。
    // 悬停网格按钮时切换为「网格预览」：强调色选框 + 量化网格线，
    // 预览即将按哪个网格切割（与切割用的已解析量化同源；Off 无网格不预览）。
    let grid_interval = quantize.tick_interval(ppq);
    let grid_preview = grid_interval > 0
        && ui.data_mut(|d| {
            d.get_temp::<bool>(egui::Id::unique(
                crate::widgets::selection_actions::GRID_PREVIEW_HOVER_ID,
            ))
            .unwrap_or(false)
        });
    {
        let eff_rects = sel_rect.effective_rects();
        if !eff_rects.is_empty() {
            let persisted_pixel_rects: Vec<egui::Rect> = eff_rects
                .iter()
                .map(|&(t_start, t_end, key_lo, key_hi)| {
                    crate::selection::drag::music_sel_to_pixel_rect(
                        view, t_start, t_end, key_lo, key_hi,
                    )
                })
                .collect();
            let (fill_color, stroke_color) = if grid_preview {
                (crate::theme::accent(), crate::theme::accent())
            } else {
                (crate::theme::contrast_fg(), crate::theme::contrast_fg())
            };
            {
                let kb_w_shift = if view.is_vertical() {
                    0.0
                } else {
                    music_rect.min.x - content_rect.min.x
                };
                let music_rect_local = egui::Rect::from_min_max(
                    egui::pos2(0.0, 0.0),
                    egui::pos2(music_rect.width(), music_rect.height()),
                );
                for &r in &persisted_pixel_rects {
                    let shifted = egui::Rect::from_min_max(
                        egui::pos2(r.min.x - kb_w_shift, r.min.y),
                        egui::pos2(r.max.x - kb_w_shift, r.max.y),
                    );
                    if shifted.intersects(music_rect_local) {
                        crate::selection::draw::draw(
                            ui.painter(),
                            music_rect,
                            shifted,
                            fill_color,
                            stroke_color,
                        );
                    }
                }
            }
            if grid_preview {
                let main_len = if view.is_vertical() {
                    music_rect.height()
                } else {
                    music_rect.width()
                };
                for &(t0, t1, kl, kh) in &eff_rects {
                    paint_rect_grid(
                        painter,
                        content_rect,
                        view,
                        t0,
                        t1,
                        kl,
                        kh,
                        grid_interval,
                        main_len,
                    );
                }
            }
            // 自由变换工具：在选区并集包围盒上绘制 8 个缩放手柄。
            if effective_tool == crate::widgets::tools_panel::Tool::Transform
                && let Some(bounds) = super::transform_handle::union_bounds(&eff_rects)
            {
                let pixel = crate::selection::drag::music_sel_to_pixel_rect(
                    view, bounds.0, bounds.1, bounds.2, bounds.3,
                );
                let handle_painter = painter.with_clip_rect(music_rect);
                let size = egui::vec2(
                    super::transform_handle::HANDLE_SIZE,
                    super::transform_handle::HANDLE_SIZE,
                );
                for (_, local_center) in super::transform_handle::centers(pixel) {
                    let center = content_rect.min + local_center.to_vec2();
                    let handle_rect = egui::Rect::from_center_size(center, size);
                    handle_painter.rect_filled(handle_rect, 1.0, crate::theme::accent());
                    handle_painter.rect_stroke(
                        handle_rect,
                        1.0,
                        egui::Stroke::new(1.0, crate::theme::island_bg()),
                        egui::StrokeKind::Inside,
                    );
                }
            }
        }
    }

    // ── 浮动工具条：剪刀用锚点线 bbox 定位；MIRINAE 手势松手自动提交，不再弹对号 ──
    let scissors_buttons = [(ICON_CHECK, SelectionAction::ScissorsConfirm)];
    let bar_spec: Option<(&[BarButton], Option<egui::Rect>)> = match effective_tool {
        crate::widgets::tools_panel::Tool::Select
        | crate::widgets::tools_panel::Tool::SelectVertical
        | crate::widgets::tools_panel::Tool::Transform
        | crate::widgets::tools_panel::Tool::Line
        | crate::widgets::tools_panel::Tool::Riff => None,
        crate::widgets::tools_panel::Tool::Scissors => scissors_line.map(|l| {
            (
                &scissors_buttons[..],
                Some(super::anchor_line::pixel_bbox(view, l)),
            )
        }),
        _ => None,
    };
    if let Some((buttons, rect)) = bar_spec
        && let Some(action) = crate::widgets::selection_actions::show(ui, music_rect, rect, buttons)
    {
        sel_action = Some(action);
    }

    // ── Time ruler ──（ruler 贴内容顶部，便于查看/跳转）
    // time_ruler::interactive_ruler
    if let Some(midi) = midi
        && let Some(tpb_val) = midi.ticks_per_beat()
    {
        let (def_num, def_den) = midi.time_sig_default();
        let sig_events = midi.time_sig_events();
        let content_y = content_rect.min.y;
        let content_bottom = content_rect.max.y;
        let content_right_x = rect.max.x - crate::widgets::scrollbar::SCROLLBAR_W;
        let ruler_rect = if view.is_vertical() {
            egui::Rect::from_min_max(
                egui::pos2(rect.min.x, content_y),
                egui::pos2(rect.min.x + RULER_H, content_bottom),
            )
        } else {
            // 横向：ruler 从 PR 顶部开始；键盘与右上角空白同带。
            let ruler_y0 = rect.min.y;
            let ruler_y1 = ruler_y0 + RULER_H;
            let left_corner = egui::Rect::from_min_max(
                egui::pos2(rect.min.x, ruler_y0),
                egui::pos2(rect.min.x + view.keyboard_width(), ruler_y1),
            );
            ui.painter()
                .rect_filled(left_corner, 0.0, crate::theme::island_bg());
            let corner_rect = egui::Rect::from_min_max(
                egui::pos2(content_right_x, ruler_y0),
                egui::pos2(rect.max.x, ruler_y1),
            );
            ui.painter()
                .rect_filled(corner_rect, 0.0, crate::theme::island_bg());
            egui::Rect::from_min_max(
                egui::pos2(rect.min.x + view.keyboard_width(), ruler_y0),
                egui::pos2(content_right_x, ruler_y1),
            )
        };
        let outcome = crate::widgets::time_ruler::interactive_ruler(
            ui,
            ruler_rect,
            view,
            tpb_val,
            def_num,
            def_den,
            sig_events,
            |tick| crate::view_interaction::snap_tick(tick, quantize, ppq, bar_line_data),
            "piano_ruler",
            cursor_tick,
            is_playing,
        );
        if outcome.jumped {
            selected.clear_rects();
            sel_rect.clear();
        }
        let _ = tpb_val;
    }

    // ── 固定 Clip 边界行 + 可选事件行（横向 PR）──
    let mut event_row_edit: Option<crate::widgets::event_rows_edit::EventRowEdit> = None;
    let mut clip_resize: Option<(u16, u32, u32, u32)> = None;
    if event_rows_rect.height() > 0.0 {
        // 顶部固定行与垂直滚动条之间的夹角补底，避免露出窗口底色。
        let row_corner = egui::Rect::from_min_max(
            egui::pos2(event_rows_rect.max.x, event_rows_rect.min.y),
            egui::pos2(rect.max.x, event_rows_rect.max.y),
        );
        painter.rect_filled(row_corner, 0.0, crate::theme::island_bg());
        let clip_h = if clip_mode {
            crate::theme::CLIP_ROW_H.min(event_rows_rect.height())
        } else {
            0.0
        };
        let clip_rect = egui::Rect::from_min_max(
            event_rows_rect.min,
            egui::pos2(event_rows_rect.max.x, event_rows_rect.min.y + clip_h),
        );
        if clip_h > 0.0 {
            ui.painter().rect_filled(
                clip_rect,
                0.0,
                if clip_mode {
                    crate::theme::accent_soft()
                } else {
                    crate::theme::control_bg()
                },
            );
            // Clip 栏左侧键盘列上方的占位：填充夹角，不留下空控件。
            let clip_header = egui::Rect::from_min_max(
                clip_rect.min,
                egui::pos2(clip_rect.min.x + view.keyboard_width(), clip_rect.max.y),
            );
            ui.painter().rect_filled(
                clip_header,
                0.0,
                if clip_mode {
                    crate::theme::accent_soft()
                } else {
                    crate::theme::control_bg()
                },
            );
            ui.painter().text(
                clip_header.center(),
                egui::Align2::CENTER_CENTER,
                rust_i18n::t!("tool_bar.scope.clip").as_ref(),
                egui::FontId::proportional(crate::theme::SMALL_LABEL_FONT),
                crate::theme::text_muted(),
            );
        }
        if clip_mode && let Some(row) = clip_row {
            // 预览跨帧复用（稳定 Id），松手后多保留一帧：resize 命令要等本帧
            // 绘制之后才落地，立刻清预览会先闪回旧边界再跳到新边界。
            let preview_id = egui::Id::unique(("pr_clip_preview", row.clip.id));
            let sticky_id = egui::Id::unique(("pr_clip_preview_sticky", row.clip.id));
            if ui.data(|d| d.get_temp::<bool>(sticky_id)).unwrap_or(false) {
                ui.data_mut(|d| {
                    d.remove::<(u32, u32)>(preview_id);
                    d.remove::<bool>(sticky_id);
                });
            }
            // Clip 栏也允许缩放：指针在行内时滚轮/捏合沿时间轴缩放。
            if let Some(pos) = ui.input(|i| i.pointer.hover_pos())
                && clip_rect.contains(pos)
            {
                let zoom = ui.input(|i| i.zoom_delta());
                if (zoom - 1.0).abs() > 0.001 {
                    view.zoom_around_x(pos.x - rect.min.x, zoom);
                    view.base.dirty = true;
                    ui.ctx().request_repaint();
                }
                let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                if scroll.abs() > 0.5 {
                    let factor = if scroll > 0.0 { 1.0 / 1.1 } else { 1.1 };
                    view.zoom_around_x(pos.x - rect.min.x, factor);
                    view.base.dirty = true;
                    ui.ctx().request_repaint();
                }
            }
            let color = egui::Color32::from_rgb(
                (row.color[0].clamp(0.0, 1.0) * 255.0) as u8,
                (row.color[1].clamp(0.0, 1.0) * 255.0) as u8,
                (row.color[2].clamp(0.0, 1.0) * 255.0) as u8,
            );
            let preview: (u32, u32) = ui
                .data(|d| d.get_temp(preview_id))
                .unwrap_or((row.clip.start_tick, row.clip.end_tick));
            let x0 = rect.min.x + view.tick_to_x(preview.0 as f64);
            let x1 = rect.min.x + view.tick_to_x(preview.1 as f64);
            // 色块只铺在音乐区：左侧键盘列/CLIP 占位夹角不属于 Clip。
            let music_left = if view.is_vertical() {
                clip_rect.min.x
            } else {
                clip_rect.min.x + view.keyboard_width()
            };
            let band = egui::Rect::from_min_max(
                egui::pos2(x0.max(music_left), clip_rect.min.y),
                egui::pos2(x1.min(clip_rect.max.x), clip_rect.max.y),
            );
            if band.max.x > band.min.x {
                ui.painter().rect_filled(
                    band,
                    0.0,
                    egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 32),
                );
            }
            for x in [x0, x1] {
                if x >= music_left && x <= clip_rect.max.x {
                    ui.painter().line_segment(
                        [
                            egui::pos2(x, clip_rect.min.y),
                            egui::pos2(x, clip_rect.max.y),
                        ],
                        egui::Stroke::new(2.0, color),
                    );
                }
            }
            ui.painter().text(
                egui::pos2(band.min.x + 4.0, clip_rect.center().y),
                egui::Align2::LEFT_CENTER,
                row.clip.display_name(),
                egui::FontId::proportional(crate::theme::SMALL_LABEL_FONT),
                crate::theme::contrast_fg(),
            );

            // 左右边界拖动：拖动期间用 memory 中的 preview，释放时回传 resize。
            for (side, x) in [(0usize, x0), (1usize, x1)] {
                if !(music_left..=clip_rect.max.x).contains(&x) {
                    continue;
                }
                let handle = egui::Rect::from_center_size(
                    egui::pos2(x, clip_rect.center().y),
                    egui::vec2(9.0, clip_rect.height().max(8.0)),
                );
                let resp = ui.interact(
                    handle,
                    ui.scope_id().with(("pr_clip_boundary", row.clip.id, side)),
                    egui::Sense::drag(),
                );
                if resp.dragged()
                    && let Some(pos) = resp.interact_pointer_pos()
                {
                    let t = crate::view_interaction::snap_tick(
                        view.x_to_tick(pos.x - rect.min.x),
                        quantize,
                        ppq,
                        bar_line_data,
                    )
                    .max(0.0) as u32;
                    let mut next = preview;
                    if side == 0 {
                        next.0 = t;
                    } else {
                        next.1 = t;
                    }
                    ui.data_mut(|d| d.insert_temp(preview_id, next));
                }
                if resp.drag_stopped() {
                    let (s0, s1): (u32, u32) = ui
                        .data(|d| d.get_temp(preview_id))
                        .unwrap_or((row.clip.start_tick, row.clip.end_tick));
                    // 保留最终预览一帧，等模型更新后由下一帧开头清除。
                    ui.data_mut(|d| {
                        d.insert_temp(preview_id, (s0, s1));
                        d.insert_temp(sticky_id, true);
                    });
                    clip_resize = Some((row.track, row.clip.id, s0, s1));
                }
            }
        }
        let rest = egui::Rect::from_min_max(
            egui::pos2(event_rows_rect.min.x, event_rows_rect.min.y + clip_h),
            event_rows_rect.max,
        );
        if rest.height() > 0.0
            && let Some(c) = conductor
            && let Some(tpb_val) = tpb
        {
            let (def_num, def_den) = midi.map(|m| m.time_sig_default()).unwrap_or((4, 2));
            let sig_events = midi.map(|m| m.time_sig_events()).unwrap_or(&[]);
            let rows = crate::widgets::event_rows::show(
                ui,
                event_rows,
                playback,
                crate::widgets::event_rows::EventRowsData {
                    markers: &c.markers,
                    time_sig: &c.time_sig,
                    key_sig: &c.key_sig,
                    chords: &c.chord,
                    lyrics: &c.lyrics,
                    tempos: &c.tempo.events,
                    default_bpm: midi.map(|m| m.default_bpm()).unwrap_or(120.0),
                },
                view,
                rest,
                tpb_val,
                def_num,
                def_den,
                sig_events,
                &|tick| crate::view_interaction::snap_tick(tick, quantize, ppq, bar_line_data),
                "piano_event_rows",
                cursor_tick,
            );
            event_row_edit = rows.event_edit;
            if rows.jumped {
                selected.clear_rects();
                sel_rect.clear();
            }
        }
    }

    // Events 菜单放在键盘列顶部（标尺左端）；必须在 ruler 背景之后绘制，
    // 否则会被 ruler 的左下角补底覆盖。
    if !view.is_vertical() {
        let controls_rect = egui::Rect::from_min_max(
            egui::pos2(rect.min.x, rect.min.y),
            egui::pos2(rect.min.x + view.keyboard_width(), rect.min.y + RULER_H),
        );
        crate::widgets::event_rows::controls(ui, controls_rect, event_rows);
    }

    (sel_action, event_row_edit, clip_resize, key_select_req)
}

/// 纵向瀑布流：指针在底部键盘条上时，滚轮/触控板沿音高轴（屏幕 X）缩放。
fn keyboard_zoom(
    ui: &egui::Ui,
    view: &mut PianoRollView,
    kb_rect: egui::Rect,
    content_rect: egui::Rect,
) {
    if !crate::view_interaction::pointer_hits(ui, kb_rect) {
        return;
    }
    crate::widgets::hint::set(ui.ctx(), rust_i18n::t!("hint.pr.keyboard_zoom"));
    let pos = ui.input(|i| i.pointer.hover_pos().unwrap_or_default());
    let anchor = pos.x - content_rect.min.x;
    let mut changed = false;

    let pinch = ui.input(|i| i.zoom_delta());
    if (pinch - 1.0).abs() > 0.001 {
        view.zoom_around_x(anchor, pinch);
        changed = true;
    }
    let scroll = ui.input(|i| i.smooth_scroll_delta.y);
    if scroll.abs() > 0.5 {
        let factor = if scroll > 0.0 { 1.0 / 1.1 } else { 1.1 };
        view.zoom_around_x(anchor, factor);
        changed = true;
    }

    if changed {
        view.base.dirty = true;
        ui.ctx().request_repaint();
    }
}

/// 在选框范围内画量化网格线（仅主轴方向：横向画竖线、纵向画横线），
/// 按可见范围裁剪。网格间距不足 1px 时跳过（画出来是一片纯色）。
///
/// `main_len` = 主轴视口长度（横向 = 音乐区宽，纵向 = 内容高）。
/// 供 transport bar 网格按钮的悬停预览使用（与切割用的已解析量化同源）。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
fn paint_rect_grid(
    painter: &egui::Painter,
    content_rect: egui::Rect,
    view: &PianoRollView,
    t_start: f64,
    t_end: f64,
    key_lo: u8,
    key_hi: u8,
    interval: u32,
    main_len: f32,
) {
    if interval == 0 {
        return;
    }
    // 网格间距不足 1px 时画出来是一片纯色，跳过内部线。
    if f64::from(interval) * view.base.pixels_per_tick < 1.0 {
        return;
    }
    let (vis0, vis1) = view.visible_main_range(main_len);
    let lo = t_start.max(vis0).max(0.0);
    let hi = t_end.min(vis1);
    if hi <= lo {
        return;
    }
    // 副轴覆盖范围：只覆盖可见（非隐藏）行，与选框/音阶键盘一致。
    let (cross0, cross1) = {
        let (a, b) = view.keys_to_cross_span(key_lo, key_hi);
        (a.min(b), a.max(b))
    };
    let stroke = egui::Stroke::new(1.0, crate::theme::accent().gamma_multiply(0.55));
    let interval_f = interval as f64;
    let mut t = (lo / interval_f).ceil() * interval_f;
    while t <= hi {
        let main_px = crate::selection::drag::tick_to_main_px_dir(view, t);
        let (a, b) = if view.is_vertical() {
            (
                egui::pos2(content_rect.min.x + cross0, content_rect.min.y + main_px),
                egui::pos2(content_rect.min.x + cross1, content_rect.min.y + main_px),
            )
        } else {
            (
                egui::pos2(content_rect.min.x + main_px, content_rect.min.y + cross0),
                egui::pos2(content_rect.min.x + main_px, content_rect.min.y + cross1),
            )
        };
        painter.line_segment([a, b], stroke);
        t += interval_f;
    }
}
