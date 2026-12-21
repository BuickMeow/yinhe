//! Pianoroll 键盘绘制（黑键/白键 + 音名标注；音阶模式为等高音级平键）。
//!
//! 与 `bg` 的职责区分：`bg` 画 music 区背景，本模块画键盘条。
//! - 横向（默认）：键盘在左列，键沿 y 轴排布（高音在上、低音在下）。
//!   键盘列再分左右两半：右半是真实琴键，左半只画音名与分组线。
//! - 纵向（瀑布流）：键盘在底部横条，键沿 x 轴排布（低音在左、高音在右）。

use eframe::egui;

use yinhe_types::{KEY_COUNT, PianoRollView, ScaleViewMode, WorkingScale};

/// 横向键盘里「音名栏」占键盘宽度的比例（左半）。
const LABEL_GUTTER_RATIO: f32 = 0.5;

/// 键盘上的临时高亮：正在演奏的键（含音轨号，用于取轨道颜色）+ 拖选出的音域。
#[derive(Clone, Copy)]
pub struct KeyHighlights<'a> {
    pub playing: &'a [Option<u16>; KEY_COUNT],
    /// 当前 PR 选框覆盖的多个音高区间（闭区间）。
    pub select: &'a [(u8, u8)],
    pub track_colors: &'a [[f32; 4]],
}

impl KeyHighlights<'_> {
    fn playing_color(&self, track: u16) -> egui::Color32 {
        self.track_colors
            .get(track as usize)
            .map(|tc| crate::theme::rgba_to_color32((tc[0], tc[1], tc[2], tc[3])))
            .unwrap_or_else(crate::theme::accent)
    }
}

/// 绘制 pianoroll 键盘条。
pub fn paint(
    painter: &egui::Painter,
    keyboard_rect: egui::Rect,
    kb_w: f32,
    kh: f32,
    view: &PianoRollView,
    highlights: KeyHighlights<'_>,
) {
    match view.layout.mode {
        ScaleViewMode::Scale => {
            if view.is_vertical() {
                paint_scale_vertical(painter, keyboard_rect, kb_w, kh, view, highlights);
            } else {
                paint_scale_horizontal(painter, keyboard_rect, kb_w, kh, view, highlights);
            }
        }
        ScaleViewMode::Chromatic | ScaleViewMode::Highlight => {
            if view.is_vertical() {
                paint_vertical(painter, keyboard_rect, kb_w, kh, view, highlights);
            } else {
                paint_horizontal(painter, keyboard_rect, kb_w, kh, view, highlights);
            }
        }
    }
}

/// 按播放头位置统计正在响的键（返回 256 位布尔表）。
///
/// 只扫描 `visible` 为 true 的轨道与当前可见的音高范围，避免每帧遍历全曲。
pub fn playing_keys_at(
    src: &dyn yinhe_types::NoteSource,
    tick: f64,
    visible: &[bool],
    (key_lo, key_hi): (u8, u8),
) -> [Option<u16>; KEY_COUNT] {
    let mut keys = [None; KEY_COUNT];
    if tick < 0.0 {
        return keys;
    }
    let tick = tick.floor() as u64;
    if tick > u32::MAX as u64 {
        return keys;
    }
    let tick = tick as u32;
    for key in key_lo..=key_hi {
        let bucket = src.key_notes(key);
        if bucket.is_empty() {
            continue;
        }
        for note in src.key_notes_in_range(key, tick, tick + 1) {
            if note.start_tick <= tick
                && note.end_tick > tick
                && visible.get(note.track as usize).copied().unwrap_or(true)
            {
                keys[key as usize] = Some(note.track);
                break;
            }
        }
    }
    keys
}

