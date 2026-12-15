//! 命令处理：传输控制（Play/Seek/Stop）、掩码、参数与导出启动。
//!
//! 命令来源分两路（见 `renderer.run`）：可靠无界通道（传输命令，保序必达）
//! 与有界通道（普通命令，满则丢并告警）；latest-wins 槽兜底 M/S 类必达命令。

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use crossbeam_channel::TryRecvError;

use crate::spawn::{AmMsMap, AudioCommand, WorkerCmd};

use super::{AudioRenderer, merge_transport_batch, play_log};

impl AudioRenderer {
    pub(super) fn process_commands(&mut self) -> bool {
        let mut did_work = false;
        let mut pending_reload: Option<Arc<yinhe_core::YinModel>> = None;
        let mut pending_update_notes: Option<Arc<yinhe_core::YinModel>> = None;
        let mut pending_automation_rebuild: bool = false;

        // latest-wins 槽：M/S 掩码必达（命令通道满合并时不丢最新值）。
        // 先取值、放锁，再应用（避免临时 guard 借用贯穿 &mut self 调用）。
        let pending_skip = self
            .pending_skip
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(skip) = pending_skip {
            self.apply_skip_tracks(skip);
            did_work = true;
        }
        let pending_am_ms = self
            .pending_am_ms
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(am_ms) = pending_am_ms {
            self.apply_set_am_ms(am_ms);
            did_work = true;
        }

        // 可靠命令（独立无界通道）：优先、保序处理，永不丢。
        // 批内连续 Seek 合并为最后一个（绝对位置，中间值无需逐条同步）。
        let mut transport: Vec<AudioCommand> = Vec::new();
        while let Ok(cmd) = self.transport_rx.try_recv() {
            transport.push(cmd);
        }
        if !transport.is_empty() {
            for cmd in merge_transport_batch(transport) {
                did_work = true;
                self.apply_command(
                    cmd,
                    &mut pending_reload,
                    &mut pending_update_notes,
                    &mut pending_automation_rebuild,
                );
            }
        }

        loop {
            match self.cmd_rx.try_recv() {
                Ok(cmd) => {
                    did_work = true;
                    self.apply_command(
                        cmd,
                        &mut pending_reload,
                        &mut pending_update_notes,
                        &mut pending_automation_rebuild,
                    );
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return did_work,
            }
        }

        if let Some(model) = pending_reload {
            // 不提前清 ring / 不 seek：已渲染（旧模型）音频继续播到 PreparedModel
            // 应用时，由 apply_prepared_model(consumer) 无缝接新模型——位置不移动。
            let density = self.engine.playback.automation_density;
            let _ = self.worker_tx.send(WorkerCmd::PrepareModel(
                model,
                density,
                self.engine.playback.midi_only_automation,
            ));
            did_work = true;
        } else if pending_automation_rebuild {
            // density 改变后用当前模型重建 cc_events。
            if let Some(model) = self.engine.playback.yin_model.clone() {
                let density = self.engine.playback.automation_density;
                let _ = self.worker_tx.send(WorkerCmd::PrepareModel(
                    model,
                    density,
                    self.engine.playback.midi_only_automation,
                ));
                did_work = true;
            }
        } else if let Some(model) = pending_update_notes {
            // 只换模型引用（音符本体就在模型里），不重建 cc_events、不 chase。
            let _ = self.worker_tx.send(WorkerCmd::PrepareNotes(model));
            did_work = true;
        }

        did_work
    }

    /// 应用轨道 mute/solo 掩码（即时派）：diff 旧掩码，新 mute 的轨立即停发 NoteOff，
    /// 新 unmute 的轨立即重启跨点音符（CPU/GPU 统一语义），随后异步 chase 恢复 CC。
    /// 应用单条命令（传输/普通命令通道共用）。
    pub(super) fn apply_command(
        &mut self,
        cmd: AudioCommand,
        pending_reload: &mut Option<Arc<yinhe_core::YinModel>>,
        pending_update_notes: &mut Option<Arc<yinhe_core::YinModel>>,
        pending_automation_rebuild: &mut bool,
    ) {
        match cmd {
            AudioCommand::LoadModel { model } => {
                // 新的加载流程开始：音频重置为未就绪（音色库/采样/管线
                // 全部就绪后由 mark_audio_ready 置回）。
                self.state.sf.audio_ready.store(false, Ordering::Release);
                self.engine.stop_preview_all();
                self.engine.handle_command(AudioCommand::Pause);
                self.engine.handle_command(AudioCommand::Stop);
                // 首次加载：消费位置 == 前沿 == 0，锚定无差别。
                self.clear_buffered_audio(self.engine.sample_position());
                let density = self.engine.playback.automation_density;
                let _ = self.worker_tx.send(WorkerCmd::PrepareModel(
                    model,
                    density,
                    self.engine.playback.midi_only_automation,
                ));
            }
            AudioCommand::SetMidiOnlyAutomation { midi_only } => {
                if self.engine.playback.midi_only_automation != midi_only {
                    self.engine.playback.midi_only_automation = midi_only;
                    // 用当前模型重建 cc_events；不移动播放位置。
                    *pending_automation_rebuild = true;
                }
            }
            AudioCommand::SetIgnoreVelocity { threshold } => {
                // dispatch 时逐音符实时过滤：改阈值立即生效，不需要重建任何缓存。
                self.engine.synth.ignore_velocity = threshold;
            }
            AudioCommand::ReloadNotes { model } => {
                // 全量重建优先于只更新音符 —— 丢弃 pending UpdateNotes
                *pending_update_notes = None;
                *pending_reload = Some(model);
            }
            AudioCommand::UpdateNotes { model } => {
                // 只在没有 pending ReloadNotes 时记录（ReloadNotes 包含模型应用）
                if pending_reload.is_none() {
                    *pending_update_notes = Some(model);
                }
            }
            AudioCommand::SetSoundFonts { configs } => {
                // 一次性清 ring（音色切换锚定听音位置，位置不移动）；
                // 结果逐个应用时不再清，避免频繁打断输出。
                let anchor = self.consumer_position.load(Ordering::Acquire);
                self.clear_buffered_audio(anchor);
                // worker 预热 yinhe-synth 的 key map 解析缓存。
                let prefetch_keymaps = true;
                // latest-wins：每次切换推进代次，worker 只处理最新代次；
                // 旧代次在队列里直接跳过，不会被大音色库的加载拖住新请求。
                let generation = self.state.sf.generation.fetch_add(1, Ordering::AcqRel) + 1;
                // 按音色库集合分组：相同 paths 的通道只加载一次（worker 一次往返 +
                // key map Arc 跨通道共享），避免 20 个通道重复加载同一音色库。
                let groups = super::group_sf_configs(&configs);
                play_log(&format!(
                    "[sf] SetSoundFonts gen={generation} groups={} paths={:?}",
                    groups.len(),
                    groups.iter().map(|(_, p)| p.clone()).collect::<Vec<_>>()
                ));
                self.state.sf.total.store(groups.len(), Ordering::Relaxed);
                self.state.sf.done.store(0, Ordering::Relaxed);
                self.state.sf.progress.store(0, Ordering::Relaxed);
                self.state
                    .sf
                    .loading
                    .store(!groups.is_empty(), Ordering::Relaxed);
                // 新一轮音色库加载开始：先关闭就绪，避免用户在加载期间按
                // Play 得到静音（加载完成时 worker 结果分支会重新置位）。
                if !groups.is_empty() {
                    self.state.sf.audio_ready.store(false, Ordering::Release);
                }
                for (channels, paths) in groups {
                    let _ = self.worker_tx.send(WorkerCmd::LoadSoundFont {
                        channels,
                        paths,
                        prefetch_keymaps,
                        generation,
                    });
                }
            }
            AudioCommand::Play { from_sample } => {
                if self.export.is_some() {
                    // 导出中忽略播放控制（取消用导出卡的停止按钮）。
                } else if self.engine.model_loaded() {
                    self.tailing = false;
                    self.tail_silent_blocks = 0;
                    let t0 = Instant::now();
                    self.engine.stop_preview_all();
                    self.engine
                        .handle_command(AudioCommand::Play { from_sample });
                    let dt_engine = t0.elapsed();
                    // 显式 seek：ring 清空锚定引擎当前（=seek 后）位置。
                    // GPU 后端的事件重建/seek 由 run 循环的 sync_gpu_backend 统一消费。
                    let t2 = Instant::now();
                    self.clear_buffered_audio(self.engine.sample_position());
                    let dt_clear = t2.elapsed();
                    // 方案 B：seek 后异步 chase（current_tick 已由 seek 更新）
                    let t3 = Instant::now();
                    self.request_chase(self.engine.current_tick());
                    self.request_loop_chase();
                    let dt_chase = t3.elapsed();
                    play_log(&format!(
                        "[play] from={:.3}s engine.seek={dt_engine:?} clear_ring={dt_clear:?} chase_req={dt_chase:?} 命令处理总计={:?}",
                        from_sample as f64 / self.engine.sample_rate as f64,
                        t0.elapsed()
                    ));
                    self.play_probe = 200;
                    self.play_from_sample = from_sample;
                    self.play_peak_max = 0.0;
                    self.play_zero_chunks = 0;
                    self.play_nonzero_chunks = 0;
                    self.play_voices_max = 0;
                    // seek 后从新位置/新相位开始：首块 10ms 淡入。
                    self.fade_in_frames = super::pause_fade_frames(self.engine.sample_rate);
                    self.play_timing = Some((t0, from_sample));
                } else {
                    self.engine.set_pending_play(from_sample);
                    play_log("[play] 模型未就绪，Play 挂起等待模型/音色库加载");
                    self.play_timing = Some((Instant::now(), from_sample));
                }
            }
            AudioCommand::SetLoop {
                enabled,
                start_tick,
                end_tick,
            } => {
                let before = self.engine.sample_position();
                self.engine.handle_command(AudioCommand::SetLoop {
                    enabled,
                    start_tick,
                    end_tick,
                });
                self.engine.playback.loop_chase = None;
                // set_loop 在播放头落到区间外时会 seek 一次：清 ring + chase。
                // 区间内拖动不 seek，避免每帧清空音频。
                if self.engine.sample_position() != before {
                    self.clear_buffered_audio(self.engine.sample_position());
                    self.request_chase(self.engine.current_tick());
                    // 区间外开启循环会 seek 到起点：与显式 seek 一样做 10ms 淡入。
                    self.fade_in_frames = super::pause_fade_frames(self.engine.sample_rate);
                    self.tailing = false;
                }
                self.request_loop_chase();
            }
            AudioCommand::Seek { sample } => {
                if self.export.is_some() {
                    // 导出中忽略 seek。
                } else {
                    self.tailing = false;
                    self.tail_silent_blocks = 0;
                    self.engine.stop_preview_all();
                    self.engine.handle_command(AudioCommand::Seek { sample });
                    // 显式 seek：ring 清空锚定引擎当前（=seek 后）位置。
                    self.clear_buffered_audio(self.engine.sample_position());
                    // 方案 B：seek 后异步 chase（current_tick 已由 seek 更新）
                    self.request_chase(self.engine.current_tick());
                    self.request_loop_chase();
                    // 显式 seek 后从新位置/新相位开始：首块 10ms 淡入。
                    self.fade_in_frames = super::pause_fade_frames(self.engine.sample_rate);
                }
            }
            AudioCommand::Stop => {
                if self.export.is_some() {
                    // 导出中忽略停止（取消用导出卡的停止按钮）。
                } else {
                    self.engine.stop_preview_all();
                    self.engine.handle_command(AudioCommand::Stop);
                    // Stop = 显式 seek 到 0。
                    self.clear_buffered_audio(self.engine.sample_position());
                    // 方案 B：Stop 也 seek 到 0，需要 chase 恢复初始 channel state
                    self.request_chase(0);
                    self.request_loop_chase();
                    self.tailing = false;
                    self.tail_silent_blocks = 0;
                }
            }
            AudioCommand::StopTransport => {
                if self.export.is_some() {
                    // 导出中忽略停止（取消用导出卡的停止按钮）。
                } else {
                    self.engine.stop_preview_all();
                    // 先做输入侧淡出，再把走带复位到 0；insert 状态保留，
                    // 尾音在 ring 里淡出块之后继续自然衰减。
                    self.render_pause_fade_out();
                    self.engine.handle_command(AudioCommand::StopTransport);
                    // 方案 B：停止也 seek 到 0，需要 chase 恢复初始 channel state
                    self.request_chase(0);
                    self.request_loop_chase();
                    self.tailing = true;
                    self.tail_silent_blocks = 0;
                }
            }
            AudioCommand::SetAutomationDensity { density } => {
                self.engine.playback.automation_density = density.max(1);
                // 若已加载模型，触发 worker 重建 cc_events
                if self.engine.playback.yin_model.is_some() {
                    *pending_automation_rebuild = true;
                }
            }
            AudioCommand::SkipTracks { skip } => {
                self.apply_skip_tracks(skip);
            }
            AudioCommand::SetAmMs { am_ms } => {
                self.apply_set_am_ms(am_ms);
            }
            AudioCommand::PreviewNotes { notes, exclusive } => {
                // 用户已松手（Stop 请求尚未消费）：跳过堆积的旧预览组，
                // 否则松手后还会触发一组在响。
                if self.preview_stop_flag.load(Ordering::Acquire) {
                    return;
                }
                // 按 channel 分组、组内按 target_tick 升序，增量 chase：
                // 每个通道只扫一遍 cc_events，避免整组预览反复全量扫描。
                let cc_events = self.engine.playback.cc_events.clone();
                let mut groups: Vec<(u32, Vec<&crate::spawn::PreviewNoteParams>)> = Vec::new();
                for n in &notes {
                    let ch = n.channel as u32;
                    if let Some((_, g)) = groups.iter_mut().find(|(c, _)| *c == ch) {
                        g.push(n);
                    } else {
                        groups.push((ch, vec![n]));
                    }
                }
                for (_, g) in &mut groups {
                    g.sort_by_key(|n| n.target_tick);
                }
                let mut inputs: Vec<crate::preview_engine::PreviewNoteIn> =
                    Vec::with_capacity(notes.len());
                for (ch, g) in groups {
                    let targets: Vec<u32> = g.iter().map(|n| n.target_tick).collect();
                    let states =
                        crate::preview_engine::chase_channel_states(&cc_events, ch, &targets);
                    for (n, state) in g.iter().zip(states.iter()) {
                        // 预览引擎内部时钟是渲染帧（sample 域）：tick 只用于
                        // chase 目标比较，这里把相对时值差/时长转回 sample。
                        let target = self.engine.tick_to_sample(n.target_tick);
                        let duration = if n.duration_ticks > 0 {
                            let end = self
                                .engine
                                .tick_to_sample(n.target_tick.saturating_add(n.duration_ticks));
                            Some(end.saturating_sub(target))
                        } else {
                            None
                        };
                        let synth_params = self
                            .engine
                            .playback
                            .yin_model
                            .as_ref()
                            .map(|m| m.synth_params_at(n.channel as usize))
                            .unwrap_or_default();
                        inputs.push(crate::preview_engine::PreviewNoteIn {
                            channel: n.channel,
                            key: n.key,
                            velocity: n.velocity,
                            duration,
                            state: *state,
                            synth_params,
                            target_sample: target,
                        });
                    }
                }
                // 提交预览组：组内按目标位置相对时值错开触发。
                self.engine.preview_notes(inputs, exclusive);
            }
            AudioCommand::PreviewStop => {
                self.engine.stop_preview_all();
            }
            // MIDI 直通单键停止：只停松开的键（和弦保持）。
            AudioCommand::PreviewStopKey { key } => {
                self.engine.stop_preview_key(key);
            }
            AudioCommand::ExportStart {
                path,
                bit_depth,
                layer_count,
                restore_layer_count,
                progress,
                cancel,
                pause,
            } => {
                self.start_export(
                    path,
                    bit_depth,
                    layer_count,
                    restore_layer_count,
                    progress,
                    cancel,
                    pause,
                );
            }
            AudioCommand::FreezeStart {
                node,
                progress,
                cancel,
            } => {
                self.start_freeze(node, progress, cancel);
            }
            AudioCommand::Pause => {
                // 先渲染 10ms 输入侧淡出推入 ring，再暂停走带；insert 尾音
                // 继续由尾音渲染路径输出，直到自然消失。
                self.render_pause_fade_out();
                self.engine.handle_command(AudioCommand::Pause);
                self.tailing = true;
                self.tail_silent_blocks = 0;
            }
            AudioCommand::Resume => {
                // 恢复后从静音跳到冻结相位有阶跃：第一块做 10ms 淡入。
                self.fade_in_frames = super::pause_fade_frames(self.engine.sample_rate);
                self.engine.handle_command(AudioCommand::Resume);
                self.tailing = false;
                self.tail_silent_blocks = 0;
            }
            other => self.engine.handle_command(other),
        }
    }

    pub(super) fn apply_skip_tracks(&mut self, skip: Vec<bool>) {
        let old = self.engine.playback.skip_track.clone();
        self.engine.apply_skip_mask(&old, &skip);
        // mute/solo 状态变了：旧 skip mask 的异步 chase 结果必须作废
        //（递增 generation），否则快速连续切换时旧结果可能晚到并
        // 覆盖新状态——GPU 路径的通道状态依赖 chase 恢复，影响更大。
        self.engine.playback.chase_generation =
            self.engine.playback.chase_generation.wrapping_add(1);
        // mute 状态变了，chase 结果需要更新：unmute 的轨道的 CC 需要恢复，
        // mute 的轨道的 CC 不再参与。
        if self.engine.model_loaded() {
            self.request_chase(self.engine.current_tick());
            self.request_loop_chase();
        }
    }

    /// 应用 AM lane M/S 试听旁通集：只换动态掩码 + 异步 chase，
    /// 不重建模型、不 seek（与 SkipTracks 同机制）。
    pub(super) fn apply_set_am_ms(&mut self, am_ms: Arc<AmMsMap>) {
        self.engine.playback.am_ms = am_ms;
        if let Some(model) = self.engine.playback.yin_model.clone() {
            self.engine.playback.am_lane_skip =
                crate::audio_model::build_am_lane_skip(&model, &self.engine.playback.am_ms);
        }
        // 掩码变了：旧 chase 结果作废，重算 channel state。
        self.engine.playback.chase_generation =
            self.engine.playback.chase_generation.wrapping_add(1);
        if self.engine.model_loaded() {
            self.request_chase(self.engine.current_tick());
            self.request_loop_chase();
        }
    }

    /// 方案 B：发 `PrepareChase` 给 worker 线程异步计算 256 通道状态快照。
    /// worker 完成后回传 `ChaseResult`，`process_worker_results` 应用。
    /// `chase_generation` 用于丢弃过期结果（模型被 PrepareModel 替换后）。
    pub(super) fn request_chase(&self, target_tick: u32) {
        self.request_chase_for(target_tick, crate::spawn::ChasePurpose::Seek);
    }

    /// 请求循环起点的控制状态快照；结果存为 `loop_chase`，回绕时同步应用。
    pub(super) fn request_loop_chase(&self) {
        if self.engine.playback.loop_enabled {
            self.request_chase_for(
                self.engine.playback.loop_start_tick,
                crate::spawn::ChasePurpose::Loop,
            );
        }
    }

    fn request_chase_for(&self, target_tick: u32, purpose: crate::spawn::ChasePurpose) {
        let Some(model) = self.engine.playback.yin_model.clone() else {
            return;
        };
        let generation = self.engine.playback.chase_generation;
        let skip_mask = self.engine.playback.skip_track.clone();
        let am_ms = self.engine.playback.am_ms.clone();
        let midi_only = self.engine.playback.midi_only_automation;
        let _ = self.worker_tx.send(WorkerCmd::PrepareChase {
            model,
            target_tick,
            generation,
            purpose,
            skip_mask,
            am_ms,
            midi_only,
        });
    }
}
