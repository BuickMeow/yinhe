use eframe::egui;
use rust_i18n::t;

use crate::audio_settings::AudioSettings;

/// 设置左栏分类图标（与 `CATEGORY_KEYS` 一一对应）。
const CATEGORY_ICONS: [egui_material_icons::MaterialIcon; 11] = [
    egui_material_icons::icons::ICON_PALETTE,       // theme
    egui_material_icons::icons::ICON_DASHBOARD,     // appearance（含渲染）
    egui_material_icons::icons::ICON_LANGUAGE,      // language
    egui_material_icons::icons::ICON_SPEAKER,       // audio
    egui_material_icons::icons::ICON_FILE_DOWNLOAD, // midi_export
    egui_material_icons::icons::ICON_EDIT,          // editing
    egui_material_icons::icons::ICON_KEYBOARD,      // shortcuts
    egui_material_icons::icons::ICON_SAVE,          // saving
    egui_material_icons::icons::ICON_LIBRARY_MUSIC, // soundfont
    egui_material_icons::icons::ICON_FOLDER_OPEN,   // files
    egui_material_icons::icons::ICON_SETTINGS,      // reset（恢复）
];

/// 左栏导航文本：Material 图标 + 分类名，颜色交给菜单项按选中/悬停统一着色。
fn nav_label(
    icon: egui_material_icons::MaterialIcon,
    text: &str,
    size: f32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        icon.codepoint,
        0.0,
        egui::text::TextFormat {
            font_id: egui::FontId::new(size, icon.font_family()),
            color: egui::Color32::PLACEHOLDER,
            ..Default::default()
        },
    );
    job.append(
        "  ",
        0.0,
        egui::text::TextFormat {
            font_id: egui::FontId::proportional(size),
            color: egui::Color32::PLACEHOLDER,
            ..Default::default()
        },
    );
    job.append(
        text,
        0.0,
        egui::text::TextFormat {
            font_id: egui::FontId::proportional(size),
            color: egui::Color32::PLACEHOLDER,
            ..Default::default()
        },
    );
    job
}

mod appearance;
mod audio;
mod constants;
mod editing;
mod files;
mod general;
mod keyboard_layout;
mod language;
mod midi_export;
mod render;
mod saving;
mod search;
mod shortcuts;
mod shortcuts_keyboard;
mod soundfont;
mod theme;

#[allow(unused_imports)]
pub use appearance::show_appearance_tab;
#[allow(unused_imports)]
pub use audio::show_audio_tab;
#[allow(unused_imports)]
pub use constants::{CATEGORY_GROUPS, CATEGORY_KEYS, SETTING_ITEMS, SettingItem};
#[allow(unused_imports)]
pub use editing::show_editing_tab;
#[allow(unused_imports)]
pub use files::show_files_tab;
#[allow(unused_imports)]
pub use general::show_general_tab;
#[allow(unused_imports)]
pub use language::show_language_tab;
#[allow(unused_imports)]
pub use midi_export::show_midi_export_tab;
#[allow(unused_imports)]
pub use render::show_render_tab;
#[allow(unused_imports)]
pub use saving::show_saving_tab;
#[allow(unused_imports)]
pub use search::{item_matches, norm, show_search_results, to_search_keys};
#[allow(unused_imports)]
pub use shortcuts::show_shortcuts_tab;
#[allow(unused_imports)]
pub use soundfont::show_soundfont_tab;
#[allow(unused_imports)]
pub use theme::show_theme_tab;

/// 设置分类页标题：13 号主文字、行高 24，标题到首组 4。
pub(crate) fn page_heading(ui: &mut egui::Ui, text: &str) {
    crate::widgets::rows::page_title_row(ui, text);
    ui.add_space(crate::theme::GAP_SM);
}

/// Zed 风格设置行（标题+描述左、控件右、组内无逐行线）——统一下沉到
/// [`crate::widgets::rows::setting_row`]，设置页与右栏面板共用同一实现。
pub(crate) use crate::widgets::rows::{setting_card, setting_row, setting_row_plain};

/// Show the settings dialog content inside an existing Ui（新设计 32px 控件作用域）。
/// Returns `true` if settings were changed.
pub fn show_content(
    ui: &mut egui::Ui,
    settings: &mut AudioSettings,
    main_ctx: &egui::Context,
) -> bool {
    crate::widgets::control::roomy_scope(ui, |ui| show_content_impl(ui, settings, main_ctx))
}