/// 迷你钢琴卷帘（**纵向**，低音在下 / 高音在上）：左侧键盘列 + 右侧音符条。
///
/// 每个半音一行（与主钢琴卷帘键盘同为等分行）；调内音在右侧画出音符条。
/// 全部配色取自主题（键盘黑白键 = 实体琴键色，音符条 = 强调色）。与 [`paint`]
/// 解耦（不依赖 `PianoRollView`/滚动），供音阶预览等场景复用。
///
/// `highlight_pc`：12 位 pitch-class bitmask（bit i = pc i 在调内；0 = 空）。
pub fn paint_mini(
    painter: &egui::Painter,
    rect: egui::Rect,
    lo_key: u8,
    hi_key: u8,
    highlight_pc: u16,
) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 || hi_key < lo_key {
        return;
    }
    let white = crate::theme::piano_key_white();
    let black = crate::theme::piano_key_black();
    let separator = crate::theme::piano_key_separator();
    let note_color = crate::theme::accent();
    let stroke = egui::Stroke::new(1.0, separator);
    let is_black = |key: u8| yinhe_types::is_black_key(key);
    let in_scale = |key: u8| highlight_pc & (1u16 << (key % 12)) != 0;

    let kb_w = (rect.width() * 0.32).clamp(16.0, 40.0);
    let note_x0 = rect.min.x + kb_w;
    let note_area = egui::Rect::from_min_max(
        egui::pos2(note_x0, rect.min.y),
        egui::pos2(rect.max.x, rect.max.y),
    );
    painter.rect_filled(note_area, 0.0, crate::theme::control_bg());

    let rows = (hi_key - lo_key + 1) as f32;
    let row_h = rect.height() / rows;

    for key in lo_key..=hi_key {
        // 低音在下：行顶 y。
        let y = rect.max.y - (key - lo_key + 1) as f32 * row_h;
        // 键盘格。
        let kc = egui::Rect::from_min_size(egui::pos2(rect.min.x, y), egui::vec2(kb_w, row_h));
        let kf = if is_black(key) { black } else { white };
        painter.rect_filled(kc, 0.0, kf);
        painter.rect_stroke(kc, 0.0, stroke, egui::StrokeKind::Inside);

        // 右侧音符条。
        if in_scale(key) {
            let bar = egui::Rect::from_min_size(
                egui::pos2(note_x0 + 2.0, y + 1.0),
                egui::vec2(rect.max.x - note_x0 - 3.0, (row_h - 2.0).max(1.0)),
            );
            painter.rect_filled(bar, 0.0, note_color);
        }
    }
}

fn key_row_y(keyboard_rect: egui::Rect, view: &PianoRollView, key: u8) -> f32 {
    keyboard_rect.min.y + view.key_to_cross_px(key)
}

/// 单个琴键的可视矩形：横向按主轴 y，纵向按主轴 x；`keys_area` 是琴键半区。
fn key_face_rect(
    horizontal: bool,
    keyboard_rect: egui::Rect,
    keys_area: egui::Rect,
    kh: f32,
    view: &PianoRollView,
    key: u8,
) -> Option<egui::Rect> {
    if !view.layout.is_visible_key(key as u16) {
        return None;
    }
    if horizontal {
        let y = keyboard_rect.min.y + view.key_to_cross_px(key);
        if y + kh < keyboard_rect.min.y || y > keyboard_rect.max.y {
            return None;
        }
        Some(egui::Rect::from_min_size(
            egui::pos2(keys_area.min.x, y),
            egui::vec2(keys_area.width(), kh),
        ))
    } else {
        let x = keyboard_rect.min.x + view.key_to_cross_px(key);
        if x + kh < keyboard_rect.min.x || x > keyboard_rect.max.x {
            return None;
        }
        Some(egui::Rect::from_min_size(
            egui::pos2(x, keys_area.min.y),
            egui::vec2(kh, keys_area.height()),
        ))
    }
}

fn overlay_color(tint: egui::Color32, alpha: f32) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(
        tint.r(),
        tint.g(),
        tint.b(),
        (f32::from(tint.a()) * alpha) as u8,
    )
}

