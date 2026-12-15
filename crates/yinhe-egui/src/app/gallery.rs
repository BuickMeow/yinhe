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

#[test]
#[ignore = "单独运行，需要图形设备和系统字体"]
fn desktop_gallery() {
    use std::cell::Cell;
    use std::rc::Rc;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-gallery");
    std::fs::create_dir_all(&dir).unwrap();
    let cases = DemoDialog::ALL
        .into_iter()
        .map(Case::Dialog)
        .chain(PanelKind::ALL.into_iter().map(Case::Panel))
        .chain((0..crate::dialogs::settings::CATEGORY_KEYS.len()).map(Case::Settings))
        .chain([Case::Gallery, Case::GalleryEnd]);
    let mut index = String::from(
        r#"<!doctype html><html lang="zh-CN"><meta charset="utf-8"><title>Yinhe 桌面界面图册</title>
<style>body{font:15px system-ui;background:#292a30;color:white;margin:3%}main{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(380px,100%),1fr));gap:32px}a{color:inherit;text-decoration:none}img{display:block;max-width:100%;margin:12px auto}small{opacity:.7}</style><h1>Yinhe 桌面界面图册</h1><main>"#,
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
            let initial = if matches!(case, Case::Panel(_)) {
                egui::vec2(340., 620.)
            } else {
                egui::vec2(960., 720.)
            };
            let size = Rc::new(Cell::new(initial));
            let out = size.clone();
            egui::Context::set_immediate_viewport_renderer(move |ctx, mut viewport| {
                let sz = viewport.builder.inner_size.expect("窗口必须设置逻辑尺寸");
                out.set(sz);
                let mut root = egui::Ui::new(
                    ctx.clone(),
                    egui::Id::unique(viewport.ids.this),
                    egui::UiBuilder::new()
                        .max_rect(egui::Rect::from_min_size(egui::Pos2::ZERO, sz)),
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
                            locale: "zh-CN".into(),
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
            if matches!(case, Case::GalleryEnd) {
                harness.hover_at(egui::pos2(300., 300.));
                harness.step();
                harness.event(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0., -400.),
                    modifiers: egui::Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                });
                for _ in 0..20 {
                    harness.step();
                }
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
                eprintln!("{name} 工程设置上下文字间距 {above} / {below}");
                assert!((above - 28.).abs() < 1. && (below - 28.).abs() < 1.);
                row_y(DemoDialog::Batch);
                harness.hover_at(egui::pos2(300., y + 6.));
                harness.step();
                harness.step();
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
