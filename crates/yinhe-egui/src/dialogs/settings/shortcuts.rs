use eframe::egui;
use egui_material_icons::icons::{ICON_ADD, ICON_CLOSE};
use rust_i18n::t;
use yinhe_editor_core::shortcuts::{self, KeyCombo};

use super::{
    ButtonTone, icon_text_button, section_kicker, set_card_padded, set_separator,
    square_icon_button,
};
use crate::audio_settings::AudioSettings;

/// 文件类动作（11）。
const FILE_ACTIONS: [&str; 11] = [
    shortcuts::ACTION_NEW_PROJECT,
    shortcuts::ACTION_OPEN,
    shortcuts::ACTION_IMPORT_AUDIO,
    shortcuts::ACTION_SAVE,
    shortcuts::ACTION_SAVE_AS,
    shortcuts::ACTION_CLOSE_DOCUMENT,
    shortcuts::ACTION_EXPORT_AUDIO,
    shortcuts::ACTION_EXPORT_MIDI,
    shortcuts::ACTION_SETTINGS,
    shortcuts::ACTION_PROJECT_SETTINGS,
    shortcuts::ACTION_EXIT,
];

/// 编辑类动作（历史 / 剪贴板 / 选择，13）。
const EDIT_ACTIONS: [&str; 13] = [
    shortcuts::ACTION_UNDO,
    shortcuts::ACTION_REDO,
    shortcuts::ACTION_CUT,
    shortcuts::ACTION_COPY,
    shortcuts::ACTION_PASTE,
    shortcuts::ACTION_PASTE_AT_ORIGINAL,
    shortcuts::ACTION_PASTE_FLIPPED,
    shortcuts::ACTION_SELECT_ALL,
    shortcuts::ACTION_DESELECT,
    shortcuts::ACTION_SELECT_NOTES_ONLY,
    shortcuts::ACTION_FILTER_SELECTION,
    shortcuts::ACTION_DUPLICATE,
    shortcuts::ACTION_DELETE,
];

/// 操作类动作（框选后的批量变换 + 全局 OR，14）。
const OPERATION_ACTIONS: [&str; 18] = [
    shortcuts::ACTION_TRANSPOSE_UP,
    shortcuts::ACTION_TRANSPOSE_DOWN,
    shortcuts::ACTION_LENGTH_DOUBLE,
    shortcuts::ACTION_LENGTH_HALF,
    shortcuts::ACTION_FLIP_HORIZONTAL,
    shortcuts::ACTION_FLIP_VERTICAL,
    shortcuts::ACTION_HUMANIZE,
    shortcuts::ACTION_FILL_GAPS,
    shortcuts::ACTION_MERGE_NOTES,
    shortcuts::ACTION_GRID_SPLIT,
    shortcuts::ACTION_RIFF_TASK,
    shortcuts::ACTION_WARP_TASK,
    shortcuts::ACTION_QUANTIZE_NOTES,
    shortcuts::ACTION_SPLIT_NOTES,
    shortcuts::ACTION_OVERLAP_REMOVER,
    shortcuts::ACTION_RASTERIZE_REGIONS,
    shortcuts::ACTION_MIRROR_COPY_HORIZONTAL,
    shortcuts::ACTION_MIRROR_COPY_VERTICAL,
];

/// 播放类动作（2）。
const PLAY_ACTIONS: [&str; 2] = [shortcuts::ACTION_TOGGLE_PLAY, shortcuts::ACTION_STOP];

/// 工具切换动作（11，含音阶模式临时展开）。
const TOOL_ACTIONS: [&str; 11] = [
    shortcuts::ACTION_TOOL_SELECT,
    shortcuts::ACTION_TOOL_SELECT_VERTICAL,
    shortcuts::ACTION_TOOL_PAN,
    shortcuts::ACTION_TOOL_PENCIL,
    shortcuts::ACTION_TOOL_SCISSORS,
    shortcuts::ACTION_TOOL_ERASER,
    shortcuts::ACTION_TOOL_LINE,
    shortcuts::ACTION_TOOL_BRUSH,
    shortcuts::ACTION_TOOL_TRANSFORM,
    shortcuts::ACTION_TOOL_RIFF,
    shortcuts::ACTION_PR_SCALE_EXPAND,
];