fn paint_highlights(
    painter: &egui::Painter,
    keyboard_rect: egui::Rect,
    keys_area: egui::Rect,
    kh: f32,
    view: &PianoRollView,
    highlights: KeyHighlights<'_>,
    horizontal: bool,
) {
    let sel_bg = crate::theme::accent_soft();
    let sel_overlay = overlay_color(sel_bg, 0.4);
    for (idx, &playing) in highlights.playing.iter().enumerate() {
        let key = idx as u8;
        let Some(key_rect) = key_face_rect(horizontal, keyboard_rect, keys_area, kh, view, key)
        else {
            continue;
        };
        let in_range = highlights
            .select
            .iter()
            .any(|&(lo, hi)| key >= lo && key <= hi);
        if in_range {
            painter.rect_filled(key_rect, 0.0, sel_overlay);
        }
        if let Some(track) = playing {
            painter.rect_filled(key_rect, 0.0, highlights.playing_color(track));
        }
    }
}

/// 黑白键 + 音域/演奏高亮的公共绘制（全部/高亮模式的横向/纵向共用）。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
fn paint_key_faces(
    painter: &egui::Painter,
    keyboard_rect: egui::Rect,
    keys_area: egui::Rect,
    kh: f32,
    view: &PianoRollView,
    highlights: KeyHighlights<'_>,
    horizontal: bool,
) {
    let stroke_color = crate::theme::piano_key_separator();
    let stroke = egui::Stroke::new((kh * 0.0833).clamp(0.5, 2.0), stroke_color);
    let scale_overlay = overlay_color(crate::theme::accent_soft(), 0.28);
    let root_overlay = overlay_color(crate::theme::accent_soft(), 0.62);
    // 白键先画、黑键后画。
    for black in [false, true] {
        for idx in 0..KEY_COUNT {
            let key = idx as u8;
            if yinhe_types::is_black_key(key) != black {
                continue;
            }
            let Some(key_rect) = key_face_rect(horizontal, keyboard_rect, keys_area, kh, view, key)
            else {
                continue;
            };
            let fill = if black {
                crate::theme::piano_key_black()
            } else {
                crate::theme::piano_key_white()
            };
            painter.rect_filled(key_rect, 0.0, fill);
            if view.layout.mode == ScaleViewMode::Highlight {
                if view.layout.is_root(key as u16) {
                    painter.rect_filled(key_rect, 0.0, root_overlay);
                } else if view.layout.in_scale(key as u16) {
                    painter.rect_filled(key_rect, 0.0, scale_overlay);
                }
            }
            painter.rect_stroke(key_rect, 0.0, stroke, egui::StrokeKind::Inside);
        }
    }
    paint_highlights(
        painter,
        keyboard_rect,
        keys_area,
        kh,
        view,
        highlights,
        horizontal,
    );
}

/// 横向键盘（左列）：音名栏（左半）+ 琴键（右半）。
fn paint_horizontal(
    painter: &egui::Painter,
    keyboard_rect: egui::Rect,
    kb_w: f32,
    kh: f32,
    view: &PianoRollView,
    highlights: KeyHighlights<'_>,
) {
    let gutter_w = kb_w * LABEL_GUTTER_RATIO;
    let keys_x = keyboard_rect.min.x + gutter_w;
    let keys_w = (kb_w - gutter_w).max(0.0);
    let gutter = egui::Rect::from_min_max(
        egui::pos2(keyboard_rect.min.x, keyboard_rect.min.y),
        egui::pos2(keys_x, keyboard_rect.max.y),
    );
    painter.rect_filled(gutter, 0.0, crate::theme::island_bg());

    // 八度线 + C 音名（音名栏内）。
    let font = egui::FontId::proportional((kh * 0.5).clamp(8.0, 14.0));
    let line_color = crate::theme::piano_key_separator();
    for idx in (0..KEY_COUNT).step_by(12) {
        let key = idx as u8;
        if !view.layout.is_visible_key(key as u16) {
            continue;
        }
        let screen_y = key_row_y(keyboard_rect, view, key);
        if screen_y + kh < keyboard_rect.min.y || screen_y > keyboard_rect.max.y {
            continue;
        }
        // 八度线画在 C 的底缘（B/C 之间），而不是 C 的顶缘（C/C# 之间）。
        let octave_y = keyboard_rect.min.y + super::bg::octave_line_cross_px(view, key as u16);
        painter.hline(
            egui::Rangef::new(gutter.min.x, gutter.max.x),
            octave_y,
            egui::Stroke::new(1.0, line_color),
        );
        let octave = key as i32 / 12 - 1;
        painter.text(
            egui::pos2(gutter.center().x, screen_y + kh / 2.0),
            egui::Align2::CENTER_CENTER,
            format!("C{octave}"),
            font.clone(),
            crate::theme::text_disabled(),
        );
    }
    // 最后一键的外缘补一条线（128 键时 = G9 顶部），与内容区八度线一致。
    let top_y = keyboard_rect.min.y + super::bg::top_key_edge(view);
    if top_y >= keyboard_rect.min.y && top_y <= keyboard_rect.max.y {
        painter.hline(
            egui::Rangef::new(gutter.min.x, gutter.max.x),
            top_y,
            egui::Stroke::new(1.0, line_color),
        );
    }

    paint_key_faces(
        painter,
        keyboard_rect,
        egui::Rect::from_min_size(
            egui::pos2(keys_x, keyboard_rect.min.y),
            egui::vec2(keys_w, keyboard_rect.height()),
        ),
        kh,
        view,
        highlights,
        true,
    );
}

