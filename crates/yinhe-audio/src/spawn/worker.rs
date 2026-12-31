use super::*;

pub(crate) fn merge_pending_commands<T>(
    cmd_rx: &crossbeam_channel::Receiver<WorkerCmd>,
    pending: &mut std::collections::VecDeque<WorkerCmd>,
    initial: T,
    mut try_merge: impl FnMut(WorkerCmd) -> Result<T, WorkerCmd>,
) -> T {
    let mut latest = initial;
    while let Ok(next) = cmd_rx.try_recv() {
        match try_merge(next) {
            Ok(merged) => latest = merged,
            Err(other) => pending.push_back(other),
        }
    }
    latest
}

/// 模型切换/编辑后，按新模型实际用到的程序，提前展开当前已加载音色库的
/// SF2 惰性 preset。普通 spawn 时音色库尚未登记（路径为空），由 LoadSoundFont
/// 分支负责；引擎过户（同音色库换文档）或编辑新增 program 时走这里。
fn expand_programs_for_loaded_soundfonts(
    programs_by_channel: &[Vec<(u8, u8, u8)>],
    paths_by_channel: &[Vec<String>],
    sample_rate: u32,
    interp: u32,
) {
    let mut by_path: std::collections::BTreeMap<&str, Vec<(u8, u8, u8)>> =
        std::collections::BTreeMap::new();
    for (ch, paths) in paths_by_channel.iter().enumerate() {
        let Some(programs) = programs_by_channel.get(ch) else {
            continue;
        };
        if programs.is_empty() {
            continue;
        }
        for path in paths {
            let entry = by_path.entry(path.as_str()).or_default();
            for &state in programs {
                if !entry.contains(&state) {
                    entry.push(state);
                }
            }
        }
    }
    for (path, programs) in by_path {
        let mut noop = |_: f32| {};
        if let Err(e) = yinhe_synth::prefetch_key_maps_with_progress(
            std::path::Path::new(path),
            sample_rate,
            interp,
            &programs,
            &mut noop,
        ) {
            eprintln!("[sf] worker 预展开失败 {path}: {e}");
        }
    }
}

