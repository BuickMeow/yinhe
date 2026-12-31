use std::sync::Arc;

use yinhe_core::YinModel;
use yinhe_core::tick_order::OrderAux;
use yinhe_types::AutomationTarget;
use yinhe_types::automation::{MidiBinding, ParamDevice, SegmentShape, binding_max, builtin_param};

use super::*;

/// 过滤旁通/静音/后端不消费的事件后，按原始事件顺序返回下标。
///
/// 控制器、PB、PC、RPN/NRPN 必须保持顺序逐条生效（同 tick 多次写入后写
/// 覆盖前写），不做同 tick 取 max 或全局去重；被过滤的事件不输出，模型与
/// 导出数据保持原样。
pub(crate) fn ordered_reps<F>(events: &[SortedCC], mut keep: F) -> Vec<usize>
where
    F: FnMut(&SortedCC) -> bool,
{
    events
        .iter()
        .enumerate()
        .filter_map(|(i, cc)| keep(cc).then_some(i))
        .collect()
}

/// 同一音轨同 tick 的默认规范顺序键（与解析器 TickOrder canonical 对应）：
/// CC(按控制器号) → PitchBend → RPN → NRPN → PC；其余（插件参数等）随后。
/// 返回 (类别, 参数号, 事件内序)。
pub(crate) fn canonical_event_key(e: &SortedCC) -> (u8, u32, u8) {
    use yinhe_core::tick_order::{
        CANONICAL_CC, CANONICAL_NRPN, CANONICAL_PC, CANONICAL_PITCH_BEND, CANONICAL_PLUGIN_PARAM,
        CANONICAL_RPN,
    };
    if e.plugin_param.is_some() {
        return (CANONICAL_PLUGIN_PARAM, 0, 0);
    }
    // 组合 Yinhe PC 展开的 Bank MSB/LSB + Program 归为同一 PC 组（内部顺序由
    // 插入次序保持），不能按普通 CC 号排到独立 CC 之前。
    if e.lane == PC_LANE {
        return (CANONICAL_PC, 0, 0);
    }
    match e.event {
        AudioEvent::Cc { controller, .. } => (CANONICAL_CC, u32::from(controller), 0),
        AudioEvent::Channel(ChannelAudioEvent::Control(ControlEvent::Raw(cc, _))) => {
            (CANONICAL_CC, u32::from(cc), 0)
        }
        AudioEvent::Rpn { parameter, .. } => (CANONICAL_RPN, u32::from(parameter), 0),
        AudioEvent::Nrpn { parameter, .. } => (CANONICAL_NRPN, u32::from(parameter), 0),
        AudioEvent::ProgramChange(_) | AudioEvent::Channel(ChannelAudioEvent::ProgramChange(_)) => {
            (CANONICAL_PC, 0, 0)
        }
        AudioEvent::PitchBend(_)
        | AudioEvent::Channel(ChannelAudioEvent::Control(
            ControlEvent::PitchBendValue(_) | ControlEvent::PitchBend(_),
        )) => (CANONICAL_PITCH_BEND, 0, 0),
        _ => (CANONICAL_PLUGIN_PARAM, 0, 0),
    }
}

/// 播放/查询快照共用的排序键：先按 source track（通道默认伪轨 u16::MAX 最先），
/// 轨内同 tick 有稀疏秩序记录时按记录位置，否则按 canonical_event_key；
/// 相同键保持原事件流顺序（组合 PC 的 Bank MSB/LSB/Program 不被拆散）。
pub(crate) fn order_sort_key(e: &SortedCC) -> (u32, u32, u8, u32, u64, u8) {
    let track_key = if e.track == u16::MAX {
        0u32
    } else {
        u32::from(e.track) + 1
    };
    if e.order_rank > 0 {
        (e.tick, track_key, 0u8, e.order_rank, 0u64, 0u8)
    } else {
        let (kind, param, inner) = canonical_event_key(e);
        (
            e.tick,
            track_key,
            1u8,
            0u32,
            yinhe_core::tick_order::canonical_key(kind, param),
            inner,
        )
    }
}

