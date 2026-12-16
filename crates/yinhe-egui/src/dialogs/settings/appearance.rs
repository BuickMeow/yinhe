use eframe::egui;
use rust_i18n::t;

use super::{ButtonTone, icon_text_button, set_card, set_row, set_separator, value_text};
use crate::audio_settings::AudioSettings;
use crate::ui_kit::controls;
use crate::ui_kit::tokens::Tokens;

pub fn show_appearance_tab(
    ui: &mut egui::Ui,
    settings: &mut AudioSettings,
    main_ctx: &egui::Context,
) -> bool {
    let mut changed = false;
    super::page_heading(
        ui,
        t!("settings.cat.appearance").as_ref(),
        t!("settings.appearance.subtitle").as_ref(),
    );

    set_card(ui, |ui| {
        // DPI / 界面缩放——拖动中只更新滑块显示值，松手才真正应用：
        // 拖着一半就改 zoom 会让鼠标与控件错位乱窜。
        set_row(
            ui,
            t!("settings.theme.ui_scale").as_ref(),
            t!("settings.appearance.ui_scale_hint").as_ref(),
            |ui| {
                let mut scale = ui
                    .data(|d| d.get_temp::<f32>(ui.scope_id().with("ui_scale_drag")))
                    .unwrap_or(settings.ui_scale);
                // 右侧布局先加的在最右：重置 → 百分比 → 滑条，视觉上从左到右为「滑条、百分比、重置」。
                if icon_text_button(
                    ui,
                    Some(egui_material_icons::icons::ICON_RESTART_ALT),
                    t!("settings.appearance.reset").as_ref(),
                    ButtonTone::Ghost,
                    true,
                )
                .clicked()
                {
                    ui.data_mut(|d| d.remove::<f32>(ui.scope_id().with("ui_scale_drag")));
                    settings.ui_scale = 1.0;
                    crate::scaling::apply_ui_scale(main_ctx, 1.0);
                    changed = true;
                }
                let percent = format!("{:.0}%", scale * 100.0);
                value_text(ui, &percent, crate::scaling::scaled_font(ui.ctx(), 34.0));
                let tokens = Tokens::active(ui.ctx());
                let resp = controls::slider(
                    ui,
                    &tokens,
                    &mut scale,
                    0.75..=2.0,
                    170.0,
                    t!("settings.theme.ui_scale").as_ref(),
                    true,
                );
                // 拖动中：暂存到临时数据，不动全局缩放。
                if resp.dragged() {
                    ui.data_mut(|d| d.insert_temp(ui.scope_id().with("ui_scale_drag"), scale));
                }
                // 松手（或键盘/点击直接改值）：一次性提交。
                let committed = resp.drag_stopped() || (resp.changed() && !resp.dragged());
                if committed {
                    ui.data_mut(|d| d.remove::<f32>(ui.scope_id().with("ui_scale_drag")));
                    if (settings.ui_scale - scale).abs() > f32::EPSILON {
                        settings.ui_scale = scale;
                        crate::scaling::apply_ui_scale(main_ctx, scale);
                        changed = true;
                    }
                }
            },
        );

        // 字体大小——同上仅松手应用。
        set_row(
            ui,
            t!("settings.appearance.font_scale").as_ref(),
            t!("settings.appearance.font_scale_hint").as_ref(),
            |ui| {
                let mut fscale = ui
                    .data(|d| d.get_temp::<f32>(ui.scope_id().with("font_scale_drag")))
                    .unwrap_or(settings.font_scale);
                if icon_text_button(
                    ui,
                    Some(egui_material_icons::icons::ICON_RESTART_ALT),
                    t!("settings.appearance.reset").as_ref(),
                    ButtonTone::Ghost,
                    true,
                )
                .clicked()
                {
                    ui.data_mut(|d| d.remove::<f32>(ui.scope_id().with("font_scale_drag")));
                    settings.font_scale = 1.0;
                    crate::scaling::apply_font_scale(main_ctx, 1.0);
                    changed = true;
                }
                let percent = format!("{:.0}%", fscale * 100.0);
                value_text(ui, &percent, crate::scaling::scaled_font(ui.ctx(), 34.0));
                let tokens = Tokens::active(ui.ctx());
                let resp = controls::slider(
                    ui,
                    &tokens,
                    &mut fscale,
                    0.75..=2.0,
                    170.0,
                    t!("settings.appearance.font_scale").as_ref(),
                    true,
                );
                if resp.dragged() {
                    ui.data_mut(|d| d.insert_temp(ui.scope_id().with("font_scale_drag"), fscale));
                }
                let committed = resp.drag_stopped() || (resp.changed() && !resp.dragged());
                if committed {
                    ui.data_mut(|d| d.remove::<f32>(ui.scope_id().with("font_scale_drag")));
                    if (settings.font_scale - fscale).abs() > f32::EPSILON {
                        settings.font_scale = fscale;
                        crate::scaling::apply_font_scale(main_ctx, fscale);
                        changed = true;
                    }
                }
            },
        );
    });

    set_separator(ui);

    // ── 渲染（全部是纯视觉选项，与"声音"无关，设计稿与外观同页一组卡）──
    if crate::dialogs::settings::show_render_tab(ui, settings) {
        changed = true;
    }

    changed
}