pub(crate) fn spawn_worker(
    sample_rate: u32,
    interpolation: Interpolation,
    sf_gen: Arc<AtomicU64>,
    sf_progress: Arc<AtomicU32>,
) -> Result<(Sender<WorkerCmd>, crossbeam_channel::Receiver<WorkerResult>), std::io::Error> {
    let (cmd_tx, cmd_rx) = unbounded::<WorkerCmd>();
    let (result_tx, result_rx) = bounded::<WorkerResult>(1);

    thread::Builder::new()
        .name("audio-worker".into())
        .spawn(move || {
            yinhe_synth::denormals::enable_flush_denormals();
            // 内部 pending 缓冲：处理某个命令时，try_recv 到的非同类型命令存这里。
            // 下次循环优先从 pending 取，避免饿死后续命令。
            let mut pending: std::collections::VecDeque<WorkerCmd> =
                std::collections::VecDeque::new();
            // 最近一次 PrepareModel 提取的每通道程序状态 + 已登记音色库路径：
            // 加载/过户等待期用于预展开 SF2 preset（见 LoadSoundFont / PrepareModel）。
            let mut latest_programs: Vec<Vec<(u8, u8, u8)>> = vec![Vec::new(); 256];
            let mut channel_sf_paths: Vec<Vec<String>> = vec![Vec::new(); 256];
            loop {
                let cmd = match pending.pop_front() {
                    Some(c) => c,
                    None => match cmd_rx.recv() {
                        Ok(c) => c,
                        Err(_) => break,
                    },
                };
                match cmd {
                    WorkerCmd::PrepareModel(model, density, midi_only) => {
                        // 合并连续 PrepareModel，只保留最新
                        let (latest, latest_density, latest_midi_only) = merge_pending_commands(
                            &cmd_rx,
                            &mut pending,
                            (model, density, midi_only),
                            |cmd| match cmd {
                                WorkerCmd::PrepareModel(m, d, f) => Ok((m, d, f)),
                                other => Err(other),
                            },
                        );
                        let t_prepare = std::time::Instant::now();
                        let prepared = crate::prepare_model::prepare_model(
                            &latest,
                            sample_rate,
                            latest_density,
                            latest_midi_only,
                        );
                        latest_programs = crate::prepare_model::used_programs_by_channel(
                            &prepared.cc_events,
                            &prepared.model.percussion_declarations(),
                        );
                        crate::audio_renderer::play_log(&format!(
                            "[play] worker prepare_model={:?}",
                            t_prepare.elapsed()
                        ));
                        // 已登记音色库的引擎（过户/编辑）：预展开新模型用到的 preset，
                        // 结果在加载等待期完成，首次 NoteOn 不再卡在音频线程。
                        expand_programs_for_loaded_soundfonts(
                            &latest_programs,
                            &channel_sf_paths,
                            sample_rate,
                            interpolation.code(),
                        );
                        let _ = result_tx.send(WorkerResult::PreparedModel(prepared));
                        // 构建 cc_events 的临时内存已释放：归还空闲页，
                        // 避免 RSS 跨阶段累积（大工程峰值内存只涨不跌的根因之一）。
                        yinhe_memtrace::purge_free_pages();
                    }
                    WorkerCmd::PrepareNotes(model) => {
                        // 合并连续 PrepareNotes，只保留最新
                        let (latest,) = merge_pending_commands(
                            &cmd_rx,
                            &mut pending,
                            (model,),
                            |cmd| match cmd {
                                WorkerCmd::PrepareNotes(m) => Ok((m,)),
                                other => Err(other),
                            },
                        );
                        let (audio_model, yin_model, duration_samples) =
                            crate::prepare_model::prepare_notes(&latest, sample_rate);
                        let _ = result_tx.send(WorkerResult::PreparedNotes {
                            model: audio_model,
                            yin_model,
                            duration_samples,
                        });
                        yinhe_memtrace::purge_free_pages();
                    }
                    WorkerCmd::PrepareChase {
                        model,
                        target_tick,
                        generation,
                        purpose,
                        skip_mask,
                        am_ms,
                        midi_only,
                    } => {
                        // 合并连续 PrepareChase，只保留最新（同 generation 或不同 generation 都只留最新）
                        let (
                            latest_model,
                            latest_target,
                            latest_gen,
                            latest_mask,
                            latest_am_ms,
                            latest_purpose,
                            latest_midi_only,
                        ) = merge_pending_commands(
                            &cmd_rx,
                            &mut pending,
                            (
                                model,
                                target_tick,
                                generation,
                                skip_mask,
                                am_ms,
                                purpose,
                                midi_only,
                            ),
                            |cmd| match cmd {
                                WorkerCmd::PrepareChase {
                                    model,
                                    target_tick,
                                    generation,
                                    skip_mask,
                                    am_ms,
                                    purpose,
                                    midi_only,
                                } => Ok((
                                    model,
                                    target_tick,
                                    generation,
                                    skip_mask,
                                    am_ms,
                                    purpose,
                                    midi_only,
                                )),
                                other => Err(other),
                            },
                        );
                        let (states, plugin_params) = compute_chase_states(
                            &latest_model,
                            latest_target,
                            &latest_mask,
                            &latest_am_ms,
                            latest_midi_only,
                        );
                        let _ = result_tx.send(WorkerResult::ChaseResult {
                            states,
                            plugin_params,
                            generation: latest_gen,
                            purpose: latest_purpose,
                            target_tick: latest_target,
                        });
                    }
                    WorkerCmd::LoadSoundFont {
                        channels,
                        paths,
                        prefetch_keymaps,
                        generation,
                    } => {
                        // 不合并，但把 try_recv 到的命令存到 pending 避免饿死
                        while let Ok(next) = cmd_rx.try_recv() {
                            pending.push_back(next);
                        }
                        // latest-wins：切到更新的音色库后，队列里的旧代次直接跳过
                        // （仍回传空结果，让 renderer 的进度计数前进）。
                        if generation != sf_gen.load(Ordering::Acquire) {
                            crate::audio_renderer::play_log(&format!(
                                "[sf] worker 跳过旧代次 generation={generation} current={}",
                                sf_gen.load(Ordering::Relaxed)
                            ));
                            let _ = result_tx.send(WorkerResult::LoadedSoundFont {
                                channels,
                                paths,
                                generation,
                            });
                            continue;
                        }
                        // 该组通道在工程事件流里实际会用到的 (bank, bank_lsb, program)；
                        // SF2 preset 惰性展开/采样解码在这里提前完成（加载等待期），
                        // 避免首次播放 NoteOn 时才在音频线程展开造成停顿。
                        let mut programs: Vec<(u8, u8, u8)> = Vec::new();
                        for &ch in &channels {
                            if let Some(list) = latest_programs.get(ch as usize) {
                                for &state in list {
                                    if !programs.contains(&state) {
                                        programs.push(state);
                                    }
                                }
                            }
                        }
                        if programs.is_empty() {
                            programs.push((0, 0, 0));
                        }
                        // yinhe 路径的 key map 解析（重采样 SFZ，未命中缓存时 3-4s）
                        // 移到 worker：音频线程随后只做缓存命中 + 登记。
                        if prefetch_keymaps {
                            let t_prefetch = std::time::Instant::now();
                            sf_progress.store(50, Ordering::Relaxed);
                            let n = paths.len().max(1);
                            for (i, path) in paths.iter().enumerate() {
                                let base = 50 + (450 * i / n) as u32;
                                let span = (450 / n) as f32;
                                if let Err(e) = yinhe_synth::prefetch_key_maps_with_progress(
                                    std::path::Path::new(path),
                                    sample_rate,
                                    interpolation.code(),
                                    &programs,
                                    &mut |f| {
                                        // SFZ 逐 region / SF2 解析阶段：映射进本路径区间。
                                        let p = base as f32 + f.clamp(0.0, 1.0) * span;
                                        sf_progress.store(p as u32, Ordering::Relaxed);
                                    },
                                ) {
                                    eprintln!("[gpu] worker 预解析失败 {path}: {e}");
                                }
                                sf_progress
                                    .store(50 + (450 * (i + 1) / n) as u32, Ordering::Relaxed);
                            }
                            crate::audio_renderer::play_log(&format!(
                                "[play] worker 预解析 GPU key map={:?}",
                                t_prefetch.elapsed()
                            ));
                            sf_progress.store(500, Ordering::Relaxed);
                        }
                        // 预解析可能耗时几秒：完成后再检查一次代次，过期就不回传
                        // 实际音色（但仍回传空结果维持进度计数）。
                        if generation != sf_gen.load(Ordering::Acquire) {
                            crate::audio_renderer::play_log(&format!(
                                "[sf] worker 跳过旧代次 generation={generation} current={}",
                                sf_gen.load(Ordering::Relaxed)
                            ));
                            let _ = result_tx.send(WorkerResult::LoadedSoundFont {
                                channels,
                                paths,
                                generation,
                            });
                            continue;
                        }
                        // 记录该组通道当前生效的音色库路径，供后续 PrepareModel
                        // （过户换文档 / 编辑换 program）预展开新用到的 preset。
                        for &ch in &channels {
                            if let Some(slot) = channel_sf_paths.get_mut(ch as usize) {
                                *slot = paths.clone();
                            }
                        }
                        // 方案 C：只有 YinheCpu，不加载 xsynth 版音色库；
                        // 仅回传 paths 供主引擎登记 key map。
                        sf_progress.store(900, Ordering::Relaxed);
                        let _ = result_tx.send(WorkerResult::LoadedSoundFont {
                            channels,
                            paths,
                            generation,
                        });
                    }
                }
            }
        })
        .map_err(|e| {
            tracing::error!("Failed to spawn audio worker thread: {e}");
            e
        })?;

    Ok((cmd_tx, result_rx))
}