/// Flatten automation lanes + program changes into sorted, deduped SortedCC events.
///
/// RPN/NRPN are kept as semantic events in the playback event stream; all
/// output backends expand them into standard MIDI CC sequences at the boundary.
///
/// `density`: Linear/Curve 段在播放时按多少 tick 间隔展开中间事件。1 = 每 tick 一个事件
/// （最平滑），值越大中间事件越少。Step 段不受影响（保持值到下一点）。
///
/// 所有 lane 的事件**全部展平**（AM M/S 旁通由 dispatch 时的动态掩码负责），
/// 旁通切换无需重建本事件流；消费端也不做同 tick 取 max 或去重。
///
/// Returns `Arc<Vec>` so the same events can be shared between the renderer and
/// the worker thread (for chase computation) without cloning.
#[cfg(test)]
pub(crate) fn flatten_automation_to_cc_events(
    model: &YinModel,
    density: u32,
) -> Arc<Vec<SortedCC>> {
    flatten_automation_to_cc_events_filtered(model, density, false)
}

/// `midi_only`：黑乐谱工作区只展平纯 MIDI target，跳过 `Param` / `Mixer*` /
/// `InsertParam`，避免旧工程里的 DAW lane 仍转成 CC 影响声音。
pub(crate) fn flatten_automation_to_cc_events_filtered(
    model: &YinModel,
    density: u32,
    midi_only: bool,
) -> Arc<Vec<SortedCC>> {
    let density = density.max(1);
    let mut cc_events = Vec::new();

    // 通道级默认乐器：先于所有 MIDI 事件下发（tick 0），任一 MIDI PC 覆盖它。
    // track 用 u16::MAX：通道级配置不被任何单轨的 skip_track 过滤。
    //
    // 鼓通道模式由 `AudioModel::percussion_declarations` 的 PercussionMode
    // 事件声明，这里只下发 bank + program；鼓通道不下发 bank
    // （鼓组不占真实 bank 号，随便发会被 xsynth 当成普通 bank 查不到音色）。
    for (ch, inst) in model.channel_instruments.iter().enumerate() {
        if let Some(inst) = inst {
            let is_drum = model.channel_drum_default(ch).unwrap_or(inst.is_drum);
            let pc = yinhe_types::PcEvent {
                tick: 0,
                program: inst.program,
                bank_msb: if is_drum { 0xFF } else { inst.bank_msb },
                bank_lsb: if is_drum { 0xFF } else { inst.bank_lsb },
            };
            push_program_change(&pc, ch as u32, u16::MAX, &mut cc_events);
        }
    }

    for (track_idx, track) in model.tracks.iter().enumerate() {
        let track_idx_u16 = track_idx as u16;
        let channel = track
            .midi_target_channel()
            .map(u32::from)
            .unwrap_or_else(|| u32::from(track.global_channel()));

        for (lane_idx, lane) in track.automation_lanes.iter().enumerate() {
            if midi_only && !lane.target.is_midi_native() {
                continue;
            }
            let lane_idx_u16 = lane_idx as u16;
            let n = lane.events.len();
            let mut prev_tick: Option<u32> = None;
            let mut tick_ordinal = 0u16;
            for (i, e) in lane.events.iter().enumerate() {
                let ordinal = if prev_tick == Some(e.tick) {
                    tick_ordinal = tick_ordinal.saturating_add(1);
                    tick_ordinal
                } else {
                    prev_tick = Some(e.tick);
                    tick_ordinal = 0;
                    0
                };
                let order_rank = lane_order_token(&lane.target, ordinal)
                    .map_or(0, |tok| track_order_rank(track, e.tick, tok));
                let before = cc_events.len();
                // tick 域：事件时刻直接存模型的 tick（u32），不再转 sample。
                emit_automation_event(
                    &lane.target,
                    e.value,
                    e.tick,
                    channel,
                    track_idx_u16,
                    lane_idx_u16,
                    &mut cc_events,
                );
                if order_rank > 0 && cc_events.len() > before {
                    cc_events[before].order_rank = order_rank;
                }

                // Linear/Curve 段：在当前事件与下一事件之间按 density 间隔展开中间事件
                if i + 1 < n {
                    let next = &lane.events[i + 1];
                    let tick1 = e.tick;
                    let tick2 = next.tick;
                    if tick2 > tick1 && !matches!(e.shape, SegmentShape::Step) {
                        let v1 = e.value;
                        let v2 = next.value;
                        let span = (tick2 - tick1) as f32;
                        let mut t = tick1.saturating_add(density);
                        while t < tick2 {
                            let frac = (t - tick1) as f32 / span;
                            let f = e.shape.interpolate(frac);
                            let v = v1 + (v2 - v1) * f;
                            emit_automation_event(
                                &lane.target,
                                v,
                                t,
                                channel,
                                track_idx_u16,
                                lane_idx_u16,
                                &mut cc_events,
                            );
                            t = t.saturating_add(density);
                        }
                    }
                }
            }
        }

        let mut prev_pc_tick: Option<u32> = None;
        let mut pc_ordinal = 0u16;
        for e in &track.program_change {
            let ordinal = if prev_pc_tick == Some(e.tick) {
                pc_ordinal = pc_ordinal.saturating_add(1);
                pc_ordinal
            } else {
                prev_pc_tick = Some(e.tick);
                pc_ordinal = 0;
                0
            };
            let order_rank = track_order_rank(track, e.tick, OrderAux::ProgramChange { ordinal });
            let before = cc_events.len();
            push_program_change(e, channel, track_idx_u16, &mut cc_events);
            if order_rank > 0 {
                for ev in &mut cc_events[before..] {
                    ev.order_rank = order_rank;
                }
            }
        }
    }

    // 排序：同 tick 同 channel 下，RPN/参数类事件必须排在 PitchBendValue 之前。
    // 原因：xsynth 收到 PitchBendValue 时会按当前 PBS 立即计算弯音并作用于已响 voice，
    // 若 PBS 尚未更新，PB 会用旧 PBS 算出错误音高。见 commit 3490e02。
    // 有稀疏秩序记录的事件按 (track, rank) 排；其余维持稳定 priority 顺序。
    // 不去重、不折叠：同 tick 同目标多次写入必须逐条按顺序生效。
    cc_events.sort_by_key(order_sort_key);
    Arc::new(cc_events)
}