/// 纵向键盘（底部横条）：键 x = `keyboard_rect.min.x + key_to_cross_px(key)`，键宽 `kh`、键长 `kb_w`。
///
/// 音名沿键中心旋转竖排（-90°），低音在左 → 高音在右。
fn paint_vertical(
    painter: &egui::Painter,
    keyboard_rect: egui::Rect,
    kb_w: f32,
    kh: f32,
    view: &PianoRollView,
    highlights: KeyHighlights<'_>,
) {
    // 与横向一致：键盘条分两半，上半是琴键，下半是音名/八度线 gutter。
    let gutter_h = kb_w * LABEL_GUTTER_RATIO;
    let keys_h = (kb_w - gutter_h).max(0.0);
    let gutter = egui::Rect::from_min_max(
        egui::pos2(keyboard_rect.min.x, keyboard_rect.min.y + keys_h),
        keyboard_rect.max,
    );
    painter.rect_filled(gutter, 0.0, crate::theme::island_bg());
    let gutter_font = egui::FontId::proportional((kh * 0.5).clamp(8.0, 14.0));
    let line_color = crate::theme::piano_key_separator();
    for idx in (0..KEY_COUNT).step_by(12) {
        let key = idx as u8;
        if !view.layout.is_visible_key(key as u16) {
            continue;
        }
        let x = keyboard_rect.min.x + view.key_to_cross_px(key);
        if x + kh < keyboard_rect.min.x || x > keyboard_rect.max.x {
            continue;
        }
        // 纵向低音在左：八度线画在 C 的左缘（B/C 之间），与内容区八度线同位置。
        let octave_x = keyboard_rect.min.x + super::bg::octave_line_cross_px(view, key as u16);
        painter.vline(
            octave_x,
            gutter.y_range(),
            egui::Stroke::new(1.0, line_color),
        );
        let octave = key as i32 / 12 - 1;
        let label = format!("C{octave}");
        let galley =
            painter.layout_no_wrap(label, gutter_font.clone(), crate::theme::text_disabled());
        painter.add(
            egui::epaint::TextShape::new(
                egui::pos2(x + kh / 2.0, gutter.center().y),
                galley,
                crate::theme::text_disabled(),
            )
            .with_angle_and_anchor(-std::f32::consts::FRAC_PI_2, egui::Align2::CENTER_CENTER),
        );
    }
    // 最后一键的外缘补一条线（纵向 = 最右键的右缘），与内容区八度线一致。
    let top_x = keyboard_rect.min.x + super::bg::top_key_edge(view);
    if top_x >= keyboard_rect.min.x && top_x <= keyboard_rect.max.x {
        painter.vline(top_x, gutter.y_range(), egui::Stroke::new(1.0, line_color));
    }

    paint_key_faces(
        painter,
        keyboard_rect,
        egui::Rect::from_min_size(keyboard_rect.min, egui::vec2(keyboard_rect.width(), keys_h)),
        kh,
        view,
        highlights,
        false,
    );
}