/// 轨道 / 音频 / 事件操作（右键菜单可达，默认不分配快捷键）。
///
/// 列进设置页是为了让用户自己分配：这些操作在右键菜单里天天用，
/// 但每个都强塞一个默认键会和现有键位打架。
const CONTEXT_ACTIONS: [&str; 22] = [
    shortcuts::ACTION_TRACK_ADD_BELOW,
    shortcuts::ACTION_TRACK_ADD_ABOVE,
    shortcuts::ACTION_TRACK_MOVE_UP,
    shortcuts::ACTION_TRACK_MOVE_DOWN,
    shortcuts::ACTION_TRACK_DELETE,
    shortcuts::ACTION_TRACK_RENAME,
    shortcuts::ACTION_TRACK_GROUP,
    shortcuts::ACTION_TRACK_PROPERTIES,
    shortcuts::ACTION_ADD_AUTOMATION,
    shortcuts::ACTION_DELETE_AUTOMATION,
    shortcuts::ACTION_AUDIO_SPLIT,
    shortcuts::ACTION_AUDIO_DUPLICATE,
    shortcuts::ACTION_AUDIO_REVERSE,
    shortcuts::ACTION_AUDIO_NORMALIZE,
    shortcuts::ACTION_AUDIO_GAIN_UP,
    shortcuts::ACTION_AUDIO_GAIN_DOWN,
    shortcuts::ACTION_AUDIO_GAIN_RESET,
    shortcuts::ACTION_AUDIO_DELETE,
    shortcuts::ACTION_EVENT_INSERT_ABOVE,
    shortcuts::ACTION_EVENT_INSERT_BELOW,
    shortcuts::ACTION_DELETE_MARKER,
    shortcuts::ACTION_INSERT_MARKER,
];