/// 自动化目标 → 稀疏秩序身份（仅纯 MIDI lane 有）。
pub(crate) fn lane_order_token(target: &AutomationTarget, ordinal: u16) -> Option<OrderAux> {
    match target {
        AutomationTarget::CC { controller } => Some(OrderAux::Cc {
            controller: *controller,
            ordinal,
        }),
        AutomationTarget::PitchBend => Some(OrderAux::PitchBend { ordinal }),
        AutomationTarget::Rpn { parameter } => Some(OrderAux::Rpn {
            parameter: *parameter,
            ordinal,
        }),
        AutomationTarget::Nrpn { parameter } => Some(OrderAux::Nrpn {
            parameter: *parameter,
            ordinal,
        }),
        _ => None,
    }
}

/// 把该轨在该 tick 的稀疏记录 token 映射为 `SortedCC.order_rank`（1 起）。
pub(crate) fn track_order_rank(track: &yinhe_core::TrackData, tick: u32, token: OrderAux) -> u32 {
    if track.tick_orders.is_empty() {
        return 0;
    }
    let Some(order) = track.tick_order_at(tick) else {
        return 0;
    };
    order
        .aux
        .iter()
        .position(|a| a.event == token)
        .map_or(0, |i| i as u32 + 1)
}

/// Program Change 展开为 CC 事件序列（bank select + ProgramChange）。
/// 供 flatten（播放事件流）与查询式 chase 共用。
/// 事件标记 `lane = PC_LANE`（非 lane 事件，只受 skip_track 过滤）。
pub(crate) fn push_program_change(
    pc: &yinhe_types::PcEvent,
    channel: u32,
    track: u16,
    out: &mut Vec<SortedCC>,
) {
    let tick = pc.tick;
    if pc.bank_msb != 0xFF {
        out.push(SortedCC {
            tick,
            channel,
            track,
            lane: PC_LANE,
            plugin_param: None,
            order_rank: 0,
            event: AudioEvent::Cc {
                controller: 0,
                value: f32::from(pc.bank_msb),
            },
        });
    }
    if pc.bank_lsb != 0xFF {
        out.push(SortedCC {
            tick,
            channel,
            track,
            lane: PC_LANE,
            plugin_param: None,
            order_rank: 0,
            event: AudioEvent::Cc {
                controller: 32,
                value: f32::from(pc.bank_lsb),
            },
        });
    }
    out.push(SortedCC {
        tick,
        channel,
        track,
        lane: PC_LANE,
        plugin_param: None,
        event: AudioEvent::ProgramChange(pc.program),
        order_rank: 0,
    });
}