// ── 音阶模式：等高音级平键 ─────────────────────────────────────────────────

/// 音级序号（从主音起 1..=n）；非调内音返回 0。
fn degree_of(working: WorkingScale, key: u16) -> u8 {
    let pc = (key % 12) as u8;
    let root = working.root % 12;
    let intervals = working.scale.intervals();
    let mut cur = root;
    for (i, &iv) in intervals.iter().enumerate() {
        if cur == pc {
            return (i + 1) as u8;
        }
        cur = (cur + iv) % 12;
    }
    0
}

fn scale_key_color(view: &PianoRollView, key: u16) -> egui::Color32 {
    if view.layout.is_root(key) {
        crate::theme::accent_soft()
    } else {
        crate::theme::piano_key_white()
    }
}

/// 音阶横向键盘：等高平键 + 音级序号 + 主音分界。
fn paint_scale_horizontal(
    painter: &egui::Painter,
    keyboard_rect: egui::Rect,
    kb_w: f32,
    kh: f32,
    view: &PianoRollView,
    highlights: KeyHighlights<'_>,
) {
    let gutter_w = kb_w * LABEL_GUTTER_RATIO;
    let keys_x = keyboard_rect.min.x + gutter_w;
    let keys_w = (kb_w - gutter_w).max(0.0);
    let keys_area = egui::Rect::from_min_size(
        egui::pos2(keys_x, keyboard_rect.min.y),
        egui::vec2(keys_w, keyboard_rect.height()),
    );
    let gutter = egui::Rect::from_min_max(
        egui::pos2(keyboard_rect.min.x, keyboard_rect.min.y),
        egui::pos2(keys_x, keyboard_rect.max.y),
    );
    painter.rect_filled(gutter, 0.0, crate::theme::island_bg());

    let line_color = crate::theme::piano_key_separator();
    let separator = line_color.gamma_multiply(0.35);
    let stroke = egui::Stroke::new((kh * 0.0833).clamp(0.5, 1.5), line_color);
    let label_font = egui::FontId::proportional((kh * 0.5).clamp(7.0, 13.0));
    let degree_font = egui::FontId::proportional((kh * 0.48).clamp(7.0, 12.0));
    let show_names = kh >= 9.0;

    for key in view.layout.visible_keys() {
        let Some(rect) = key_face_rect(true, keyboard_rect, keys_area, kh, view, key as u8) else {
            continue;
        };
        let root = view.layout.is_root(key);
        painter.rect_filled(rect, 0.0, scale_key_color(view, key));
        painter.rect_stroke(rect, 0.0, stroke, egui::StrokeKind::Inside);

        // 音级序号写在琴键内；主音使用强调色。
        let degree = degree_of(view.layout.working, key);
        if degree > 0 && kh >= 7.0 {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                degree.to_string(),
                degree_font.clone(),
                if root {
                    crate::theme::accent_text()
                } else {
                    crate::theme::text_primary()
                },
            );
        }
        // 音名/八度写在 gutter：低缩放时优先保留主音位置和八度信息。
        if show_names || root {
            let name = yinhe_types::key_name(key as u8);
            painter.text(
                egui::pos2(gutter.center().x, rect.center().y),
                egui::Align2::CENTER_CENTER,
                name,
                label_font.clone(),
                if root {
                    crate::theme::text_primary()
                } else {
                    crate::theme::text_disabled()
                },
            );
        }
        // 主音分组线 + 行分隔线。
        let bottom_y = rect.max.y;
        if root {
            painter.hline(
                egui::Rangef::new(gutter.min.x, keyboard_rect.max.x),
                bottom_y,
                egui::Stroke::new(1.0, line_color),
            );
        } else {
            painter.hline(
                egui::Rangef::new(gutter.min.x, gutter.max.x),
                bottom_y,
                egui::Stroke::new(1.0, separator),
            );
        }
    }
    // 最上一行外缘。
    let top_y = keyboard_rect.min.y + super::bg::top_key_edge(view);
    if top_y >= keyboard_rect.min.y && top_y <= keyboard_rect.max.y {
        painter.hline(
            egui::Rangef::new(gutter.min.x, gutter.max.x),
            top_y,
            egui::Stroke::new(1.0, line_color),
        );
    }

    paint_highlights(
        painter,
        keyboard_rect,
        keys_area,
        kh,
        view,
        highlights,
        true,
    );
}