/// 快捷键配置页：列出全部可配置动作。
/// 每个动作可绑定多个快捷键：第一个快捷键与动作名同行，其余各占一行；
/// 点击快捷键按钮重新录制，点击 + 追加一个，点击 × 移除。
/// 录制期间 `settings.ui_session.shortcut_recording` 置位，让全局快捷键让位给录制器。
/// 动作分组（列表视图与"给键位挑动作"共用同一份划分）。
pub(crate) fn action_groups() -> [(&'static str, &'static [&'static str]); 6] {
    [
        ("settings.shortcuts.group_file", &FILE_ACTIONS),
        ("settings.shortcuts.group_edit", &EDIT_ACTIONS),
        ("settings.shortcuts.group_operation", &OPERATION_ACTIONS),
        ("settings.shortcuts.group_context", &CONTEXT_ACTIONS),
        ("settings.shortcuts.group_play", &PLAY_ACTIONS),
        ("settings.shortcuts.group_tools", &TOOL_ACTIONS),
    ]
}

pub fn show_shortcuts_tab(ui: &mut egui::Ui, settings: &mut AudioSettings) -> bool {
    // 键盘常驻顶部（不是二级视图）：先按键盘扫一眼占用情况，
    // 下面的列表用来逐个动作精确配置。
    super::page_heading(ui, t!("settings.shortcuts.title").as_ref(), "");
    let reset_confirm_id = ui.make_persistent_id("settings_reset_shortcuts_confirm");
    let mut reset_requested = false;
    let mut changed = set_card_padded(ui, 12.0, 12.0, |ui| {
        super::shortcuts_keyboard::show(ui, settings)
    });
    set_separator(ui);

    let rec_id = egui::Id::unique("kb_recording_action");
    // 录制目标：(动作 id, 快捷键索引)；索引 == 列表长度表示追加新快捷键
    let recording: Option<(String, usize)> = ui.data(|d| d.get_temp(rec_id));

    // ── 录制：捕获本帧按键（Esc 取消）──
    if let Some((action_id, idx)) = &recording {
        let mut captured: Option<Option<KeyCombo>> = None; // None = 取消
        let events = ui.input(|i| i.events.clone());
        for ev in &events {
            if let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = ev
            {
                if *key == egui::Key::Escape {
                    captured = Some(None);
                    break;
                }
                if crate::shortcuts::is_recordable_key(*key) {
                    captured = Some(Some(KeyCombo {
                        command: modifiers.command || modifiers.ctrl,
                        shift: modifiers.shift,
                        alt: modifiers.alt,
                        key: crate::shortcuts::key_to_str(*key),
                    }));
                    break;
                }
            }
        }
        if let Some(combo) = captured {
            if let Some(combo) = combo {
                let mut combos = settings.keybindings.get(action_id);
                if *idx < combos.len() {
                    combos[*idx] = combo; // 替换现有快捷键
                } else {
                    combos.push(combo); // 追加新快捷键
                }
                settings.keybindings.set(action_id, combos);
                changed = true;
            }
            ui.data_mut(|d| d.remove::<(String, usize)>(rec_id));
            settings.ui_session.shortcut_recording = false;
        }
    }

    // ── 分组列表 ──
    // 分组只决定「显示在哪个小标题下」，条目不手写：直接按动作 id 归类，
    // 任何新增到 `ALL_ACTION_IDS` 的动作都会自动出现在设置页（漏列=快捷键
    // 无法配置，是之前 12 个动作缺失的根因）。
    let groups = action_groups();
    // 自检：分组必须覆盖全部动作，漏一个就在 debug 下炸出来。
    debug_assert_eq!(
        groups.iter().map(|(_, ids)| ids.len()).sum::<usize>(),
        shortcuts::ALL_ACTION_IDS.len(),
        "快捷键设置页的分组必须是 ALL_ACTION_IDS 的一个划分"
    );

    let ctx = ui.ctx().clone();
    let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
    for (group_index, (group_key, ids)) in groups.into_iter().enumerate() {
        if group_index > 0 {
            ui.add_space(scale(16.0));
        }
        section_kicker(ui, t!(group_key).as_ref());
        ui.add_space(scale(6.0));
        set_card_padded(ui, 0.0, 4.0, |ui| {
            for &id in ids {
                let combos = settings.keybindings.get(id);
                let add_idx = combos.len();
                // 是否正在为该动作追加新快捷键（录制中）
                let is_adding = recording
                    .as_ref()
                    .is_some_and(|(a, idx)| a.as_str() == id && *idx == add_idx);

                let label_key = crate::shortcuts::action_label_key(id);
                let label = t!(label_key).to_string();
                let first = combos.first().cloned();
                action_row(ui, &label, |ui| {
                    if let Some(first_combo) = &first {
                        changed |=
                            shortcut_combo_ui(ui, rec_id, id, 0, first_combo, &recording, settings);
                    }
                    let add_btn = square_icon_button(
                        ui,
                        ICON_ADD,
                        26.0,
                        t!("settings.shortcuts.add").as_ref(),
                        !is_adding,
                    );
                    if add_btn
                        .on_hover_text(t!("settings.shortcuts.add").as_ref())
                        .clicked()
                    {
                        ui.data_mut(|d| d.insert_temp(rec_id, (id.to_string(), add_idx)));
                        settings.ui_session.shortcut_recording = true;
                        ui.ctx().request_repaint();
                    }
                });

                // 其余快捷键各占一行，标签列留空。
                for (i, combo) in combos.iter().enumerate().skip(1) {
                    action_row(ui, "", |ui| {
                        changed |=
                            shortcut_combo_ui(ui, rec_id, id, i, combo, &recording, settings);
                    });
                }

                // 追加录制中：立即在下一行显示录制占位框（按完键后变为新快捷键）
                if is_adding {
                    action_row(ui, "", |ui| {
                        recording_chip(ui, t!("settings.shortcuts.recording").as_ref());
                    });
                }
            }
        });
    }

    // ── 底部：恢复默认 ──
    ui.add_space(scale(12.0));
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if icon_text_button(
            ui,
            None,
            t!("settings.shortcuts.reset").as_ref(),
            ButtonTone::Neutral,
            true,
        )
        .clicked()
        {
            reset_requested = true;
        }
    });
    if reset_requested {
        crate::dialogs::confirm::request(ui.ctx(), reset_confirm_id);
    }
    let title = t!("confirm.reset_shortcuts.title");
    let message = t!("confirm.reset_shortcuts.message");
    if crate::dialogs::confirm::show_pending(
        ui.ctx(),
        reset_confirm_id,
        title.as_ref(),
        message.as_ref(),
        t!("common.confirm").as_ref(),
    ) == Some(true)
    {
        settings.keybindings.reset_to_defaults();
        // 同时取消进行中的录制，避免残留状态干扰
        ui.data_mut(|d| d.remove::<(String, usize)>(rec_id));
        settings.ui_session.shortcut_recording = false;
        changed = true;
    }

    changed
}

/// 动作行：36 高、左右 10 内边距，左侧动作名、右侧快捷键键帽与增删按钮。
fn action_row(ui: &mut egui::Ui, title: &str, add_controls: impl FnOnce(&mut egui::Ui)) {
    let ctx = ui.ctx().clone();
    let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
    let h = scale(36.0);
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, h), egui::Sense::hover());
    if ui.rect_contains_pointer(rect) {
        ui.painter().rect_filled(
            rect,
            scale(8.0),
            crate::theme::hover_color(crate::theme::control_bg()),
        );
    }
    let inner = rect.shrink2(egui::vec2(scale(10.0), 0.0));
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = scale(6.0);
            add_controls(ui);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                if !title.is_empty() {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(title)
                                .size(scale(crate::theme::SUB_TITLE_FONT))
                                .color(crate::theme::text_primary()),
                        )
                        .truncate(),
                    );
                }
            });
        },
    );
}

