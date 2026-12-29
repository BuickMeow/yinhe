use eframe::egui;
use rust_i18n::t;

use super::{set_card, set_row_slot, set_separator, value_text};
use crate::audio_settings::AudioSettings;
use crate::ui_kit::controls::{self, ButtonKind, ButtonSize};
use crate::ui_kit::layout::SlotRow;
use crate::ui_kit::tokens::Tokens;
use crate::ui_kit::typography::{self, TypeStyle};

const UI_SCALE_DRAG_ID: &str = "settings_appearance_ui_scale_drag";
const FONT_SCALE_DRAG_ID: &str = "settings_appearance_font_scale_drag";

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
        if scale_row(
            ui,
            settings,
            main_ctx,
            t!("settings.appearance.ui_scale").as_ref(),
            UI_SCALE_DRAG_ID,
            true,
        ) {
            changed = true;
        }
        if scale_row(
            ui,
            settings,
            main_ctx,
            t!("settings.appearance.font_scale").as_ref(),
            FONT_SCALE_DRAG_ID,
            false,
        ) {
            changed = true;
        }
    });

    set_separator(ui);

    // ── 渲染（全部是纯视觉选项，与"声音"无关，设计稿与外观同页一组卡）──
    if crate::dialogs::settings::show_render_tab(ui, settings) {
        changed = true;
    }

    changed
}

/// 重置槽位宽度：保留 52 的设计下限，同时按当前语言文案实测宽度加上 Small 按钮
/// 左右各 10 的内边距，避免英文（Reset）等较长文案超出槽位触发布局越界。
fn reset_slot_width(tokens: &Tokens, painter: &egui::Painter, label: &str) -> f32 {
    let text_w = typography::layout_no_wrap(
        painter,
        tokens,
        TypeStyle::SmallButton,
        tokens.palette.text_2,
        label,
    )
    .size()
    .x;
    tokens.px(52.0).max(text_w + tokens.px(20.0)).ceil()
}