/// 将单个 automation 值转换成 XSynth 事件并推入 `out`。
/// 事件时刻为 tick（u32，与模型一致）。
/// `lane`：源自动化 lane 索引（轨道内），dispatch 查 AM M/S 动态掩码用。
/// 供 `flatten_automation_to_cc_events`（播放事件流）与查询式 chase 共用。
///
/// 值域边界：lane 事件 `value` 归一化 0..1（Tempo 例外），引擎内部链路吃原始
/// 整数 CC/PB/RPN，这里按 target 的 MIDI 绑定还原（全链路唯一换算点）。
pub(crate) fn emit_automation_event(
    target: &AutomationTarget,
    value: f32,
    tick: u32,
    channel: u32,
    track: u16,
    lane: u16,
    out: &mut Vec<SortedCC>,
) {
    match target {
        AutomationTarget::Param { .. } => {
            emit_param_event(target, value, tick, track, lane, out);
        }
        // Tempo 走 `conductor.tempo` 而非 `track.automation_lanes`，
        // 由 `build_tempo_map` 消费，不进入 CC 事件流。
        AutomationTarget::Tempo => {}
        _ => emit_midi_event(target, value, tick, channel, track, lane, out),
    }
}

/// `AutomationTarget::Param`（乐器/内置设备参数）事件：按设备类型还原为
/// 插件参数事件或 MIDI 绑定事件。
fn emit_param_event(
    target: &AutomationTarget,
    value: f32,
    tick: u32,
    track: u16,
    lane: u16,
    out: &mut Vec<SortedCC>,
) {
    let AutomationTarget::Param { device, id, .. } = target else {
        return;
    };
    match device {
        // 第三方乐器插件参数：占位 event 只保证排序/去重键完整；dispatch 按
        // `plugin_param` 分支走 `PluginEvent::ParamValue`（值保持归一化）。
        ParamDevice::PluginInstrument {
            channel: plugin_channel,
            uid,
        } => {
            out.push(SortedCC {
                tick,
                // 排序键用 MIDI 通道（占位 event 无 xsynth 语义，只求稳定顺序）。
                channel: u32::from(*plugin_channel),
                track,
                lane,
                event: AudioEvent::Channel(ChannelAudioEvent::Control(ControlEvent::Raw(0, 0))),
                plugin_param: Some(PluginParamEvent {
                    channel: *plugin_channel,
                    uid: *uid,
                    param_id: *id,
                    value: value.clamp(0.0, 1.0),
                }),
                order_rank: 0,
            });
        }
        // 内置设备参数（XSynth）：按 MIDI 绑定还原为对应的原始整数事件。
        // 回放时 dispatch 统一"广播给 insert 链上订阅的效果器 + 走常规
        // 路径透传乐器插件"（CC 广播方案）。
        ParamDevice::ChannelInstrument {
            channel: device_channel,
        } => {
            let Some(info) = builtin_param(device, *id) else {
                return; // 表外 id：无 MIDI 绑定，不产生事件。
            };
            emit_midi_binding(
                info.midi,
                value,
                tick,
                u32::from(*device_channel),
                track,
                lane,
                out,
            );
        }
    }
}