fn shortcut_combo_ui(
    ui: &mut egui::Ui,
    rec_id: egui::Id,
    action_id: &str,
    idx: usize,
    combo: &KeyCombo,
    recording: &Option<(String, usize)>,
    settings: &mut AudioSettings,
) -> bool {
    let mut changed = false;

    let is_recording = recording
        .as_ref()
        .is_some_and(|(a, i)| a.as_str() == action_id && *i == idx);
    let btn_text = if is_recording {
        t!("settings.shortcuts.recording").to_string()
    } else {
        crate::shortcuts::display_combo(combo)
    };
    if kbd_chip_button(ui, &btn_text, is_recording, true).clicked() && !is_recording {
        ui.data_mut(|d| d.insert_temp(rec_id, (action_id.to_string(), idx)));
        settings.ui_session.shortcut_recording = true;
        ui.ctx().request_repaint();
    }

    if !is_recording
        && square_icon_button(
            ui,
            ICON_CLOSE,
            26.0,
            t!("settings.shortcuts.clear").as_ref(),
            true,
        )
        .on_hover_text(t!("settings.shortcuts.clear").as_ref())
        .clicked()
    {
        settings.keybindings.remove(action_id, combo);
        changed = true;
    }

    changed
}

/// 快捷键键帽按钮：surface-2 底、6 圆角、11 号字，点击进入录制。
fn kbd_chip_button(
    ui: &mut egui::Ui,
    text: &str,
    recording: bool,
    enabled: bool,
) -> egui::Response {
    let ctx = ui.ctx().clone();
    let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
    let font_size = scale(crate::theme::SMALL_FONT);
    let text_w = ui.fonts_mut(|f| {
        f.layout_no_wrap(
            text.to_owned(),
            egui::FontId::proportional(font_size),
            egui::Color32::PLACEHOLDER,
        )
        .size()
        .x
    });
    let pad_x = scale(8.0);
    let h = scale(26.0);
    let width = (text_w + pad_x * 2.0).max(h);
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, h), sense);
    let resp = if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, text));
    if ui.is_rect_visible(rect) {
        let radius = scale(6.0);
        let base = if recording {
            yinhe_theme::egui_colors::mix(crate::theme::btn_bg(), crate::theme::accent(), 0.16)
        } else {
            crate::theme::btn_bg()
        };
        let fill = if !enabled {
            base
        } else if resp.is_pointer_button_down_on() {
            crate::theme::pressed_color(base)
        } else if resp.hovered() {
            crate::theme::hover_color(base)
        } else {
            base
        };
        ui.painter().rect_filled(rect, radius, fill);
        let color = if recording {
            crate::theme::accent_text()
        } else if !enabled {
            crate::theme::text_disabled()
        } else if resp.hovered() {
            crate::theme::text_primary()
        } else {
            crate::theme::text_secondary()
        };
        let galley = ui.painter().layout_no_wrap(
            text.to_owned(),
            egui::FontId::proportional(font_size),
            color,
        );
        ui.painter().with_clip_rect(rect).galley(
            rect.center() - galley.size() * 0.5,
            galley,
            color,
        );
        if resp.has_focus() {
            crate::ui_kit::a11y::paint_focus_ring(ui, rect, radius);
        }
    }
    resp
}

fn recording_chip(ui: &mut egui::Ui, text: &str) {
    let ctx = ui.ctx().clone();
    let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
    let font_size = scale(crate::theme::SMALL_FONT);
    let pad_x = scale(8.0);
    let h = scale(26.0);
    let galley = ui.painter().layout_no_wrap(
        text.to_owned(),
        egui::FontId::proportional(font_size),
        crate::theme::accent_text(),
    );
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2((galley.size().x + pad_x * 2.0).max(h), h),
        egui::Sense::hover(),
    );
    ui.painter().rect_filled(
        rect,
        scale(6.0),
        yinhe_theme::egui_colors::mix(crate::theme::btn_bg(), crate::theme::accent(), 0.16),
    );
    ui.painter().with_clip_rect(rect).galley(
        rect.center() - galley.size() * 0.5,
        galley,
        crate::theme::accent_text(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 分组必须完整覆盖 `ALL_ACTION_IDS`，且不能重复。
    /// 之前设置页只列了 45 个动作里的 33 个，用户无法给缺失的动作配快捷键。
    #[test]
    fn groups_cover_all_actions_exactly_once() {
        let mut all: Vec<&str> = Vec::new();
        all.extend(FILE_ACTIONS);
        all.extend(EDIT_ACTIONS);
        all.extend(OPERATION_ACTIONS);
        all.extend(CONTEXT_ACTIONS);
        all.extend(PLAY_ACTIONS);
        all.extend(TOOL_ACTIONS);
        all.sort_unstable();
        let mut expected = shortcuts::ALL_ACTION_IDS.to_vec();
        expected.sort_unstable();
        assert_eq!(all, expected, "设置页分组必须与 ALL_ACTION_IDS 完全一致");
    }
}
