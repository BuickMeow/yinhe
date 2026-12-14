//! 时间码（单行）：BPM | 拍号 | PPQ | 位置 | 秒数 | 总输出电平表（横向）。
//!
//! 无背景、无分隔线。每个字段占固定槽位：槽宽按「播放中可能出现的最长文本」预留
//! （静态字段取上限，位置/秒数取工程末尾），数字逐字排在等宽格子里——比例字体里
//! 1 比 0 窄不少，不这样排的话读数走动时整行会左右抖。字体仍是比例字体。
//!
//! 每个字段点击即可 inline 编辑（无框输入，回车/失焦提交）：
//! - BPM：单/相同 tempo 事件 → 直接改；多个不同 → 在光标位置插入新事件；
//! - 拍号：接受 `4/4`、`4.4`、`4。4`，修改逻辑同 BPM；
//! - PPQ：直接输入（走既有 rescale 确认流程）；
//! - 位置（`1.4.000`）与秒数（`0:01.500`）：输入后移动光标，接受 `。` 代替 `.`；
//!
//! 本模块不持有/修改文档状态，只产生 [TimecodeEvent]，由 main_loop 应用。

use eframe::egui;
use rust_i18n::t;

use yinhe_editor_core::document::Document;
use yinhe_editor_core::quantize::QuantizePreset;
use yinhe_types::ScaleType;
use yinhe_types::time_format;

/// 字段左右内边距（文本宽度之外的部分）。
const FIELD_PAD: f32 = 3.0;
/// 字段之间的间距（没有背景与分隔线，靠间距区分）。
const FIELD_GAP: f32 = 6.0;
/// 横向总输出电平表宽度。
const METER_WIDTH: f32 = 72.0;
/// 横向总输出电平表高度（L/R 两条上下排列）。
const METER_HEIGHT: f32 = 14.0;
/// 单行高度。
const ROW_H: f32 = 26.0;

/// 时间码编辑事件（由 main_loop 应用）。
#[allow(dead_code)]
pub enum TimecodeEvent {
    /// BPM 直接输入。
    Bpm(f64),
    /// 拍号输入（`denominator_power` = 2 的幂编码）。
    TimeSig {
        numerator: u8,
        denominator_power: u8,
    },
    /// PPQ 输入（`id` 供 rescale 确认流程的 pending/undo 使用）。
    Ppq { value: u32, id: u64 },
    /// 光标位置跳转（位置/秒数输入）。
    CursorTick(f64),
    /// 量化预设（写入聚焦视图）。
    Quantize(QuantizePreset),
}

/// 时间码输入数据。
pub struct TimecodeData<'a> {
    pub doc: &'a Document,
    /// 总输出电平显示值 `((level L,R), (hold L,R))`（行末横表）。
    pub master_meter: ((f32, f32), (f32, f32)),
}

/// 编辑中的文本缓冲（egui memory 暂存；非编辑态每帧刷新为当前值）。
#[derive(Clone, Default)]
struct Buffers {
    bpm: String,
    time_sig: String,
    ppq: String,
    pos: String,
    time: String,
}

/// 字段 id 根：全局固定（不随所在 `Ui` 的 scope 变化），这样量宽与绘制
/// 读到的是同一份编辑缓冲。
fn tc_id(salt: &str) -> egui::Id {
    egui::Id::unique("timecode").with(salt)
}

fn timecode_font() -> egui::FontId {
    egui::FontId::proportional(crate::theme::TIMECODE_FONT)
}

/// 当前显示调式：覆盖优先于工程事件；两者都关 = None。
pub(crate) fn current_key_sig(doc: &Document) -> Option<(u8, ScaleType)> {
    if let Some(ov) = doc.edit.key_sig_override {
        return Some(ov);
    }
    if !doc.edit.key_sig_use_events {
        return None;
    }
    let tick = doc.edit.cursor_tick.unwrap_or(0.0) as u32;
    let events = &doc.data.model.conductor.key_sig;
    let idx = events.partition_point(|e| e.tick <= tick);
    idx.checked_sub(1)
        .map(|i| (events[i].root, events[i].scale))
        // 工程无调号事件 / 光标在首个事件前：MIDI 默认 C 大调
        .or(Some((0, ScaleType::Major)))
}

