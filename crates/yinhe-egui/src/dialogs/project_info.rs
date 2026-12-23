use eframe::egui;

use rust_i18n::t;
use yinhe_core::{CoverArt, SongInfo};
use yinhe_editor_core::document::Document;
use yinhe_editor_core::history::{begin_edit, commit_compression_level, commit_ppq};

use crate::ui_kit::components;
use crate::ui_kit::controls::{self, ButtonKind, ButtonSize};
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

/// 单个艺术家的 egui 编辑形态。
#[derive(Clone, Default)]
pub struct ArtistDraft {
    pub id: String,
    pub name: String,
    pub role: String,
    /// 每行一条网站。
    pub websites_text: String,
    pub bio: String,
}

impl ArtistDraft {
    fn from_ref(a: &yinhe_core::ArtistRef) -> Self {
        Self {
            id: a.id.clone(),
            name: a.name.clone(),
            role: a.role.clone(),
            websites_text: a.websites.join("\n"),
            bio: a.bio.clone(),
        }
    }

    fn to_ref(&self) -> yinhe_core::ArtistRef {
        yinhe_core::ArtistRef {
            id: self.id.clone(),
            name: self.name.trim().to_string(),
            role: self.role.trim().to_string(),
            websites: self
                .websites_text
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect(),
            bio: self.bio.trim().to_string(),
        }
    }
}

/// 工程设置草稿：编辑期缓存，点「保存」才写回 doc（支持「取消」）。
#[derive(Clone)]
pub struct ProjectSettingsDraft {
    pub info: SongInfo,
    /// 动态艺术家列表；第一项为主。
    pub artists: Vec<ArtistDraft>,
    pub ppq: i32,
    pub compression_level: i32,
    /// 当前累计前台工作时间（秒），只读展示。
    pub work_time_secs: u64,
    /// 最终封面（None = 未设置）。
    pub cover: Option<CoverArt>,
    /// 选图失败的临时提示（对话框内显示）。
    pub cover_error: Option<String>,
}

impl ProjectSettingsDraft {
    pub fn from_doc(doc: &Document) -> Self {
        let meta = &doc.data.model.meta;
        let info = SongInfo::from_meta(meta);
        let artists = info.artists.iter().map(ArtistDraft::from_ref).collect();
        Self {
            info,
            artists,
            ppq: meta.ppq as i32,
            compression_level: meta.compression_level,
            work_time_secs: doc.data.work_time_secs,
            cover: doc.data.cover.clone(),
            cover_error: None,
        }
    }
}

