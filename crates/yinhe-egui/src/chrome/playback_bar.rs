//! 底部常驻播放控制栏：mode bar 上方、岛外，占满整宽，与走带栏同高。
//!
//! 从左到右四座岛（与主工作区各岛同色同圆角）：
//! 走带动作（播放/暂停、停止、循环、录音）｜ 写入自动化 ｜ 单行时间码 ｜
//! 播放行为开关（「暂停回到起点」、跟随档位）。
//!
//! 本栏只读上下文、只产生动作（[`PlaybackBarResponse`]），落地全部在
//! `main_loop`：与顶部走带栏 / 快捷键 / macOS 原生菜单的动作合并后统一处理。

use eframe::egui;
use egui_material_icons::icons::*;
use rust_i18n::t;

use yinhe_editor_core::document::Document;

use crate::audio_settings::AudioSettings;
use crate::view_interaction::{FollowMode, FollowModeExt};
use crate::widgets::timecode::{
    TimecodeData, TimecodeEvent, show_timecode_display, timecode_width,
};

/// 按钮之间的间距。
const BTN_GAP: f32 = 2.0;
/// 岛的左右内边距。
const ISLAND_PAD_X: f32 = 4.0;

/// 播放栏的只读输入。
pub struct PlaybackBarContext<'a> {
    pub doc: Option<&'a Document>,
    /// 播放中（含已发 Play、音频线程尚未确认）：决定播放/暂停按钮的图标与点击语义。
    pub is_playing: bool,
    pub is_recording: bool,
    /// 当前跟随档位。
    pub follow_mode: FollowMode,
    pub settings: &'a AudioSettings,
    /// 总输出电平显示值 `((level L,R), (hold L,R))`（时间码行末竖表）。
    pub master_meter: ((f32, f32), (f32, f32)),
}

/// 播放栏本帧产生的动作（`Some(bool)` = 设为该值）。
#[derive(Default)]
pub struct PlaybackBarResponse {
    /// 播放（当前未播放时点播放/暂停）。
    pub toggle_play: bool,
    /// 暂停（当前播放中点播放/暂停）。
    pub pause: bool,
    pub stop_play: bool,
    pub record: bool,
    pub set_loop: Option<bool>,
    pub set_automation_write: Option<bool>,
    pub set_pause_return_to_start: Option<bool>,
    /// 跟随档位切到下一档。
    pub set_follow_mode: Option<FollowMode>,
    /// 时间码编辑事件（BPM/拍号/PPQ/位置/秒数）。
    pub timecode_events: Vec<TimecodeEvent>,
}