/// 单个字符的排版结果。
fn char_galley(ui: &egui::Ui, c: char, color: egui::Color32) -> std::sync::Arc<egui::Galley> {
    ui.painter()
        .layout_no_wrap(c.to_string(), timecode_font(), color)
}

/// 逐字排版用的格子宽度：数字取 0-9 里最宽的（比例字体里 1 明显比 0 窄），
/// 分隔符用自身宽度。每帧量一次。
struct Cells {
    digit: f32,
    dot: f32,
    colon: f32,
    slash: f32,
}

impl Cells {
    fn measure(ui: &egui::Ui) -> Self {
        let w = |c: char| char_galley(ui, c, egui::Color32::PLACEHOLDER).size().x;
        Self {
            digit: ('0'..='9').map(w).fold(0.0, f32::max),
            dot: w('.'),
            colon: w(':'),
            slash: w('/'),
        }
    }

    fn of(&self, c: char) -> f32 {
        match c {
            '.' => self.dot,
            ':' => self.colon,
            '/' => self.slash,
            // 数字，以及编辑态才可能出现的其它字符（按数字格排）。
            _ => self.digit,
        }
    }

    /// 文本按格子排版后的宽度：只取决于字符种类与个数，与具体是哪个数字无关。
    fn text_width(&self, text: &str) -> f32 {
        text.chars().map(|c| self.of(c)).sum()
    }
}

/// 逐字按格子宽度绘制，在 `rect` 内水平、垂直居中。
fn paint_tabular(ui: &egui::Ui, cells: &Cells, rect: egui::Rect, text: &str, color: egui::Color32) {
    let mut x = rect.center().x - cells.text_width(text) * 0.5;
    for c in text.chars() {
        let w = cells.of(c);
        let galley = char_galley(ui, c, color);
        let pos = egui::pos2(
            x + (w - galley.size().x) * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(pos, galley, color);
        x += w;
    }
}

/// 五个字段的当前值（格式化文本）：BPM / 拍号 / PPQ / 位置 / 秒数。
fn formatted_values(doc: &Document) -> [String; 5] {
    let tick = doc.edit.cursor_tick.unwrap_or(0.0);
    let model = &doc.data.model;
    let ppq = model.meta.ppq;
    let seconds = model.tempo_map.tick_to_seconds(tick as u64);
    let (num, den_power) = model.tempo_map.time_sig_at_tick(tick as u32);
    let (def_num, def_den) = model.tempo_map.time_sig_default;
    [
        time_format::format_bpm(model.tempo_map.bpm_at_time(seconds)),
        time_format::format_time_sig(num, den_power),
        ppq.to_string(),
        time_format::format_tick_bar_beat_with_time_sig(
            tick,
            ppq,
            &model.tempo_map.time_sig_events,
            def_num,
            def_den,
        ),
        time_format::format_time(seconds),
    ]
}

/// 槽位参考文本：播放中可能出现的最长文本。
/// 静态字段取上限（BPM 1000.00 / 拍号 64/64 / PPQ 65535）；位置与秒数取工程末尾
/// （读数不会超过它），拍号位数按工程里最大的分子算——播放中槽宽因此不变。
fn reference_values(doc: &Document) -> [String; 5] {
    let model = &doc.data.model;
    let ppq = model.meta.ppq;
    let (def_num, def_den) = model.tempo_map.time_sig_default;
    let end_tick = (model.tick_length as f64)
        .max(doc.edit.cursor_tick.unwrap_or(0.0))
        .max(0.0);
    let max_num = model
        .tempo_map
        .time_sig_events
        .iter()
        .map(|e| e.numerator)
        .max()
        .unwrap_or(0)
        .max(def_num);
    // `小节.拍.tick`：拍号位换成最宽的位数（1 位 9 / 2 位 99）。
    let end_pos = time_format::format_tick_bar_beat_with_time_sig(
        end_tick,
        ppq,
        &model.tempo_map.time_sig_events,
        def_num,
        def_den,
    );
    let mut parts = end_pos.split('.');
    let bar = parts.next().unwrap_or("1");
    let _beat = parts.next();
    let tick = parts.next().unwrap_or("000");
    let pos = if max_num >= 10 {
        format!("{bar}.99.{tick}")
    } else {
        format!("{bar}.9.{tick}")
    };
    [
        "1000.00".to_string(),
        "64/64".to_string(),
        "65535".to_string(),
        pos,
        time_format::format_time(model.tempo_map.tick_to_seconds(end_tick as u64)),
    ]
}

/// 五个字段的槽位宽度 = max(参考文本, 当前值) 的格子宽度 + 两侧内边距。
/// 参考文本在播放中不变；当前值只在跳到工程外等少数情况下比它长。
fn slot_widths(cells: &Cells, doc: &Document, values: &[String; 5]) -> [f32; 5] {
    let refs = reference_values(doc);
    std::array::from_fn(|i| {
        cells.text_width(&refs[i]).max(cells.text_width(&values[i])) + FIELD_PAD * 2.0
    })
}

/// 五个字段当前显示的文本：编辑中的字段保留用户输入，其余刷新为当前值。
fn current_buffers(ui: &egui::Ui, values: &[String; 5]) -> Buffers {
    let mut bufs: Buffers = ui
        .data_mut(|d| d.get_temp(tc_id("buffers")))
        .unwrap_or_default();
    let focused = |salt: &str| ui.memory(|m| m.has_focus(tc_id(salt)));
    if !focused("tc_bpm") {
        bufs.bpm = values[0].clone();
    }
    if !focused("tc_time_sig") {
        bufs.time_sig = values[1].clone();
    }
    if !focused("tc_ppq") {
        bufs.ppq = values[2].clone();
    }
    if !focused("tc_pos") {
        bufs.pos = values[3].clone();
    }
    if !focused("tc_time") {
        bufs.time = values[4].clone();
    }
    bufs
}

/// 时间码行宽（槽位固定，播放中不变）。调用方用它把整行居中。
pub fn timecode_width(ui: &egui::Ui, doc: &Document) -> f32 {
    let cells = Cells::measure(ui);
    let widths = slot_widths(&cells, doc, &formatted_values(doc));
    widths.iter().sum::<f32>() + FIELD_GAP * 5.0 + METER_WIDTH
}

/// 聚焦时全选文本：点击字段后直接输入即可覆盖原值（否则是追加，解析必失败）。
fn select_all_on_focus(ui: &egui::Ui, resp: &egui::Response, id: egui::Id, text: &str) {
    if !resp.gained_focus() {
        return;
    }
    let len = text.chars().count();
    let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(len),
        )));
    state.store(ui.ctx(), id);
}