/// 缩放行：父级槽位先算出「标题 | 滑道 170 | 百分比最大样本宽 | 重置 52」四个矩形，
/// 拖动期间数值变化不会改变滑道与重置按钮位置；拖动只暂存，松手提交一次。
fn scale_row(
    ui: &mut egui::Ui,
    settings: &mut AudioSettings,
    main_ctx: &egui::Context,
    title: &str,
    drag_key: &str,
    is_ui_scale: bool,
) -> bool {
    let tokens = Tokens::active(ui.ctx());
    let gap = tokens.px(8.0);
    let slider_w = tokens.px(170.0);
    let reset_label = t!("settings.appearance.reset");
    let reset_w = reset_slot_width(&tokens, ui.painter(), reset_label.as_ref());
    // 百分比列按最宽可能值（999%）预留，而不是当前文字宽度。
    let max_percent = typography::layout_no_wrap(
        ui.painter(),
        &tokens,
        TypeStyle::Micro,
        tokens.palette.text_3,
        "999%",
    )
    .size()
    .x
    .ceil();
    let control_w = slider_w + gap + max_percent + gap + reset_w;
    let mut changed = false;

    set_row_slot(ui, title, control_w, |ui| {
        let drag_id = egui::Id::NULL.with(drag_key);
        let current = if is_ui_scale {
            settings.ui_scale
        } else {
            settings.font_scale
        };
        let mut value = ui.data(|d| d.get_temp::<f32>(drag_id)).unwrap_or(current);

        let row = SlotRow::new()
            .fixed(slider_w)
            .content()
            .fixed(reset_w)
            .gap(gap)
            .height(tokens.px(32.0));
        let (slider, reset) = row.show(ui, &[0.0, max_percent, 0.0], |cells| {
            let slider = cells
                .child_centered(0, |ui| {
                    controls::slider(
                        ui,
                        &tokens,
                        &mut value,
                        0.75..=2.0,
                        170.0,
                        title,
                        true,
                        Some(1.0),
                    )
                })
                .expect("slider slot");
            let percent = format!("{:.0}%", value * 100.0);
            cells.child(1, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                value_text(ui, &percent, ui.available_width());
            });
            let reset = cells
                .child_end(2, |ui| {
                    controls::button_ex(
                        ui,
                        &tokens,
                        reset_label.as_ref(),
                        ButtonKind::Ghost,
                        ButtonSize::Small,
                        None,
                        true,
                    )
                })
                .expect("reset slot");
            (slider, reset)
        });

        if slider.dragged() {
            ui.data_mut(|d| d.insert_temp(drag_id, value));
        }
        let commit = slider.drag_stopped() || (slider.changed() && !slider.dragged());
        if reset.clicked() {
            ui.data_mut(|d| d.remove::<f32>(drag_id));
            if is_ui_scale {
                settings.ui_scale = 1.0;
                crate::scaling::apply_ui_scale(main_ctx, 1.0);
            } else {
                settings.font_scale = 1.0;
                crate::scaling::apply_font_scale(main_ctx, 1.0);
            }
            changed = true;
        } else if commit {
            ui.data_mut(|d| d.remove::<f32>(drag_id));
            let field = if is_ui_scale {
                &mut settings.ui_scale
            } else {
                &mut settings.font_scale
            };
            if (*field - value).abs() > f32::EPSILON {
                *field = value;
                if is_ui_scale {
                    crate::scaling::apply_ui_scale(main_ctx, value);
                } else {
                    crate::scaling::apply_font_scale(main_ctx, value);
                }
                changed = true;
            }
        }
    });
    changed
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable;
    use rust_i18n::t;

    use super::*;
    use crate::dialogs::settings::page::show_category_page;

    struct State {
        settings: AudioSettings,
        changed_count: usize,
    }

    fn settings_harness(width: f32, height: f32) -> egui_kittest::Harness<'static, State> {
        settings_harness_tab(width, height, 1)
    }

    fn settings_harness_tab(
        width: f32,
        height: f32,
        tab: usize,
    ) -> egui_kittest::Harness<'static, State> {
        let mut state = State {
            settings: AudioSettings::default(),
            changed_count: 0,
        };
        state.settings.ui_session.settings_tab = tab;
        state.settings.ui_session.settings_search.clear();
        egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(width, height))
            .build_ui_state(
                move |ui, state: &mut State| {
                    let ctx = ui.ctx().clone();
                    let tokens = Tokens::new(&ctx, false);
                    let mut close = false;
                    if show_category_page(ui, &mut state.settings, &ctx, &tokens, &mut close) {
                        state.changed_count += 1;
                    }
                },
                state,
            )
    }

    fn wheel(h: &mut egui_kittest::Harness<'_, State>, pos: egui::Pos2, dy: f32) {
        h.hover_at(pos);
        h.step();
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, dy),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
        });
        for _ in 0..6 {
            h.step();
        }
    }

    fn text_shapes(h: &egui_kittest::Harness<'_, State>, text: &str) -> Vec<(f32, f32, f32)> {
        let mut out: Vec<(f32, f32, f32)> = h
            .output()
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == text => {
                    let size = t.galley.size();
                    Some((t.pos.x, t.pos.x + size.x, t.pos.y))
                }
                _ => None,
            })
            .collect();
        out.sort_by(|a, b| a.2.total_cmp(&b.2));
        out
    }

    fn drag(h: &mut egui_kittest::Harness<'_, State>, from: egui::Pos2, to: egui::Pos2) {
        h.event(egui::Event::PointerMoved(from));
        h.step();
        h.event(egui::Event::PointerButton {
            pos: from,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        h.event(egui::Event::PointerMoved(to));
        h.step();
        h.step();
    }

    fn release(h: &mut egui_kittest::Harness<'_, State>, at: egui::Pos2) {
        h.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
        h.step();
    }

    #[test]
    fn appearance_page_scrolls_at_small_height() {
        let mut h = settings_harness(840.0, 240.0);
        h.run();
        let title = t!("settings.appearance.ui_scale").into_owned();
        let before = text_shapes(&h, &title)
            .into_iter()
            .find(|(_, _, y)| *y > 40.0 && *y < 240.0)
            .expect("外观页应渲染缩放行标题");

        // 在右侧内容区滚动，而不是侧栏。
        wheel(&mut h, egui::pos2(520.0, 150.0), -600.0);

        if let Some((_, _, after)) = text_shapes(&h, &title)
            .into_iter()
            .find(|(_, _, y)| *y > 40.0 && *y < 240.0)
        {
            assert!(
                after < before.2 - 10.0,
                "小高度下外观页应能滚动：标题 y {} -> {}",
                before.2,
                after
            );
        } // 已滚出可视区同样说明发生了滚动。
    }

    #[test]
    fn dpi_slider_geometry_stable_across_value_digits() {
        let mut h = settings_harness(840.0, 620.0);
        h.run();
        let slider_label = t!("settings.appearance.ui_scale").into_owned();
        let reset_label = t!("settings.appearance.reset").into_owned();

        let mut base_slider: Option<egui::Rect> = None;
        let mut base_reset: Option<egui::Rect> = None;
        let mut base_right: Option<f32> = None;
        let mut base_font_slider: Option<egui::Rect> = None;
        for (value, percent_text) in [
            (0.99f32, "99%"),
            (1.0, "100%"),
            (1.11, "111%"),
            (1.2, "120%"),
        ] {
            h.state_mut().settings.ui_scale = value;
            h.step();
            h.step();

            let sliders: Vec<_> = h
                .query_all_by_role_and_label(egui::Role::Slider, &slider_label)
                .collect();
            assert_eq!(sliders.len(), 1, "应只有一个界面缩放滑块");
            let slider_rect = sliders[0].rect();

            let resets: Vec<_> = h
                .query_all_by_role_and_label(egui::Role::Button, &reset_label)
                .collect();
            assert_eq!(resets.len(), 2, "两个缩放行各有一个重置按钮");
            let mut reset_rects: Vec<egui::Rect> = resets.iter().map(|n| n.rect()).collect();
            reset_rects.sort_by(|a, b| a.min.y.total_cmp(&b.min.y));
            let reset_rect = reset_rects[0];

            let shapes = text_shapes(&h, percent_text);
            let percent = shapes
                .into_iter()
                .find(|(_, _, y)| (*y - slider_rect.center().y).abs() < 24.0)
                .unwrap_or_else(|| panic!("应渲染当前百分比 {percent_text}"));

            // 同列其它滑块（字体大小）也不应被第一行的数字宽度变化挤动。
            let mut slider_rects: Vec<egui::Rect> = h
                .query_all_by_role(egui::Role::Slider)
                .map(|n| n.rect())
                .collect();
            slider_rects.sort_by(|a, b| a.min.y.total_cmp(&b.min.y));
            assert_eq!(slider_rects.len(), 2);
            if let Some(font_rect) = base_font_slider {
                assert!(
                    (slider_rects[1].min.y - font_rect.min.y).abs() < 0.01
                        && (slider_rects[1].min.x - font_rect.min.x).abs() < 0.01,
                    "字体大小滑块不应移动"
                );
            } else {
                base_font_slider = Some(slider_rects[1]);
            }

            match base_slider {
                None => {
                    base_slider = Some(slider_rect);
                    base_reset = Some(reset_rect);
                    base_right = Some(percent.1);
                    // D5 设置行步长 32：两行滑块纵向步长一致。
                    assert!(
                        ((slider_rects[1].center().y - slider_rect.center().y) - 32.0).abs() < 0.51,
                        "设置行步长应为 32，实际 {}",
                        slider_rects[1].center().y - slider_rect.center().y
                    );
                }
                Some(first) => {
                    assert!(
                        (first.min.x - slider_rect.min.x).abs() < 0.01
                            && (first.max.x - slider_rect.max.x).abs() < 0.01
                            && (first.min.y - slider_rect.min.y).abs() < 0.01,
                        "百分比从 {percent_text} 变化时滑道不应移动：{first:?} -> {slider_rect:?}"
                    );
                    assert!(
                        (base_reset.expect("reset baseline").min.x - reset_rect.min.x).abs() < 0.01,
                        "重置按钮不应随数字宽度移动"
                    );
                    assert!(
                        (base_right.expect("right baseline") - percent.1).abs() < 0.51,
                        "百分比应右对齐在固定列内：右缘 {base_right:?} -> {}",
                        percent.1
                    );
                }
            }
        }
    }

    #[test]
    fn dpi_slider_commits_once_on_release() {
        let mut h = settings_harness(840.0, 620.0);
        h.run();
        let slider_label = t!("settings.appearance.ui_scale").into_owned();
        let rect = h
            .get_by_role_and_label(egui::Role::Slider, &slider_label)
            .rect();
        let from = egui::pos2(rect.min.x + rect.width() * 0.2, rect.center().y);
        let to = egui::pos2(rect.min.x + rect.width() * 0.6, rect.center().y);

        drag(&mut h, from, to);
        assert!(
            (h.state().settings.ui_scale - 1.0).abs() < f32::EPSILON,
            "拖动中不应改变全局缩放，实际 {}",
            h.state().settings.ui_scale
        );
        assert_eq!(h.state().changed_count, 0, "拖动中不应提交变更");

        release(&mut h, to);
        let expected = 0.75 + (2.0 - 0.75) * 0.6;
        assert!(
            (h.state().settings.ui_scale - expected).abs() < 0.05,
            "松手后应提交一次缩放，期望约 {expected}，实际 {}",
            h.state().settings.ui_scale
        );
        assert_eq!(h.state().changed_count, 1, "松手只应提交一次");
    }

    #[test]
    fn appearance_page_reachable_from_search_and_nav_identically() {
        let mut h = settings_harness(840.0, 620.0);
        h.run();
        let slider_label = t!("settings.appearance.ui_scale").into_owned();
        assert!(
            h.query_all_by_role_and_label(egui::Role::Slider, &slider_label)
                .next()
                .is_some(),
            "左侧导航进入应直接渲染外观页"
        );

        // 从搜索进入外观页：点击搜索结果后应清空搜索并落到同一外观页。
        h.state_mut().settings.ui_session.settings_search = "界面缩放".into();
        h.step();
        h.step();
        let item_label = format!(
            "{}  ·  界面缩放",
            t!(crate::dialogs::settings::CATEGORY_KEYS[1])
        );
        let item = h
            .query_by_role_and_label(egui::Role::Button, &item_label)
            .expect("搜索结果应包含外观 / 界面缩放");
        item.click();
        h.step();
        h.step();
        assert!(h.state().settings.ui_session.settings_search.is_empty());
        assert_eq!(h.state().settings.ui_session.settings_tab, 1);
        assert!(
            h.query_all_by_role_and_label(egui::Role::Slider, &slider_label)
                .next()
                .is_some(),
            "从搜索结果进入外观页后应渲染同一槽位滑块"
        );
    }

    /// 全部分类在矮窗下都能滚到末尾，末尾再滚不再移动，内容不空白。
    #[test]
    fn settings_all_categories_scroll_to_end_at_small_height() {
        let categories = crate::dialogs::settings::CATEGORY_KEYS.len();
        let content_ys = |h: &egui_kittest::Harness<'_, State>| -> Vec<f32> {
            let mut ys: Vec<f32> = h
                .output()
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.pos.x > 190.0 && s.clip_rect.contains(t.pos) => {
                        Some((t.pos.y + t.galley.size().y * 0.5).round())
                    }
                    _ => None,
                })
                .collect();
            ys.sort_by(f32::total_cmp);
            ys.dedup();
            ys
        };
        for tab in 0..categories {
            let mut h = settings_harness_tab(840.0, 240.0, tab);
            h.run();
            let initial = content_ys(&h);
            assert!(
                !initial.is_empty(),
                "分类 {tab} 首屏应渲染正文文本（不能空白）"
            );
            wheel(&mut h, egui::pos2(520.0, 150.0), -6000.0);
            wheel(&mut h, egui::pos2(520.0, 150.0), -6000.0);
            let end = content_ys(&h);
            assert!(!end.is_empty(), "分类 {tab} 滚动到底后内容不应消失");
            assert!(
                end.iter().all(|y| *y >= 0.0 && *y <= 240.0),
                "分类 {tab} 滚动到底后仍有文本越出窗口：{end:?}"
            );
            wheel(&mut h, egui::pos2(520.0, 150.0), -2000.0);
            let again = content_ys(&h);
            assert!(
                again.len() == end.len()
                    && again
                        .iter()
                        .zip(end.iter())
                        .all(|(a, b)| (a - b).abs() <= 0.5),
                "分类 {tab} 到达末尾后继续滚动仍移动：{end:?} -> {again:?}"
            );
            let moved = initial
                .iter()
                .zip(end.iter())
                .any(|(a, b)| (a - b).abs() > 1.0)
                || initial.len() != end.len();
            if matches!(tab, 0 | 1 | 3 | 5 | 6 | 7 | 8 | 9 | 10) {
                assert!(
                    moved,
                    "长分类 {tab} 在 240 高窗口下应可滚动，初始 {initial:?} 末尾 {end:?}"
                );
            }
        }
    }

    #[test]
    fn reset_slot_fits_long_localized_labels() {
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(egui::vec2(240.0, 60.0))
            .build_ui(|ui| {
                let tokens = Tokens::active(ui.ctx());
                for label in ["重置", "Reset", "Réinitialiser"] {
                    let slot = reset_slot_width(&tokens, ui.painter(), label);
                    let text_w = typography::layout_no_wrap(
                        ui.painter(),
                        &tokens,
                        TypeStyle::SmallButton,
                        tokens.palette.text_2,
                        label,
                    )
                    .size()
                    .x;
                    let button_w = text_w + tokens.px(20.0);
                    assert!(
                        slot + 0.01 >= button_w,
                        "{label}: 重置槽位宽 {slot} 小于按钮宽 {button_w}"
                    );
                }
            });
        h.run();
    }

    /// 矮窗下左侧分类导航必须可滚动并点到最后一个分类（不能只验右侧正文滚动）。
    #[test]
    fn settings_sidebar_scrolls_to_last_category_at_small_height() {
        let last = crate::dialogs::settings::CATEGORY_KEYS.len() - 1;
        let last_label = t!(crate::dialogs::settings::CATEGORY_KEYS[last]).to_string();
        let mut h = settings_harness_tab(840.0, 240.0, 0);
        h.run();
        // 鼠标滚轮落在左侧导航区。
        wheel(&mut h, egui::pos2(88.0, 160.0), -600.0);
        wheel(&mut h, egui::pos2(88.0, 160.0), -600.0);
        let shown = text_shapes(&h, &last_label)
            .into_iter()
            .any(|(x, _, y)| (0.0..176.0).contains(&x) && (32.0..=240.0).contains(&y));
        assert!(
            shown,
            "矮窗侧栏滚动后仍未显示最后一个分类 {last_label}：{:?}",
            text_shapes(&h, &last_label)
        );
        h.get_by_label(&last_label).click();
        h.run();
        assert_eq!(
            h.state().settings.ui_session.settings_tab,
            last,
            "点击最后一个分类应切换到对应设置页"
        );
    }
}
