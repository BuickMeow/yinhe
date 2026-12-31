//! C 工单：无头离线 WAV 渲染（不依赖音频输出设备）。

use std::collections::{BTreeMap, HashMap};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use hound::{SampleFormat, WavSpec, WavWriter};
use serde_json::{Value, json};
use yinhe_core::YinModel;
use yinhe_dsp::cc::chain::ChannelDspChain;
use yinhe_mixer::{ChannelSend, InsertRef, MixerNode, MixerParams};
use yinhe_synth::{ControlEvent, CpuSynth, SynthEvent};
use yinhe_types::automation::{MidiBinding, builtin_param};
use yinhe_types::midi_interpret::{DeviceEffect, DeviceState};
use yinhe_types::{ChannelId, Interpolation};

use crate::args::{OptionDef, ParsedArgs, parse_u32_arg, parse_u64_str};
use crate::error::{CliError, CliResult};
use crate::source::LoadedProject;
use crate::util;

const BLOCK_FRAMES: usize = 4096;

fn temp_beside(output: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = output
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "out.wav".to_string());
    parent.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn raw_temp_beside(tmp: &Path) -> PathBuf {
    let mut os = tmp.as_os_str().to_os_string();
    os.push(".f32raw");
    PathBuf::from(os)
}

fn write_stereo_sample(
    writer: &mut WavWriter<BufWriter<std::fs::File>>,
    bit_depth: BitDepth,
    l: f32,
    r: f32,
) -> Result<(), String> {
    match bit_depth {
        BitDepth::Bit16 => {
            writer
                .write_sample((l.clamp(-1.0, 1.0) * 32767.0).round() as i16)
                .map_err(|e| e.to_string())?;
            writer
                .write_sample((r.clamp(-1.0, 1.0) * 32767.0).round() as i16)
                .map_err(|e| e.to_string())?;
        }
        BitDepth::Bit24 => {
            writer
                .write_sample((l.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32)
                .map_err(|e| e.to_string())?;
            writer
                .write_sample((r.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32)
                .map_err(|e| e.to_string())?;
        }
        BitDepth::Bit32Float => {
            writer.write_sample(l).map_err(|e| e.to_string())?;
            writer.write_sample(r).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// 通道 CC7/10/11 的离线处理段：与主引擎 `DSP_CHANNEL_CCS` 路由一致，
/// 这些 CC 不下发音源，而在音源输出后按采样点精确驱动 Gain→Pan 链。
struct ChannelCcStage {
    chains: Vec<ChannelDspChain>,
    ccs: Vec<Vec<(u64, u8, f32)>>,
    cursors: Vec<usize>,
}

impl ChannelCcStage {
    fn new(events: &[SynthEvent], channel_count: usize, sample_rate: u32) -> Self {
        let mut ccs: Vec<Vec<(u64, u8, f32)>> = vec![Vec::new(); channel_count];
        for ev in events {
            if let SynthEvent::Control {
                sample,
                channel,
                event: ControlEvent::Raw(cc, v),
            } = ev
                && matches!(cc, 7 | 10 | 11)
                && let Some(slot) = ccs.get_mut(usize::from(*channel))
            {
                slot.push((*sample, *cc, *v));
            }
        }
        let chains = (0..channel_count)
            .map(|_| ChannelDspChain::new(sample_rate))
            .collect();
        let cursors = vec![0usize; channel_count];
        Self {
            chains,
            ccs,
            cursors,
        }
    }

    fn process_block(&mut self, buffers: &mut [yinhe_mixer::ChannelBuffers], sample_start: u64) {
        let block_end = sample_start + BLOCK_FRAMES as u64;
        for (((chain, buf), events), cursor) in self
            .chains
            .iter_mut()
            .zip(buffers.iter_mut())
            .zip(self.ccs.iter())
            .zip(self.cursors.iter_mut())
        {
            // 落在块起点之前（含 seek 预滚区间）的事件先按序落定。
            while *cursor < events.len() && events[*cursor].0 < sample_start {
                let (_, cc, v) = events[*cursor];
                chain.apply_cc(cc, v);
                *cursor += 1;
            }
            if *cursor >= events.len() || events[*cursor].0 >= block_end {
                chain.process(
                    &mut buf.left[..BLOCK_FRAMES],
                    &mut buf.right[..BLOCK_FRAMES],
                );
                continue;
            }
            let mut pos = 0usize;
            while *cursor < events.len() {
                let (s, cc, v) = events[*cursor];
                if s >= block_end {
                    break;
                }
                let off = s.saturating_sub(sample_start) as usize;
                if off > pos {
                    chain.process(&mut buf.left[pos..off], &mut buf.right[pos..off]);
                    pos = off;
                }
                chain.apply_cc(cc, v);
                *cursor += 1;
            }
            if pos < BLOCK_FRAMES {
                chain.process(
                    &mut buf.left[pos..BLOCK_FRAMES],
                    &mut buf.right[pos..BLOCK_FRAMES],
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
/// 捕获区间所有帧（预滚丢弃 from 之前），把每个帧的交错前样本交给 emit。
fn render_capture(
    synth: &mut CpuSynth,
    buffers: &mut [yinhe_mixer::ChannelBuffers],
    cc_stage: &mut ChannelCcStage,
    capture_end: u64,
    from_sample: u64,
    cancel: &dyn Fn() -> bool,
    gain_linear: f64,
    mut emit: impl FnMut(f32, f32) -> Result<(), String>,
) -> Result<u64, String> {
    const CANCELLED_SENTINEL: &str = "__YINHE_RENDER_CANCELLED__";
    let mut frames = 0u64;
    while synth.sample_position() < capture_end {
        if cancel() {
            return Err(CANCELLED_SENTINEL.to_string());
        }
        let sample_start = synth.sample_position();
        synth.render_range(buffers, 0, BLOCK_FRAMES);
        cc_stage.process_block(buffers, sample_start);
        let block_end = sample_start + BLOCK_FRAMES as u64;
        if block_end <= from_sample || sample_start >= capture_end {
            continue;
        }
        let start_i = from_sample.saturating_sub(sample_start) as usize;
        let end_i = (capture_end.min(block_end) - sample_start) as usize;
        for i in start_i..end_i {
            let mut l = 0.0f64;
            let mut r = 0.0f64;
            for buf in buffers.iter() {
                l += f64::from(buf.left[i]);
                r += f64::from(buf.right[i]);
            }
            emit((l * gain_linear) as f32, (r * gain_linear) as f32)?;
            frames += 1;
        }
    }
    Ok(frames)
}

pub fn tick_to_sample(tick: u32, model: &YinModel, sample_rate: u32) -> u64 {
    let tm = &model.tempo_map;
    let segments = &tm.tempo_segments;
    if segments.is_empty() {
        return (tm.tick_to_seconds(u64::from(tick)) * f64::from(sample_rate)) as u64;
    }
    let idx = match segments.binary_search_by_key(&tick, |s| s.start_tick) {
        Ok(i) => i,
        Err(i) => i.saturating_sub(1),
    };
    let seg = &segments[idx];
    let secs = seg.start_time
        + yinhe_core::ticks_to_seconds(
            u64::from(tick.saturating_sub(seg.start_tick)),
            tm.ticks_per_beat,
            seg.micros_per_quarter,
        );
    (secs.max(0.0) * f64::from(sample_rate)) as u64
}

#[derive(Clone, Copy)]
enum BitDepth {
    Bit16,
    Bit24,
    Bit32Float,
}

impl BitDepth {
    fn parse(v: &str) -> CliResult<Self> {
        match v.trim().to_ascii_lowercase().as_str() {
            "16" | "i16" | "pcm16" | "pcm_s16le" => Ok(Self::Bit16),
            "24" | "i24" | "pcm24" | "pcm_s24le" => Ok(Self::Bit24),
            "32f" | "f32" | "32float" | "float" | "pcm_f32le" => Ok(Self::Bit32Float),
            _ => Err(CliError::argument(format!(
                "不支持的位深: {v}（可用: 16, 24, 32f）"
            ))),
        }
    }

    fn spec_value(self) -> (&'static str, u16, SampleFormat) {
        match self {
            Self::Bit16 => ("16", 16, SampleFormat::Int),
            Self::Bit24 => ("24", 24, SampleFormat::Int),
            Self::Bit32Float => ("32f", 32, SampleFormat::Float),
        }
    }
}

struct BuiltEvents {
    events: Vec<SynthEvent>,
    note_events: u64,
    control_events: u64,
    skipped_unsupported_lane_events: u64,
    unsupported_lane_targets: Vec<String>,
    unsupported_lane_counts: BTreeMap<String, u64>,
    max_note_channel: u8,
    active_channels: Vec<u8>,
    notes_considered: u64,
    notes_rendered: u64,
    sysex_events: u64,
}

struct Pending {
    sample: u64,
    /// 原始 tick：极高 PPQ / 快速度下多个 tick 可能映射到同一 sample，
    /// 必须先按 tick 保持时间因果，再按轨道/同 tick 秩序排序。
    tick: u32,
    order: u64,
    /// 稀疏同 tick 秩序记录的组合排序键（0 = 默认顺序）。
    /// 高 32 位 = 槽位（aux=notes_before*2，note=ordinal*2+1），低 32 位 = aux 序号。
    order_key: u64,
    /// 与实时 dispatch 一致的源轨排序键（0 = 合成默认声明；i+1 = 源轨 i）。
    sort_track: u32,
    /// 与音频 canonical_event_key 相同的规范顺序（kind<<32 | param）。
    canonical: u64,
    event: SynthEvent,
}

use yinhe_core::tick_order::canonical_key;

fn target_canonical(target: &yinhe_types::AutomationTarget) -> u64 {
    use yinhe_types::AutomationTarget as T;
    match target {
        T::CC { controller } => {
            canonical_key(yinhe_core::tick_order::CANONICAL_CC, u32::from(*controller))
        }
        T::PitchBend => canonical_key(yinhe_core::tick_order::CANONICAL_PITCH_BEND, 0),
        T::Rpn { parameter } => {
            canonical_key(yinhe_core::tick_order::CANONICAL_RPN, u32::from(*parameter))
        }
        T::Nrpn { parameter } => canonical_key(
            yinhe_core::tick_order::CANONICAL_NRPN,
            u32::from(*parameter),
        ),
        T::Param { device, id, .. } => match builtin_param(device, *id).map(|i| i.midi) {
            Some(MidiBinding::Cc(cc)) => {
                canonical_key(yinhe_core::tick_order::CANONICAL_CC, u32::from(cc))
            }
            Some(MidiBinding::PitchBend) => {
                canonical_key(yinhe_core::tick_order::CANONICAL_PITCH_BEND, 0)
            }
            Some(MidiBinding::Rpn(parameter)) => {
                canonical_key(yinhe_core::tick_order::CANONICAL_RPN, u32::from(parameter))
            }
            None => canonical_key(yinhe_core::tick_order::CANONICAL_PLUGIN_PARAM, 0),
        },
        _ => canonical_key(yinhe_core::tick_order::CANONICAL_PLUGIN_PARAM, 0),
    }
}

#[allow(clippy::too_many_arguments)]
fn push_control(
    pending: &mut Vec<Pending>,
    order: &mut u64,
    tick: u32,
    sample: u64,
    channel: u8,
    event: ControlEvent,
    _priority: u8,
) {
    pending.push(Pending {
        sample,
        tick,
        order: *order,
        order_key: 0,
        sort_track: 0,
        canonical: canonical_key(yinhe_core::tick_order::CANONICAL_SYSEX, 0),
        event: SynthEvent::Control {
            sample,
            channel,
            event,
        },
    });
    *order += 1;
}

fn set_pending_sort(
    pending: &mut [Pending],
    track_idx: u32,
    canonical: u64,
    order_key: Option<u64>,
) {
    for p in pending {
        p.sort_track = track_idx + 1;
        p.canonical = canonical;
        if let Some(key) = order_key {
            p.order_key = key;
        }
    }
}

fn lane_order_aux(
    target: &yinhe_types::AutomationTarget,
    ordinal: u16,
) -> Option<yinhe_core::OrderAux> {
    match target {
        yinhe_types::AutomationTarget::CC { controller } => Some(yinhe_core::OrderAux::Cc {
            controller: *controller,
            ordinal,
        }),
        yinhe_types::AutomationTarget::PitchBend => {
            Some(yinhe_core::OrderAux::PitchBend { ordinal })
        }
        yinhe_types::AutomationTarget::Rpn { parameter } => Some(yinhe_core::OrderAux::Rpn {
            parameter: *parameter,
            ordinal,
        }),
        yinhe_types::AutomationTarget::Nrpn { parameter } => Some(yinhe_core::OrderAux::Nrpn {
            parameter: *parameter,
            ordinal,
        }),
        _ => None,
    }
}

/// 解析某事件在该轨该 tick 的稀疏秩序位置。
///
/// - 无 TickOrder 记录 → `None`（走普通规范顺序）；
/// - 命中记录中的 token → 该 aux 的 `(notes_before, aux_index)`；
/// - 记录存在但事件是后加/未登记的新事件 → 与实时 dispatch 一致：排在已记录
///   aux 之后、剩余 NoteOn 之前，同类未登记事件按规范类别/参数排序。
fn resolve_order_key(
    track: &yinhe_core::TrackData,
    tick: u32,
    token: yinhe_core::OrderAux,
    resolved_aux: &HashMap<(u16, u32), Vec<usize>>,
    track_idx: u16,
    canonical: u64,
) -> Option<u64> {
    if track.tick_orders.is_empty() {
        return None;
    }
    let order = track.tick_order_at(tick)?;
    let resolved = resolved_aux.get(&(track_idx, tick));
    if let Some(aux_index) = order.aux.iter().position(|a| a.event == token) {
        let notes_before = resolved
            .and_then(|v| v.get(aux_index))
            .copied()
            .unwrap_or(order.aux[aux_index].notes_before as usize)
            as u32;
        return Some(aux_order_key(notes_before, aux_index as u32));
    }
    let notes_before = resolved
        .and_then(|v| v.last())
        .copied()
        .or_else(|| order.aux.last().map(|a| a.notes_before as usize))
        .unwrap_or(0) as u32;
    let kind = (canonical >> 32) as u32;
    let param = canonical as u32;
    let relative = if kind == u32::from(yinhe_core::tick_order::CANONICAL_SYSEX) {
        0x8000_0000
    } else {
        (kind << 16) | (param & 0xFFFF)
    };
    let low = (order.aux.len() as u32)
        .saturating_add(1)
        .saturating_add(relative);
    Some(aux_order_key(notes_before, low))
}

fn aux_order_key(notes_before: u32, aux_index: u32) -> u64 {
    ((u64::from(notes_before) * 2) << 32 | u64::from(aux_index)) + 1
}

fn note_order_key(ordinal: u32) -> u64 {
    ((u64::from(ordinal) * 2 + 1) << 32) + 1
}

#[allow(clippy::too_many_arguments)]
fn emit_target_events(
    pending: &mut Vec<Pending>,
    order: &mut u64,
    model: &YinModel,
    sample_rate: u32,
    tick: u32,
    channel: u8,
    target: &yinhe_types::AutomationTarget,
    value: f32,
    unsupported: &mut u64,
    unsupported_targets: &mut BTreeMap<String, u64>,
) {
    let sample = tick_to_sample(tick, model, sample_rate);
    match target {
        yinhe_types::AutomationTarget::CC { controller } => {
            push_control(
                pending,
                order,
                tick,
                sample,
                channel,
                ControlEvent::Raw(*controller, (value.clamp(0.0, 1.0) * 127.0).round()),
                0,
            );
        }
        yinhe_types::AutomationTarget::PitchBend => {
            let raw = (value.clamp(0.0, 1.0) * 16383.0).round();
            push_control(
                pending,
                order,
                tick,
                sample,
                channel,
                ControlEvent::PitchBend((raw - 8192.0) / 8192.0),
                1,
            );
        }
        yinhe_types::AutomationTarget::Rpn { parameter } => {
            let (ccs, n) = yinhe_types::automation::rpn_cc_sequence(*parameter, value, false, true);
            for &(cc, val) in &ccs[..n] {
                push_control(
                    pending,
                    order,
                    tick,
                    sample,
                    channel,
                    ControlEvent::Raw(cc, f32::from(val)),
                    0,
                );
            }
        }
        yinhe_types::AutomationTarget::Nrpn { parameter } => {
            let (ccs, n) = yinhe_types::automation::rpn_cc_sequence(*parameter, value, true, true);
            for &(cc, val) in &ccs[..n] {
                push_control(
                    pending,
                    order,
                    tick,
                    sample,
                    channel,
                    ControlEvent::Raw(cc, f32::from(val)),
                    0,
                );
            }
        }
        yinhe_types::AutomationTarget::Param { device, id, .. } => {
            let Some(info) = builtin_param(device, *id) else {
                *unsupported += 1;
                let t = format!("Param {:?}", device);
                *unsupported_targets.entry(t).or_default() += 1;
                return;
            };
            match info.midi {
                MidiBinding::Cc(cc) => push_control(
                    pending,
                    order,
                    tick,
                    sample,
                    channel,
                    ControlEvent::Raw(cc, (value.clamp(0.0, 1.0) * 127.0).round()),
                    0,
                ),
                MidiBinding::PitchBend => {
                    let raw = (value.clamp(0.0, 1.0) * 16383.0).round();
                    push_control(
                        pending,
                        order,
                        tick,
                        sample,
                        channel,
                        ControlEvent::PitchBend((raw - 8192.0) / 8192.0),
                        1,
                    );
                }
                MidiBinding::Rpn(parameter) => {
                    let (ccs, n) =
                        yinhe_types::automation::rpn_cc_sequence(parameter, value, false, true);
                    for &(cc, val) in &ccs[..n] {
                        push_control(
                            pending,
                            order,
                            tick,
                            sample,
                            channel,
                            ControlEvent::Raw(cc, f32::from(val)),
                            0,
                        );
                    }
                }
            }
        }
        yinhe_types::AutomationTarget::Tempo => {}
        other => {
            *unsupported += 1;
            let t = format!("{other:?}");
            *unsupported_targets.entry(t).or_default() += 1;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_events(
    model: &YinModel,
    playable_mask: &[bool],
    sample_rate: u32,
    to_tick: u32,
    ignore_velocity: u8,
    automation_density: u32,
) -> BuiltEvents {
    let density = automation_density.max(1);
    let mut pending: Vec<Pending> = Vec::new();
    let mut order = 0u64;
    let mut unsupported = 0u64;
    let mut unsupported_targets: BTreeMap<String, u64> = BTreeMap::new();

    // 1) 鼓通道模式声明：GM 默认 + 通道默认乐器 + 轨内 Bank Select 声明。
    let mut declarations: Vec<(u8, bool)> = Vec::new();
    for port in 0..16u16 {
        let ch = (port * 16 + 9) as u8;
        declarations.push((ch, true));
    }
    for (ch, inst) in model.channel_instruments.iter().enumerate() {
        if let Some(inst) = inst
            && ch < 256
        {
            declarations.push((ch as u8, inst.is_drum));
        }
    }
    for track in &model.tracks {
        if track.kind != yinhe_core::TrackKind::Midi {
            continue;
        }
        let ch = track.global_channel();
        if let Some(lane) = track.automation_lanes.iter().find(|l| {
            matches!(
                l.target,
                yinhe_types::AutomationTarget::CC { controller: 0 }
            )
        }) {
            for ev in &lane.events {
                declarations.push((ch, util::raw_cc_value(ev.value) >= 120));
            }
        }
        for pc in &track.program_change {
            if pc.bank_msb != 0xFF {
                declarations.push((ch, pc.bank_msb >= 120));
            }
        }
    }
    for (ch, is_drum) in declarations {
        push_control(
            &mut pending,
            &mut order,
            0,
            0,
            ch,
            ControlEvent::PercussionMode(is_drum),
            0,
        );
    }

    // 2) 通道级默认乐器（tick 0），与播放事件流一致。
    for (ch, inst) in model.channel_instruments.iter().enumerate() {
        let Some(inst) = inst else { continue };
        if ch >= 256 {
            continue;
        }
        let ch = ch as u8;
        // 鼓通道不下发真实 bank；PercussionMode 已声明。
        if !inst.is_drum {
            if inst.bank_msb != 0xFF {
                push_control(
                    &mut pending,
                    &mut order,
                    0,
                    0,
                    ch,
                    ControlEvent::Raw(0, f32::from(inst.bank_msb)),
                    0,
                );
            }
            if inst.bank_lsb != 0xFF {
                push_control(
                    &mut pending,
                    &mut order,
                    0,
                    0,
                    ch,
                    ControlEvent::Raw(32, f32::from(inst.bank_lsb)),
                    0,
                );
            }
        }
        push_control(
            &mut pending,
            &mut order,
            0,
            0,
            ch,
            ControlEvent::ProgramChange(inst.program),
            0,
        );
    }

    let mut active_channels: Vec<u8> = Vec::new();
    let mut max_note_channel: u8 = 0;
    let mut note_events = 0u64;
    let mut control_events = 0u64;
    let mut notes_considered = 0u64;
    let mut notes_rendered = 0u64;
    let mut sysex_events = 0u64;

    // 3) 音符事件（同 tick 稀疏秩序：按 note id 记录的原顺序分配排序键）
    type OrderedNotePending = HashMap<(u16, u32), Vec<(u32, u8, u32, usize)>>;
    let mut ordered_note_pending: OrderedNotePending = HashMap::new();
    for (key, bucket) in model.notes.iter().enumerate() {
        for n in bucket.iter() {
            if n.start_tick >= to_tick {
                continue;
            }
            let track_idx = n.track as usize;
            if track_idx >= model.tracks.len()
                || !playable_mask.get(track_idx).copied().unwrap_or(false)
            {
                continue;
            }
            let Some(track) = model.tracks.get(track_idx) else {
                continue;
            };
            if track.kind != yinhe_core::TrackKind::Midi {
                continue;
            }
            notes_considered += 1;
            if n.velocity <= ignore_velocity {
                continue;
            }
            let Some(end_tick) = model.tempo_map.playable_note_end(n.start_tick, n.end_tick) else {
                continue;
            };
            let ch = track.global_channel();
            if !active_channels.contains(&ch) {
                active_channels.push(ch);
            }
            max_note_channel = max_note_channel.max(ch);
            let start_sample = tick_to_sample(n.start_tick, model, sample_rate);
            let end_sample = tick_to_sample(end_tick, model, sample_rate).max(start_sample + 1);
            let pending_idx = pending.len();
            if track.tick_order_at(n.start_tick).is_some() {
                ordered_note_pending
                    .entry((track_idx as u16, n.start_tick))
                    .or_default()
                    .push((n.id, key as u8, end_tick, pending_idx));
            }
            pending.push(Pending {
                sample: start_sample,
                tick: n.start_tick,
                order,
                order_key: 0,
                sort_track: track_idx as u32 + 1,
                canonical: canonical_key(yinhe_core::tick_order::CANONICAL_NOTE, 0),
                event: SynthEvent::NoteOn {
                    sample: start_sample,
                    channel: ch,
                    key: key as u8,
                    velocity: n.velocity,
                    end_sample,
                    track: track_idx as u16,
                },
            });
            order += 1;
            note_events += 1;
            notes_rendered += 1;
        }
    }
    // 解析每个有序 tick 的实际音符归属顺序与 aux 位置（与播放端/写入端共用）。
    let mut resolved_aux: HashMap<(u16, u32), Vec<usize>> = HashMap::new();
    for (track_idx, track) in model.tracks.iter().enumerate() {
        if track.tick_orders.is_empty() {
            continue;
        }
        let track_u16 = track_idx as u16;
        for order in &track.tick_orders {
            let notes = ordered_note_pending
                .remove(&(track_u16, order.tick))
                .unwrap_or_default();
            let mut present_flags = vec![false; order.notes.len()];
            let mut slot_local: Vec<Option<usize>> = vec![None; order.notes.len()];
            for (slot, &id) in order.notes.iter().enumerate() {
                if id == 0 {
                    continue;
                }
                if let Some(local) = notes.iter().position(|(nid, _, _, _)| *nid == id)
                    && slot_local[slot].is_none()
                {
                    present_flags[slot] = true;
                    slot_local[slot] = Some(local);
                }
            }
            let layout =
                yinhe_core::tick_order::resolve_tick_order(order, &present_flags, notes.len());
            let mut emission: Vec<usize> = Vec::with_capacity(notes.len());
            if layout.ordered_note_ids.is_some() {
                for local in slot_local.iter().flatten() {
                    emission.push(*local);
                }
                let mut used = vec![false; notes.len()];
                for &local in &emission {
                    used[local] = true;
                }
                for (local, _) in notes.iter().enumerate() {
                    if !used[local] {
                        emission.push(local);
                    }
                }
            } else {
                emission.extend(0..notes.len());
            }
            for (pos, &local) in emission.iter().enumerate() {
                let pending_idx = notes[local].3;
                pending[pending_idx].order_key = note_order_key(pos as u32);
            }
            resolved_aux.insert((track_u16, order.tick), layout.aux_notes_before);
        }
    }

    // 4) 轨道自动化 + Program Change
    for (track_idx, track) in model.tracks.iter().enumerate() {
        if !playable_mask.get(track_idx).copied().unwrap_or(false) {
            continue;
        }
        if track.kind != yinhe_core::TrackKind::Midi {
            continue;
        }
        let ch = track.global_channel();
        if !active_channels.contains(&ch) {
            active_channels.push(ch);
        }
        for lane in &track.automation_lanes {
            let n = lane.events.len();
            let mut prev_tick: Option<u32> = None;
            let mut tick_ordinal = 0u16;
            for (i, ev) in lane.events.iter().enumerate() {
                let ordinal = if prev_tick == Some(ev.tick) {
                    tick_ordinal = tick_ordinal.saturating_add(1);
                    tick_ordinal
                } else {
                    prev_tick = Some(ev.tick);
                    tick_ordinal = 0;
                    0
                };
                let canonical = target_canonical(&lane.target);
                let order_key = lane_order_aux(&lane.target, ordinal).and_then(|tok| {
                    resolve_order_key(
                        track,
                        ev.tick,
                        tok,
                        &resolved_aux,
                        track_idx as u16,
                        canonical,
                    )
                });
                if ev.tick < to_tick {
                    let before = pending.len();
                    emit_target_events(
                        &mut pending,
                        &mut order,
                        model,
                        sample_rate,
                        ev.tick,
                        ch,
                        &lane.target,
                        ev.value,
                        &mut unsupported,
                        &mut unsupported_targets,
                    );
                    set_pending_sort(
                        &mut pending[before..],
                        track_idx as u32,
                        canonical,
                        order_key,
                    );
                    control_events += 1;
                }
                if i + 1 < n
                    && !matches!(ev.shape, yinhe_types::SegmentShape::Step)
                    && (ev.tick < to_tick || n > 0)
                {
                    let next = &lane.events[i + 1];
                    let mut t = ev.tick.saturating_add(density);
                    while t < next.tick && t < to_tick {
                        let span = (next.tick - ev.tick) as f32;
                        let frac = (t - ev.tick) as f32 / span;
                        let f = ev.shape.interpolate(frac.clamp(0.0, 1.0));
                        let v = ev.value + (next.value - ev.value) * f;
                        let before = pending.len();
                        emit_target_events(
                            &mut pending,
                            &mut order,
                            model,
                            sample_rate,
                            t,
                            ch,
                            &lane.target,
                            v,
                            &mut unsupported,
                            &mut unsupported_targets,
                        );
                        set_pending_sort(
                            &mut pending[before..],
                            track_idx as u32,
                            target_canonical(&lane.target),
                            None,
                        );
                        control_events += 1;
                        t = t.saturating_add(density);
                    }
                }
            }
        }
        let mut prev_pc_tick: Option<u32> = None;
        let mut pc_ordinal = 0u16;
        for pc in &track.program_change {
            let ordinal = if prev_pc_tick == Some(pc.tick) {
                pc_ordinal = pc_ordinal.saturating_add(1);
                pc_ordinal
            } else {
                prev_pc_tick = Some(pc.tick);
                pc_ordinal = 0;
                0
            };
            let pc_canonical = canonical_key(yinhe_core::tick_order::CANONICAL_PC, 0);
            let order_key = resolve_order_key(
                track,
                pc.tick,
                yinhe_core::OrderAux::ProgramChange { ordinal },
                &resolved_aux,
                track_idx as u16,
                pc_canonical,
            );
            if pc.tick >= to_tick {
                continue;
            }
            let before_pc = pending.len();
            let sample = tick_to_sample(pc.tick, model, sample_rate);
            if pc.bank_msb != 0xFF {
                push_control(
                    &mut pending,
                    &mut order,
                    pc.tick,
                    sample,
                    ch,
                    ControlEvent::Raw(0, f32::from(pc.bank_msb)),
                    0,
                );
                control_events += 1;
            }
            if pc.bank_lsb != 0xFF {
                push_control(
                    &mut pending,
                    &mut order,
                    pc.tick,
                    sample,
                    ch,
                    ControlEvent::Raw(32, f32::from(pc.bank_lsb)),
                    0,
                );
                control_events += 1;
            }
            push_control(
                &mut pending,
                &mut order,
                pc.tick,
                sample,
                ch,
                ControlEvent::ProgramChange(pc.program),
                0,
            );
            control_events += 1;
            set_pending_sort(
                &mut pending[before_pc..],
                track_idx as u32,
                pc_canonical,
                order_key,
            );
        }
    }

    // 5) SysEx 设备语义离线解释（与 AudioEngine 的 DeviceState 同一实现）：按 tick 顺序
    // 重放未 mute 轨的 SysEx，把 Rhythm Part / Bank / Program / Reset 效果展开成普通
    // 通道控制事件并入同一时间线排序，保证无头渲染的鼓组/系统配置与实时播放一致。
    if !model.sysex_events.is_empty() {
        let mut order_idx: Vec<usize> = (0..model.sysex_events.len()).collect();
        order_idx.sort_by_key(|&i| {
            let e = &model.sysex_events[i];
            (e.tick, e.track)
        });
        let mut device = DeviceState::default();
        let mut sysex_ordinals: HashMap<(u16, u32), u16> = HashMap::new();
        for i in order_idx {
            let e = &model.sysex_events[i];
            sysex_events += 1;
            if !playable_mask
                .get(usize::from(e.track))
                .copied()
                .unwrap_or(false)
            {
                continue;
            }
            let sample = tick_to_sample(e.tick, model, sample_rate);
            let track_idx = usize::from(e.track);
            let port = model.tracks.get(track_idx).map(|t| t.port).unwrap_or(0);
            let ord = sysex_ordinals.entry((e.track, e.tick)).or_insert(0);
            let sx_ordinal = *ord;
            *ord = ord.saturating_add(1);
            let sx_canonical = canonical_key(yinhe_core::tick_order::CANONICAL_SYSEX, 0);
            let sx_order_key = model.tracks.get(track_idx).and_then(|track| {
                resolve_order_key(
                    track,
                    e.tick,
                    yinhe_core::OrderAux::SysEx {
                        ordinal: sx_ordinal,
                    },
                    &resolved_aux,
                    e.track,
                    sx_canonical,
                )
            });
            let before_effects = pending.len();
            let effects = device.handle_sysex_event(port, e.status, &e.data);
            for eff in effects {
                match eff {
                    DeviceEffect::Percussion { channel, on } => {
                        max_note_channel = max_note_channel.max(channel);
                        push_control(
                            &mut pending,
                            &mut order,
                            e.tick,
                            sample,
                            channel,
                            ControlEvent::PercussionMode(on),
                            0,
                        );
                    }
                    DeviceEffect::ChannelCc { channel, cc, value } => {
                        max_note_channel = max_note_channel.max(channel);
                        let ce = if cc == 0xFF {
                            ControlEvent::ProgramChange(value)
                        } else {
                            ControlEvent::Raw(cc, f32::from(value))
                        };
                        push_control(&mut pending, &mut order, e.tick, sample, channel, ce, 0);
                    }
                    DeviceEffect::ResetControllers { port_mask } => {
                        for p in 0..16u16 {
                            if port_mask & (1u16 << p) == 0 {
                                continue;
                            }
                            for c in 0..16u16 {
                                let g = p * 16 + c;
                                if g > 255 {
                                    continue;
                                }
                                let g = g as u8;
                                max_note_channel = max_note_channel.max(g);
                                push_control(
                                    &mut pending,
                                    &mut order,
                                    e.tick,
                                    sample,
                                    g,
                                    ControlEvent::Raw(121, 0.0),
                                    0,
                                );
                                let on = device.rhythm_map[usize::from(g)] != 0;
                                push_control(
                                    &mut pending,
                                    &mut order,
                                    e.tick,
                                    sample,
                                    g,
                                    ControlEvent::PercussionMode(on),
                                    0,
                                );
                            }
                        }
                    }
                }
            }
            set_pending_sort(
                &mut pending[before_effects..],
                track_idx as u32,
                sx_canonical,
                sx_order_key,
            );
        }
    }

    pending.sort_by_key(|p| {
        let phase = if p.order_key > 0 { 0u8 } else { 1u8 };
        let inner = if p.order_key > 0 {
            p.order_key
        } else {
            p.canonical
        };
        (p.sample, p.tick, p.sort_track, phase, inner, p.order)
    });
    let events = pending.into_iter().map(|p| p.event).collect();
    BuiltEvents {
        events,
        note_events,
        control_events,
        skipped_unsupported_lane_events: unsupported,
        unsupported_lane_targets: unsupported_targets.keys().cloned().collect(),
        unsupported_lane_counts: unsupported_targets,
        max_note_channel,
        active_channels,
        notes_considered,
        notes_rendered,
        sysex_events,
    }
}

#[derive(Clone)]
struct RenderOptions {
    from: Option<u32>,
    to: Option<u32>,
    output: PathBuf,
    soundfonts: Vec<String>,
    sample_rate: u32,
    bit_depth: BitDepth,
    max_voices: usize,
    key_voice_limit: Option<usize>,
    ignore_velocity: u8,
    tail_ms: u64,
    automation_density: u32,
    interpolation: Interpolation,
    include_muted: bool,
    timeout_ms: Option<u64>,
    cancel_file: Option<PathBuf>,
    approx: bool,
    gain_db: f64,
    normalize: bool,
}

pub fn run_render(tokens: &[String]) -> CliResult<Value> {
    let schema = [
        OptionDef::value("output", &["-o"]),
        OptionDef::value("soundfont", &["-s", "-f"]),
        OptionDef::value("from", &[]),
        OptionDef::value("to", &[]),
        OptionDef::value("sample-rate", &[]),
        OptionDef::value("bit-depth", &[]),
        OptionDef::value("max-voices", &[]),
        OptionDef::value("key-voice-limit", &[]),
        OptionDef::value("ignore-velocity", &[]),
        OptionDef::value("tail-ms", &[]),
        OptionDef::value("automation-density", &[]),
        OptionDef::value("interpolation", &[]),
        OptionDef::value("encoding", &[]),
        OptionDef::value("timeout-ms", &[]),
        OptionDef::value("cancel-file", &[]),
        OptionDef::value("gain-db", &[]),
        OptionDef::flag("normalize", &[]),
        OptionDef::flag("approx", &["--fast-approx", "--approx-mode"]),
        OptionDef::flag("include-muted", &[]),
        OptionDef::flag("help", &["-h"]),
    ];
    let args = ParsedArgs::parse(tokens, &schema)?;
    if args.flag("help") {
        return Ok(
            json!({ "usage": "yinhe-cli render <song.mid|song.yin> --soundfont <sf2|sfz> -o <out.wav> [--from TICK] [--to TICK] [--tail-ms 2000] [--sample-rate 48000] [--bit-depth 16|24|32f] [--max-voices N] [--key-voice-limit N] [--ignore-velocity 1] [--automation-density 1] [--interpolation linear|nearest|cubic] [--include-muted] [--timeout-ms N] [--cancel-file PATH] [--approx] [--gain-db DB] [--normalize]" }),
        );
    }
    args.expect_positional_count(1)?;
    let input = Path::new(args.require_positional(0, "input")?);
    let output = Path::new(
        args.get("output")
            .ok_or_else(|| CliError::argument("render 需要 -o <output.wav>"))?,
    );
    let from = match args.get("from") {
        Some(v) => Some(parse_u32_arg("from", v)?),
        None => None,
    };
    let to = match args.get("to") {
        Some(v) => Some(parse_u32_arg("to", v)?),
        None => None,
    };
    let sample_rate = match args.get("sample-rate") {
        Some(v) => parse_u32_arg("sample-rate", v)?,
        None => 48_000,
    };
    if !(8_000..=192_000).contains(&sample_rate) {
        return Err(CliError::argument("--sample-rate 必须在 8000..=192000"));
    }
    let bit_depth = match args.get("bit-depth") {
        Some(v) => BitDepth::parse(v)?,
        None => BitDepth::Bit16,
    };
    let max_voices = match args.get("max-voices") {
        Some(v) => {
            let n = parse_u64_str("max-voices", v)?;
            if n == 0 {
                return Err(CliError::argument("--max-voices 必须大于 0"));
            }
            usize::try_from(n).unwrap_or(usize::MAX)
        }
        None => yinhe_types::DEFAULT_MAX_VOICES,
    };
    let key_voice_limit = match args.get("key-voice-limit") {
        Some(v) => {
            if v == "unlimited" || v == "none" {
                None
            } else {
                let n = parse_u64_str("key-voice-limit", v)?;
                if n == 0 {
                    return Err(CliError::argument(
                        "--key-voice-limit 必须大于 0 或 unlimited",
                    ));
                }
                Some(usize::try_from(n).unwrap_or(usize::MAX))
            }
        }
        None => Some(yinhe_types::DEFAULT_KEY_VOICE_LIMIT),
    };
    let ignore_velocity = match args.get("ignore-velocity") {
        Some(v) => {
            let n = parse_u64_str("ignore-velocity", v)?;
            let n =
                u8::try_from(n).map_err(|_| CliError::argument("--ignore-velocity 超出 0..127"))?;
            if n > 127 {
                return Err(CliError::argument("--ignore-velocity 超出 0..127"));
            }
            n
        }
        None => 1,
    };
    let tail_ms = match args.get("tail-ms") {
        Some(v) => parse_u64_str("tail-ms", v)?,
        None => 2_000,
    };
    let automation_density = match args.get("automation-density") {
        Some(v) => {
            let n = parse_u32_arg("automation-density", v)?;
            if n == 0 {
                return Err(CliError::argument("--automation-density 必须大于 0"));
            }
            n
        }
        None => 1,
    };
    let interpolation = match args.get("interpolation").unwrap_or("linear") {
        "nearest" => Interpolation::Nearest,
        "linear" => Interpolation::Linear,
        "cubic" => Interpolation::Cubic,
        other => {
            return Err(CliError::argument(format!(
                "--interpolation 只支持 nearest/linear/cubic: {other}"
            )));
        }
    };
    let encoding = match args.get("encoding") {
        Some(v) => util::parse_encoding(v)?,
        None => yinhe_midi::MidiImportEncoding::Utf8,
    };
    let timeout_ms = match args.get("timeout-ms") {
        Some(v) => {
            let n = parse_u64_str("timeout-ms", v)?;
            if n == 0 {
                return Err(CliError::argument("--timeout-ms 必须大于 0"));
            }
            Some(n)
        }
        None => None,
    };
    let cancel_file = args.get("cancel-file").map(PathBuf::from);
    let approx = args.flag("approx");
    let gain_db = match args.get("gain-db") {
        Some(v) => {
            let d = v
                .parse::<f64>()
                .map_err(|_| CliError::argument(format!("--gain-db 不是有效数字: {v}")))?;
            if !d.is_finite() {
                return Err(CliError::argument("--gain-db 必须是有限数字"));
            }
            d
        }
        None => 0.0,
    };
    let normalize = args.flag("normalize");
    let opts = RenderOptions {
        from,
        to,
        output: output.to_path_buf(),
        soundfonts: args.all("soundfont"),
        sample_rate,
        bit_depth,
        max_voices,
        key_voice_limit,
        ignore_velocity,
        tail_ms,
        automation_density,
        interpolation,
        include_muted: args.flag("include-muted"),
        timeout_ms,
        cancel_file,
        approx,
        gain_db,
        normalize,
    };
    util::ensure_new_output(output, Some(input))?;
    let tmp = temp_beside(output);
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let worker_opts = opts.clone();
    let worker_cancel = Arc::clone(&cancel);
    let input_owned = input.to_path_buf();
    let tmp_worker = tmp.clone();
    let handle = std::thread::Builder::new()
        .name("yinhe-cli-render".into())
        .spawn(move || {
            let result = render_impl(
                &input_owned,
                encoding,
                &worker_opts,
                &worker_cancel,
                &tmp_worker,
            );
            let _ = tx.send(result);
        })
        .map_err(|e| CliError::render(format!("无法启动渲染线程: {e}")))?;
    let received = match opts.timeout_ms {
        Some(ms) => rx.recv_timeout(Duration::from_millis(ms)),
        None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
    };
    match received {
        Ok(result) => {
            let _ = handle.join();
            result
        }
        Err(RecvTimeoutError::Timeout) => {
            cancel.store(true, Ordering::Relaxed);
            let _ = std::fs::remove_file(&tmp);
            let _ = std::fs::remove_file(raw_temp_beside(&tmp));
            let _ = std::fs::remove_file(output);
            // 不 join 卡在音色库解析里的工作线程；主进程即将退出会回收线程。
            Err(CliError::with_details(
                "render_error",
                format!(
                    "渲染超时（--timeout-ms {} ms）",
                    opts.timeout_ms.unwrap_or(0)
                ),
                json!({
                    "kind": "timeout",
                    "timeout_ms": opts.timeout_ms,
                    "temp_cleaned": !tmp.exists(),
                    "output_exists": output.exists(),
                }),
            ))
        }
        Err(RecvTimeoutError::Disconnected) => {
            let _ = handle.join();
            let _ = std::fs::remove_file(&tmp);
            let _ = std::fs::remove_file(raw_temp_beside(&tmp));
            let _ = std::fs::remove_file(output);
            Err(CliError::render("渲染线程意外终止"))
        }
    }
}

fn soundfont_kind(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("sf2") => "sf2",
        Some("sfz") => "sfz",
        _ => "unknown",
    }
}

fn resolve_sf_path(raw: &str, project_dir: Option<&Path>) -> Option<PathBuf> {
    let p = Path::new(raw);
    if p.exists() {
        return Some(p.to_path_buf());
    }
    if p.is_relative()
        && let Some(dir) = project_dir
    {
        let joined = dir.join(p);
        if joined.exists() {
            return Some(joined);
        }
    }
    None
}

fn insert_resource(kind: &str, insert: &InsertRef, context: Value) -> Value {
    let path_str = insert.plugin_path.display().to_string();
    let exists = if path_str.is_empty() {
        Value::Null
    } else {
        json!(insert.plugin_path.exists())
    };
    json!({
        "kind": kind,
        "format": format!("{:?}", insert.format).to_lowercase(),
        "plugin_path": path_str,
        "plugin_id": insert.plugin_id,
        "name": insert.name,
        "bypassed": insert.bypassed,
        "exists": exists,
        "context": context,
        "reason": "无头 CLI 渲染未加载该插件/insert 效果器链，不能保证包含其历史与效果",
    })
}

fn collect_mixer_node_resources(node: &MixerNode, resources: &mut Vec<Value>, role: &str) {
    for insert in &node.inserts {
        if insert.bypassed {
            continue;
        }
        resources.push(insert_resource(
            "mixer_insert",
            insert,
            json!({ "node": format!("{:?}", node.id), "role": role }),
        ));
    }
    if node.output.is_some() {
        resources.push(json!({
            "kind": "mixer_routing",
            "node": format!("{:?}", node.id),
            "role": role,
            "output": format!("{:?}", node.output),
            "reason": "自定义通道输出路由需要混音台处理图，CLI 直接叠加通道未实现",
        }));
    }
    let strip = &node.strip;
    if (strip.gain - 1.0).abs() > 1e-6 || strip.pan.abs() > 1e-6 || strip.mute {
        resources.push(json!({
            "kind": "mixer_strip",
            "node": format!("{:?}", node.id),
            "role": role,
            "gain": strip.gain,
            "pan": strip.pan,
            "mute": strip.mute,
            "reason": "通道条推子/声像/静音未在 CLI 离线渲染中应用",
        }));
    }
    if !node.automation.is_empty() {
        resources.push(json!({
            "kind": "mixer_automation",
            "node": format!("{:?}", node.id),
            "role": role,
            "lanes": node.automation.len(),
            "events": node.automation.iter().map(|l| l.events.len()).sum::<usize>(),
            "reason": "混音台自动化未在 CLI 离线渲染中应用",
        }));
    }
    if let Some(freeze) = &node.freeze {
        resources.push(json!({
            "kind": "frozen_audio",
            "node": format!("{:?}", node.id),
            "role": role,
            "source": freeze.source,
            "frames": freeze.frames,
            "sample_rate": freeze.sample_rate,
            "reason": "冻结音频替换需要混音台/音频素材解码，CLI 离线渲染未实现",
        }));
    }
}

fn collect_render_resources(
    model: &YinModel,
    mixer: Option<&MixerParams>,
    built: &BuiltEvents,
) -> Vec<Value> {
    let mut resources = Vec::new();
    if let Some(mixer) = mixer {
        for rack in &mixer.racks {
            for insert in &rack.instruments {
                if insert.bypassed {
                    continue;
                }
                resources.push(insert_resource(
                    "plugin_instrument",
                    insert,
                    json!({ "rack": format!("{:?}", rack.id) }),
                ));
            }
        }
        let mut sends_by_source: BTreeMap<ChannelId, Vec<&ChannelSend>> = BTreeMap::new();
        for send in &mixer.channel_sends {
            sends_by_source.entry(send.source).or_default().push(send);
        }
        for (source, sends) in sends_by_source {
            let default_passthrough = sends.len() == 1
                && sends[0].target == ChannelId::Master
                && (sends[0].amount - 1.0).abs() < 1e-6
                && !sends[0].pre_fader;
            if default_passthrough {
                continue;
            }
            resources.push(json!({
                "kind": "mixer_send_chain",
                "source": format!("{source:?}"),
                "sends": sends.iter().map(|s| json!({
                    "target": format!("{:?}", s.target),
                    "amount": s.amount,
                    "pre_fader": s.pre_fader,
                })).collect::<Vec<_>>(),
                "reason": "非默认发送链/前推子发送需要混音台处理图，CLI 直接叠加通道未实现",
            }));
        }
        for node in &mixer.nodes {
            collect_mixer_node_resources(node, &mut resources, "channel");
        }
        collect_mixer_node_resources(&mixer.master, &mut resources, "master");
    }
    let mut audio_tracks = Vec::new();
    let mut audio_clips = 0usize;
    for track in &model.tracks {
        if !track.audio_clips.is_empty() {
            audio_clips += track.audio_clips.len();
            audio_tracks.push(json!({
                "uuid": track.uuid,
                "name": track.name,
                "audio_channel": track.audio_channel,
                "clips": track.audio_clips.len(),
            }));
        }
    }
    if audio_clips > 0 {
        resources.push(json!({
            "kind": "audio_track_clips",
            "clips": audio_clips,
            "audio_sources": model.audio_sources.len(),
            "tracks": audio_tracks,
            "reason": "CLI 离线渲染仅渲染内置音源 MIDI 轨，不混入/解码音频轨；音频轨依赖混音台与素材",
        }));
    }
    for (target, events) in &built.unsupported_lane_counts {
        resources.push(json!({
            "kind": "automation_target",
            "target": target,
            "events": events,
            "reason": "该混音/插件参数自动化目标无法由无头内置合成器直接执行",
        }));
    }
    resources
}

fn cancel_error() -> CliError {
    CliError::with_details("render_error", "渲染已取消", json!({ "kind": "cancelled" }))
}

fn render_impl(
    input: &Path,
    encoding: yinhe_midi::MidiImportEncoding,
    opts: &RenderOptions,
    cancel: &Arc<AtomicBool>,
    tmp: &Path,
) -> CliResult<Value> {
    let is_cancelled = || {
        cancel.load(Ordering::Relaxed)
            || opts.cancel_file.as_ref().is_some_and(|path| path.exists())
    };
    if is_cancelled() {
        return Err(cancel_error());
    }
    let load_start = std::time::Instant::now();
    let loaded = LoadedProject::load(input, encoding)?;
    if is_cancelled() {
        return Err(cancel_error());
    }
    let load_ms = load_start.elapsed().as_secs_f64() * 1000.0;
    let model = &loaded.model;
    let end_tick_default = util::content_end_tick(model);
    let from_tick = opts.from.unwrap_or(0);
    let to_tick = opts.to.unwrap_or(end_tick_default);
    if from_tick >= to_tick {
        return Err(CliError::argument_with(
            format!("无效渲染区间: from={from_tick} 必须小于 to={to_tick}"),
            json!({ "kind": "invalid_range", "from": from_tick, "to": to_tick }),
        ));
    }

    // 可播放轨筛选：默认遵守静音位（与桌面播放一致）；--include-muted 可关闭。
    let mut playable_mask = vec![false; model.tracks.len()];
    for (i, t) in model.tracks.iter().enumerate() {
        playable_mask[i] =
            t.kind == yinhe_core::TrackKind::Midi && (opts.include_muted || !t.muted);
    }

    let built = build_events(
        model,
        &playable_mask,
        opts.sample_rate,
        to_tick,
        opts.ignore_velocity,
        opts.automation_density,
    );
    if is_cancelled() {
        return Err(cancel_error());
    }

    // 活跃通道 = 有轨道音符/控制事件的 MIDI 通道 + 已加载通道默认乐器的通道
    let mut active_channels = built.active_channels.clone();
    active_channels.sort_unstable();
    active_channels.dedup();
    if active_channels.is_empty() {
        for (i, t) in model.tracks.iter().enumerate() {
            if playable_mask.get(i).copied().unwrap_or(false)
                && t.kind == yinhe_core::TrackKind::Midi
            {
                active_channels.push(t.global_channel());
            }
        }
        active_channels.sort_unstable();
        active_channels.dedup();
    }

    // 解析音色库配置：显式 --soundfont 覆盖优先；否则使用工程自带配置。
    let project_dir = input.parent();
    let mut sf_by_channel: BTreeMap<u8, Vec<PathBuf>> = BTreeMap::new();
    let mut sf_missing: Vec<Value> = Vec::new();
    let sf_source;
    if !opts.soundfonts.is_empty() {
        sf_source = "explicit_override";
        let mut resolved = Vec::new();
        for raw in &opts.soundfonts {
            match resolve_sf_path(raw, project_dir) {
                Some(p) => resolved.push(p),
                None => sf_missing.push(json!({
                    "kind": "soundfont",
                    "path": raw,
                    "reason": "explicit --soundfont 文件不存在",
                })),
            }
        }
        if sf_missing.is_empty() {
            for ch in &active_channels {
                sf_by_channel.insert(*ch, resolved.clone());
            }
        }
    } else if !loaded.sf.overrides.is_empty() {
        sf_source = "project_soundfont_overrides";
        for ch in &active_channels {
            let entry = loaded.sf.overrides.iter().find(|o| o.channel == *ch);
            let Some(entry) = entry else {
                sf_missing.push(json!({
                    "kind": "soundfont",
                    "channel": ch,
                    "reason": "工程未配置该通道的音色库，且未传 --soundfont",
                }));
                continue;
            };
            let mut resolved = Vec::new();
            for e in entry
                .entries
                .iter()
                .filter(|e| e.enabled && !e.path.trim().is_empty())
            {
                match resolve_sf_path(&e.path, project_dir) {
                    Some(p) => resolved.push(p),
                    None => sf_missing.push(json!({
                        "kind": "soundfont",
                        "channel": ch,
                        "path": e.path,
                        "name": e.name,
                        "reason": "工程配置的音色库文件不存在",
                    })),
                }
            }
            if resolved.is_empty()
                && !sf_missing
                    .iter()
                    .any(|m| m.get("channel").and_then(Value::as_u64) == Some(u64::from(*ch)))
            {
                sf_missing.push(json!({
                    "kind": "soundfont",
                    "channel": ch,
                    "reason": "工程配置中没有启用且非空的音色库条目",
                }));
            }
            if !resolved.is_empty() {
                sf_by_channel.insert(*ch, resolved);
            }
        }
    } else {
        sf_source = "none";
        for ch in &active_channels {
            sf_missing.push(json!({
                "kind": "soundfont",
                "channel": ch,
                "reason": "工程没有音色库配置，且未传 --soundfont",
            }));
        }
    }
    let skipped_resources = collect_render_resources(model, loaded.mixer.as_ref(), &built);
    if !opts.approx && !skipped_resources.is_empty() {
        let mut resources = skipped_resources.clone();
        resources.extend(sf_missing.iter().cloned());
        return Err(CliError::missing_resource(
            "工程依赖无头渲染未支持的插件/效果器/混音链、自动化或音频轨；不会静默跳过。请用桌面版渲染，或显式传 --approx 快速近似",
            Value::Array(resources),
        ));
    }
    if !sf_missing.is_empty() && !active_channels.is_empty() {
        return Err(CliError::missing_resource(
            "缺少渲染所需音色库资源；不会静默替换为其他音源",
            Value::Array(sf_missing),
        ));
    }
    if is_cancelled() {
        return Err(cancel_error());
    }

    // 构建并启动 CpuSynth（纯 CPU，无窗口/无音频设备）。
    let sf_load_start = std::time::Instant::now();
    let mut synth = CpuSynth::new(opts.sample_rate);
    synth.set_interpolation(opts.interpolation.code());
    synth.set_max_voices(opts.max_voices);
    synth.set_key_voice_limit(opts.key_voice_limit);
    for ch in 0..256u16 {
        let params = model.synth_params_at(ch as usize);
        if !params.is_default() {
            synth.set_synth_params(u32::from(ch), params);
        }
    }
    // 相同 paths 的通道一次加载（共享 key map 解析）
    let mut grouped: BTreeMap<Vec<PathBuf>, Vec<u32>> = BTreeMap::new();
    for (ch, paths) in &sf_by_channel {
        grouped
            .entry(paths.clone())
            .or_default()
            .push(u32::from(*ch));
    }
    for (paths, channels) in &grouped {
        if let Err(e) = synth.load_dense_soundfonts_many(channels, paths) {
            return Err(CliError::render(format!(
                "加载音色库失败（通道 {:?}，文件 {:?}）: {e}",
                channels, paths
            )));
        }
    }
    let sf_load_ms = sf_load_start.elapsed().as_secs_f64() * 1000.0;
    if is_cancelled() {
        return Err(cancel_error());
    }
    let synth_events: Vec<SynthEvent> = built
        .events
        .iter()
        .filter(|ev| {
            !matches!(
                ev,
                SynthEvent::Control { event: ControlEvent::Raw(cc, _), .. } if matches!(cc, 7 | 10 | 11)
            )
        })
        .cloned()
        .collect();
    synth.load_events(synth_events);

    // 渲染到临时 WAV；全曲预滚（从 tick 0 开始），丢弃 from 之前的帧。
    let from_sample = tick_to_sample(from_tick, model, opts.sample_rate);
    let to_sample = tick_to_sample(to_tick, model, opts.sample_rate);
    let tail_frames = (u128::from(opts.tail_ms) * u128::from(opts.sample_rate) / 1000) as u64;
    let capture_end = to_sample.saturating_add(tail_frames);
    let expected_frames = capture_end.saturating_sub(from_sample);
    if capture_end <= from_sample {
        return Err(CliError::argument_with(
            "渲染区间换算后没有输出帧",
            json!({
                "kind": "invalid_range",
                "from_tick": from_tick,
                "to_tick": to_tick,
                "from_sample": from_sample,
                "to_sample": to_sample,
            }),
        ));
    }
    let (bit_name, bits, format) = opts.bit_depth.spec_value();
    let spec = WavSpec {
        channels: 2,
        sample_rate: opts.sample_rate,
        bits_per_sample: bits,
        sample_format: format,
    };
    if is_cancelled() {
        return Err(cancel_error());
    }
    let buffer_count = usize::from(built.max_note_channel) + 1;
    let mut buffers: Vec<yinhe_mixer::ChannelBuffers> = (0..buffer_count.max(1))
        .map(|_| yinhe_mixer::ChannelBuffers {
            left: vec![0.0; BLOCK_FRAMES],
            right: vec![0.0; BLOCK_FRAMES],
        })
        .collect();
    let stats_before = synth.voice_stats();
    let render_start = std::time::Instant::now();
    let gain_linear = 10f64.powf(opts.gain_db / 20.0);
    let raw_tmp = raw_temp_beside(tmp);
    const CANCELLED_SENTINEL: &str = "__YINHE_RENDER_CANCELLED__";
    let is_float = matches!(opts.bit_depth, BitDepth::Bit32Float);
    let clipping_applied = !is_float;

    struct RenderStats {
        frames_written: u64,
        gain_applied_peak: f32,
        pre_clip_peak: f32,
        post_clip_peak: f32,
        output_sum_sq: f64,
        clipped_samples: u64,
        full_scale_samples: u64,
        normalization_gain: f64,
    }

    let mut stats = RenderStats {
        frames_written: 0,
        gain_applied_peak: 0.0,
        pre_clip_peak: 0.0,
        post_clip_peak: 0.0,
        output_sum_sq: 0.0,
        clipped_samples: 0,
        full_scale_samples: 0,
        normalization_gain: 1.0,
    };
    let mut cc_stage = ChannelCcStage::new(&built.events, buffer_count, opts.sample_rate);

    if !opts.normalize {
        let mut writer = match WavWriter::create(tmp, spec) {
            Ok(w) => w,
            Err(e) => {
                let _ = std::fs::remove_file(tmp);
                return Err(CliError::render(format!(
                    "无法创建临时 WAV {}: {e}",
                    tmp.display()
                )));
            }
        };
        let render_result = render_capture(
            &mut synth,
            &mut buffers,
            &mut cc_stage,
            capture_end,
            from_sample,
            &is_cancelled,
            gain_linear,
            |l, r| {
                let pre_peak = l.abs().max(r.abs());
                stats.gain_applied_peak = stats.gain_applied_peak.max(pre_peak);
                stats.pre_clip_peak = stats.pre_clip_peak.max(pre_peak);
                if l.abs() > 1.0 {
                    stats.clipped_samples += 1;
                }
                if r.abs() > 1.0 {
                    stats.clipped_samples += 1;
                }
                let out_l = if is_float { l } else { l.clamp(-1.0, 1.0) };
                let out_r = if is_float { r } else { r.clamp(-1.0, 1.0) };
                if out_l.abs() >= 1.0 {
                    stats.full_scale_samples += 1;
                }
                if out_r.abs() >= 1.0 {
                    stats.full_scale_samples += 1;
                }
                stats.post_clip_peak = stats.post_clip_peak.max(out_l.abs()).max(out_r.abs());
                stats.output_sum_sq +=
                    f64::from(out_l) * f64::from(out_l) + f64::from(out_r) * f64::from(out_r);
                write_stereo_sample(&mut writer, opts.bit_depth, out_l, out_r)
            },
        );
        match render_result {
            Ok(frames) => stats.frames_written = frames,
            Err(e) => {
                drop(writer);
                let _ = std::fs::remove_file(tmp);
                if e == CANCELLED_SENTINEL {
                    return Err(cancel_error());
                }
                return Err(CliError::render(format!("渲染/写 WAV 失败: {e}")));
            }
        }
        if is_cancelled() {
            drop(writer);
            let _ = std::fs::remove_file(tmp);
            return Err(cancel_error());
        }
        if let Err(e) = writer.finalize() {
            let _ = std::fs::remove_file(tmp);
            return Err(CliError::render(format!("完成 WAV 失败: {e}")));
        }
    } else {
        // 归一化：第一遍写 f32 原始样本并测峰值，第二遍按峰值缩放写最终 WAV。
        let mut raw = match std::fs::File::create(&raw_tmp) {
            Ok(f) => BufWriter::new(f),
            Err(e) => {
                let _ = std::fs::remove_file(&raw_tmp);
                return Err(CliError::render(format!("无法创建归一化临时文件: {e}")));
            }
        };
        let mut pre_normalize_peak: f32 = 0.0;
        let render_result = render_capture(
            &mut synth,
            &mut buffers,
            &mut cc_stage,
            capture_end,
            from_sample,
            &is_cancelled,
            gain_linear,
            |l, r| {
                pre_normalize_peak = pre_normalize_peak.max(l.abs()).max(r.abs());
                raw.write_all(&l.to_le_bytes()).map_err(|e| e.to_string())?;
                raw.write_all(&r.to_le_bytes()).map_err(|e| e.to_string())?;
                Ok(())
            },
        );
        if let Err(e) = render_result {
            drop(raw);
            let _ = std::fs::remove_file(&raw_tmp);
            let _ = std::fs::remove_file(tmp);
            if e == CANCELLED_SENTINEL {
                return Err(cancel_error());
            }
            return Err(CliError::render(format!("渲染/写临时样本失败: {e}")));
        }
        if let Err(e) = raw.flush() {
            let _ = std::fs::remove_file(&raw_tmp);
            return Err(CliError::render(format!("刷新临时样本失败: {e}")));
        }
        drop(raw);
        stats.gain_applied_peak = pre_normalize_peak;
        let norm_gain = if pre_normalize_peak > 0.0 {
            (1.0 - 1e-6) / f64::from(pre_normalize_peak)
        } else {
            1.0
        };
        stats.normalization_gain = norm_gain;
        let mut reader = match std::fs::File::open(&raw_tmp) {
            Ok(f) => BufReader::new(f),
            Err(e) => {
                let _ = std::fs::remove_file(&raw_tmp);
                return Err(CliError::render(format!("打开归一化临时文件失败: {e}")));
            }
        };
        let mut writer = match WavWriter::create(tmp, spec) {
            Ok(w) => w,
            Err(e) => {
                let _ = std::fs::remove_file(&raw_tmp);
                let _ = std::fs::remove_file(tmp);
                return Err(CliError::render(format!(
                    "无法创建临时 WAV {}: {e}",
                    tmp.display()
                )));
            }
        };
        let mut bytes = [0u8; 8 * 4096];
        let mut carry = Vec::new();
        let mut pass_result: Result<(), String> = Ok(());
        loop {
            if is_cancelled() {
                pass_result = Err(CANCELLED_SENTINEL.to_string());
                break;
            }
            match reader.read(&mut bytes) {
                Ok(0) => break,
                Ok(n) => {
                    let mut data = std::mem::take(&mut carry);
                    data.extend_from_slice(&bytes[..n]);
                    let usable = data.len() / 8 * 8;
                    for frame in data[..usable].as_chunks::<8>().0 {
                        let l0 = f32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]);
                        let r0 = f32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]);
                        let l = (f64::from(l0) * norm_gain) as f32;
                        let r = (f64::from(r0) * norm_gain) as f32;
                        let pre_peak = l.abs().max(r.abs());
                        stats.pre_clip_peak = stats.pre_clip_peak.max(pre_peak);
                        if l.abs() > 1.0 {
                            stats.clipped_samples += 1;
                        }
                        if r.abs() > 1.0 {
                            stats.clipped_samples += 1;
                        }
                        let out_l = if is_float { l } else { l.clamp(-1.0, 1.0) };
                        let out_r = if is_float { r } else { r.clamp(-1.0, 1.0) };
                        if out_l.abs() >= 1.0 {
                            stats.full_scale_samples += 1;
                        }
                        if out_r.abs() >= 1.0 {
                            stats.full_scale_samples += 1;
                        }
                        stats.post_clip_peak =
                            stats.post_clip_peak.max(out_l.abs()).max(out_r.abs());
                        stats.output_sum_sq += f64::from(out_l) * f64::from(out_l)
                            + f64::from(out_r) * f64::from(out_r);
                        if let Err(e) =
                            write_stereo_sample(&mut writer, opts.bit_depth, out_l, out_r)
                        {
                            pass_result = Err(e);
                            break;
                        }
                        stats.frames_written += 1;
                    }
                    if pass_result.is_err() {
                        break;
                    }
                    carry = data[usable..].to_vec();
                }
                Err(e) => {
                    pass_result = Err(e.to_string());
                    break;
                }
            }
        }
        let _ = std::fs::remove_file(&raw_tmp);
        if let Err(e) = pass_result {
            drop(writer);
            let _ = std::fs::remove_file(tmp);
            if e == CANCELLED_SENTINEL {
                return Err(cancel_error());
            }
            return Err(CliError::render(format!("归一化写 WAV 失败: {e}")));
        }
        if is_cancelled() {
            drop(writer);
            let _ = std::fs::remove_file(tmp);
            return Err(cancel_error());
        }
        if let Err(e) = writer.finalize() {
            let _ = std::fs::remove_file(tmp);
            return Err(CliError::render(format!("完成 WAV 失败: {e}")));
        }
    }
    if is_cancelled() {
        let _ = std::fs::remove_file(tmp);
        return Err(cancel_error());
    }
    if let Err(e) = std::fs::rename(tmp, &opts.output) {
        let _ = std::fs::remove_file(tmp);
        return Err(CliError::render(format!("发布 WAV 输出失败: {e}")));
    }
    let frames_written = stats.frames_written;
    let peak_abs = stats.post_clip_peak;
    let sum_sq = stats.output_sum_sq;
    let render_ms = render_start.elapsed().as_secs_f64() * 1000.0;
    let stats_after = synth.voice_stats();
    let output_bytes = std::fs::metadata(&opts.output)
        .map(|m| m.len())
        .unwrap_or(0);
    let rms = if frames_written > 0 {
        (sum_sq / (frames_written as f64 * 2.0)).sqrt()
    } else {
        0.0
    };
    let sf_report: Vec<Value> = sf_by_channel
        .iter()
        .map(|(ch, paths)| {
            json!({
                "channel": ch,
                "paths": paths.iter().map(|p| json!({
                    "path": p.display().to_string(),
                    "format": soundfont_kind(p),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let mut warnings = loaded.warnings.clone();
    if built.notes_considered > 0 && built.notes_rendered == 0 {
        warnings.push(format!(
            "没有可渲染音符：全部 {} 个候选音符被力度阈值 {}/静音轨/0 BPM 剪切过滤",
            built.notes_considered, opts.ignore_velocity
        ));
    }
    if opts.approx && !skipped_resources.is_empty() {
        warnings.push(format!(
            "--approx 快速近似模式显式启用了跳过：{} 项插件/混音链/音频/自动化资源未参与离线渲染",
            skipped_resources.len()
        ));
    }
    if opts.approx && built.skipped_unsupported_lane_events > 0 {
        warnings.push(format!(
            "--approx 跳过 {} 条混音/插件参数自动化事件（仅内置音源 MIDI 自动化）",
            built.skipped_unsupported_lane_events
        ));
    }
    let audio_clips: usize = model.tracks.iter().map(|t| t.audio_clips.len()).sum();
    let audio_sources = model.audio_sources.len();
    if opts.approx && (audio_clips > 0 || audio_sources > 0) {
        warnings.push(format!(
            "--approx 跳过音频轨：工程含 {audio_sources} 个音频素材 / {audio_clips} 个音频片段，只渲染内置音源 MIDI 轨"
        ));
    }
    let approximation = json!({
        "enabled": opts.approx,
        "mode": if opts.approx { "fast_approx_explicit" } else { "strict" },
        "skipped_resources": if opts.approx { json!(skipped_resources) } else { json!([]) },
        "strict_default": "默认严格模式遇到插件/insert/发送链/混音参数/音频轨/插件自动化会返回 missing_resource，不静默跳过",
        "note": if opts.approx { "--approx 显式请求快速近似，报告列出所有被跳过的具体资源" } else { "严格模式未跳过任何插件/混音链资源" },
    });
    Ok(json!({
        "output": {
            "path": opts.output.display().to_string(),
            "format": "wav",
            "bytes": output_bytes,
            "container": "RIFF/WAVE PCM",
        },
        "input": loaded.load_json(),
        "range": {
            "from_tick": from_tick,
            "to_tick": to_tick,
            "interval": "[from, to)",
            "from_seconds": util::tick_seconds(model, from_tick),
            "to_seconds": util::tick_seconds(model, to_tick),
            "from_sample": from_sample,
            "to_sample": to_sample,
            "preroll": {
                "mode": "render_from_tick_0_discard_before_from",
                "preroll_frames": from_sample,
                "correctness": "从曲首预滚：包含片段起点前持续音、踏板、CC、弯音、Program Change、自动化历史与内置 CpuSynth/SFZ 效果器历史；首版丢弃前段",
                "unsupported_history_policy": "插件乐器/insert/发送链历史不会静默忽略：默认 strict 报 missing_resource，显式 --approx 时才跳过并在 approximation.skipped_resources 列出",
            },
            "tail_ms": opts.tail_ms,
            "tail_frames": tail_frames,
        },
        "audio": {
            "engine": "yinhe-cpu-cpusynth",
            "engine_backend": "CpuSynth",
            "renders_without_window": true,
            "requires_audio_output_device": false,
            "sample_rate": opts.sample_rate,
            "channels": 2,
            "bit_depth": bit_name,
            "bits_per_sample": bits,
            "frames": frames_written,
            "expected_frames": expected_frames,
            "duration_seconds": frames_written as f64 / f64::from(opts.sample_rate),
            "peak_abs": peak_abs,
            "output_peak_abs": peak_abs,
            "post_clip_peak_abs": stats.post_clip_peak,
            "pre_clip_peak_abs": stats.pre_clip_peak,
            "pre_clip_peak_dbfs": if stats.pre_clip_peak > 0.0 { Some(20.0 * f64::from(stats.pre_clip_peak).log10()) } else { None },
            "gain_applied_peak_abs": stats.gain_applied_peak,
            "gain_db": opts.gain_db,
            "gain_linear": gain_linear,
            "normalized": opts.normalize,
            "normalization_gain_linear": stats.normalization_gain,
            "normalization_gain_db": if opts.normalize && stats.normalization_gain > 0.0 { 20.0 * stats.normalization_gain.log10() } else { 0.0 },
            "normalization_target_peak": if opts.normalize { json!(1.0 - 1e-6) } else { Value::Null },
            "clipping_applied": clipping_applied,
            "clipped_samples": stats.clipped_samples,
            "full_scale_samples": stats.full_scale_samples,
            "total_samples": frames_written.saturating_mul(2),
            "clipped_sample_ratio": if frames_written > 0 { stats.clipped_samples as f64 / (frames_written as f64 * 2.0) } else { 0.0 },
            "rms": rms,
            "rms_dbfs": if rms > 0.0 { Some(20.0 * rms.log10()) } else { None },
        },
        "soundfonts": {
            "source": sf_source,
            "explicit_override": !opts.soundfonts.is_empty(),
            "loaded": sf_report,
            "missing": [],
        },
        "settings": {
            "max_voices": opts.max_voices,
            "key_voice_limit": opts.key_voice_limit,
            "ignore_velocity": opts.ignore_velocity,
            "automation_density": opts.automation_density,
            "interpolation": format!("{:?}", opts.interpolation).to_lowercase(),
            "respect_mute": !opts.include_muted,
            "include_muted": opts.include_muted,
            "midi_only_automation": true,
            "plugins_loaded": false,
            "approx": opts.approx,
            "gain_db": opts.gain_db,
            "normalize": opts.normalize,
        },
        "controls": {
            "timeout_ms": opts.timeout_ms,
            "cancel_file": opts.cancel_file.as_ref().map(|p| p.display().to_string()),
            "cancelled": false,
            "timeout_policy": "超时后取消标志置位、清理临时 WAV/未发布输出并返回 render_error(kind=timeout)",
            "cancel_policy": "cancel_file 出现或会话取消请求置位后返回 render_error(kind=cancelled)，不发布半成品",
        },
        "approximation": approximation,
        "events": {
            "note_events": built.note_events,
            "control_events": built.control_events,
            "notes_considered": built.notes_considered,
            "notes_rendered": built.notes_rendered,
        },
        "dropped_voices": {
            "key_voice_limit_kills": stats_after.evicted_per_key.saturating_sub(stats_before.evicted_per_key),
            "key_voice_limit_kills_previous_global_counter": stats_before.evicted_per_key,
            "evicted_per_key": stats_after.evicted_per_key.saturating_sub(stats_before.evicted_per_key),
            "evicted_global": stats_after.evicted_global.saturating_sub(stats_before.evicted_global),
            "rejected_onsets": stats_after.rejected_onsets.saturating_sub(stats_before.rejected_onsets),
            "peak_voices": synth.peak_voices(),
            "max_voices": opts.max_voices,
            "key_voice_limit": opts.key_voice_limit,
            "note": "peak_voices/evicted_per_key/evicted_global/rejected_onsets 来自 CpuSynth 统计快照",
        },
        "unsupported_content": {
            "audio_sources": audio_sources,
            "audio_clips": audio_clips,
            "audio_tracks": model.tracks.iter().filter(|t| t.kind == yinhe_core::TrackKind::Audio).map(|t| json!({"uuid": t.uuid, "name": t.name})).collect::<Vec<_>>(),
            "unsupported_automation_events": built.skipped_unsupported_lane_events,
            "sysex_events": built.sysex_events,
            "unsupported_automation_targets": built.unsupported_lane_targets,
            "plugins": "CLI 离线渲染只加载内置 CpuSynth；CLAP/VST3 插件默认严格模式报 missing_resource，--approx 才显式跳过并列出",
            "mixer_effects": "混音台非默认推子/发送链/insert/自动化默认严格模式报 missing_resource，--approx 才显式跳过并列出",
        },
        "timing": {
            "load_ms": load_ms,
            "soundfont_load_ms": sf_load_ms,
            "render_ms": render_ms,
        },
        "warnings": warnings,
    }))
}

#[cfg(test)]
mod sysex_event_tests {
    use super::*;
    use yinhe_core::{ProjectMeta, SysexEvent, TrackData, YinModel};

    #[test]
    fn cli_build_events_expands_sysex_rhythm_and_bank_and_respects_mute() {
        let mut track = TrackData::new(0, 10); // CH11 (global 10)
        track.automation_lanes = Vec::new();
        let mut model = YinModel {
            tracks: vec![std::sync::Arc::new(track)],
            meta: ProjectMeta {
                ppq: 480,
                default_bpm: 120.0,
                ..ProjectMeta::default()
            },
            ..Default::default()
        };
        model.load_track_notes(vec![vec![yinhe_core::NoteEvent {
            start_tick: 960,
            end_tick: 1920,
            key: 36,
            velocity: 100,
            id: 0,
        }]]);
        // 构造 Roland GS DT1 帧的辅助
        let dt1 = |addr: [u8; 3], value: u8| -> Vec<u8> {
            let sum: u32 = addr.iter().map(|&b| u32::from(b)).sum::<u32>() + u32::from(value);
            let chk = (0x80u32.wrapping_sub(sum & 0x7F)) & 0x7F;
            vec![
                0x41, 0x10, 0x42, 0x12, addr[0], addr[1], addr[2], value, chk as u8, 0xF7,
            ]
        };
        model.sysex_events = vec![
            // tick 10: CH11 (x=A) Map 2 -> PercussionMode(true) on global channel 10
            SysexEvent {
                tick: 10,
                track: 0,
                status: 0xF0,
                data: dt1([0x40, 0x1A, 0x15], 2),
                id: 0,
            },
            // tick 20: CH11 Part Bank MSB=8 -> CC0=8
            SysexEvent {
                tick: 20,
                track: 0,
                status: 0xF0,
                data: dt1([0x40, 0x1A, 0x00], 8),
                id: 0,
            },
            // tick 30: CH11 Part Program=16 -> ProgramChange(16)
            SysexEvent {
                tick: 30,
                track: 0,
                status: 0xF0,
                data: dt1([0x40, 0x1A, 0x02], 16),
                id: 0,
            },
        ];
        model.rebuild();

        let built = build_events(&model, &[true], 48_000, 4800, 1, 1);
        assert_eq!(built.sysex_events, 3);
        let perc_idx = built.events.iter().position(|ev| {
            matches!(
                ev,
                SynthEvent::Control {
                    channel: 10,
                    event: ControlEvent::PercussionMode(true),
                    ..
                }
            )
        });
        let cc0_idx = built.events.iter().position(|ev| {
            matches!(ev, SynthEvent::Control { channel: 10, event: ControlEvent::Raw(0, v), sample } if (*v - 8.0).abs() < 1e-3 && *sample > 0)
        });
        let pc_idx = built.events.iter().position(|ev| {
            matches!(ev, SynthEvent::Control { channel: 10, event: ControlEvent::ProgramChange(16), sample } if *sample > 0)
        });
        assert!(
            perc_idx.is_some() && cc0_idx.is_some() && pc_idx.is_some(),
            "SysEx 效果必须进入 CLI 音源事件流"
        );
        assert!(
            perc_idx < cc0_idx && cc0_idx < pc_idx,
            "效果顺序必须按 tick 先后排列"
        );

        // 轨道被 mute 时，该轨 SysEx 不得产生任何效果事件（初始 CH10 鼓声明不受影响的通道 10 保持无 PercussionMode）
        let muted = build_events(&model, &[false], 48_000, 4800, 1, 1);
        assert_eq!(muted.sysex_events, 3, "计数仍记录工程里的 SysEx 总数");
        assert!(
            !muted.events.iter().any(|ev| matches!(
                ev,
                SynthEvent::Control {
                    channel: 10,
                    event: ControlEvent::PercussionMode(true),
                    ..
                }
            )),
            "mute 轨的 SysEx Rhythm Part 不得生效"
        );
    }

    #[test]
    fn cli_build_events_keeps_same_tick_sysex_and_cc_source_track_order() {
        use yinhe_types::{AutomationEvent, AutomationLane, AutomationTarget, SegmentShape};
        let make_model = |setup_first: bool| {
            let mut setup = TrackData::new(0, 0);
            setup.name = "Setup".into();
            let mut lead = TrackData::new(0, 0);
            lead.name = "Lead".into();
            lead.automation_lanes = vec![AutomationLane {
                target: AutomationTarget::CC { controller: 74 },
                track: 0,
                events: vec![AutomationEvent {
                    id: 0,
                    tick: 0,
                    value: 80.0 / 127.0,
                    shape: SegmentShape::Step,
                }],
            }];
            let (tracks, setup_idx) = if setup_first {
                (vec![setup, lead], 0u16)
            } else {
                (vec![lead, setup], 1u16)
            };
            let mut model = YinModel {
                tracks: tracks.into_iter().map(std::sync::Arc::new).collect(),
                meta: ProjectMeta {
                    ppq: 480,
                    default_bpm: 120.0,
                    ..ProjectMeta::default()
                },
                ..Default::default()
            };
            model.sysex_events = vec![SysexEvent {
                tick: 0,
                track: setup_idx,
                status: 0xF0,
                data: vec![0x7E, 0x7F, 0x09, 0x01, 0xF7],
                id: 0,
            }];
            model.ensure_sysex_ids();
            model.rebuild();
            model
        };
        for setup_first in [true, false] {
            let model = make_model(setup_first);
            let built = build_events(&model, &[true, true], 48_000, 4800, 1, 1);
            let idx = |pred: &dyn Fn(&SynthEvent) -> bool| built.events.iter().position(pred);
            let reset = idx(&|e| {
                matches!(
                    e,
                    SynthEvent::Control {
                        channel: 0,
                        event: ControlEvent::Raw(121, _),
                        ..
                    }
                )
            })
            .expect("reset effect");
            let cc74 = idx(&|e| {
                matches!(
                    e,
                    SynthEvent::Control {
                        event: ControlEvent::Raw(74, v),
                        ..
                    } if (v - 80.0).abs() < 1e-3
                )
            })
            .expect("cc74");
            if setup_first {
                assert!(
                    reset < cc74,
                    "Setup SysEx 应先于 CC74: reset={reset} cc74={cc74}"
                );
            } else {
                assert!(
                    cc74 < reset,
                    "CC74 应先于 Setup SysEx: cc74={cc74} reset={reset}"
                );
            }
        }
    }

    #[test]
    fn cli_ignores_f7_escape_and_bad_checksum_sysex() {
        let mut track = TrackData::new(0, 10);
        track.automation_lanes = Vec::new();
        let mut model = YinModel {
            tracks: vec![std::sync::Arc::new(track)],
            meta: ProjectMeta {
                ppq: 480,
                default_bpm: 120.0,
                ..ProjectMeta::default()
            },
            ..Default::default()
        };
        model.load_track_notes(vec![vec![yinhe_core::NoteEvent {
            start_tick: 0,
            end_tick: 480,
            key: 60,
            velocity: 100,
            id: 0,
        }]]);
        model.sysex_events = vec![
            // F7 Escape 载荷伪装 XG System On（若误解释会触发 ResetControllers）。
            SysexEvent {
                tick: 0,
                track: 0,
                status: 0xF7,
                data: vec![0x43, 0x10, 0x4C, 0x00, 0x00, 0x7F, 0x00, 0xF7],
                id: 0,
            },
            // 校验和错误的 GS Rhythm Part 不得生效。
            SysexEvent {
                tick: 0,
                track: 0,
                status: 0xF0,
                data: vec![0x41, 0x10, 0x42, 0x12, 0x40, 0x1A, 0x15, 0x02, 0x00, 0xF7],
                id: 0,
            },
        ];
        model.rebuild();
        let built = build_events(&model, &[true], 48_000, 4800, 1, 1);
        assert_eq!(built.sysex_events, 2);
        assert!(!built.events.iter().any(|ev| matches!(
            ev,
            SynthEvent::Control {
                channel: 10,
                event: ControlEvent::PercussionMode(true)
                    | ControlEvent::Raw(121, _)
                    | ControlEvent::ProgramChange(_),
                ..
            }
        )));
    }
}

#[cfg(test)]
mod pc_order_events_tests {
    use super::*;

    fn vlq(mut v: u32) -> Vec<u8> {
        let mut out = vec![(v & 0x7F) as u8];
        v >>= 7;
        while v > 0 {
            out.push(((v & 0x7F) | 0x80) as u8);
            v >>= 7;
        }
        out.reverse();
        out
    }

    fn smf(events: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let mut body = Vec::new();
        let mut last = 0u32;
        for (tick, bytes) in events {
            body.extend(vlq(*tick - last));
            last = *tick;
            body.extend_from_slice(bytes);
        }
        body.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
        let mut out = b"MThd".to_vec();
        out.extend(6u32.to_be_bytes());
        out.extend(1u16.to_be_bytes());
        out.extend(1u16.to_be_bytes());
        out.extend(480u16.to_be_bytes());
        out.extend(b"MTrk");
        out.extend((body.len() as u32).to_be_bytes());
        out.extend(body);
        out
    }

    fn event_tags(built: &BuiltEvents) -> Vec<String> {
        built
            .events
            .iter()
            .filter_map(|ev| match ev {
                SynthEvent::Control {
                    event: ControlEvent::Raw(cc, v),
                    ..
                } => Some(format!("cc{cc}={}", v.round() as u8)),
                SynthEvent::Control {
                    event: ControlEvent::ProgramChange(p),
                    ..
                } => Some(format!("pc{p}")),
                SynthEvent::NoteOn { key, .. } => Some(format!("note{key}")),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn cli_build_events_preserves_sparse_same_tick_order() {
        let midi = smf(&[
            (0, vec![0xB0, 32, 3]),
            (0, vec![0xB0, 0, 8]),
            (0, vec![0xC0, 5]),
            (40, vec![0x90, 60, 100]),
            (80, vec![0x80, 60, 0]),
        ]);
        let model = yinhe_midi::parse_bytes(&midi).expect("parse");
        let built = build_events(&model, &[true, true], 48_000, 4800, 1, 1);
        let tags = event_tags(&built);
        let p32 = tags.iter().position(|t| t == "cc32=3").unwrap();
        let p0 = tags.iter().position(|t| t == "cc0=8").unwrap();
        let ppc = tags.iter().position(|t| t == "pc5").unwrap();
        assert!(p32 < p0 && p0 < ppc, "反序 Bank 顺序丢失：{tags:?}");

        let midi = smf(&[
            (0, vec![0xC0, 1]),
            (0, vec![0x90, 60, 100]),
            (0, vec![0xC0, 2]),
            (120, vec![0x80, 60, 0]),
        ]);
        let model = yinhe_midi::parse_bytes(&midi).expect("parse");
        let built = build_events(&model, &[true, true], 48_000, 4800, 1, 1);
        let tags = event_tags(&built);
        let pc1 = tags.iter().position(|t| t == "pc1").unwrap();
        let note = tags.iter().position(|t| t == "note60").unwrap();
        let pc2 = tags.iter().position(|t| t == "pc2").unwrap();
        assert!(pc1 < note && note < pc2, "PC/Note 交错顺序丢失：{tags:?}");

        // 降序音高不能因按 key 排序而对调 PC 归属。
        let midi = smf(&[
            (0, vec![0xC0, 0]),
            (0, vec![0x90, 72, 100]),
            (0, vec![0xC0, 40]),
            (0, vec![0x90, 60, 80]),
            (120, vec![0x80, 72, 0]),
            (140, vec![0x80, 60, 0]),
        ]);
        let model = yinhe_midi::parse_bytes(&midi).expect("parse");
        let built = build_events(&model, &[true, true], 48_000, 4800, 1, 1);
        let tags = event_tags(&built);
        let pc0 = tags.iter().position(|t| t == "pc0").unwrap();
        let n72 = tags.iter().position(|t| t == "note72").unwrap();
        let pc40 = tags.iter().position(|t| t == "pc40").unwrap();
        let n60 = tags.iter().position(|t| t == "note60").unwrap();
        assert!(
            pc0 < n72 && n72 < pc40 && pc40 < n60,
            "降序音符归属顺序错误：{tags:?}"
        );
    }
}

#[cfg(test)]
mod tick_causality_tests {
    use super::*;
    use std::sync::Arc;
    use yinhe_core::{ProjectMeta, SysexEvent, TrackData, YinModel};
    use yinhe_types::{AutomationEvent, AutomationLane, AutomationTarget, SegmentShape};

    fn ev(tick: u32, value: f32) -> AutomationEvent {
        AutomationEvent {
            id: 0,
            tick,
            value,
            shape: SegmentShape::Step,
        }
    }

    fn lane(cc: u8, tick: u32, value: f32) -> AutomationLane {
        AutomationLane {
            target: AutomationTarget::CC { controller: cc },
            track: 0,
            events: vec![ev(tick, value)],
        }
    }

    /// 高 PPQ：tick 5/6/7 落在同一 sample，tick 先后必须压过轨序/规范顺序。
    fn high_ppq_model(tracks: Vec<Arc<TrackData>>, sysex: Vec<SysexEvent>) -> YinModel {
        let per_track_notes: Vec<Vec<yinhe_core::NoteEvent>> =
            tracks.iter().map(|t| t.notes.clone()).collect();
        let mut model = YinModel {
            tracks,
            meta: ProjectMeta {
                ppq: 96_000,
                default_bpm: 120.0,
                ..ProjectMeta::default()
            },
            sysex_events: sysex,
            ..Default::default()
        };
        model.load_track_notes(per_track_notes);
        model.ensure_sysex_ids();
        model.rebuild();
        model
    }

    fn tags_on_channel(built: &BuiltEvents, ch: u8) -> Vec<String> {
        built
            .events
            .iter()
            .filter_map(|ev| match ev {
                SynthEvent::Control {
                    channel,
                    event: ControlEvent::Raw(cc, v),
                    ..
                } if *channel == ch => Some(format!("cc{cc}={}", v.round() as u8)),
                SynthEvent::Control {
                    channel,
                    event: ControlEvent::ProgramChange(p),
                    ..
                } if *channel == ch => Some(format!("pc{p}")),
                SynthEvent::NoteOn { channel, key, .. } if *channel == ch => {
                    Some(format!("note{key}"))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn cli_same_sample_cross_tick_cross_track_reset_cc_note_keeps_tick_order() {
        let make = |setup_first: bool| {
            let mut lead = TrackData::new(0, 0);
            lead.name = "Lead".into();
            lead.automation_lanes = vec![lane(74, 6, 80.0 / 127.0)];
            lead.notes.push(yinhe_core::NoteEvent {
                id: 0,
                start_tick: 7,
                end_tick: 4000,
                key: 60,
                velocity: 100,
            });
            let mut setup = TrackData::new(0, 0);
            setup.name = "Setup".into();
            let (tracks, setup_idx) = if setup_first {
                (vec![Arc::new(setup), Arc::new(lead)], 0u16)
            } else {
                (vec![Arc::new(lead), Arc::new(setup)], 1u16)
            };
            let sysex = vec![SysexEvent {
                tick: 5,
                track: setup_idx,
                status: 0xF0,
                data: vec![0x7E, 0x7F, 0x09, 0x01, 0xF7],
                id: 0,
            }];
            sequence_model(high_ppq_model(tracks, sysex))
        };
        for setup_first in [true, false] {
            let model = make(setup_first);
            let s5 = tick_to_sample(5, &model, 48_000);
            assert_eq!(s5, tick_to_sample(6, &model, 48_000));
            assert_eq!(s5, tick_to_sample(7, &model, 48_000));
            assert_eq!(s5, 1, "ppq=96000/120BPM 下 tick 5/6/7 同落 sample 1");
            let built = build_events(&model, &[true, true], 48_000, 4800, 1, 1);
            assert_eq!(
                tags_on_channel(&built, 0),
                vec!["cc121=0", "cc74=80", "note60"],
                "setup_first={setup_first}: tick5 Reset 必须早于 tick6 CC74 与 tick7 NoteOn"
            );
        }
    }

    #[test]
    fn cli_same_sample_cross_tick_same_track_keeps_tick_order() {
        let mut lead = TrackData::new(0, 0);
        lead.name = "Lead".into();
        lead.automation_lanes = vec![lane(121, 5, 0.0), lane(74, 6, 80.0 / 127.0)];
        lead.notes.push(yinhe_core::NoteEvent {
            id: 0,
            start_tick: 7,
            end_tick: 4000,
            key: 60,
            velocity: 100,
        });
        let mut model = high_ppq_model(vec![Arc::new(lead)], Vec::new());
        model.rebuild();
        let s5 = tick_to_sample(5, &model, 48_000);
        assert_eq!(s5, tick_to_sample(6, &model, 48_000));
        assert_eq!(s5, tick_to_sample(7, &model, 48_000));
        let built = build_events(&model, &[true], 48_000, 4800, 1, 1);
        assert_eq!(
            tags_on_channel(&built, 0),
            vec!["cc121=0", "cc74=80", "note60"],
            "同轨跨 tick 不得被 canonical 参数序重排"
        );
    }

    fn sequence_model(mut model: YinModel) -> YinModel {
        model.rebuild();
        model
    }
}

#[cfg(test)]
mod real_file_tick_tests {
    use super::*;

    #[test]
    #[ignore = "需要本地 Cyberhexad MIDI 文件"]
    fn cyberhexad_real_file_cli_tick0_setup_precedes_channel_controls() {
        let path = std::env::var("YINHE_TEST_CYBERHEXAD_MIDI")
            .unwrap_or_else(|_| "/Users/jieneng/Music/MIDIs/Cyberhexad.mid".into());
        let model = yinhe_midi::parse_path(&path)
            .unwrap_or_else(|e| panic!("缺少或无法解析 Cyberhexad 样本 {path}: {e}"));
        let mask = vec![true; model.tracks.len()];
        let built = build_events(&model, &mask, 48_000, 4800, 1, 1);
        for ch in [7u8, 10] {
            let pos = |pred: &dyn Fn(&SynthEvent) -> bool| {
                built
                    .events
                    .iter()
                    .position(|e| match e {
                        SynthEvent::Control { channel, .. } if *channel == ch => pred(e),
                        SynthEvent::NoteOn { channel, .. } if *channel == ch => pred(e),
                        _ => false,
                    })
                    .unwrap_or_else(|| panic!("ch{ch} 缺少目标事件"))
            };
            let reset = pos(&|e| {
                matches!(
                    e,
                    SynthEvent::Control {
                        event: ControlEvent::Raw(121, _),
                        ..
                    }
                )
            });
            let cc74 = pos(&|e| {
                matches!(
                    e,
                    SynthEvent::Control {
                        event: ControlEvent::Raw(74, v),
                        ..
                    } if (v - 80.0).abs() < 1e-3
                )
            });
            let note = pos(&|e| matches!(e, SynthEvent::NoteOn { .. }));
            let pc = pos(&|e| {
                matches!(
                    e,
                    SynthEvent::Control {
                        event: ControlEvent::ProgramChange(0),
                        ..
                    }
                )
            });
            assert!(
                reset < cc74 && cc74 < note,
                "ch{ch}: Setup Reset 必须先于源轨 11/15 的 CC74=80 与 NoteOn: reset={reset} cc74={cc74} note={note}"
            );
            assert!(
                reset < pc,
                "ch{ch}: Setup Reset 应先于同 tick 的 PC/CC 控制: reset={reset} pc={pc}"
            );
        }
    }
}