/// 无框单行输入（时间码字段共用样式，文字在格内垂直居中）。
/// 非编辑态文字画成透明：可见文字由 [`paint_tabular`] 逐字按格子绘制。
fn text_edit<'a>(
    id: egui::Id,
    buf: &'a mut String,
    width: f32,
    height: f32,
    color: egui::Color32,
) -> egui::TextEdit<'a> {
    egui::TextEdit::singleline(buf)
        .id(id)
        .frame(egui::Frame::NONE)
        .font(timecode_font())
        .text_color(color)
        .align(egui::Align2::CENTER_CENTER)
        .margin(egui::Margin::symmetric(2, 0))
        .min_size(egui::vec2(width, height))
        .desired_width(width)
}

/// 单行时间码显示。返回控件矩形与编辑事件。
pub fn show_timecode_display(
    ui: &mut egui::Ui,
    data: TimecodeData<'_>,
) -> (egui::Rect, Vec<TimecodeEvent>) {
    let doc = data.doc;
    let model = &doc.data.model;
    let ppq = model.meta.ppq;
    let (def_num, def_den) = model.tempo_map.time_sig_default;

    let values = formatted_values(doc);
    let cells = Cells::measure(ui);
    let widths = slot_widths(&cells, doc, &values);
    let total = widths.iter().sum::<f32>() + FIELD_GAP * 5.0 + METER_WIDTH;
    let mut bufs = current_buffers(ui, &values);
    let accent = crate::theme::accent_active();

    // 输入框按单行高布局；父级栏的 interact_size.y 不能让 TextEdit 继承，
    // 否则每个输入框会被撑高。
    let prev_interact_y = ui.spacing().interact_size.y;
    ui.spacing_mut().interact_size.y = ROW_H;

    let (rect, _) = ui.allocate_exact_size(egui::vec2(total, ROW_H), egui::Sense::hover());

    // 字段矩形：从左到右依次排开，槽宽固定。
    let cell = |idx: usize| -> egui::Rect {
        let x0 = rect.min.x + widths[..idx].iter().sum::<f32>() + FIELD_GAP * idx as f32;
        egui::Rect::from_min_size(egui::pos2(x0, rect.min.y), egui::vec2(widths[idx], ROW_H))
    };

    let mut events: Vec<TimecodeEvent> = Vec::new();

    // ── BPM（字段 0）──
    let bpm_id = tc_id("tc_bpm");
    let bpm_focused = ui.memory(|m| m.has_focus(bpm_id));
    let resp = ui
        .put(
            cell(0),
            text_edit(
                bpm_id,
                &mut bufs.bpm,
                widths[0],
                ROW_H,
                if bpm_focused {
                    accent
                } else {
                    egui::Color32::TRANSPARENT
                },
            ),
        )
        .accessible_name(t!("hint.timecode.bpm"));
    if !bpm_focused {
        paint_tabular(ui, &cells, cell(0), &bufs.bpm, accent);
    }
    crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.timecode.bpm"));
    select_all_on_focus(ui, &resp, bpm_id, &bufs.bpm);
    if resp.lost_focus()
        && let Ok(v) = bufs.bpm.trim().parse::<f64>()
        && v.is_finite()
        && v > 0.0
    {
        events.push(TimecodeEvent::Bpm(v));
    }

    // ── 拍号（字段 1）──
    let sig_id = tc_id("tc_time_sig");
    let sig_focused = ui.memory(|m| m.has_focus(sig_id));
    let resp = ui
        .put(
            cell(1),
            text_edit(
                sig_id,
                &mut bufs.time_sig,
                widths[1],
                ROW_H,
                if sig_focused {
                    accent
                } else {
                    egui::Color32::TRANSPARENT
                },
            ),
        )
        .accessible_name(t!("hint.timecode.timesig"));
    if !sig_focused {
        paint_tabular(ui, &cells, cell(1), &bufs.time_sig, accent);
    }
    crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.timecode.timesig"));
    select_all_on_focus(ui, &resp, sig_id, &bufs.time_sig);
    if resp.lost_focus()
        && let Some((numerator, denominator_power)) = time_format::parse_time_sig(&bufs.time_sig)
    {
        events.push(TimecodeEvent::TimeSig {
            numerator,
            denominator_power,
        });
    }

    // ── PPQ（字段 2）──
    let ppq_id = tc_id("tc_ppq");
    let ppq_focused = ui.memory(|m| m.has_focus(ppq_id));
    let resp = ui
        .put(
            cell(2),
            text_edit(
                ppq_id,
                &mut bufs.ppq,
                widths[2],
                ROW_H,
                if ppq_focused {
                    accent
                } else {
                    egui::Color32::TRANSPARENT
                },
            ),
        )
        .accessible_name(t!("hint.timecode.ppq"));
    if !ppq_focused {
        paint_tabular(ui, &cells, cell(2), &bufs.ppq, accent);
    }
    crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.timecode.ppq"));
    select_all_on_focus(ui, &resp, ppq_id, &bufs.ppq);
    if resp.lost_focus()
        && let Ok(v) = bufs.ppq.trim().parse::<u32>()
        && (1..=32767).contains(&v)
    {
        events.push(TimecodeEvent::Ppq {
            value: v,
            id: ppq_id.value(),
        });
    }

    // ── 位置（字段 3）──
    let pos_id = tc_id("tc_pos");
    let pos_focused = ui.memory(|m| m.has_focus(pos_id));
    let resp = ui
        .put(
            cell(3),
            text_edit(
                pos_id,
                &mut bufs.pos,
                widths[3],
                ROW_H,
                if pos_focused {
                    accent
                } else {
                    egui::Color32::TRANSPARENT
                },
            ),
        )
        .accessible_name(t!("hint.timecode.position"));
    if !pos_focused {
        paint_tabular(ui, &cells, cell(3), &bufs.pos, accent);
    }
    crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.timecode.position"));
    select_all_on_focus(ui, &resp, pos_id, &bufs.pos);
    if resp.lost_focus() {
        let normalized = bufs.pos.trim().replace('。', ".");
        // `bar.beat.tick`（如 `5.1.000`）；纯数字按绝对 tick 解析（如 `7680`）
        let tick = if normalized.contains('.') {
            time_format::parse_bar_beat_tick(
                &normalized,
                ppq,
                &model.tempo_map.time_sig_events,
                def_num,
                def_den,
            )
            .map(|t| t as f64)
        } else {
            normalized.parse::<u64>().ok().map(|t| t as f64)
        };
        if let Some(t) = tick {
            events.push(TimecodeEvent::CursorTick(t));
        }
    }

    // ── 秒数（字段 4）──
    let time_id = tc_id("tc_time");
    let time_focused = ui.memory(|m| m.has_focus(time_id));
    let resp = ui
        .put(
            cell(4),
            text_edit(
                time_id,
                &mut bufs.time,
                widths[4],
                ROW_H,
                if time_focused {
                    accent
                } else {
                    egui::Color32::TRANSPARENT
                },
            ),
        )
        .accessible_name(t!("hint.timecode.seconds"));
    if !time_focused {
        paint_tabular(ui, &cells, cell(4), &bufs.time, accent);
    }
    crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.timecode.seconds"));
    select_all_on_focus(ui, &resp, time_id, &bufs.time);
    if resp.lost_focus()
        && let Some(secs) = time_format::parse_time(&bufs.time)
    {
        let t = seconds_to_tick(&model.tempo_map, secs);
        events.push(TimecodeEvent::CursorTick(t));
    }

    // ── 总输出电平表（行末横表；无刻度）──
    {
        let meter_rect = egui::Rect::from_center_size(
            egui::pos2(rect.max.x - METER_WIDTH * 0.5, rect.center().y),
            egui::vec2(METER_WIDTH, METER_HEIGHT),
        );
        crate::widgets::meter::compact_meter_horizontal(
            ui.painter(),
            meter_rect,
            data.master_meter.0,
            data.master_meter.1,
        );
        let resp = ui.interact(meter_rect, tc_id("tc_master_meter"), egui::Sense::hover());
        resp.widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(
                egui::Role::Meter,
                true,
                t!("hint.timecode.master_meter"),
            );
            let level = data.master_meter.0;
            info.value = Some(f64::from(level.0.max(level.1)));
            info
        });
        crate::widgets::hint::hover(ui.ctx(), &resp, t!("hint.timecode.master_meter"));
    }

    ui.spacing_mut().interact_size.y = prev_interact_y;
    ui.data_mut(|d| d.insert_temp(tc_id("buffers"), bufs));
    (rect, events)
}

