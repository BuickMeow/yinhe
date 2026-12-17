//! 时间码（两行）：上排读数 BPM | 拍号 | PPQ | 位置 | 秒数 + 行末总输出电平表（横向），
//! 下排是各字段的小字标签（TEMPO / TIME SIG / PPQ / MEA.BEAT.TICK / MM:SS.mmm）。
//!
//! 无背景、无分隔线。每个字段占固定槽位，槽宽只按工程的静态上限预留（BPM/拍号/PPQ
//! 取固定上限，位置按 PPQ 与拍号算出拍内 tick 的最大位数，秒数按工程时长），与光标
//! 位置无关：播放中读数变化不会改变槽宽，岛宽固定，不会推动相邻按钮。只有编辑改动
//! 工程属性（PPQ/拍号/长度）后槽宽才更新。字用比例字体正常绘制，位数相同时字宽差异
//! 带来的槽内轻微跳动是可接受的。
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
/// 上排读数行高度（数值 TextEdit 所在）。
const VALUE_H: f32 = 20.0;
/// 下排标签行高度（字段小字标签所在）。
const LABEL_H: f32 = 12.0;
/// 时间码行总高度 = 读数行 + 标签行。
const ROW_H: f32 = VALUE_H + LABEL_H;
/// 标签小字字号（用按钮灰 `status_bar_text()`，比读数小）。
const LABEL_FONT: f32 = 10.0;
/// 五个字段的小字标签（行业通用记号，不随语言翻译；与读数一一对应）。
const FIELD_LABELS: [&str; 5] = ["TEMPO", "TIME SIG", "PPQ", "MEA.BEAT.TICK", "MM:SS.mmm"];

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

/// 文本宽度（普通比例字体）。槽宽按参考上限文本量一次，当前读数只做绘制、
/// 不参与定宽，因此位数变化不会改槽宽。
fn text_width(ui: &egui::Ui, text: &str) -> f32 {
    ui.painter()
        .layout_no_wrap(
            text.to_string(),
            timecode_font(),
            egui::Color32::PLACEHOLDER,
        )
        .size()
        .x
}