pub fn show(ui: &mut egui::Ui, ctx: &PlaybackBarContext<'_>) -> PlaybackBarResponse {
    let mut resp = PlaybackBarResponse::default();
    let has_active = ctx.doc.is_some();
    let loop_enabled = ctx.doc.is_some_and(|d| d.edit.playback.loop_enabled());
    let text_color = crate::theme::mode_bar_text();
    let gap = crate::theme::ISLAND_GAP;

    let panel = egui::Panel::bottom("playback_bar")
        .show_separator_line(false)
        // 固定高度：首帧字体度量未稳定时按内容自适应会让面板高度在帧间跳动。
        .exact_size(crate::theme::PLAYBACK_BAR_H)
        .frame(egui::Frame {
            inner_margin: egui::Margin::symmetric(8, 0),
            fill: crate::theme::workspace_bg(),
            ..Default::default()
        })
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), crate::theme::PLAYBACK_BAR_H),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    // 间距全部显式给（按钮间 / 岛间 / 居中留白），不用 item_spacing。
                    ui.spacing_mut().item_spacing.x = 0.0;

                    // 整组岛水平居中：先量总宽（时间码宽度随文本变化），再补左侧留白。
                    let tc_width = ctx.doc.map(|doc| timecode_width(ui, doc));
                    let w_transport = buttons_island_width(4);
                    let w_automation = buttons_island_width(1);
                    let w_switches = buttons_island_width(2);
                    let mut total = w_transport + w_automation + w_switches;
                    let mut islands = 3;
                    if let Some(w) = tc_width {
                        total += w + ISLAND_PAD_X * 2.0;
                        islands += 1;
                    }
                    total += gap * (islands - 1) as f32;
                    ui.add_space(((ui.available_width() - total) * 0.5).max(0.0));

                    // ── 岛：走带动作（无工程时不可用）──
                    ui.add_enabled_ui(has_active, |ui| {
                        island(ui, w_transport, |ui| {
                            ui.add_space(ISLAND_PAD_X);
                            let icon = if ctx.is_playing {
                                ICON_PAUSE
                            } else {
                                ICON_PLAY_ARROW
                            };
                            let r = icon_button(
                                ui,
                                icon,
                                text_color,
                                ctx.is_playing,
                                t!("shortcuts.play_toggle").as_ref(),
                                t!("shortcuts.play_toggle"),
                            );
                            if r.clicked() {
                                if ctx.is_playing {
                                    resp.pause = true;
                                } else {
                                    resp.toggle_play = true;
                                }
                            }

                            ui.add_space(BTN_GAP);
                            let r = icon_button(
                                ui,
                                ICON_STOP,
                                text_color,
                                false,
                                t!("shortcuts.stop").as_ref(),
                                t!("shortcuts.stop"),
                            );
                            if r.clicked() {
                                resp.stop_play = true;
                            }

                            ui.add_space(BTN_GAP);
                            let r = icon_button(
                                ui,
                                ICON_REPEAT,
                                text_color,
                                loop_enabled,
                                t!("menu.loop").as_ref(),
                                t!("menu.loop"),
                            );
                            if r.clicked() {
                                resp.set_loop = Some(!loop_enabled);
                            }

                            ui.add_space(BTN_GAP);
                            // 录音：录音中整颗图标转危险色（不占用 active 的强调色）。
                            let rec_color = if ctx.is_recording {
                                crate::theme::danger()
                            } else {
                                text_color
                            };
                            let r = icon_button(
                                ui,
                                ICON_FIBER_MANUAL_RECORD,
                                rec_color,
                                false,
                                t!("menu.record").as_ref(),
                                t!("menu.record"),
                            );
                            if r.clicked() {
                                resp.record = true;
                            }
                        });
                    });

                    ui.add_space(gap);

                    // ── 岛：写入自动化开关 ──
                    ui.add_enabled_ui(has_active, |ui| {
                        island(ui, w_automation, |ui| {
                            ui.add_space(ISLAND_PAD_X);
                            let enabled = ctx.settings.automation_write;
                            let r = icon_button(
                                ui,
                                ICON_EDIT_NOTE,
                                text_color,
                                enabled,
                                t!("menu.automation_write").as_ref(),
                                t!("menu.automation_write"),
                            );
                            if r.clicked() {
                                resp.set_automation_write = Some(!enabled);
                            }
                        });
                    });

                    // ── 岛：单行时间码（含横向电平表）──
                    if let (Some(doc), Some(w)) = (ctx.doc, tc_width) {
                        ui.add_space(gap);
                        island(ui, w + ISLAND_PAD_X * 2.0, |ui| {
                            ui.add_space(ISLAND_PAD_X);
                            let (_, events) = show_timecode_display(
                                ui,
                                TimecodeData {
                                    doc,
                                    master_meter: ctx.master_meter,
                                },
                            );
                            resp.timecode_events.extend(events);
                        });
                    }

                    ui.add_space(gap);

                    // ── 岛：播放行为开关（与工程无关，始终可用）──
                    island(ui, w_switches, |ui| {
                        ui.add_space(ISLAND_PAD_X);
                        let return_to_start = ctx.settings.pause_return_to_start;
                        let r = icon_button(
                            ui,
                            ICON_REPLAY,
                            text_color,
                            return_to_start,
                            t!("hint.playback.pause_return_to_start").as_ref(),
                            t!("hint.playback.pause_return_to_start"),
                        );
                        if r.clicked() {
                            resp.set_pause_return_to_start = Some(!return_to_start);
                        }

                        ui.add_space(BTN_GAP);
                        let mode = ctx.follow_mode;
                        let r = icon_button(
                            ui,
                            mode.icon(),
                            text_color,
                            mode != FollowMode::None,
                            t!(mode.label_key()).as_ref(),
                            format!("{}：{}", t!("hint.playback.follow"), t!(mode.label_key())),
                        );
                        if r.clicked() {
                            resp.set_follow_mode = Some(mode.next());
                        }
                    });
                },
            );
        });

    // 悬停讲解：控件提示已在按钮处写入；空白处给区域提示。
    let pointer = ui.input(|i| i.pointer.hover_pos());
    if pointer.is_some_and(|p| panel.response.rect.contains(p)) {
        crate::widgets::hint::set_region(ui.ctx(), t!("hint.panel.playback_bar"));
    }
    resp
}