/// 音阶纵向键盘：等高平键，低音在左、高音在右。
fn paint_scale_vertical(
    painter: &egui::Painter,
    keyboard_rect: egui::Rect,
    kb_w: f32,
    kh: f32,
    view: &PianoRollView,
    highlights: KeyHighlights<'_>,
) {
    let gutter_h = kb_w * LABEL_GUTTER_RATIO;
    let keys_h = (kb_w - gutter_h).max(0.0);
    let keys_area =
        egui::Rect::from_min_size(keyboard_rect.min, egui::vec2(keyboard_rect.width(), keys_h));
    let gutter = egui::Rect::from_min_max(
        egui::pos2(keyboard_rect.min.x, keyboard_rect.min.y + keys_h),
        keyboard_rect.max,
    );
    painter.rect_filled(gutter, 0.0, crate::theme::island_bg());

    let line_color = crate::theme::piano_key_separator();
    let separator = line_color.gamma_multiply(0.35);
    let stroke = egui::Stroke::new((kh * 0.0833).clamp(0.5, 1.5), line_color);
    let label_font = egui::FontId::proportional((kh * 0.5).clamp(7.0, 13.0));
    let degree_font = egui::FontId::proportional((kh * 0.48).clamp(7.0, 12.0));
    let show_names = kh >= 10.0;

    for key in view.layout.visible_keys() {
        let Some(rect) = key_face_rect(false, keyboard_rect, keys_area, kh, view, key as u8) else {
            continue;
        };
        let root = view.layout.is_root(key);
        painter.rect_filled(rect, 0.0, scale_key_color(view, key));
        painter.rect_stroke(rect, 0.0, stroke, egui::StrokeKind::Inside);

        let degree = degree_of(view.layout.working, key);
        if degree > 0 && kh >= 8.0 {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                degree.to_string(),
                degree_font.clone(),
                if root {
                    crate::theme::accent_text()
                } else {
                    crate::theme::text_primary()
                },
            );
        }
        if show_names || root {
            let name = yinhe_types::key_name(key as u8);
            let color = if root {
                crate::theme::text_primary()
            } else {
                crate::theme::text_disabled()
            };
            let galley = painter.layout_no_wrap(name, label_font.clone(), color);
            painter.add(
                egui::epaint::TextShape::new(
                    egui::pos2(rect.center().x, gutter.center().y),
                    galley,
                    color,
                )
                .with_angle_and_anchor(-std::f32::consts::FRAC_PI_2, egui::Align2::CENTER_CENTER),
            );
        }
        // 主音分组线 + 行分隔线（低音在左：主音线在左缘）。
        if root {
            painter.vline(
                rect.min.x,
                gutter.y_range(),
                egui::Stroke::new(1.0, line_color),
            );
            painter.vline(
                rect.min.x,
                keys_area.y_range(),
                egui::Stroke::new(1.0, line_color),
            );
        } else {
            painter.vline(
                rect.min.x,
                gutter.y_range(),
                egui::Stroke::new(1.0, separator),
            );
        }
    }
    let top_x = keyboard_rect.min.x + super::bg::top_key_edge(view);
    if top_x >= keyboard_rect.min.x && top_x <= keyboard_rect.max.x {
        painter.vline(top_x, gutter.y_range(), egui::Stroke::new(1.0, line_color));
    }

    paint_highlights(
        painter,
        keyboard_rect,
        keys_area,
        kh,
        view,
        highlights,
        false,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 播放头落在音符内 → 该键点亮；换到下一个音符后只点亮后者。
    #[test]
    fn playing_keys_follow_playhead() {
        let midi =
            yinhe_test_helpers::make_midi(vec![(60, 0, 480, 0, 100), (64, 480, 960, 1, 100)]);
        let keys = playing_keys_at(&midi, 100.0, &[true, true], (0, 127));
        assert_eq!(keys[60], Some(0));
        assert_eq!(keys[64], None);

        let keys = playing_keys_at(&midi, 480.0, &[true, true], (0, 127));
        assert_eq!(keys[60], None);
        assert_eq!(keys[64], Some(1));
    }

    /// 隐藏轨道的音符不点亮，且可见音高范围外不扫描。
    #[test]
    fn playing_keys_respect_visibility_and_range() {
        let midi = yinhe_test_helpers::make_midi(vec![(64, 480, 960, 1, 100)]);
        let hidden = playing_keys_at(&midi, 500.0, &[true, false], (0, 127));
        assert_eq!(hidden[64], None);
        let out_of_range = playing_keys_at(&midi, 500.0, &[true, true], (0, 60));
        assert_eq!(out_of_range[64], None);
    }

    /// 回归：实体键盘绘制必须使用 piano_key_*，不能复用画布白键行/黑键行；
    /// 自定义画布颜色不得改变实体琴键。横向/纵向与 88/128/256 键都覆盖。
    #[test]
    fn keyboard_paints_piano_keys_not_canvas_rows() {
        for mode in [yinhe_theme::ThemeMode::Dark, yinhe_theme::ThemeMode::Light] {
            for count in [88u16, 128, 256] {
                for vertical in [false, true] {
                    let base = yinhe_theme::ThemeConfig::GRAPHITE;
                    for canvas in [None, Some(yinhe_theme::base::Rgba::new(12, 180, 90, 255))] {
                        let cfg = yinhe_theme::ThemeConfig {
                            dark: yinhe_theme::ThemeLightness {
                                lightness: base.dark.lightness,
                                canvas_color: canvas,
                            },
                            light: yinhe_theme::ThemeLightness {
                                lightness: base.light.lightness,
                                canvas_color: canvas,
                            },
                            ..base
                        };
                        crate::theme::set_theme_config(&cfg, mode);
                        let mut view = PianoRollView {
                            key_height: 10.0,
                            orientation: if vertical {
                                yinhe_types::Orientation::Vertical
                            } else {
                                yinhe_types::Orientation::Horizontal
                            },
                            ..Default::default()
                        };
                        view.layout = yinhe_types::PitchLayout::for_key_count(count);
                        let rect =
                            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(120.0, 260.0));
                        let ctx = egui::Context::default();
                        let painter = ctx.layer_painter(egui::LayerId::new(
                            egui::Order::Background,
                            egui::Id::unique("keyboard_theme_test"),
                        ));
                        let highlights = KeyHighlights {
                            playing: &[None; KEY_COUNT],
                            select: &[],
                            track_colors: &[],
                        };
                        paint(&painter, rect, 120.0, 10.0, &view, highlights);
                        let white = crate::theme::piano_key_white();
                        let black = crate::theme::piano_key_black();
                        let mut has_white = false;
                        let mut has_black = false;
                        let mut has_canvas_row = false;
                        let canvas_white = crate::theme::canvas_white_row();
                        let canvas_black = crate::theme::canvas_black_row();
                        painter.for_each_shape(|cs| {
                            if let egui::Shape::Rect(r) = &cs.shape {
                                has_white |= r.fill == white;
                                has_black |= r.fill == black;
                                has_canvas_row |= r.fill == canvas_white || r.fill == canvas_black;
                            }
                        });
                        assert!(has_white && has_black, "实体黑白键应实际绘制");
                        assert!(
                            !has_canvas_row,
                            "实体键盘不得绘制画布行颜色（{mode:?} count={count} vertical={vertical}）"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn degree_numbers_follow_working_scale() {
        let d_major = WorkingScale {
            root: 2,
            scale: yinhe_types::ScaleType::Major,
        };
        assert_eq!(degree_of(d_major, 62), 1); // D
        assert_eq!(degree_of(d_major, 64), 2); // E
        assert_eq!(degree_of(d_major, 66), 3); // F#
        assert_eq!(degree_of(d_major, 61), 7); // C# 是 D 大调第 7 级
    }
}