pub(crate) type ChaseOutcome = (Box<[Option<ChannelState>; 256]>, Vec<(u8, u64, u32, f32)>);

pub(crate) fn compute_chase_states(
    model: &YinModel,
    target_tick: u32,
    skip_mask: &[bool],
    am_ms: &crate::spawn::AmMuteMap,
    midi_only: bool,
) -> ChaseOutcome {
    let lane_skip = crate::audio_model::build_am_lane_skip(model, am_ms);
    compute_chase_states_masked(model, target_tick, skip_mask, &lane_skip, midi_only, None)
}

/// 掩码/旁通恢复用：只计算 `channels` 指定的全局通道（含端口位），
/// 上下文已由调用方给出 `skip_mask` 与预构建 `am_lane_skip`。
/// 某通道在模型中有音轨但当前所有来源被旁通/无事件时返回 `Some(default)`，
/// 以便调用方按“无剩余来源恢复有效初始值”处理，而不是保持旧状态。
#[cfg(test)]
pub(crate) static MASKED_CHASE_COMPUTES: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

pub(crate) fn compute_chase_states_masked(
    model: &YinModel,
    target_tick: u32,
    skip_mask: &[bool],
    am_lane_skip: &[Vec<bool>],
    midi_only: bool,
    channels: Option<&[u16]>,
) -> ChaseOutcome {
    #[cfg(test)]
    MASKED_CHASE_COMPUTES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    #[cfg(feature = "tracy")]
    let _span = tracy_client::span!("Audio::ComputeChaseStates");
    use crate::audio_model::{emit_automation_event, push_program_change};

    // 每通道收集目标位置生效事件（tick 排序后顺序 apply，多 track 同 channel 自动合并）。
    let mut events: [Vec<SortedCC>; 256] = std::array::from_fn(|_| Vec::new());
    let mut channel_present = [false; 256];
    let mut channel_filter = [false; 256];
    if let Some(list) = channels {
        for &ch in list {
            if (ch as usize) < 256 {
                channel_filter[ch as usize] = true;
            }
        }
    } else {
        channel_filter.fill(true);
    }
    // 插件参数 chase：目标位置生效的 (乐器通道, 乐器 uid, param_id, 归一化值)。
    let mut plugin_params: Vec<(u8, u64, u32, f32)> = Vec::new();

    for (track_idx, track) in model.tracks.iter().enumerate() {
        let Some(ch) = track.midi_target_channel() else {
            continue;
        };
        let ch = ch as usize;
        if ch >= 256 || !channel_filter[ch] {
            continue;
        }
        channel_present[ch] = true;
        if skip_mask.get(track_idx).copied().unwrap_or(false) {
            continue; // mute 轨道不参与 chase
        }
        let out = &mut events[ch];
        for (lane_idx, lane) in track.automation_lanes.iter().enumerate() {
            if midi_only && !lane.target.is_midi_native() {
                continue;
            }
            if am_lane_skip
                .get(track_idx)
                .and_then(|lanes| lanes.get(lane_idx))
                .copied()
                .unwrap_or(false)
            {
                continue;
            }
            // 第三方乐器插件参数：不进 MIDI 通道状态（占位事件会污染 CC0），单独收集。
            if let yinhe_types::AutomationTarget::Param {
                device: yinhe_types::automation::ParamDevice::PluginInstrument { channel, uid },
                id,
                ..
            } = &lane.target
            {
                if let Some((value, _)) = lane.value_at(target_tick) {
                    plugin_params.push((*channel, *uid, *id, value));
                }
                continue;
            }
            if let Some((value, tick)) = lane.value_at(target_tick) {
                let before = out.len();
                emit_automation_event(
                    &lane.target,
                    value,
                    tick,
                    ch as u32,
                    track_idx as u16,
                    lane_idx as u16,
                    out,
                );
                if out.len() > before {
                    // 与 flatten 共用同一排序键：同一 tick 多次写入按稀疏
                    // 秩序记录保持文件/模型顺序。
                    let group_end = lane.events.partition_point(|e| e.tick <= tick);
                    let group_start = lane.events.partition_point(|e| e.tick < tick);
                    let order_rank = if group_end > group_start {
                        let ordinal = (group_end - group_start - 1) as u16;
                        crate::audio_model::lane_order_token(&lane.target, ordinal)
                            .map_or(0, |tok| {
                                crate::audio_model::track_order_rank(track, tick, tok)
                            })
                    } else {
                        0
                    };
                    for ev in &mut out[before..] {
                        ev.order_rank = order_rank;
                    }
                }
            }
        }
        for pc in &track.program_change {
            if pc.tick <= target_tick {
                push_program_change(pc, ch as u32, track_idx as u16, out);
            }
        }
    }

    // 通道默认乐器（channel_instruments）是 tick 0 的基础音色来源：
    // 时间线 PC 叠加在其后；旁通最后一个时间线 PC 来源时恢复到该默认 Bank/PC。
    for (ch, evs) in events.iter_mut().enumerate() {
        if !channel_present[ch] {
            continue;
        }
        let Some(inst) = model.channel_instruments.get(ch).and_then(|i| i.as_ref()) else {
            continue;
        };
        let pc = yinhe_types::PcEvent {
            tick: 0,
            program: inst.program,
            bank_msb: if inst.is_drum { 0xFF } else { inst.bank_msb },
            bank_lsb: if inst.is_drum { 0xFF } else { inst.bank_lsb },
        };
        let mut base = Vec::new();
        push_program_change(&pc, ch as u32, u16::MAX, &mut base);
        if !base.is_empty() {
            let existing = std::mem::take(evs);
            base.extend(existing);
            *evs = base;
        }
    }

    let mut states: Box<[Option<ChannelState>; 256]> = Box::new(std::array::from_fn(|_| None));
    for (ch, mut evs) in events.into_iter().enumerate() {
        if evs.is_empty() {
            if channel_present[ch] {
                // 有音轨但当前没有有效来源：有效状态为初始默认值。
                states[ch] = Some(ChannelState::default());
            }
            continue;
        }
        // 与播放事件流共用排序键，逐条按顺序应用（不取 max、不去重）。
        evs.sort_by_key(crate::audio_model::order_sort_key);
        let mut state = ChannelState::default();
        for ev in &evs {
            state.apply(&ev.event);
        }
        states[ch] = Some(state);
    }

    // 插件参数：同 (通道, uid, 参数) 最后写入生效（保持首次出现顺序）。
    let mut plugin_params_agg: Vec<(u8, u64, u32, f32)> = Vec::new();
    for (ch, uid, param_id, value) in plugin_params {
        match plugin_params_agg
            .iter_mut()
            .find(|p| p.0 == ch && p.1 == uid && p.2 == param_id)
        {
            Some(p) => p.3 = value,
            None => plugin_params_agg.push((ch, uid, param_id, value)),
        }
    }
    (states, plugin_params_agg)
}

#[cfg(test)]
pub(crate) fn compute_chase_states_for_test(
    model: &YinModel,
    target_tick: u32,
    skip_mask: &[bool],
) -> Box<[Option<ChannelState>; 256]> {
    compute_chase_states(
        model,
        target_tick,
        skip_mask,
        &crate::spawn::AmMuteMap::new(),
        false,
    )
    .0
}

#[cfg(test)]
pub(crate) fn compute_chase_states_with_am_ms_for_test(
    model: &YinModel,
    target_tick: u32,
    skip_mask: &[bool],
    am_ms: &crate::spawn::AmMuteMap,
) -> Box<[Option<ChannelState>; 256]> {
    compute_chase_states(model, target_tick, skip_mask, am_ms, false).0
}

#[cfg(test)]
pub(crate) fn compute_chase_states_filtered_for_test(
    model: &YinModel,
    target_tick: u32,
    skip_mask: &[bool],
    midi_only: bool,
) -> Box<[Option<ChannelState>; 256]> {
    compute_chase_states(
        model,
        target_tick,
        skip_mask,
        &crate::spawn::AmMuteMap::new(),
        midi_only,
    )
    .0
}