/// 秒 → tick（tempo_map 单调，二分反查）。
///
/// 上限用 `u32::MAX`（不能用 `tick_length`：空工程/光标超出工程末尾时
/// tick_length 会截断跳转结果）。
fn seconds_to_tick(tempo_map: &yinhe_core::TempoMap, seconds: f64) -> f64 {
    if seconds < 0.0 {
        return 0.0;
    }
    let max_tick = u32::MAX as u64;
    if tempo_map.tick_to_seconds(max_tick) <= seconds {
        return max_tick as f64;
    }
    let (mut lo, mut hi) = (0.0f64, max_tick as f64);
    for _ in 0..48 {
        let mid = (lo + hi) * 0.5;
        if tempo_map.tick_to_seconds(mid as u64) < seconds {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let tick = hi.round();
    // 0 BPM 剪切段时间恒定：二分落在剪切起点时直接推进到区间末端。
    for &(start, end) in &tempo_map.skip_ranges {
        if tick >= start as f64 && tick < end as f64 {
            return end as f64;
        }
    }
    tick
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归：空工程（tick_length = 0）时秒数换算不能返回 0——
    /// 旧实现以 tick_length 为二分上限，空工程/光标超出末尾会被截断成 0。
    #[test]
    fn seconds_to_tick_works_on_empty_project() {
        let mut model = yinhe_core::YinModel::default();
        model.rebuild_tempo_map();
        assert_eq!(model.tick_length, 0);
        // 默认 480 PPQ / 120 BPM：1 秒 = 960 tick
        assert_eq!(seconds_to_tick(&model.tempo_map, 1.0), 960.0);
        assert_eq!(seconds_to_tick(&model.tempo_map, 0.5), 480.0);
        assert_eq!(seconds_to_tick(&model.tempo_map, 0.0), 0.0);
    }

    #[test]
    fn seconds_to_tick_jumps_over_zero_bpm_cut() {
        let tm = yinhe_core::TempoMap {
            ticks_per_beat: 480,
            tempo_segments: vec![
                yinhe_core::TempoSegment {
                    start_tick: 0,
                    start_time: 0.0,
                    micros_per_quarter: 500_000,
                },
                // 0 BPM 剪切段：mpq=0，时间恒定在 0.5s。
                yinhe_core::TempoSegment {
                    start_tick: 480,
                    start_time: 0.5,
                    micros_per_quarter: 0,
                },
                yinhe_core::TempoSegment {
                    start_tick: 960,
                    start_time: 0.5,
                    micros_per_quarter: 1_000_000,
                },
            ],
            skip_ranges: vec![(480, 960)],
            ..Default::default()
        };
        assert_eq!(seconds_to_tick(&tm, 0.0), 0.0);
        assert_eq!(seconds_to_tick(&tm, 0.25), 240.0);
        // 0.5s 落在剪切平台上 → 直接跳到 960，而不是停在 480。
        assert_eq!(seconds_to_tick(&tm, 0.5), 960.0);
        assert_eq!(seconds_to_tick(&tm, 1.0), 1200.0);
    }

    /// 逐字格子：位数相同、数字不同的文本宽度必须相等（读数走动不抖）。
    #[test]
    fn tabular_width_ignores_which_digit_it_is() {
        let ctx = egui::Context::default();
        let mut pairs = [(0.0f32, 0.0f32); 5];
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let cells = Cells::measure(ui);
            pairs = [
                ("0:00.000", "1:11.111"),
                ("1.1.000", "8.4.987"),
                ("120.00", "987.65"),
                ("4/4", "9/8"),
                ("480", "111"),
            ]
            .map(|(a, b)| (cells.text_width(a), cells.text_width(b)));
        })
        .drop_without_applying_deltas();
        for (a, b) in pairs {
            assert_eq!(a, b, "同位数的文本格子宽度应相等");
        }
    }

    /// 槽位宽度在工程范围内不随光标变化：小节号从 1 位走到 3 位、分钟从 1 位走到 2 位，
    /// 槽宽都不变（按工程末尾预留）。
    #[test]
    fn slot_widths_stay_fixed_while_cursor_moves_inside_project() {
        let ctx = egui::Context::default();
        let mut doc = yinhe_test_helpers::make_test_document();
        std::sync::Arc::make_mut(&mut doc.data.model).tick_length = 1_000_000;
        let mut widths = Vec::new();
        for tick in [0.0, 1_919.0, 19_200.0, 192_000.0, 999_999.0] {
            doc.edit.cursor_tick = Some(tick);
            ctx.run_ui(egui::RawInput::default(), |ui| {
                let cells = Cells::measure(ui);
                widths.push(slot_widths(&cells, &doc, &formatted_values(&doc)));
            })
            .drop_without_applying_deltas();
        }
        let first = &widths[0];
        for (i, w) in widths.iter().enumerate() {
            assert_eq!(w, first, "第 {i} 个光标位置的槽宽变了：{w:?} vs {first:?}");
        }
        // 位置/秒数确实跨了位数（否则这条测试什么也没证明）。
        doc.edit.cursor_tick = Some(0.0);
        let start = formatted_values(&doc);
        doc.edit.cursor_tick = Some(999_999.0);
        let end = formatted_values(&doc);
        assert!(
            end[3].len() > start[3].len(),
            "位置应跨位数：{start:?} → {end:?}"
        );
        assert!(
            end[4].len() > start[4].len(),
            "秒数应跨位数：{start:?} → {end:?}"
        );
    }

    /// 量宽与绘制必须一致：播放栏靠 `timecode_width` 把整行居中。
    #[test]
    fn timecode_width_matches_drawn_rect() {
        let ctx = egui::Context::default();
        let doc = yinhe_test_helpers::make_test_document();
        let (mut measured, mut drawn) = (0.0f32, egui::Rect::NOTHING);
        ctx.run_ui(egui::RawInput::default(), |ui| {
            measured = timecode_width(ui, &doc);
        })
        .drop_without_applying_deltas();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            drawn = show_timecode_display(
                ui,
                TimecodeData {
                    doc: &doc,
                    master_meter: ((0.0, 0.0), (0.0, 0.0)),
                },
            )
            .0;
        })
        .drop_without_applying_deltas();
        assert!(
            (measured - drawn.width()).abs() < 0.01,
            "量宽 {measured} 与绘制宽度 {} 不一致",
            drawn.width()
        );
    }
}
