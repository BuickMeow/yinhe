//! 文件位置设置页：为每类文件对话框单独指定默认起始目录。

use eframe::egui;
use rust_i18n::t;
use yinhe_editor_core::audio_settings::FileDialogKind;

use super::{ButtonTone, icon_text_button, set_card, set_row};
use crate::audio_settings::AudioSettings;

fn kind_copy(kind: FileDialogKind) -> (String, String) {
    let (title_key, desc_key) = match kind {
        FileDialogKind::Open => ("settings.files.open_title", "settings.files.open_desc"),
        FileDialogKind::ImportAudio => (
            "settings.files.import_audio",
            "settings.files.import_audio_desc",
        ),
        FileDialogKind::ImportMidi => (
            "settings.files.import_midi",
            "settings.files.import_midi_desc",
        ),
        FileDialogKind::CoverImage => ("settings.files.cover_title", "settings.files.cover_desc"),
        FileDialogKind::SoundFont => ("settings.files.soundfont", "settings.files.soundfont_desc"),
        FileDialogKind::SaveProject => (
            "settings.files.save_project",
            "settings.files.save_project_desc",
        ),
        FileDialogKind::ExportMidi => (
            "settings.files.export_midi",
            "settings.files.export_midi_desc",
        ),
        FileDialogKind::ExportAudio => (
            "settings.files.export_audio",
            "settings.files.export_audio_desc",
        ),
        FileDialogKind::ExportArchive => (
            "settings.files.export_archive",
            "settings.files.export_archive_desc",
        ),
        FileDialogKind::ExportFlp => (
            "settings.files.export_flp",
            "settings.files.export_flp_desc",
        ),
    };
    (t!(title_key).to_string(), t!(desc_key).to_string())
}

fn path_text(ui: &mut egui::Ui, text: &str, width: f32, hover: Option<&str>) -> egui::Response {
    let ctx = ui.ctx().clone();
    let h = crate::widgets::control::h(&ctx);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, h), egui::Sense::hover());
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = rect.width();
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    job.append(
        text,
        0.0,
        egui::text::TextFormat {
            font_id: egui::FontId::proportional(crate::scaling::scaled_font(
                &ctx,
                crate::theme::SMALL_FONT,
            )),
            color: crate::theme::text_muted(),
            ..Default::default()
        },
    );
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let pos = egui::pos2(
        rect.max.x - galley.size().x,
        rect.center().y - galley.size().y * 0.5,
    );
    ui.painter()
        .with_clip_rect(rect)
        .galley(pos, galley, crate::theme::text_muted());
    match hover {
        Some(full) => resp.on_hover_text(full),
        None => resp,
    }
}

pub fn show_files_tab(ui: &mut egui::Ui, settings: &mut AudioSettings) -> bool {
    let mut changed = false;
    super::page_heading(
        ui,
        t!("settings.cat.files").as_ref(),
        t!("settings.files.subtitle").as_ref(),
    );

    set_card(ui, |ui| {
        for kind in FileDialogKind::ALL {
            let dialog_id = egui::Id::unique("yinhe_settings_file_dir_dialog").with(kind);
            if let Some(dir) = crate::file_dialog::take_ui_result(ui.ctx(), dialog_id)
                .and_then(crate::file_dialog::DialogAnswer::into_single)
            {
                settings
                    .dialog_dirs
                    .insert(kind, dir.to_string_lossy().to_string());
                changed = true;
            }
            let (title, desc) = kind_copy(kind);
            set_row(ui, &title, &desc, |ui| {
                // 右侧布局下先加的在最右：选择 → 清除 → 路径。
                if icon_text_button(
                    ui,
                    None,
                    t!("settings.files.choose").as_ref(),
                    ButtonTone::Neutral,
                    true,
                )
                .clicked()
                {
                    let start = settings.dialog_dir(kind).map(str::to_owned);
                    let dialog = crate::file_dialog::with_dir(start.as_deref());
                    crate::file_dialog::request_ui(
                        ui.ctx(),
                        dialog_id,
                        crate::file_dialog::single(dialog.pick_folder()),
                    );
                }
                let can_clear = settings.dialog_dir(kind).is_some();
                let clear_resp = ui
                    .add_enabled_ui(can_clear, |ui| {
                        icon_text_button(
                            ui,
                            None,
                            t!("settings.files.clear").as_ref(),
                            ButtonTone::Ghost,
                            true,
                        )
                    })
                    .inner;
                if clear_resp.clicked() {
                    settings.dialog_dirs.remove(&kind);
                    changed = true;
                }
                // 宽度契约：路径文本吃控制列的剩余宽度，而不是固定 180，
                // 否则两枚按钮 + 间距 + 180 会超过 settings_row 的控制列 reserve。
                let path_w = ui.available_width().max(1.0);
                match settings.dialog_dir(kind) {
                    Some(dir) => {
                        path_text(ui, dir, path_w, Some(dir));
                    }
                    None => {
                        let text = t!("settings.files.system_default").to_string();
                        path_text(ui, &text, path_w, None);
                    }
                }
            });
        }
    });

    changed
}
