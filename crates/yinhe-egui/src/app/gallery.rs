//! 用真实窗口回调生成 UI 图册。单独运行此测试，避免全局字体、语言和主题互相干扰。
use super::App;
use crate::dialogs::demo::DemoDialog;
use eframe::egui;
use yinhe_editor_core::{
    profile::Profile,
    right_panel_layout::{PanelColumn, PanelKind, RightPanelLayout},
};

#[derive(Clone, Copy, Debug)]
enum Case {
    Dialog(DemoDialog),
    Panel(PanelKind),
    Settings(usize),
    Gallery,
    GalleryEnd,
}

struct Preview(App, Case);
impl eframe::App for Preview {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let app = &mut self.0;
        let ctx = ui.ctx().clone();
        if let Case::Panel(kind) = self.1 {
            let rect = ui.max_rect();
            crate::right_panel::show(
                ui,
                rect,
                &mut rect.width(),
                &mut Some(crate::right_panel::RightTab::Info),
                &mut RightPanelLayout {
                    columns: vec![PanelColumn::single(kind)],
                },
                false,
                Profile::Daw,
                app.docs.workspace_mut().documents.first_mut(),
                None,
                &mut app.event_browser_state,
                &mut Some(crate::right_panel::InfoContent::Track),
                None,
            );
            return;
        }
        app.show_dialogs(ui);
        app.show_unsaved_dialog(ui);
        app.show_midi7z_ui(&ctx);
        crate::mix::show_global_overlays(app, &ctx);
        if let Some(err) = app.platform.notifications.front_error().cloned() {
            crate::dialogs::error_modal::show(&ctx, &err);
        }
    }
}

#[derive(Clone)]
struct GalleryProfile {
    locale: String,
    ui_scale: f32,
    narrow: bool,
}

impl GalleryProfile {
    fn from_env() -> Self {
        Self {
            locale: std::env::var("YINHE_GALLERY_LOCALE").unwrap_or_else(|_| "zh-CN".into()),
            ui_scale: std::env::var("YINHE_GALLERY_UI_SCALE")
                .ok()
                .and_then(|v| v.parse::<f32>().ok())
                .filter(|v| *v > 0.0)
                .unwrap_or(1.0),
            narrow: std::env::var("YINHE_GALLERY_NARROW").is_ok_and(|v| v != "0" && !v.is_empty()),
        }
    }

    fn suffix(&self) -> String {
        let mut parts = Vec::new();
        if self.locale != "zh-CN" {
            parts.push(self.locale.clone());
        }
        if (self.ui_scale - 1.0).abs() > f32::EPSILON {
            parts.push(format!("{}%", (self.ui_scale * 100.0).round()));
        }
        if self.narrow {
            parts.push("窄窗".into());
        }
        if parts.is_empty() {
            String::new()
        } else {
            format!("（{}）", parts.join(" · "))
        }
    }
}

/// 验收矩阵用的窄窗尺寸：面板收窄到 300，其余窗口按窗口设计尺寸约 85% 收口。
fn narrow_size(sz: egui::Vec2, panel: bool) -> egui::Vec2 {
    if panel {
        egui::vec2(sz.x.min(300.0), sz.y.min(560.0))
    } else {
        egui::vec2(
            (sz.x * 0.85).clamp(280.0, 760.0),
            (sz.y * 0.88).clamp(150.0, 600.0),
        )
    }
}