/// 电平表下方的实时 dB 读数：线性峰值 → dB，保留一位小数；静音显示 `-∞`。
fn format_meter_db(peak: f32) -> String {
    if peak <= 0.0001 {
        "-∞".to_string()
    } else {
        format!("{:.1}", crate::widgets::meter::gain_to_db(peak))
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

/// 拍内 tick 段的最大位数。ticks_per_beat = measure_ticks(ppq,num,den)/num = ppq*4/2^den，
/// 分母为 1（denominator_power=0）时最大 = ppq*4，故 tick_in_beat ∈ [0, ppq*4)。
/// 按 ppq*4-1 的位数预留即可覆盖所有拍号段，与光标、拍号事件的具体分布都无关。
/// PPQ 上限 65535 → 262139（6 位）；普通 480 → 1919（4 位）。至少保留 3 位。
fn tick_cell_digits(ppq: u32) -> usize {
    let max_tick = (ppq as u64).saturating_mul(4).saturating_sub(1);
    max_tick.to_string().len().max(3)
}

/// 槽位参考文本：全部取自工程静态属性，不含当前光标读数，播放中恒定不变。
/// - BPM 1000.00 / 拍号 64/64 / PPQ 65535：固定上限。
/// - 位置 `小节.拍.tick`：小节按工程长度、拍按工程最大分子、拍内 tick 按 PPQ 上限
///   （见 [`tick_cell_digits`]）预留——后两者在播放中会跨位数，必须按上限留够。
/// - 秒数 `分:秒.毫秒`：按工程时长的分钟位数预留。
///
/// 每位都用 '9' 占满，保证同位数里最宽；播放中读数再怎么变都不会超出槽宽。
fn reference_values(doc: &Document) -> [String; 5] {
    let model = &doc.data.model;
    let ppq = model.meta.ppq;
    let (def_num, def_den) = model.tempo_map.time_sig_default;
    let end_tick = (model.tick_length as f64).max(0.0);
    let max_num = model
        .tempo_map
        .time_sig_events
        .iter()
        .map(|e| e.numerator)
        .max()
        .unwrap_or(0)
        .max(def_num);

    // 小节号位数取工程末尾（播放中小节号不超过它）。
    let end_pos = time_format::format_tick_bar_beat_with_time_sig(
        end_tick,
        ppq,
        &model.tempo_map.time_sig_events,
        def_num,
        def_den,
    );
    let bar_digits = end_pos.split('.').next().unwrap_or("1").len();
    let beat_digits = max_num.to_string().len();
    let tick_digits = tick_cell_digits(ppq);
    let pos = format!(
        "{}.{}.{}",
        "9".repeat(bar_digits),
        "9".repeat(beat_digits),
        "9".repeat(tick_digits),
    );

    let end_sec = time_format::format_time(model.tempo_map.tick_to_seconds(end_tick as u64));
    let min_digits = end_sec.split(':').next().unwrap_or("0").len();
    let sec = format!("{}:00.000", "9".repeat(min_digits));
    [
        "1000.00".to_string(),
        "64/64".to_string(),
        "65535".to_string(),
        pos,
        sec,
    ]
}

/// 五个字段的槽位宽度 = max(读数参考文本, 下排静态标签) + 两侧内边距。
/// 只依赖工程静态属性——播放中光标移动、读数跨位数都不改变槽宽，岛宽因此固定不动。
/// 标签（如 MEA.BEAT.TICK）是静态文本，纳入宽度保证它居中后不压到相邻字段。
fn slot_widths(ui: &egui::Ui, doc: &Document) -> [f32; 5] {
    let refs = reference_values(doc);
    let label_font = egui::FontId::proportional(LABEL_FONT);
    std::array::from_fn(|i| {
        let label_w = ui
            .painter()
            .layout_no_wrap(
                FIELD_LABELS[i].to_string(),
                label_font.clone(),
                egui::Color32::PLACEHOLDER,
            )
            .size()
            .x;
        text_width(ui, &refs[i]).max(label_w) + FIELD_PAD * 2.0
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
    let widths = slot_widths(ui, doc);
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
/// 非编辑态也由 TextEdit 正常绘制（比例字体），只是不接受键盘输入焦点时颜色照常显示。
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
    let widths = slot_widths(ui, doc);
    let total = widths.iter().sum::<f32>() + FIELD_GAP * 5.0 + METER_WIDTH;
    let mut bufs = current_buffers(ui, &values);
    let accent = crate::theme::accent_active();

    // 输入框按单行高布局；父级栏的 interact_size.y 不能让 TextEdit 继承，
    // 否则每个输入框会被撑高。
    let prev_interact_y = ui.spacing().interact_size.y;
    // 输入框按读数行高布局；若用整行高（含标签行）会把 TextEdit 撑高。
    ui.spacing_mut().interact_size.y = VALUE_H;

    let (rect, _) = ui.allocate_exact_size(egui::vec2(total, ROW_H), egui::Sense::hover());

    // 字段矩形：从左到右依次排开，槽宽固定；读数只占上排（下排留给标签）。
    let cell_x =
        |idx: usize| rect.min.x + widths[..idx].iter().sum::<f32>() + FIELD_GAP * idx as f32;
    let cell = |idx: usize| -> egui::Rect {
        egui::Rect::from_min_size(
            egui::pos2(cell_x(idx), rect.min.y),
            egui::vec2(widths[idx], VALUE_H),
        )
    };

    let mut events: Vec<TimecodeEvent> = Vec::new();

    // ── BPM（字段 0）──
    let bpm_id = tc_id("tc_bpm");
    let resp = ui
        .put(
            cell(0),
            text_edit(bpm_id, &mut bufs.bpm, widths[0], VALUE_H, accent),
        )
        .accessible_name(t!("hint.timecode.bpm"));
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
    let resp = ui
        .put(
            cell(1),
            text_edit(sig_id, &mut bufs.time_sig, widths[1], VALUE_H, accent),
        )
        .accessible_name(t!("hint.timecode.timesig"));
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
    let resp = ui
        .put(
            cell(2),
            text_edit(ppq_id, &mut bufs.ppq, widths[2], VALUE_H, accent),
        )
        .accessible_name(t!("hint.timecode.ppq"));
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
    let resp = ui
        .put(
            cell(3),
            text_edit(pos_id, &mut bufs.pos, widths[3], VALUE_H, accent),
        )
        .accessible_name(t!("hint.timecode.position"));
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
    let resp = ui
        .put(
            cell(4),
            text_edit(time_id, &mut bufs.time, widths[4], VALUE_H, accent),
        )
        .accessible_name(t!("hint.timecode.seconds"));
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
            egui::pos2(rect.max.x - METER_WIDTH * 0.5, rect.min.y + VALUE_H * 0.5),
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

    // ── 下排小字标签：与读数槽一一对齐、水平居中，用按钮灰 ──
    let label_color = crate::theme::status_bar_text();
    let label_font = egui::FontId::proportional(LABEL_FONT);
    let label_rect = egui::Rect::from_min_size(
        egui::pos2(rect.min.x, rect.min.y + VALUE_H),
        egui::vec2(total, LABEL_H),
    );
    for (i, label) in FIELD_LABELS.iter().enumerate() {
        let cell = egui::Rect::from_min_size(
            egui::pos2(cell_x(i), label_rect.min.y),
            egui::vec2(widths[i], LABEL_H),
        );
        ui.painter().text(
            cell.center(),
            egui::Align2::CENTER_CENTER,
            *label,
            label_font.clone(),
            label_color,
        );
    }

    // 电平表正下方：实时峰值 dB（L/R 取较大者）。painter.text 不占布局，
    // 岛宽仍只由槽宽决定——dB 位数变化不会推动任何按钮。
    {
        let (l, r) = data.master_meter.0;
        ui.painter().text(
            egui::pos2(rect.max.x - METER_WIDTH * 0.5, label_rect.center().y),
            egui::Align2::CENTER_CENTER,
            format_meter_db(l.max(r)),
            label_font.clone(),
            label_color,
        );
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

    /// dB 读数：静音显示 -∞，否则线性峰值 → dB 保留一位小数。
    #[test]
    fn meter_db_text_formats_peak() {
        assert_eq!(format_meter_db(0.0), "-∞");
        assert_eq!(format_meter_db(0.0001), "-∞"); // 边界仍算静音
        // 线性 1.0 = 0 dB；0.5 ≈ -6.0 dB；2.0 ≈ +6.0 dB（过载）
        assert_eq!(format_meter_db(1.0), "0.0");
        assert_eq!(format_meter_db(0.5), "-6.0");
        assert_eq!(format_meter_db(2.0), "6.0");
    }

    /// 下排小字标签必须放得进各自槽位（居中后不压到相邻字段）。
    /// 标签字号 10 比读数 16 小，但 MEA.BEAT.TICK / MM:SS.mmm 较长，需实测。
    #[test]
    fn field_labels_fit_their_slots() {
        let ctx = egui::Context::default();
        let doc = yinhe_test_helpers::make_test_document();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let widths = slot_widths(ui, &doc);
            for (i, label) in FIELD_LABELS.iter().enumerate() {
                let label_w = ui
                    .painter()
                    .layout_no_wrap(
                        (*label).to_string(),
                        egui::FontId::proportional(LABEL_FONT),
                        egui::Color32::PLACEHOLDER,
                    )
                    .size()
                    .x;
                assert!(
                    label_w <= widths[i],
                    "标签 {label} 宽 {label_w} 超出槽宽 {}（会压到相邻字段）",
                    widths[i]
                );
            }
        })
        .drop_without_applying_deltas();
    }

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

    /// 拍内 tick 段位数按 PPQ 上限预留：分母=1 的拍号段里拍长 = ppq*4，
    /// tick 可达 4 位（480/960）甚至 6 位（65535）。这正是 `200.1.1920` 与
    /// `200.1.960` 差一位导致岛抖动的根因，必须按上限留够。
    #[test]
    fn tick_cell_digits_covers_worst_case_time_signature() {
        assert_eq!(tick_cell_digits(480), 4); // 1919
        assert_eq!(tick_cell_digits(960), 4); // 3839
        assert_eq!(tick_cell_digits(65535), 6); // 262139
        assert_eq!(tick_cell_digits(1), 3); // 最小仍保留 3 位
    }

    /// 回归：位置参考串的 tick 段按 PPQ 上限占满位数，不取工程末尾的实际读数。
    /// 用户举例：工程末尾落在 3 位 tick，但播放经过分母=2 的段时 tick 到 4 位。
    #[test]
    fn reference_position_tick_slot_uses_ppq_upper_bound() {
        let mut doc = yinhe_test_helpers::make_test_document();
        // 分母=1（denominator_power=0）：拍长 = ppq*4 = 1920，tick 可到 1919（4 位）。
        {
            let model = std::sync::Arc::make_mut(&mut doc.data.model);
            std::sync::Arc::make_mut(&mut model.conductor)
                .time_sig
                .clear();
            model.meta.ppq = 480;
            model.meta.default_time_sig = (4, 0);
            model.tick_length = 1920;
            model.rebuild_tempo_map();
        }
        let refs = reference_values(&doc);
        let pos = &refs[3];
        let tick_part = pos.rsplit('.').next().unwrap();
        assert_eq!(tick_part.len(), 4, "tick 槽应按 ppq*4-1 预留 4 位：{pos}");
        assert!(
            tick_part.chars().all(|c| c == '9'),
            "槽位应以 9 占满：{pos}"
        );

        // PPQ 抬高到 65535：tick 槽扩到 6 位，放得下 262139。
        {
            let model = std::sync::Arc::make_mut(&mut doc.data.model);
            model.meta.ppq = 65535;
            model.rebuild_tempo_map();
        }
        let refs = reference_values(&doc);
        let pos = &refs[3];
        let tick_part = pos.rsplit('.').next().unwrap();
        assert_eq!(tick_part.len(), 6, "PPQ 65535 时 tick 槽应预留 6 位：{pos}");
    }

    /// 回归：槽宽只由工程静态属性决定，光标移动、读数跨位数都不改变槽宽。
    /// 这里让工程含分母=1 的拍号段，使播放中 tick 真的从 3 位跨到 4 位。
    #[test]
    fn slot_widths_stay_fixed_while_cursor_moves_inside_project() {
        let ctx = egui::Context::default();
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
        let mut widths = Vec::new();
        let mut tick_texts = Vec::new();
        for tick in [0.0, 959.0, 960.0, 1_919.0, 19_200.0, 192_000.0, 999_999.0] {
            doc.edit.cursor_tick = Some(tick);
            tick_texts.push(
                formatted_values(&doc)[3]
                    .rsplit('.')
                    .next()
                    .unwrap()
                    .to_string(),
            );
            ctx.run_ui(egui::RawInput::default(), |ui| {
                widths.push(slot_widths(ui, &doc));
            })
            .drop_without_applying_deltas();
        }
        let first = &widths[0];
        for (i, w) in widths.iter().enumerate() {
            assert_eq!(w, first, "第 {i} 个光标位置的槽宽变了：{w:?} vs {first:?}");
        }
        // tick 读数确实跨了 3→4 位（否则这条测试什么也没证明）。
        assert!(
            tick_texts.iter().any(|t| t.len() == 3) && tick_texts.iter().any(|t| t.len() == 4),
            "tick 读数应跨 3→4 位：{tick_texts:?}"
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
