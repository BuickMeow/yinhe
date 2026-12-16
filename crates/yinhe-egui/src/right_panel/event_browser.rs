//! 事件浏览器：选中轨道（或全局）的所有事件按时间顺序混合显示的单表视图。

mod bar_lookup;
mod state;
mod unified;

use eframe::egui;

use yinhe_editor_core::document::Document;

pub use state::{EventBrowserState, JumpRequest};
pub use unified::show_events;

/// 「歌曲统计」选项卡：工程名称 / 作者 / PPQ / 事件统计。
pub fn show_song(ui: &mut egui::Ui, doc: Option<&Document>) {
    crate::right_panel::region_hint(ui, rust_i18n::t!("hint.panel.song"));
    let Some(doc) = doc else {
        crate::widgets::hint::empty_hint(
            ui,
            "\u{ff08}\u{672a}\u{6253}\u{5f00}\u{6587}\u{6863}\u{ff09}",
        );
        return;
    };
    // 原 overview 只读统计已随树图移除；保留工程基本信息摘要。
    crate::right_panel::panel_ui::group_header(ui, rust_i18n::t!("panel.song.kicker").as_ref());
    crate::right_panel::panel_ui::row_card(ui, |ui| {
        crate::right_panel::panel_ui::value_row_styled(
            ui,
            "PPQ",
            doc.data.model.meta.ppq.to_string(),
            crate::theme::BODY_FONT,
            crate::theme::text_primary(),
        );
        crate::right_panel::panel_ui::value_row_styled(
            ui,
            "Tracks",
            doc.data.model.tracks.len().to_string(),
            crate::theme::BODY_FONT,
            crate::theme::text_primary(),
        );
        crate::right_panel::panel_ui::value_row_styled(
            ui,
            "Notes",
            doc.data
                .model
                .track_note_count
                .iter()
                .sum::<u32>()
                .to_string(),
            crate::theme::BODY_FONT,
            crate::theme::text_primary(),
        );
    });
}