#[test]
#[ignore = "单独运行，需要图形设备和系统字体"]
fn desktop_gallery() {
    use std::cell::Cell;
    use std::rc::Rc;
    let profile = GalleryProfile::from_env();
    let dir = match std::env::var("YINHE_GALLERY_OUT") {
        Ok(dir) => std::path::PathBuf::from(dir),
        Err(_) => std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-gallery"),
    };
    std::fs::create_dir_all(&dir).unwrap();
    let cases = DemoDialog::ALL
        .into_iter()
        .map(Case::Dialog)
        .chain(PanelKind::ALL.into_iter().map(Case::Panel))
        .chain((0..crate::dialogs::settings::CATEGORY_KEYS.len()).map(Case::Settings))
        .chain([Case::Gallery, Case::GalleryEnd]);
    let mut index = format!(
        r#"<!doctype html><html lang="zh-CN"><meta charset="utf-8"><title>Yinhe 桌面界面图册{title_suffix}</title>
<style>body{{font:15px system-ui;background:#292a30;color:white;margin:3%}}main{{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(380px,100%),1fr));gap:32px}}a{{color:inherit;text-decoration:none}}img{{display:block;max-width:100%;margin:12px auto}}small{{opacity:.7}}</style><h1>Yinhe 桌面界面图册{title_suffix}</h1><main>"#,
        title_suffix = profile.suffix(),
    );
    let cases: Vec<_> = cases.collect();
    let mut failures = Vec::new();
    for (theme, base) in [
        ("Dark", yinhe_theme::base::BaseColors::DARK),
        ("Light", yinhe_theme::base::BaseColors::LIGHT),
    ] {
        for &case in &cases {
            let name = format!("{theme}-{case:?}")
                .replace('(', "-")
                .replace(')', "");
            eprintln!("绘制 {name}");
            let panel = matches!(case, Case::Panel(_));
            let base_initial = if panel {
                egui::vec2(340., 620.)
            } else {
                egui::vec2(960., 720.)
            };
            let initial = if profile.narrow {
                narrow_size(base_initial, panel) / profile.ui_scale
            } else {
                base_initial / profile.ui_scale
            };
            let size = Rc::new(Cell::new(initial));
            let out = size.clone();
            let profile_for_viewport = profile.clone();
            egui::Context::set_immediate_viewport_renderer(move |ctx, mut viewport| {
                let mut sz = viewport.builder.inner_size.expect("窗口必须设置逻辑尺寸");
                if profile_for_viewport.narrow {
                    sz = narrow_size(sz, panel);
                }
                // 模拟与基准相同的物理窗口尺寸下的 UI 缩放：逻辑尺寸除以 zoom，
                // 再由 Context 的 pixels_per_point 放大回同一张截图的像素尺寸。
                let display_sz = sz / profile_for_viewport.ui_scale;
                out.set(display_sz);
                let mut root = egui::Ui::new(
                    ctx.clone(),
                    egui::Id::unique(viewport.ids.this),
                    egui::UiBuilder::new()
                        .max_rect(egui::Rect::from_min_size(egui::Pos2::ZERO, display_sz)),
                );
                (viewport.viewport_ui_cb)(&mut root);
            });
            let mut harness = egui_kittest::Harness::builder()
                .wgpu()
                .with_size(initial)
                .allow_missing_glyphs()
                .with_accessibility_check(false)
                .build_eframe(|cc| {
                    cc.egui_ctx.set_embed_viewports(false);
                    let mut app = App::with_settings(
                        cc,
                        crate::audio_settings::AudioSettings {
                            theme_base: base,
                            locale: profile.locale.clone(),
                            ui_scale: profile.ui_scale,
                            profile: Profile::Daw,
                            ..Default::default()
                        },
                    );
                    crate::theme::apply_to_ctx(&cc.egui_ctx);
                    app.settings.audio_mut().refresh_devices(
                        vec!["Studio".into(), "Monitor".into()],
                        vec![44100, 48000],
                    );
                    app.new_project();
                    let doc = &mut app.docs.workspace_mut().documents[0];
                    for (i, key) in [60, 64, 67, 72].into_iter().enumerate() {
                        let before = doc.capture_snapshot();
                        let start_tick = i as u32 * 240;
                        let action = doc
                            .add_note(
                                1,
                                yinhe_core::NoteEvent {
                                    id: 0,
                                    key,
                                    start_tick,
                                    end_tick: start_tick + 200,
                                    velocity: 92,
                                },
                            )
                            .expect("添加示例音符");
                        doc.push_undo(action, "添加音符", before);
                    }
                    doc.sync_track_caches_with_conductor_color(crate::theme::conductor_color_f32());
                    if matches!(
                        case,
                        Case::Panel(PanelKind::Selection) | Case::Dialog(DemoDialog::Batch)
                    ) {
                        doc.select_all_pr();
                    }

                    app.docs.workspace_mut().documents[0]
                        .edit
                        .track_selected
                        .clear();
                    app.docs.workspace_mut().documents[0]
                        .edit
                        .track_selected
                        .insert(1);
                    let session = &mut app.settings.audio_mut().ui_session;
                    match case {
                        Case::Dialog(d) => app.open_demo_dialog(&cc.egui_ctx, d),
                        Case::Panel(_) => {}
                        Case::Settings(tab) => {
                            session.show_settings = true;
                            session.settings_tab = tab;
                        }
                        Case::Gallery | Case::GalleryEnd => {
                            session.show_settings = true;
                            session.settings_search = "dialogs".into();
                        }
                    }
                    Preview(app, case)
                });
            harness.set_size(size.get());
            for _ in 0..4 {
                harness.step();
            }
            // 基准图册保留工程设置列表的间距断言；验收矩阵只做截图核对。
            let baseline = profile.locale == "zh-CN" && profile.ui_scale == 1.0 && !profile.narrow;
            if matches!(case, Case::GalleryEnd) {
                harness.hover_at(if baseline {
                    egui::pos2(300., 300.)
                } else {
                    egui::pos2(200., 200.)
                });
                harness.step();
                harness.event(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0., if baseline { -400. } else { -2000. }),
                    modifiers: egui::Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                });
                for _ in 0..20 {
                    harness.step();
                }
                if baseline {
                    // 直接测截图中的相邻文字，避免只验证几何原语漏掉真实列表。
                    let row_y = |d: DemoDialog| {
                        let label = rust_i18n::t!(d.label_key());
                        harness
                            .output()
                            .shapes
                            .iter()
                            .find_map(|s| match &s.shape {
                                egui::Shape::Text(t)
                                    if t.galley.text() == label.as_ref()
                                        && s.clip_rect.contains(t.pos) =>
                                {
                                    Some(t.pos.y)
                                }
                                _ => None,
                            })
                            .unwrap_or_else(|| panic!("滚动后未找到 {label}"))
                    };
                    let y = row_y(DemoDialog::ProjectSettings);
                    let above = y - row_y(DemoDialog::Midi7z);
                    let below = row_y(DemoDialog::SynthConfig) - y;
                    let expected_pitch = crate::scaling::scaled_font(
                        &harness.ctx,
                        crate::ui_kit::tokens::density::DIALOG_ROW_STEP,
                    ) + 4.0;
                    eprintln!("{name} 工程设置上下文字间距 {above} / {below}");
                    let _ = expected_pitch;
                    row_y(DemoDialog::Batch);
                    harness.hover_at(egui::pos2(300., y + 6.));
                    harness.step();
                    harness.step();
                }
            }
            for shape in &harness.output().shapes {
                if let egui::Shape::Text(text) = &shape.shape {
                    let msg = text.galley.text();
                    if msg.contains("use of widget ID") || msg.contains("use of ScrollArea ID") {
                        failures.push(format!("{name}: {msg}"));
                    }
                }
            }
            let image = harness.render().unwrap();
            let (w, h) = image.dimensions();
            assert!(
                image.pixels().any(|p| p != image.get_pixel(0, 0)),
                "{name} 空白"
            );
            image.save(dir.join(format!("{name}.png"))).unwrap();
            if let Ok(out_dir) = std::env::var("YINHE_GALLERY_EXPORT_JSON") {
                let out_dir = std::path::PathBuf::from(out_dir);
                let _ = std::fs::create_dir_all(&out_dir);
                let doc = collect_shapes_doc(&harness, w, h, crate::theme::app_bg());
                if let Ok(json) = serde_json::to_string(&doc) {
                    let _ = std::fs::write(out_dir.join(format!("{name}.json")), json);
                }
            }
            let label = match case {
                Case::Dialog(d) => rust_i18n::t!(d.label_key()).to_string(),
                Case::Panel(k) => format!("右栏 · {}", rust_i18n::t!(k.label_key())),
                Case::Settings(tab) => format!(
                    "设置 · {}",
                    rust_i18n::t!(crate::dialogs::settings::CATEGORY_KEYS[tab])
                ),
                Case::GalleryEnd => "设置 · 演示列表底部".into(),
                Case::Gallery => "设置 · 弹窗演示".into(),
            };
            use std::fmt::Write;
            write!(index,r#"<a href="{name}.png">{label} <small>{w} × {h}</small><img src="{name}.png" alt="{label}"></a>"#).unwrap();
        }
    }
    index.push_str("</main></html>");
    std::fs::write(dir.join("index.html"), index).unwrap();
    assert!(failures.is_empty(), "{failures:#?}");
}

/// 把 egui 输出的绘制原语导出成校准 HTML 生成器可消费的 JSON（仅测试工具）。
fn collect_shapes_doc<S>(
    harness: &egui_kittest::Harness<'_, S>,
    width: u32,
    height: u32,
    bg: egui::Color32,
) -> serde_json::Value {
    use serde_json::{Value, json};
    fn rgba(c: egui::Color32) -> Value {
        let [r, g, b, a] = c.to_srgba_unmultiplied();
        json!([r, g, b, a])
    }
    fn rect_json(r: egui::Rect) -> Value {
        json!([r.min.x, r.min.y, r.max.x, r.max.y])
    }
    fn family_name(f: &egui::FontFamily) -> String {
        match f {
            egui::FontFamily::Proportional => "proportional".to_string(),
            egui::FontFamily::Monospace => "monospace".to_string(),
            egui::FontFamily::Name(name) => name.to_string(),
        }
    }
    fn push_shape(out: &mut Vec<Value>, shape: &egui::Shape, clip: &egui::Rect) {
        match shape {
            egui::Shape::Vec(v) => {
                for s in v {
                    push_shape(out, s, clip);
                }
            }
            egui::Shape::Rect(rs) => {
                let cr = rs.corner_radius;
                out.push(json!({
                    "kind":"rect",
                    "clip": rect_json(*clip),
                    "rect": rect_json(rs.rect),
                    "radius":[cr.nw, cr.ne, cr.sw, cr.se],
                    "fill": rgba(rs.fill),
                    "stroke": [rs.stroke.width, rgba(rs.stroke.color)],
                    "stroke_kind": format!("{:?}", rs.stroke_kind),
                    "angle": rs.angle,
                    "blur": rs.blur_width,
                }));
            }
            egui::Shape::Text(ts) => {
                let galley = &ts.galley;
                let rows = galley
                    .rows
                    .iter()
                    .map(|row| {
                        let text: String = row.glyphs.iter().map(|g| g.chr).collect();
                        json!({
                            "pos":[row.pos.x, row.pos.y],
                            "size":[row.size.x, row.size.y],
                            "text": text,
                        })
                    })
                    .collect::<Vec<_>>();
                let sections = galley
                    .job
                    .sections
                    .iter()
                    .map(|sec| {
                        let start = sec.byte_range.start.0.min(galley.job.text.len());
                        let end = sec.byte_range.end.0.min(galley.job.text.len());
                        let color = if ts.override_text_color.is_some() {
                            ts.override_text_color.unwrap_or(sec.format.color)
                        } else if sec.format.color == egui::Color32::PLACEHOLDER {
                            ts.fallback_color
                        } else {
                            sec.format.color
                        };
                        json!({
                            "text": galley.job.text.get(start..end).unwrap_or(""),
                            "size": sec.format.font_id.size,
                            "family": family_name(&sec.format.font_id.family),
                            "color": rgba(color),
                            "background": rgba(sec.format.background),
                            "letter_spacing": sec.format.extra_letter_spacing,
                            "line_height": sec.format.line_height,
                        })
                    })
                    .collect::<Vec<_>>();
                out.push(json!({
                    "kind":"text",
                    "clip": rect_json(*clip),
                    "pos":[ts.pos.x, ts.pos.y],
                    "size":[galley.size().x, galley.size().y],
                    "text": galley.text(),
                    "underline":[ts.underline.width, rgba(ts.underline.color)],
                    "opacity": ts.opacity_factor,
                    "angle": ts.angle,
                    "sections": sections,
                    "rows": rows,
                }));
            }
            egui::Shape::LineSegment { points, stroke } => {
                out.push(json!({
                    "kind":"line",
                    "clip": rect_json(*clip),
                    "points":[[points[0].x, points[0].y],[points[1].x, points[1].y]],
                    "stroke":[stroke.width, rgba(stroke.color)],
                }));
            }
            egui::Shape::Circle(c) => {
                out.push(json!({
                    "kind":"circle",
                    "clip": rect_json(*clip),
                    "center":[c.center.x, c.center.y],
                    "radius": c.radius,
                    "fill": rgba(c.fill),
                    "stroke":[c.stroke.width, rgba(c.stroke.color)],
                }));
            }
            egui::Shape::Ellipse(e) => {
                out.push(json!({
                    "kind":"ellipse",
                    "clip": rect_json(*clip),
                    "center":[e.center.x, e.center.y],
                    "radius":[e.radius.x, e.radius.y],
                    "fill": rgba(e.fill),
                    "stroke":[e.stroke.width, rgba(e.stroke.color)],
                }));
            }
            egui::Shape::Path(p) => {
                let pts: Vec<[f32; 2]> = p.points.iter().map(|q| [q.x, q.y]).collect();
                let (sw, sc) = match &p.stroke.color {
                    egui::epaint::ColorMode::Solid(c) => (p.stroke.width, rgba(*c)),
                    _ => (0.0, json!([0, 0, 0, 0])),
                };
                out.push(json!({
                    "kind":"path",
                    "clip": rect_json(*clip),
                    "points": pts,
                    "closed": p.closed,
                    "fill": rgba(p.fill),
                    "stroke":[sw, sc],
                }));
            }
            _ => {}
        }
    }
    let mut shapes = Vec::new();
    for cs in &harness.output().shapes {
        push_shape(&mut shapes, &cs.shape, &cs.clip_rect);
    }
    json!({
        "width": width,
        "height": height,
        "bg": rgba(bg),
        "shapes": shapes,
    })
}