fn show_content_impl(
    ui: &mut egui::Ui,
    settings: &mut AudioSettings,
    main_ctx: &egui::Context,
) -> bool {
    let mut changed = false;

    // 删除通知分类后旧的持久化索引可能越界，打开设置时收敛到最后一个分类。
    settings.ui_session.settings_tab = settings
        .ui_session
        .settings_tab
        .min(CATEGORY_KEYS.len().saturating_sub(1));

    // 岛式两列：窗口底是 workspace_bg，左右两张卡片是 island_bg（与主视图岛同色同圆角），
    // 中间留 4px 岛间隙；不再用描边/分隔线，也不再用 stripe_bg 当卡片底（外围与岛内颜色会反）。
    let ctx = ui.ctx().clone();
    let full_height = ui.available_height();
    let nav_w = crate::scaling::scaled_font(&ctx, 176.0);
    let card_pad = crate::theme::GAP;
    let card_gap = crate::theme::ISLAND_GAP;
    let card_inner_h = (full_height - 2.0 * card_pad).max(0.0);
    let card_radius = egui::CornerRadius::same(crate::theme::ISLAND_RADIUS.round() as u8);
    let card_frame = || {
        egui::Frame::new()
            .fill(crate::theme::island_bg())
            .corner_radius(card_radius)
            .inner_margin(egui::Margin::same(card_pad as i8))
    };

    crate::widgets::grid::two_columns(ui, card_gap, nav_w + 2.0 * card_pad, |cells| {
        cells.cell(|ui| {
            // ── 左侧：搜索框 + 分类导航（窄，独立滚动，撑满窗口高度） ──
            let nav_card_w = (ui.available_width() - 2.0 * card_pad).max(1.0);
            card_frame().show(ui, |ui| {
                ui.set_width(nav_card_w);
                ui.set_height(card_inner_h);
                ui.spacing_mut().interact_size.y = crate::widgets::control::h(ui.ctx());
                ui.spacing_mut().item_spacing.y = crate::theme::GAP_SM;
                let nav_row_h = crate::scaling::scaled_font(ui.ctx(), 28.0);
                crate::widgets::scroll::rows_scroll(
                    ui,
                    "settings_left_scroll",
                    nav_row_h,
                    None,
                    |ui| {
                        ui.spacing_mut().interact_size.y = crate::widgets::control::h(ui.ctx());
                        ui.spacing_mut().item_spacing.y = crate::theme::GAP_SM;
                        crate::widgets::text_input::control_text_input_clearable(
                            ui,
                            &mut settings.ui_session.settings_search,
                            ui.available_width(),
                            "settings_search",
                            Some(t!("settings.search_hint").as_ref()),
                        );
                        // 搜索框与分类列表之间留出间距（自绘输入框自身无外边距）。
                        ui.add_space(crate::theme::GAP_SM);

                        for (group_index, (group_key, indices)) in
                            CATEGORY_GROUPS.iter().enumerate()
                        {
                            if group_index > 0 {
                                ui.add_space(crate::theme::GAP_SM);
                            }
                            let group_h = crate::scaling::scaled_font(ui.ctx(), 18.0);
                            ui.allocate_ui_with_layout(
                                egui::vec2(ui.available_width(), group_h),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new(t!(*group_key).as_ref())
                                            .size(crate::scaling::scaled_font(
                                                ui.ctx(),
                                                crate::theme::SMALL_FONT,
                                            ))
                                            .color(crate::theme::text_secondary()),
                                    );
                                },
                            );
                            for &i in *indices {
                                let key = &CATEGORY_KEYS[i];
                                let selected = settings.ui_session.settings_tab == i;
                                let size = crate::scaling::scaled_font(
                                    ui.ctx(),
                                    crate::theme::SUB_TITLE_FONT,
                                );
                                let label = nav_label(CATEGORY_ICONS[i], t!(*key).as_ref(), size);
                                let clicked = crate::widgets::control::compact_scope(ui, |ui| {
                                    ui.add(crate::widgets::menu::menu_item_button(
                                        ui, selected, label,
                                    ))
                                    .clicked()
                                });
                                if clicked {
                                    settings.ui_session.settings_tab = i;
                                }
                            }
                        }
                    },
                );
            });
        });
        cells.cell(|ui| {
            // ── 右侧：搜索结果（搜索中）或当前分类内容（宽，独立滚动，撑满窗口高度） ──
            // 卡片宽度取「本 cell 的可用宽度」并**只在这里量一次**：
            // 后面所有内容（含 ScrollArea 内部）都以它为准，
            // 避免 `set_width(available_width())` 在 ScrollArea 前后
            // 语义不一致把卡片撑出窗口。
            // `Frame::inner_margin` 是在 `set_width` 的内容宽度之外**再向外**扩的，
            // 所以这里必须扣掉左右内边距，否则卡片总宽比分配到的 cell 宽
            // 多出 2×margin，右侧一路挤出窗口。
            let card_w = (ui.available_width() - 2.0 * card_pad).max(1.0);
            card_frame().show(ui, |ui| {
                ui.set_width(card_w);
                ui.set_height(card_inner_h);
                // 右侧所有控件（按钮/输入框/滑块/combo/拖动值）统一控件高 + 小间隙
                ui.spacing_mut().interact_size.y = crate::widgets::control::h(ui.ctx());
                ui.spacing_mut().item_spacing.y = crate::theme::GAP_SM;
                ui.spacing_mut().item_spacing.x = crate::theme::GAP_SM;
                egui::ScrollArea::vertical()
                    .id_salt("settings_right_scroll")
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        // ScrollArea 内需再设一次（ScrollArea 会重置 spacing）
                        ui.spacing_mut().interact_size.y = crate::widgets::control::h(ui.ctx());
                        ui.spacing_mut().item_spacing.y = crate::theme::GAP_SM;
                        ui.spacing_mut().item_spacing.x = crate::theme::GAP_SM;
                        // ScrollArea 的 inner ui 默认按**内容宽度**生长，
                        // 不继承外层宽度约束：行内两列（标签固定宽 + 控件剩余宽）
                        // 会算成 0 额外空间，控件被推到面板右缘之外。
                        // 用扣掉「卡片内边距」与「滚动条」后的宽度钉住。
                        let inner_w = ui.available_width();
                        ui.set_min_width(inner_w);
                        ui.set_max_width(inner_w);
                        changed |= show_search_results(ui, settings, main_ctx);
                        // 变高内容无法按行对齐，底部留白避免最后一项贴边。
                        ui.add_space(crate::theme::GAP);
                    });
            });
        });
    });
    changed
}

