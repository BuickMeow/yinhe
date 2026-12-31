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

struct Preview(App, Case, bool);
impl eframe::App for Preview {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let app = &mut self.0;
        let ctx = ui.ctx().clone();
        if let Case::Panel(kind) = self.1 {
            let rect = ui.max_rect();
            let columns = if self.2 {
                vec![
                    PanelColumn::single(kind),
                    PanelColumn::single(kind),
                    PanelColumn::single(kind),
                ]
            } else {
                vec![PanelColumn::single(kind)]
            };
            crate::right_panel::show(
                ui,
                rect,
                &mut rect.width(),
                &mut Some(crate::panel_state::RightTab::Info),
                &mut RightPanelLayout { columns },
                &mut RightPanelLayout::default(),
                false,
                Profile::Daw,
                app.docs.workspace_mut().documents.first_mut(),
                Some(app.settings.audio_mut()),
                None,
                &mut app.event_browser_state,
                &mut Some(crate::panel_state::InfoContent::Track),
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
    /// 右栏面板用例按三分栏渲染（YINHE_GALLERY_PANELS=three）。
    three_panel: bool,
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
            three_panel: std::env::var("YINHE_GALLERY_PANELS")
                .is_ok_and(|v| v.eq_ignore_ascii_case("three")),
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
        if self.three_panel {
            parts.push("三分栏".into());
        }
        if parts.is_empty() {
            String::new()
        } else {
            format!("（{}）", parts.join(" · "))
        }
    }
}

/// 立即视口（弹窗、设置窗）按逻辑点向系统申请自己内容所需的尺寸。
/// UI 缩放只提高像素密度（pixels_per_point），不会缩小视口申请到的逻辑区域；
/// 因此离屏渲染必须按申请尺寸给根矩形，否则放大后的弹窗底部会被裁掉。
fn viewport_render_size(
    profile: &GalleryProfile,
    requested: egui::Vec2,
    panel: bool,
) -> egui::Vec2 {
    if profile.narrow {
        narrow_size(requested, panel)
    } else {
        requested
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
fn scaled_viewport_keeps_requested_logical_size() {
    let requested = egui::vec2(480.0, 364.0);
    for scale in [1.0, 1.25, 1.5] {
        let profile = GalleryProfile {
            locale: "zh-CN".into(),
            ui_scale: scale,
            narrow: false,
            three_panel: false,
        };
        assert_eq!(
            viewport_render_size(&profile, requested, false),
            requested,
            "UI 缩放 {scale} 不应缩小弹窗按逻辑点申请的尺寸"
        );
    }
    let narrow = GalleryProfile {
        locale: "zh-CN".into(),
        ui_scale: 1.25,
        narrow: true,
        three_panel: false,
    };
    assert_eq!(
        viewport_render_size(&narrow, requested, false),
        narrow_size(requested, false)
    );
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
            // 面板用例直接渲染在 harness 根 UI，其逻辑宽度就是设计值（340），
            // ui_scale 只提高像素密度、不缩小逻辑区域；不能像弹窗那样除以 scale，
            // 否则会把面板挤成真实运行时不存在的极窄宽度，误报控件越界。
            // 面板用例（含窄窗）渲染在 harness 根 UI，逻辑宽度就是设计值，
            // ui_scale 只提高像素密度、不缩小逻辑区域；弹窗用例仍按 scale 收口。
            let initial = if panel {
                if profile.narrow {
                    narrow_size(base_initial, panel)
                } else {
                    base_initial
                }
            } else if profile.narrow {
                narrow_size(base_initial, panel) / profile.ui_scale
            } else {
                base_initial / profile.ui_scale
            };
            let size = Rc::new(Cell::new(initial));
            let out = size.clone();
            let profile_for_viewport = profile.clone();
            let three_panel = profile.three_panel;
            egui::Context::set_immediate_viewport_renderer(move |ctx, mut viewport| {
                let sz = viewport.builder.inner_size.expect("窗口必须设置逻辑尺寸");
                let display_sz = viewport_render_size(&profile_for_viewport, sz, panel);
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
                            theme_config: None,
                            theme_mode: yinhe_theme::ThemeMode::from_legacy_bg(base.bg),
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
                    {
                        let model = std::sync::Arc::make_mut(&mut doc.data.model);
                        model.sysex_events = vec![
                            yinhe_core::SysexEvent {
                                id: 0,
                                tick: 0,
                                track: 1,
                                status: 0xF0,
                                data: vec![0x7E, 0x7F, 0x09, 0x01, 0xF7],
                            },
                            yinhe_core::SysexEvent {
                                id: 0,
                                tick: 60,
                                track: 1,
                                status: 0xF0,
                                data: vec![
                                    0x41, 0x10, 0x42, 0x12, 0x40, 0x00, 0x7F, 0x00, 0x41, 0xF7,
                                ],
                            },
                            yinhe_core::SysexEvent {
                                id: 0,
                                tick: 120,
                                track: 1,
                                status: 0xF0,
                                data: vec![
                                    0x41, 0x10, 0x42, 0x12, 0x40, 0x1A, 0x15, 0x02, 0x0F, 0xF7,
                                ],
                            },
                            yinhe_core::SysexEvent {
                                id: 0,
                                tick: 180,
                                track: 1,
                                status: 0xF0,
                                data: vec![0x55, 0xAA, 0x12, 0xF7],
                            },
                            yinhe_core::SysexEvent {
                                id: 0,
                                tick: 240,
                                track: 1,
                                status: 0xF7,
                                data: vec![0x80, 0xFF, 0x00],
                            },
                        ];
                        model.ensure_sysex_ids();
                    }
                    doc.sync_track_caches_with_conductor_color(crate::theme::conductor_color_f32());
                    if matches!(
                        case,
                        Case::Panel(PanelKind::Selection) | Case::Dialog(DemoDialog::Batch)
                    ) {
                        doc.edit.track_selected.clear();
                        doc.edit.track_selected.insert(1);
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
                    Preview(app, case, three_panel)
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
                    // 恢复邻行等距/绝对步长/累计偏差/悬停命中/末项可达断言。
                    // 内容区 x 从侧栏右侧开始，避免匹配到侧栏同名导航项。
                    use egui_kittest::kittest::Queryable;
                    const CONTENT_X: f32 = 200.0;
                    let label_of = |d: DemoDialog| rust_i18n::t!(d.label_key()).to_string();
                    let text_rect = |label: &str| -> Option<(egui::Rect, egui::Rect)> {
                        harness.output().shapes.iter().find_map(|s| match &s.shape {
                            egui::Shape::Text(t)
                                if t.galley.text() == label
                                    && t.pos.x >= CONTENT_X
                                    && s.clip_rect.contains(t.pos) =>
                            {
                                Some((
                                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                                    s.clip_rect,
                                ))
                            }
                            _ => None,
                        })
                    };
                    let mut rows: Vec<(String, egui::Rect, egui::Rect)> = Vec::new();
                    for d in DemoDialog::ALL {
                        let label = label_of(d);
                        if let Some((rect, clip)) = text_rect(&label) {
                            // 末项完整可见：文字矩形完全落在裁剪矩形内。
                            assert!(
                                clip.contains_rect(rect),
                                "{name}: {label} 文字被裁剪 rect={rect:?} clip={clip:?}"
                            );
                            rows.push((label, rect, clip));
                        }
                    }
                    rows.sort_by(|a, b| a.1.center().y.total_cmp(&b.1.center().y));
                    assert!(
                        rows.len() >= 4,
                        "{name}: 滚动后应至少有四行弹窗入口可见，实际 {rows:?}"
                    );
                    let batch = label_of(DemoDialog::Batch);
                    assert!(
                        rows.iter().any(|(label, _, _)| *label == batch),
                        "{name}: 滚动到底后末项 {batch} 必须可见"
                    );
                    let expected_pitch = crate::scaling::scaled_font(
                        &harness.ctx,
                        crate::ui_kit::tokens::density::DIALOG_ROW_STEP,
                    );
                    let pitches: Vec<f32> = rows
                        .windows(2)
                        .map(|w| w[1].1.center().y - w[0].1.center().y)
                        .collect();
                    for (i, pitch) in pitches.iter().enumerate() {
                        assert!(
                            (pitch - expected_pitch).abs() <= 0.5,
                            "{name}: 第 {i}->{} 行文字步长 {pitch:.1} 应为 {expected_pitch:.1}（rows={:?}）",
                            i + 1,
                            rows.iter()
                                .map(|r| (&r.0, r.1.center().y))
                                .collect::<Vec<_>>()
                        );
                    }
                    let cumulative = rows.last().map(|r| r.1.center().y).unwrap_or(0.0)
                        - rows.first().map(|r| r.1.center().y).unwrap_or(0.0);
                    let expected_total = expected_pitch * (rows.len() - 1) as f32;
                    assert!(
                        (cumulative - expected_total).abs() <= 0.75,
                        "{name}: 首末累计偏差 {:.2} 超过容差（{cumulative:.1} vs {expected_total:.1}）",
                        (cumulative - expected_total).abs()
                    );
                    // 行矩形（无障碍节点）与文字真实中心一致，行高为控件高 24。
                    let control_h = crate::scaling::scaled_font(
                        &harness.ctx,
                        crate::ui_kit::tokens::density::CONTROL_H,
                    );
                    let mut target_rect = egui::Rect::NOTHING;
                    for (label, rect, _) in &rows {
                        let node = harness
                            .query_all_by_role_and_label(egui::Role::Button, label)
                            .find(|n| n.rect().min.x >= CONTENT_X)
                            .unwrap_or_else(|| panic!("{name}: 找不到列表行 {label} 的按钮节点"));
                        let row = node.rect();
                        assert!(
                            (row.height() - control_h).abs() <= 0.5,
                            "{name}: {label} 行高 {:.1} 应为 {control_h:.1}",
                            row.height()
                        );
                        assert!(
                            (row.center().y - rect.center().y).abs() <= 0.5,
                            "{name}: {label} 行中心 {:.1} 与文字中心 {:.1} 不一致",
                            row.center().y,
                            rect.center().y
                        );
                        assert!(
                            row.min.x <= rect.min.x && rect.max.x <= row.max.x,
                            "{name}: {label} 文字超出所在行矩形 row={row:?} text={rect:?}"
                        );
                        if *label == label_of(DemoDialog::ProjectSettings) {
                            target_rect = row;
                        }
                    }
                    assert!(target_rect.is_finite(), "{name}: 目标行工程设置应可见");
                    // 移开指针后目标行无悬停底，悬停到行中心后出现整行悬停底。
                    let row_bg = |harness: &egui_kittest::Harness<'_, Preview>| -> usize {
                        harness
                            .output()
                            .shapes
                            .iter()
                            .filter(|s| match &s.shape {
                                egui::Shape::Rect(r) => {
                                    (r.rect.center().y - target_rect.center().y).abs() <= 1.0
                                        && (r.rect.min.x - target_rect.min.x).abs() <= 1.0
                                        && (r.rect.width() - target_rect.width()).abs() <= 1.0
                                        && r.fill != egui::Color32::TRANSPARENT
                                }
                                _ => false,
                            })
                            .count()
                    };
                    harness.hover_at(egui::pos2(80.0, 700.0));
                    harness.step();
                    harness.step();
                    let before_bg = row_bg(&harness);
                    assert_eq!(before_bg, 0, "{name}: 指针不在行上时不应绘制悬停底");
                    harness.hover_at(egui::pos2(
                        target_rect.center().x.min(300.0),
                        target_rect.center().y,
                    ));
                    harness.step();
                    harness.step();
                    assert_eq!(
                        row_bg(&harness),
                        1,
                        "{name}: 悬停工程设置行中心应命中并绘制悬停底"
                    );
                    // 文字矩形与行矩形水平对齐（行文字中心在行内）。
                    assert!(
                        target_rect.contains(
                            rows.iter()
                                .find(|(l, _, _)| *l == label_of(DemoDialog::ProjectSettings))
                                .map(|r| r.1.center())
                                .unwrap_or(egui::Pos2::ZERO)
                        ),
                        "{name}: 工程设置文字中心应落在行矩形内"
                    );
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

/// R2 验收：用真实 eframe/egui 渲染 AR 轨道面板，保存「三轨共享通道仅
/// Lead 发声、CC-only 与休止轨为空、MIX 通道 post-fader 更低」的前台画面。
///
/// 数值取自 `yinhe-audio` 的真实场景回归
/// `source_track_meters_isolate_shared_channel_tracks_and_mix_fader`
/// （合成 SF2：source AR=(0.2352,0.2370)，MIX post-fader=(0.0181,0.0185)）。
#[test]
#[ignore = "单独运行，需要图形设备和系统字体"]
fn desktop_ar_meter_capture() {
    use eframe::egui;
    use std::sync::Arc;
    use yinhe_core::{ConductorData, NoteEvent, ProjectMeta, TrackData, YinModel};
    use yinhe_editor_core::document::Document;

    struct MeterPreview {
        _app: App,
        doc: Document,
        meters: Vec<crate::widgets::meter::StereoMeter>,
        master: crate::widgets::meter::StereoMeter,
    }
    impl eframe::App for MeterPreview {
        fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
            ui.painter()
                .rect_filled(ui.max_rect(), 0.0, crate::theme::app_bg());
            let doc = &self.doc;
            let model = Arc::clone(&doc.data.model);
            let n = doc.edit.track_cache.info.len();
            let mut overrides = doc.edit.track_overrides.clone();
            let mut selected = std::collections::HashSet::new();
            let mut anchor = None;
            let mut row_height = 48.0f32;
            let mut scroll_y = 0.0f32;
            let mut request_pianoroll = false;
            let mut info_content = None;
            let row_layout = yinhe_types::ArRowLayout::new(vec![0u32; n]);
            let mut expanded = vec![false; n];
            let mut am_sel = std::collections::HashSet::new();
            let mut am_ms = std::collections::HashMap::new();
            let mixer_lanes = vec![Vec::new(); n];
            let _ = crate::arrange::track_panel::show(
                ui,
                &doc.edit.track_cache.info,
                &doc.edit.track_visible,
                &mut overrides,
                &mut selected,
                &mut anchor,
                doc.edit.track_cache.conductor_idx,
                &doc.edit.track_cache.colors,
                &mut row_height,
                &mut scroll_y,
                &mut request_pianoroll,
                &mut info_content,
                &row_layout,
                &model.tracks,
                &model.conductor.tempo,
                &mut expanded,
                &mut am_sel,
                &mut am_ms,
                &self.meters,
                &self.master,
                &mixer_lanes,
                Some(0.0),
                true,
            );
        }
    }

    fn build_doc() -> Document {
        let mut lead = TrackData::new(0, 0);
        lead.name = "Lead".into();
        let mut cc_only = TrackData::new(0, 0);
        cc_only.name = "CC Only".into();
        cc_only.automation_lanes = vec![yinhe_types::AutomationLane {
            target: yinhe_types::AutomationTarget::CC { controller: 7 },
            track: 1,
            events: vec![yinhe_types::AutomationEvent {
                id: 0,
                tick: 0,
                value: 100.0 / 127.0,
                shape: yinhe_types::SegmentShape::Step,
            }],
        }];
        let mut rest = TrackData::new(0, 0);
        rest.name = "Rest".into();
        let mut model = YinModel {
            conductor: Arc::new(ConductorData::default()),
            tracks: vec![Arc::new(lead), Arc::new(cc_only), Arc::new(rest)],
            meta: ProjectMeta {
                ppq: 480,
                default_bpm: 120.0,
                ..ProjectMeta::default()
            },
            ..Default::default()
        };
        model.load_track_notes(vec![
            vec![NoteEvent {
                id: 0,
                start_tick: 0,
                end_tick: 960 * 100,
                key: 60,
                velocity: 100,
            }],
            Vec::new(),
            Vec::new(),
        ]);
        model.rebuild();
        let mut doc = Document::from_model(
            "meters.mid",
            model,
            yinhe_editor_core::QuantizePreset::Fraction(1, 4),
            yinhe_editor_core::QuantizePreset::Fraction(1, 16),
            Default::default(),
            Default::default(),
            None,
        )
        .expect("meter document");
        doc.edit.track_selected.clear();
        doc.sync_track_caches_with_conductor_color(crate::theme::conductor_color_f32());
        doc
    }

    let out_dir = std::env::var_os("YINHE_RENEWAL_CAPTURE_OUT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/ui-renewal-acceptance")
        });
    std::fs::create_dir_all(&out_dir).unwrap();
    for (theme_name, base) in [
        ("Dark", yinhe_theme::base::BaseColors::DARK),
        ("Light", yinhe_theme::base::BaseColors::LIGHT),
    ] {
        let mut harness = egui_kittest::Harness::builder()
            .wgpu()
            .with_size(egui::vec2(360.0, 300.0))
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_eframe(|cc| {
                cc.egui_ctx.set_embed_viewports(false);
                let app = App::with_settings(
                    cc,
                    crate::audio_settings::AudioSettings {
                        theme_base: base,
                        theme_config: None,
                        theme_mode: yinhe_theme::ThemeMode::from_legacy_bg(base.bg),
                        locale: "zh-CN".into(),
                        ui_scale: 1.0,
                        profile: Profile::Daw,
                        ..Default::default()
                    },
                );
                crate::theme::apply_to_ctx(&cc.egui_ctx);
                // Conductor 行 + 三轨。AR 来源峰值只亮 Lead；CC-only/休止保持空。
                let meters = vec![
                    ((0.0, 0.0), (0.0, 0.0)),
                    ((0.2352, 0.2370), (0.2352, 0.2370)),
                    ((0.0, 0.0), (0.0, 0.0)),
                    ((0.0, 0.0), (0.0, 0.0)),
                ];
                let master = ((0.0181, 0.0185), (0.0181, 0.0185));
                MeterPreview {
                    _app: app,
                    doc: build_doc(),
                    meters,
                    master,
                }
            });
        for _ in 0..4 {
            harness.step();
        }
        let image = harness.render().unwrap();
        let (w, h) = image.dimensions();
        assert!(
            image.pixels().any(|p| p != image.get_pixel(0, 0)),
            "{theme_name} AR meter capture 空白"
        );
        let path = out_dir.join(format!("{theme_name}-AR-Meters.png"));
        image.save(&path).unwrap();
        eprintln!("[r2-capture] {theme_name} {w}x{h} -> {}", path.display());
    }
}