/// 工程设置内容（编辑 `ProjectSettingsDraft`，不直接改 doc）。
///
/// 排版对齐设置窗口：标题 + 描述在左、控件靠右、按语义分组卡片。
pub fn show(ui: &mut egui::Ui, draft: &mut ProjectSettingsDraft, cover_dir: Option<&str>) {
    let tokens = Tokens::active(ui.ctx());
    ui.spacing_mut().item_spacing.y = tokens.px(10.0);

    // 封面图片选择走异步 sheet，完成后在这里落进草稿。
    let cover_dialog_id = egui::Id::unique("yinhe_project_cover_dialog");
    if let Some(path) = crate::file_dialog::take_ui_result(ui.ctx(), cover_dialog_id)
        .and_then(crate::file_dialog::DialogAnswer::into_single)
    {
        match yinhe_editor_core::cover::load_cover(&path) {
            Ok(cover) => {
                draft.cover = Some(cover);
                draft.cover_error = None;
            }
            Err(e) => draft.cover_error = Some(e),
        }
    }

    // ── Project name ──
    components::card(ui, &tokens, tokens.palette.surface, 12.0, 0.0, |ui| {
        components::settings_row(
            ui,
            &tokens,
            t!("project.name").as_ref(),
            t!("project.name_desc").as_ref(),
            true,
            |ui| {
                let _ = controls::text_field(
                    ui,
                    &tokens,
                    &mut draft.info.name,
                    200.0,
                    "",
                    "proj_name",
                    true,
                );
            },
        );
    });

    // ── Artists（动态列表，第一项为主）──
    ui.add_space(tokens.px(4.0));
    let mut add_artist = false;
    let add_label = format!("+ {}", t!("project.artist").as_ref());
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width().max(1.0), tokens.px(32.0)),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            let _ = typography::text(ui, &tokens, TypeStyle::H2, t!("project.artists").as_ref());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if controls::button_ex(
                    ui,
                    &tokens,
                    &add_label,
                    ButtonKind::Secondary,
                    ButtonSize::Small,
                    None,
                    true,
                )
                .clicked()
                {
                    add_artist = true;
                }
            });
        },
    );
    if add_artist {
        draft.artists.push(ArtistDraft::default());
    }
    let mut remove_artist: Option<usize> = None;
    components::card(ui, &tokens, tokens.palette.surface, 12.0, 0.0, |ui| {
        for i in 0..draft.artists.len() {
            let label = format!("{} {}", t!("project.artist").as_ref(), i + 1);
            let first = i == 0;
            components::settings_row(ui, &tokens, &label, "", first, |ui| {
                let remove_label = "−";
                if controls::button_ex(
                    ui,
                    &tokens,
                    remove_label,
                    ButtonKind::Ghost,
                    ButtonSize::Small,
                    Some(28.0),
                    true,
                )
                .clicked()
                {
                    remove_artist = Some(i);
                }
                let _ = controls::text_field(
                    ui,
                    &tokens,
                    &mut draft.artists[i].name,
                    190.0,
                    "",
                    ("proj_artist_name", i),
                    true,
                );
            });
            components::settings_row_sized(
                ui,
                &tokens,
                t!("project.artist_websites").as_ref(),
                t!("project.artist_websites_desc").as_ref(),
                false,
                44.0,
                |ui| {
                    let _ = controls::text_area(
                        ui,
                        &tokens,
                        &mut draft.artists[i].websites_text,
                        220.0,
                        44.0,
                        "",
                        ("proj_artist_websites", i),
                        true,
                    );
                },
            );
            components::settings_row_sized(
                ui,
                &tokens,
                t!("project.artist_bio").as_ref(),
                t!("project.artist_bio_desc").as_ref(),
                false,
                52.0,
                |ui| {
                    let _ = controls::text_area(
                        ui,
                        &tokens,
                        &mut draft.artists[i].bio,
                        220.0,
                        52.0,
                        "",
                        ("proj_artist_bio", i),
                        true,
                    );
                },
            );
        }
    });
    if let Some(i) = remove_artist {
        draft.artists.remove(i);
    }

    // ── Project format ──
    components::card(ui, &tokens, tokens.palette.surface, 12.0, 0.0, |ui| {
        components::settings_row(
            ui,
            &tokens,
            t!("project.ppq").as_ref(),
            t!("project.ppq_desc").as_ref(),
            true,
            |ui| {
                let _ = controls::number_field(
                    ui,
                    &tokens,
                    &mut draft.ppq,
                    1..=65535,
                    1,
                    110.0,
                    "PPQ",
                    true,
                );
            },
        );
        components::settings_row(
            ui,
            &tokens,
            t!("project.work_time").as_ref(),
            t!("project.work_time_desc").as_ref(),
            false,
            |ui| {
                let secs = draft.work_time_secs;
                let text = format!(
                    "{:02}:{:02}:{:02}",
                    secs / 3600,
                    (secs % 3600) / 60,
                    secs % 60
                );
                let _ = typography::text_colored(
                    ui,
                    &tokens,
                    TypeStyle::Button,
                    tokens.palette.text,
                    &text,
                );
            },
        );
    });

    let text_row = |ui: &mut egui::Ui,
                    title: &str,
                    hint: &str,
                    first: bool,
                    value: &mut String,
                    width: f32,
                    id: &'static str| {
        components::settings_row(ui, &tokens, title, hint, first, |ui| {
            let _ = controls::text_field(ui, &tokens, value, width, "", id, true);
        });
    };

    // ── Album / album artist / genre / year / track / disc ──
    components::card(ui, &tokens, tokens.palette.surface, 12.0, 0.0, |ui| {
        text_row(
            ui,
            t!("project.album").as_ref(),
            t!("project.album_desc").as_ref(),
            true,
            &mut draft.info.album,
            200.0,
            "proj_album",
        );
        text_row(
            ui,
            t!("project.album_artist").as_ref(),
            t!("project.album_artist_desc").as_ref(),
            false,
            &mut draft.info.album_artist,
            200.0,
            "proj_album_artist",
        );
        text_row(
            ui,
            t!("project.genre").as_ref(),
            t!("project.genre_desc").as_ref(),
            false,
            &mut draft.info.genre,
            200.0,
            "proj_genre",
        );
        text_row(
            ui,
            t!("project.year").as_ref(),
            t!("project.year_desc").as_ref(),
            false,
            &mut draft.info.year,
            160.0,
            "proj_year",
        );
        components::settings_row(
            ui,
            &tokens,
            t!("project.track_no").as_ref(),
            t!("project.track_no_desc").as_ref(),
            false,
            |ui| {
                let mut v = i32::from(draft.info.track_no);
                if controls::number_field(ui, &tokens, &mut v, 0..=999, 1, 110.0, "Track No", true)
                    .changed()
                {
                    draft.info.track_no = v.clamp(0, 999) as u16;
                }
            },
        );
        components::settings_row(
            ui,
            &tokens,
            t!("project.disc_no").as_ref(),
            t!("project.disc_no_desc").as_ref(),
            false,
            |ui| {
                let mut v = i32::from(draft.info.disc_no);
                if controls::number_field(ui, &tokens, &mut v, 0..=99, 1, 110.0, "Disc No", true)
                    .changed()
                {
                    draft.info.disc_no = v.clamp(0, 99) as u16;
                }
            },
        );
    });

    // ── Cover ──
    components::card(ui, &tokens, tokens.palette.surface, 12.0, 0.0, |ui| {
        components::settings_row(
            ui,
            &tokens,
            t!("project.cover").as_ref(),
            t!("project.cover_desc").as_ref(),
            true,
            |ui| {
                let pick_label = t!("project.cover_pick").to_string();
                let clear_label = t!("project.cover_clear").to_string();
                let info = match &draft.cover {
                    Some(c) => format!("{} KB", c.data.len().div_ceil(1024)),
                    None => t!("project.cover_none").to_string(),
                };
                if controls::button_ex(
                    ui,
                    &tokens,
                    &pick_label,
                    ButtonKind::Secondary,
                    ButtonSize::Small,
                    None,
                    true,
                )
                .clicked()
                {
                    let dialog = crate::file_dialog::with_dir(cover_dir)
                        .add_filter("Image", &["jpg", "jpeg", "png", "webp"]);
                    crate::file_dialog::request_ui(
                        ui.ctx(),
                        cover_dialog_id,
                        crate::file_dialog::single(dialog.pick_file()),
                    );
                }
                if draft.cover.is_some()
                    && controls::button_ex(
                        ui,
                        &tokens,
                        &clear_label,
                        ButtonKind::Ghost,
                        ButtonSize::Small,
                        None,
                        true,
                    )
                    .clicked()
                {
                    draft.cover = None;
                    draft.cover_error = None;
                }
                let _ = typography::text_colored(
                    ui,
                    &tokens,
                    TypeStyle::Caption,
                    tokens.palette.text_2,
                    &info,
                );
            },
        );
    });
    if let Some(e) = &draft.cover_error {
        let width = ui.available_width().max(1.0);
        let _ = typography::text_wrapped(
            ui,
            &tokens,
            TypeStyle::Caption,
            tokens.palette.danger_text,
            e,
            width,
        );
    }

    // ── zstd compression level ──
    components::card(ui, &tokens, tokens.palette.surface, 12.0, 0.0, |ui| {
        components::settings_row(
            ui,
            &tokens,
            t!("project.compression").as_ref(),
            t!("project.compression_desc").as_ref(),
            true,
            |ui| {
                let _ = controls::number_field(
                    ui,
                    &tokens,
                    &mut draft.compression_level,
                    0..=22,
                    1,
                    110.0,
                    "Compression",
                    true,
                );
            },
        );
        components::settings_row_sized(
            ui,
            &tokens,
            t!("project.description").as_ref(),
            t!("project.description_desc").as_ref(),
            false,
            60.0,
            |ui| {
                let _ = controls::text_area(
                    ui,
                    &tokens,
                    &mut draft.info.description,
                    220.0,
                    60.0,
                    "",
                    "proj_desc",
                    true,
                );
            },
        );
    });
}