/// 返回 `(closed, changed)`：`closed` = 设置窗口已关闭；`changed` = 本帧有设置被改动
/// （供调用方对音色库等做**即时应用**，不必等关窗）。
pub(crate) fn show_viewport(
    ctx: &eframe::egui::Context,
    settings: &mut AudioSettings,
    audio: &Option<yinhe_audio::CpalAudioHandle>,
) -> (bool, bool) {
    let viewport_id = eframe::egui::ViewportId::from_hash_of("settings_dialog");
    if !settings.ui_session.show_settings {
        return (false, false);
    }
    crate::chrome::dialog::raise_on_open(ctx, viewport_id);

    let prev_key_voice_limit = settings.key_voice_limit;
    let prev_max_voices = settings.max_voices;
    let prev_ui_scale = settings.ui_scale;
    let prev_font_scale = settings.font_scale;
    let settings_rc = std::rc::Rc::new(std::cell::RefCell::new(Some(std::mem::take(settings))));
    let ctx_clone = ctx.clone();
    let main_ctx = ctx.clone();
    let settings_cb = settings_rc.clone();
    let changed_flag = std::rc::Rc::new(std::cell::Cell::new(false));
    let changed_cb = changed_flag.clone();

    ctx_clone.show_viewport_immediate(
        viewport_id,
        crate::chrome::dialog::centered_viewport_builder(
            &ctx_clone,
            t!("settings.title").as_ref(),
            [760.0, 620.0],
            true,
        ),
        move |vctx, _class| {
            // 设置视口的窗口深浅需与主窗口同步，否则 IME 候选窗跟随焦点窗口深浅，主题切换后需退出才生效
            vctx.set_theme(if crate::theme::dark_mode() {
                egui::ThemePreference::Dark
            } else {
                egui::ThemePreference::Light
            });
            let mut slot = settings_cb.borrow_mut().take();
            if let Some(ref mut s) = slot {
                let mut close = false;
                if vctx.input(|i| i.viewport().close_requested()) {
                    close = true;
                }
                eframe::egui::CentralPanel::default()
                    .frame(eframe::egui::Frame {
                        fill: crate::theme::workspace_bg(),
                        ..Default::default()
                    })
                    .show(vctx, |ui| {
                        let kit_appearance = s.ui_session.settings_tab == 1
                            && s.ui_session.settings_search.is_empty();
                        if kit_appearance {
                            let tokens = crate::ui_kit::Tokens::new(
                                &main_ctx,
                                crate::theme::dark_mode(),
                            );
                            let changed = crate::ui_kit::settings_page::show_appearance_page(
                                ui, s, &main_ctx, &tokens,
                            );
                            let close_rect = egui::Rect::from_min_size(
                                egui::pos2(
                                    ui.max_rect().max.x - tokens.px(8.0) - tokens.px(28.0),
                                    ui.max_rect().min.y + tokens.px(5.0),
                                ),
                                egui::vec2(tokens.px(28.0), tokens.px(28.0)),
                            );
                            if ui
                                .interact(
                                    close_rect,
                                    ui.scope_id().with("settings_kit_close"),
                                    egui::Sense::click(),
                                )
                                .clicked()
                            {
                                close = true;
                            }
                            if changed {
                                changed_cb.set(true);
                                s.save();
                            }
                        } else {
                            crate::chrome::dialog::title_bar(
                                ui,
                                t!("settings.title").as_ref(),
                                &mut close,
                                true,
                            );
                            crate::chrome::dialog::body_frame().show(ui, |ui| {
                                let changed = show_content(ui, s, &main_ctx);
                                if changed {
                                    changed_cb.set(true);
                                    s.save();
                                }
                            });
                        }
                    });
                if close {
                    vctx.send_viewport_cmd(eframe::egui::ViewportCommand::Visible(false));
                    s.ui_session.show_settings = false;
                    s.ui_session.shortcut_recording = false;
                }
            }
            *settings_cb.borrow_mut() = slot;
        },
    );

    if let Some(s) = std::rc::Rc::into_inner(settings_rc).and_then(|rc| rc.into_inner()) {
        *settings = s;
        if settings.key_voice_limit != prev_key_voice_limit
            && let Some(audio) = audio
        {
            audio
                .handle
                .send(yinhe_audio::AudioCommand::SetKeyVoiceLimit {
                    limit: settings.key_voice_limit_option(),
                });
        }
        if settings.max_voices != prev_max_voices
            && let Some(audio) = audio
        {
            let max = if settings.max_voices == 0 {
                None
            } else {
                Some(settings.max_voices as usize)
            };
            audio
                .handle
                .send(yinhe_audio::AudioCommand::SetMaxVoices { max });
        }
        if (settings.ui_scale - prev_ui_scale).abs() > f32::EPSILON {
            crate::scaling::apply_ui_scale(ctx, settings.ui_scale);
        }
        if (settings.font_scale - prev_font_scale).abs() > f32::EPSILON {
            crate::scaling::apply_font_scale(ctx, settings.font_scale);
        }
        (!settings.ui_session.show_settings, changed_flag.get())
    } else {
        (false, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(zh: &str) -> &'static SettingItem {
        SETTING_ITEMS
            .iter()
            .find(|i| i.zh == zh)
            .expect("settings item exists")
    }

    #[test]
    fn search_matches_original_names_of_all_languages() {
        assert!(item_matches(item("主题预设"), "主题"));
        assert!(item_matches(item("主题预设"), "Theme"));
        assert!(item_matches(item("主题预设"), "プリセット"));
        assert!(item_matches(item("主题预设"), "프리셋"));
        assert!(item_matches(item("背景"), "배경"));
    }

    #[test]
    fn search_matches_pinyin_and_initials() {
        assert!(item_matches(item("主题预设"), "zhuti"));
        assert!(item_matches(item("主题预设"), "zhu ti"));
        assert!(item_matches(item("主题预设"), "zt"));
        assert!(item_matches(item("缓冲区大小"), "huanchongqu"));
        assert!(!item_matches(item("主题预设"), "xyz"));
    }

    #[test]
    fn search_is_case_insensitive() {
        assert!(item_matches(item("采样率"), "SAMPLE"));
        assert!(item_matches(item("采样率"), "caiyanglv"));
    }

    #[test]
    fn search_matches_heteronym_readings() {
        let it = item("去重重叠音符");
        // 全拼：多音字每种读音组合都能命中
        assert!(item_matches(it, "quchongchongdie"));
        assert!(item_matches(it, "quzhongzhongdie"));
        assert!(item_matches(it, "chongdie"));
        assert!(item_matches(it, "zhongdie"));
        // 首字母缩写：多音字各读音组合
        assert!(item_matches(it, "qccd"));
        assert!(item_matches(it, "qzzd"));
        // 不存在的组合仍不命中
        assert!(!item_matches(it, "quchongchongdiex"));
    }

    /// 左栏分组必须完整覆盖 `CATEGORY_KEYS`，且每个分类只出现一次：
    /// 漏一个分类 = 用户点不到（12 项平铺改成分组后最容易出的错）。
    #[test]
    fn category_groups_cover_all_categories() {
        let mut all: Vec<usize> = Vec::new();
        for (_, indices) in CATEGORY_GROUPS {
            all.extend_from_slice(indices);
        }
        all.sort_unstable();
        let expected: Vec<usize> = (0..CATEGORY_KEYS.len()).collect();
        assert_eq!(all, expected, "分组必须是 CATEGORY_KEYS 的一个划分");
    }

    /// 「恢复」必须是最后一个分类：破坏性操作不该夹在常用分类中间。
    #[test]
    fn reset_is_the_last_category() {
        assert_eq!(
            *CATEGORY_KEYS.last().unwrap(),
            "settings.cat.reset",
            "恢复出厂设置必须在最后"
        );
        // 保存 / 文件位置 / 恢复仍在「系统」组内
        assert_eq!(CATEGORY_KEYS[7], "settings.cat.saving");
        assert_eq!(CATEGORY_KEYS[8], "settings.cat.soundfont");
        assert_eq!(CATEGORY_KEYS[9], "settings.cat.files");
        assert_eq!(CATEGORY_KEYS[10], "settings.cat.reset");
        for zh in ["自动保存", "自动保存间隔"] {
            assert_eq!(item(zh).cat, 7, "{zh} 应在保存分类");
        }
    }

    /// 隐藏弹窗演示入口只认暗号查询，不会出现在正常搜索词里。
    #[test]
    fn hidden_dialog_gallery_query_is_secret() {
        for q in ["dialogs", "demo", "/dialogs", "DEMO", "弹窗", "演示"] {
            assert!(super::search::is_demo_dialog_query(q), "{q} 应打开弹窗演示");
        }
        for q in ["", "theme", "sample", "弹"] {
            assert!(!super::search::is_demo_dialog_query(q), "{q} 不应误触");
        }
    }

    /// 渲染是纯视觉选项，必须归到「外观」，不能单独占一个「渲染」分类。    /// 渲染是纯视觉选项，必须归到「外观」，不能单独占一个「渲染」分类。
    #[test]
    fn render_options_live_under_appearance() {
        for zh in [
            "音符描边",
            "最小边框宽度",
            "GPU 裁剪",
            "其他轨道变灰",
            "细节层次",
            "滚动模式",
        ] {
            let it = SETTING_ITEMS.iter().find(|i| i.zh == zh);
            assert!(it.is_some(), "渲染设置项 {zh} 应存在");
            assert_eq!(it.unwrap().cat, 1, "{zh} 是纯视觉选项，应归入外观（cat=1）");
        }
    }
}

#[cfg(test)]
mod a11y_tests {
    use super::*;

    /// 设置页每个分类的可交互控件都必须有 AccessKit 名称。
    /// kittest 默认会在有输入控件缺少名称时 panic。
    #[test]
    #[allow(clippy::type_complexity)] // 测试里的函数指针表
    fn settings_tabs_have_accessible_inputs() {
        let tabs: &[(&str, fn(&mut egui::Ui, &mut AudioSettings) -> bool)] = &[
            ("general", show_general_tab),
            ("editing", show_editing_tab),
            ("render", show_render_tab),
            ("midi_export", show_midi_export_tab),
            ("saving", show_saving_tab),
            ("language", show_language_tab),
            ("shortcuts", show_shortcuts_tab),
            ("soundfont", show_soundfont_tab),
            ("files", show_files_tab),
        ];
        for (name, tab) in tabs {
            let settings = AudioSettings::default();
            let mut harness = egui_kittest::Harness::builder()
                .allow_missing_glyphs()
                .with_size(egui::vec2(1000.0, 800.0))
                .build_ui_state(
                    move |ui, settings: &mut AudioSettings| {
                        tab(ui, settings);
                    },
                    settings,
                );
            harness.step();
            harness.step();
            // `step()` 只渲染，不触发 kittest 的无障碍检查；必须显式检查，
            // 否则「每个输入控件都有名称」只是注释，不是断言。
            harness.check_accessibility();
            println!("{name} a11y ok");
        }
    }

    #[test]
    fn appearance_tab_has_accessible_inputs() {
        let settings = AudioSettings::default();
        let mut harness = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(1000.0, 800.0))
            .build_ui_state(
                move |ui, settings: &mut AudioSettings| {
                    let ctx = ui.ctx().clone();
                    show_appearance_tab(ui, settings, &ctx);
                },
                settings,
            );
        harness.step();
        harness.step();
        harness.check_accessibility();
    }

    #[test]
    fn theme_tab_has_accessible_inputs() {
        let settings = AudioSettings::default();
        let mut harness = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(1000.0, 800.0))
            .build_ui_state(
                move |ui, settings: &mut AudioSettings| {
                    let ctx = ui.ctx().clone();
                    show_theme_tab(ui, settings, &ctx);
                },
                settings,
            );
        harness.step();
        harness.step();
        harness.check_accessibility();
    }
}