/// 放 `n` 个图标按钮的岛宽。
fn buttons_island_width(n: usize) -> f32 {
    n as f32 * crate::theme::TRANSPORT_BTN_SIZE + (n - 1) as f32 * BTN_GAP + ISLAND_PAD_X * 2.0
}

/// 播放栏里的一座岛：与主工作区各岛同色同圆角，内容在岛内垂直居中。
/// `width` 由调用方先量好（按钮岛是固定值，时间码岛随文本变化）。
fn island<R>(ui: &mut egui::Ui, width: f32, add_contents: impl FnOnce(&mut egui::Ui) -> R) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(width, crate::theme::PLAYBACK_ISLAND_H),
        egui::Sense::hover(),
    );
    ui.painter()
        .rect_filled(rect, crate::theme::ISLAND_RADIUS, crate::theme::island_bg());
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        add_contents,
    );
    // scope 结束会把游标留在内容右缘（吃掉岛右侧内边距），补回岛宽。
    ui.add_space((rect.max.x - ui.cursor().min.x).max(0.0));
}

/// 固定边长的图标按钮：无背景，四态配色与 `hover_button` 一致。
fn icon_button(
    ui: &mut egui::Ui,
    icon: egui_material_icons::MaterialIcon,
    inactive_color: egui::Color32,
    is_active: bool,
    accessible_name: &str,
    hint: impl Into<String>,
) -> egui::Response {
    let size = crate::theme::TRANSPORT_BTN_SIZE;
    let font = egui::FontId::new(crate::theme::PLAYBACK_ICON_FONT, icon.font_family());
    let resp = crate::widgets::hover::hover_button_sized(
        ui,
        icon.codepoint,
        font,
        egui::vec2(size, size),
        inactive_color,
        is_active,
        accessible_name,
    );
    crate::widgets::hint::hover(ui.ctx(), &resp, hint);
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use yinhe_editor_core::profile::Profile;

    /// 测试状态：最近一帧的底栏响应 + 当前跟随档位（底栏只产生动作，档位由调用方落地）。
    #[derive(Default)]
    struct BarState {
        last: Option<PlaybackBarResponse>,
        follow_mode: Option<FollowMode>,
    }

    fn make_bar_harness<'a>(
        doc: Option<&'a Document>,
        is_playing: bool,
        follow_mode: FollowMode,
    ) -> Harness<'a, BarState> {
        let settings = AudioSettings::default();
        let mut first_frame = true;
        Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(1200.0, 80.0))
            .build_ui_state(
                move |ui, state| {
                    // 第一帧只注册 material-icons 字体（add_font 下一 pass 才生效）。
                    if first_frame {
                        first_frame = false;
                        ui.ctx().add_font(egui_material_icons::font_insert());
                        return;
                    }
                    state.last = Some(show(
                        ui,
                        &PlaybackBarContext {
                            doc,
                            is_playing,
                            is_recording: false,
                            follow_mode: state.follow_mode.unwrap_or(follow_mode),
                            settings: &settings,
                            master_meter: ((0.0, 0.0), (0.0, 0.0)),
                        },
                    ));
                },
                BarState::default(),
            )
    }

    fn event_at(h: &mut Harness<'_, BarState>, time: f64, event: egui::Event) {
        h.input_mut().time = Some(time);
        h.event(event);
        h.step();
    }

    fn click_at(h: &mut Harness<'_, BarState>, pos: egui::Pos2, time: f64) {
        event_at(h, time, egui::Event::PointerMoved(pos));
        event_at(
            h,
            time + 0.001,
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
        );
        event_at(
            h,
            time + 0.05,
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            },
        );
    }

    fn click_label(h: &mut Harness<'_, BarState>, label: &str, time: f64) {
        let pos = h.get_by_label(label).rect().center();
        click_at(h, pos, time);
    }

    fn last<'a>(h: &'a Harness<'_, BarState>) -> &'a PlaybackBarResponse {
        h.state().last.as_ref().expect("底栏应已渲染")
    }

    /// 播放/暂停按钮：未播放 → 播放动作；播放中 → 暂停动作。
    #[test]
    fn play_button_reports_play_or_pause() {
        let doc = yinhe_test_helpers::make_test_document();
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();
        click_label(&mut h, t!("shortcuts.play_toggle").as_ref(), 1.0);
        assert!(last(&h).toggle_play, "未播放时点击应请求播放");
        assert!(!last(&h).pause);

        let mut h = make_bar_harness(Some(&doc), true, FollowMode::None);
        h.step();
        h.step();
        click_label(&mut h, t!("shortcuts.play_toggle").as_ref(), 1.0);
        assert!(last(&h).pause, "播放中点击应请求暂停");
        assert!(!last(&h).toggle_play);
    }

    /// 停止 / 录音 / 循环 / 写入自动化：点击各自产生对应动作。
    #[test]
    fn transport_buttons_report_their_actions() {
        let doc = yinhe_test_helpers::make_test_document();
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();

        click_label(&mut h, t!("shortcuts.stop").as_ref(), 1.0);
        assert!(last(&h).stop_play, "停止按钮应请求停止");

        click_label(&mut h, t!("menu.record").as_ref(), 2.0);
        assert!(last(&h).record, "录音按钮应请求录音切换");

        click_label(&mut h, t!("menu.loop").as_ref(), 3.0);
        assert_eq!(last(&h).set_loop, Some(true), "循环默认关，点击应请求打开");

        click_label(&mut h, t!("menu.automation_write").as_ref(), 4.0);
        assert_eq!(
            last(&h).set_automation_write,
            Some(true),
            "写入自动化默认关，点击应请求打开"
        );
    }

    /// 「暂停回到起点」开关：默认关，点击请求打开。
    #[test]
    fn pause_return_toggle_reports_new_value() {
        let doc = yinhe_test_helpers::make_test_document();
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();
        click_label(
            &mut h,
            t!("hint.playback.pause_return_to_start").as_ref(),
            1.0,
        );
        assert_eq!(last(&h).set_pause_return_to_start, Some(true));
    }

    /// 跟随按钮：点一下循环切四档，四次回到不跟随。
    /// 底栏不改输入，每点一次把返回的档位喂回去（main_loop 就是这么落地的）。
    #[test]
    fn follow_button_cycles_through_all_modes() {
        let doc = yinhe_test_helpers::make_test_document();
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();
        let mut mode = FollowMode::None;
        let mut seen = Vec::new();
        for i in 0..4 {
            click_label(&mut h, t!(mode.label_key()).as_ref(), 1.0 + f64::from(i));
            mode = last(&h).set_follow_mode.expect("点击应产生档位切换");
            seen.push(mode);
            h.state_mut().follow_mode = Some(mode);
            h.step();
        }
        assert_eq!(
            seen,
            vec![
                FollowMode::Centered,
                FollowMode::Page,
                FollowMode::Continuous,
                FollowMode::None,
            ]
        );
    }

    /// 无工程时走带动作不可用（点击不产生动作）。
    #[test]
    fn transport_buttons_disabled_without_document() {
        let mut h = make_bar_harness(None, false, FollowMode::None);
        h.step();
        h.step();
        click_label(&mut h, t!("shortcuts.play_toggle").as_ref(), 1.0);
        assert!(!last(&h).toggle_play, "无工程时播放按钮不应产生动作");
        click_label(&mut h, t!("menu.loop").as_ref(), 2.0);
        assert_eq!(last(&h).set_loop, None);
    }

    /// 图标按钮必须是正方形且同一行。
    #[test]
    fn playback_buttons_are_square_and_in_one_row() {
        let doc = yinhe_test_helpers::make_test_document();
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();
        let labels = [
            t!("shortcuts.play_toggle").to_string(),
            t!("shortcuts.stop").to_string(),
            t!("menu.loop").to_string(),
            t!("menu.record").to_string(),
            t!("menu.automation_write").to_string(),
            t!("hint.playback.pause_return_to_start").to_string(),
            t!("follow.none").to_string(),
        ];
        let rects: Vec<egui::Rect> = labels
            .iter()
            .map(|l| h.get_by_label(l.as_str()).rect())
            .collect();
        let btn = crate::theme::TRANSPORT_BTN_SIZE;
        for (label, rect) in labels.iter().zip(&rects) {
            assert!(
                (rect.width() - btn).abs() < 0.01 && (rect.height() - btn).abs() < 0.01,
                "{label} 按钮不是 {btn}×{btn}: {rect:?}"
            );
        }
        for pair in rects.windows(2) {
            assert!(
                (pair[0].min.y - pair[1].min.y).abs() < 0.01,
                "按钮不在同一行: {:?} / {:?}",
                pair[0],
                pair[1]
            );
            assert!(
                pair[0].max.x <= pair[1].min.x,
                "按钮水平重叠: {:?} / {:?}",
                pair[0],
                pair[1]
            );
        }
    }

    /// 回归：时间码读数是单行——五个字段的读数同一行、互不重叠、间距紧凑，
    /// 读数行高度贴合 20（下方另有标签行），且不画灰底块。
    #[test]
    fn timecode_fields_stay_in_single_row_without_background() {
        let doc = yinhe_test_helpers::make_test_document();
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();

        let fields = [
            (
                "BPM",
                h.get_by_label(t!("hint.timecode.bpm").as_ref()).rect(),
            ),
            (
                "拍号",
                h.get_by_label(t!("hint.timecode.timesig").as_ref()).rect(),
            ),
            (
                "PPQ",
                h.get_by_label(t!("hint.timecode.ppq").as_ref()).rect(),
            ),
            (
                "位置",
                h.get_by_label(t!("hint.timecode.position").as_ref()).rect(),
            ),
            (
                "秒数",
                h.get_by_label(t!("hint.timecode.seconds").as_ref()).rect(),
            ),
        ];
        for (name, rect) in &fields {
            assert!(
                rect.height() <= 20.5,
                "{name} 输入框高度 {}，应贴合读数行高 20（下方另有 12px 标签行）",
                rect.height()
            );
        }
        // 字段宽度随文本自适应：相邻字段之间只剩固定间距（timecode::FIELD_GAP）。
        for pair in fields.windows(2) {
            let (prev_name, prev) = &pair[0];
            let (name, rect) = &pair[1];
            assert!(
                (prev.min.y - rect.min.y).abs() <= 0.5,
                "{prev_name} 与 {name} 不在同一行：{prev:?} / {rect:?}"
            );
            let gap = rect.min.x - prev.max.x;
            assert!(
                (gap - 6.0).abs() <= 0.5,
                "{prev_name} 与 {name} 间距 {gap}，应只剩字段间距 6"
            );
        }

        // 灰底块已去掉：除了行末 64px 的横向电平表，不应再有 track_bg 填充的矩形。
        let wide_block = h.output().shapes.iter().any(|cs| {
            matches!(
                &cs.shape,
                egui::Shape::Rect(r) if r.rect.width() > 100.0 && r.fill == crate::theme::track_bg()
            )
        });
        assert!(!wide_block, "时间码不应再绘制灰底块");
        let meter = h
            .get_by_label(t!("hint.timecode.master_meter").as_ref())
            .rect();
        assert!(meter.width() > meter.height(), "电平表应为横向：{meter:?}");
        let seconds_gap = meter.min.x - fields[4].1.max.x;
        assert!(
            (seconds_gap - 6.0).abs() <= 0.5,
            "电平表与秒数字段间距 {seconds_gap}，应与字段间距一致（6）"
        );
    }

    /// 时间码下排的字段小字标签：5 个都在、用按钮灰、且位于读数行下方。
    #[test]
    fn timecode_field_labels_render_below_values_in_button_gray() {
        let doc = yinhe_test_helpers::make_test_document();
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();

        let labels = ["TEMPO", "TIME SIG", "PPQ", "MEA.BEAT.TICK", "MM:SS.mmm"];
        let gray = crate::theme::mode_bar_text();
        // 读数行底部：用 BPM 输入框下缘作参照，标签应整体在其下方。
        let value_bottom = h
            .get_by_label(t!("hint.timecode.bpm").as_ref())
            .rect()
            .max
            .y;

        let mut found = std::collections::HashSet::new();
        for cs in &h.output().shapes {
            if let egui::Shape::Text(t) = &cs.shape {
                let text = t.galley.text().to_string();
                if labels.contains(&text.as_str()) {
                    assert_eq!(t.fallback_color, gray, "标签 {text} 应使用按钮灰");
                    assert!(
                        t.pos.y >= value_bottom - 1.0,
                        "标签 {text} 应在读数行下方：label_y={} value_bottom={value_bottom}",
                        t.pos.y
                    );
                    found.insert(text);
                }
            }
        }
        for label in labels {
            assert!(found.contains(label), "缺少字段标签 {label}");
        }
    }

    /// 四座岛（走带 / 写入自动化 / 时间码 / 开关）：同色、等高、岛间 4px、整组水平居中。
    #[test]
    fn islands_are_centered_and_gapped() {
        let doc = yinhe_test_helpers::make_test_document();
        let mut h = make_bar_harness(Some(&doc), false, FollowMode::None);
        h.step();
        h.step();

        let mut islands: Vec<egui::Rect> = h
            .output()
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::Shape::Rect(r) if r.fill == crate::theme::island_bg() => Some(r.rect),
                _ => None,
            })
            .collect();
        islands.sort_by(|a, b| a.min.x.total_cmp(&b.min.x));
        assert_eq!(islands.len(), 4, "应有 4 座岛：{islands:?}");
        for rect in &islands {
            assert!(
                (rect.height() - crate::theme::PLAYBACK_ISLAND_H).abs() < 0.01,
                "岛高应统一：{rect:?}"
            );
        }
        for pair in islands.windows(2) {
            let gap = pair[1].min.x - pair[0].max.x;
            assert!(
                (gap - crate::theme::ISLAND_GAP).abs() < 0.01,
                "岛间距应统一为 {}：实际 {gap}",
                crate::theme::ISLAND_GAP
            );
        }
        let center = (islands[0].min.x + islands[3].max.x) * 0.5;
        assert!(
            (center - 600.0).abs() < 1.0,
            "整组岛应水平居中于 1200 宽的栏：center={center}"
        );
    }

    /// 回归：播放中时间码不能抖——光标走动时拍内 tick 从 3 位跨到 4 位（分母=1 的拍号段，
    /// 即 `200.1.960` → `200.1.1920` 的场景），时间码岛宽、字段位置与两侧按钮都不动。
    #[test]
    fn timecode_island_does_not_jitter_while_playing() {
        #[derive(Default)]
        struct Sweep {
            tick: f64,
        }
        let mut doc = yinhe_test_helpers::make_test_document();
        {
            let model = std::sync::Arc::make_mut(&mut doc.data.model);
            std::sync::Arc::make_mut(&mut model.conductor)
                .time_sig
                .clear();
            model.tick_length = 1_000_000;
            model.meta.default_time_sig = (4, 0); // 拍长 = ppq*4，tick 可到 4 位
            model.rebuild_tempo_map();
        }
        let settings = AudioSettings::default();
        let mut first_frame = true;
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(1200.0, 80.0))
            .build_ui_state(
                move |ui, state: &mut Sweep| {
                    if first_frame {
                        first_frame = false;
                        ui.ctx().add_font(egui_material_icons::font_insert());
                        return;
                    }
                    doc.edit.cursor_tick = Some(state.tick);
                    show(
                        ui,
                        &PlaybackBarContext {
                            doc: Some(&doc),
                            is_playing: true,
                            is_recording: false,
                            follow_mode: FollowMode::None,
                            settings: &settings,
                            master_meter: ((0.0, 0.0), (0.0, 0.0)),
                        },
                    );
                },
                Sweep::default(),
            );
        h.step();
        h.step();

        let mut island_w = Vec::new();
        let mut bpm_x = Vec::new();
        // 分母=1 时拍长 1920：959 是 3 位 tick，960/1919 是 4 位——位数真实切换。
        for tick in [0.0, 959.0, 960.0, 1_919.0, 19_200.0, 192_000.0, 999_999.0] {
            h.state_mut().tick = tick;
            h.step();
            let widest = h
                .output()
                .shapes
                .iter()
                .filter_map(|cs| match &cs.shape {
                    egui::Shape::Rect(r) if r.fill == crate::theme::island_bg() => Some(r.rect),
                    _ => None,
                })
                .max_by(|a, b| a.width().total_cmp(&b.width()))
                .expect("应绘制时间码岛");
            island_w.push(widest.width());
            bpm_x.push(
                h.get_by_label(t!("hint.timecode.bpm").as_ref())
                    .rect()
                    .min
                    .x,
            );
        }
        assert!(
            island_w.windows(2).all(|w| w[0] == w[1]),
            "时间码岛宽在播放中变了：{island_w:?}"
        );
        assert!(
            bpm_x.windows(2).all(|w| w[0] == w[1]),
            "时间码字段位置在播放中变了：{bpm_x:?}"
        );
        // 左右岛的按钮都不能被岛宽推动（整组居中时岛宽变化会让两侧岛反向移动）。
        let right_x = h
            .get_by_label(t!("hint.playback.pause_return_to_start").as_ref())
            .rect()
            .min
            .x;
        let left_x = h
            .get_by_label(t!("shortcuts.play_toggle").as_ref())
            .rect()
            .min
            .x;
        h.state_mut().tick = 1_919.0; // 4 位 tick
        h.step();
        assert_eq!(
            h.get_by_label(t!("hint.playback.pause_return_to_start").as_ref())
                .rect()
                .min
                .x,
            right_x,
            "右侧按钮被时间码岛宽推动了"
        );
        assert_eq!(
            h.get_by_label(t!("shortcuts.play_toggle").as_ref())
                .rect()
                .min
                .x,
            left_x,
            "左侧按钮被时间码岛宽推动了"
        );
    }

    /// 回归：播放栏必须在 mode bar 上方（egui 的 bottom Panel 先画的贴最底）。
    #[test]
    fn playback_bar_sits_above_mode_bar() {
        let doc = yinhe_test_helpers::make_test_document();
        let settings = AudioSettings::default();
        let mut first_frame = true;
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(1200.0, 200.0))
            .build_ui_state(
                move |ui, _| {
                    if first_frame {
                        first_frame = false;
                        ui.ctx().add_font(egui_material_icons::font_insert());
                        return;
                    }
                    let mut vm = crate::chrome::mode_bar::ViewMode::Arrange;
                    let (mut show_pr, mut show_dock, mut show_mixer, mut show_meter) =
                        (false, false, false, false);
                    let (mut float_pr, mut float_dock, mut float_mixer, mut float_meter) =
                        (false, false, false, false);
                    let (mut float_ar, mut right_tab, mut show_mem) = (false, None, false);
                    crate::chrome::mode_bar::show(
                        ui,
                        Profile::Daw,
                        &mut vm,
                        &mut show_pr,
                        &mut show_dock,
                        &mut show_mixer,
                        &mut show_meter,
                        &mut float_pr,
                        &mut float_dock,
                        &mut float_mixer,
                        &mut float_meter,
                        &mut float_ar,
                        &mut right_tab,
                        0.0,
                        0.0,
                        60.0,
                        None,
                        &mut show_mem,
                    );
                    show(
                        ui,
                        &PlaybackBarContext {
                            doc: Some(&doc),
                            is_playing: false,
                            is_recording: false,
                            follow_mode: FollowMode::None,
                            settings: &settings,
                            master_meter: ((0.0, 0.0), (0.0, 0.0)),
                        },
                    );
                },
                (),
            );
        h.step();
        h.step();
        let play = h.get_by_label(t!("shortcuts.play_toggle").as_ref()).rect();
        let arrange = h.get_by_label("ARRANGE").rect();
        assert!(
            play.max.y <= arrange.min.y,
            "播放栏应在 mode bar 上方: play={play:?} arrange={arrange:?}"
        );
    }
}