/// `AutomationTarget::CC / Rpn / Nrpn`（MIDI 原生通路）事件。
fn emit_midi_event(
    target: &AutomationTarget,
    value: f32,
    tick: u32,
    channel: u32,
    track: u16,
    lane: u16,
    out: &mut Vec<SortedCC>,
) {
    match target {
        AutomationTarget::CC { controller } => {
            // 浮点 CC 进引擎事件流（不量化）；出口按消费者取整。
            push_event(
                out,
                tick,
                channel,
                track,
                lane,
                AudioEvent::Cc {
                    controller: *controller,
                    value: restore_raw(value, 127.0) as f32,
                },
            );
        }
        AutomationTarget::Rpn { parameter } => {
            push_event(
                out,
                tick,
                channel,
                track,
                lane,
                AudioEvent::Rpn {
                    parameter: *parameter,
                    // 归一化 f32 原样进入事件流：不在此处量化，出口按值域换算。
                    value: value.clamp(0.0, 1.0),
                },
            );
        }
        AutomationTarget::Nrpn { parameter } => {
            push_event(
                out,
                tick,
                channel,
                track,
                lane,
                AudioEvent::Nrpn {
                    parameter: *parameter,
                    value: value.clamp(0.0, 1.0),
                },
            );
        }
        AutomationTarget::PitchBend => {
            // 归一化 0..1 → 14-bit 原始值 → 弯音 -1..1（0.5 / raw 8192 = 中心）。
            let raw = restore_raw(value, 16383.0);
            push_event(
                out,
                tick,
                channel,
                track,
                lane,
                AudioEvent::PitchBend((raw as f32 - 8192.0) / 8192.0),
            );
        }
        _ => {}
    }
}

/// 推入一条非插件参数的事件。
fn push_event(
    out: &mut Vec<SortedCC>,
    tick: u32,
    channel: u32,
    track: u16,
    lane: u16,
    event: AudioEvent,
) {
    out.push(SortedCC {
        tick,
        channel,
        track,
        lane,
        plugin_param: None,
        event,
        order_rank: 0,
    });
}

/// 归一化值 → 原始整数（四舍五入 + 钳制）。
pub(super) fn restore_raw(value: f32, max: f32) -> u16 {
    (value * max).round().clamp(0.0, max) as u16
}

/// 按 MIDI 绑定把归一化值还原成原始整数事件。
fn emit_midi_binding(
    midi: MidiBinding,
    value: f32,
    tick: u32,
    channel: u32,
    track: u16,
    lane: u16,
    out: &mut Vec<SortedCC>,
) {
    let raw = restore_raw(value, binding_max(midi));
    match midi {
        MidiBinding::Cc(controller) => {
            push_event(
                out,
                tick,
                channel,
                track,
                lane,
                AudioEvent::Cc {
                    controller,
                    value: raw as f32,
                },
            );
        }
        MidiBinding::PitchBend => {
            push_event(
                out,
                tick,
                channel,
                track,
                lane,
                AudioEvent::PitchBend((raw as f32 - 8192.0) / 8192.0),
            );
        }
        MidiBinding::Rpn(parameter) => {
            push_event(
                out,
                tick,
                channel,
                track,
                lane,
                AudioEvent::Rpn {
                    parameter,
                    value: value.clamp(0.0, 1.0),
                },
            );
        }
    }
}

/// 预计算一条音轨全部片段的有效淡入/淡出（秒），索引与 `audio_clips` 对齐。
///
/// 纯离线/模型准备阶段使用：播放线程改为按索引 O(1) 查 `AudioModel.clip_fades`，
/// 不再对每个片段做整轨线性扫描（旧实现为每块 O(n²)）。
pub(crate) fn effective_fades_all(clips: &[yinhe_core::AudioClip]) -> Vec<(f64, f64)> {
    (0..clips.len())
        .map(|i| yinhe_core::effective_fades(clips, i))
        .collect()
}