/// 把草稿写回 doc（点「保存」时调用）：
/// - name/artist/description/compression 直接提交；
/// - PPQ 变化时：有音符走异步 rescale（保持绝对时间），无音符直接提交。
pub(crate) fn commit_draft(
    ctx: &egui::Context,
    doc: &mut Document,
    draft: &ProjectSettingsDraft,
    save_id: u64,
) {
    use std::sync::Arc;

    // ── 歌曲元数据：整组比较，差异合并为一条 undo ──
    let mut info = draft.info.clone();
    info.artists = draft
        .artists
        .iter()
        .filter(|a| !a.name.trim().is_empty())
        .map(ArtistDraft::to_ref)
        .collect();
    info.artist = info
        .artists
        .first()
        .map(|a| a.name.clone())
        .unwrap_or_default();
    let old = SongInfo::from_meta(&doc.data.model.meta);
    if old != info {
        let before = doc.capture_snapshot();
        info.apply_to(&mut Arc::make_mut(&mut doc.data.model).meta);
        doc.push_undo(
            yinhe_editor_core::history::UndoAction::SongInfo {
                old: Box::new(old),
                new: Box::new(info),
            },
            "Edit song info",
            before,
        );
    }

    // ── zstd compression level ──
    if draft.compression_level != doc.data.model.meta.compression_level {
        let old = doc.data.model.meta.compression_level;
        begin_edit(&mut doc.edit.pending_edits, save_id, &old.to_string());
        commit_compression_level(doc, save_id, draft.compression_level);
        Arc::make_mut(&mut doc.data.model).meta.compression_level = draft.compression_level;
    }

    // ── PPQ ──
    let new_ppq = draft.ppq.max(1) as u32;
    if new_ppq != doc.data.model.meta.ppq {
        let old = doc.data.model.meta.ppq;
        begin_edit(&mut doc.edit.pending_edits, save_id, &old.to_string());
        if doc.data.model.note_count > 0 {
            // 异步 rescale：meta.ppq 保持 old 作为子线程基准，
            // 完成后 poll 里 commit_ppq(rescale=true)。
            ctx.data_mut(|d| {
                d.insert_temp(
                    egui::Id::unique(crate::app::rescale_state::RESCALE_REQUEST_ID),
                    crate::app::rescale_state::RescaleRequest {
                        old_ppq: old,
                        new_ppq,
                        dragvalue_id: save_id,
                    },
                )
            });
        } else {
            let model = Arc::make_mut(&mut doc.data.model);
            model.meta.ppq = new_ppq;
            model.rebuild_tempo_map();
            commit_ppq(doc, save_id, new_ppq, false);
        }
    }

    // ── Cover ──
    if draft.cover != doc.data.cover {
        let before = doc.capture_snapshot();
        let old = doc.data.cover.clone();
        doc.data.cover = draft.cover.clone();
        doc.data.bump_revision();
        doc.push_undo(
            yinhe_editor_core::history::UndoAction::Cover {
                old,
                new: draft.cover.clone(),
            },
            "Edit cover",
            before,
        );
    }
}
