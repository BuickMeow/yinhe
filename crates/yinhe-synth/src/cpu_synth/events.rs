//! 事件派发与 voice 生命周期：note_on/off、控制事件、每键 voice 上限。
//!
//! 拆自 cpu_synth.rs（文件过长）。`dispatch_event`/
//! `process_control_channel` 被主文件（渲染与 chase 路径）调用，标
//! `pub(super)`；其余仅本模块内使用。

use super::*;

impl CpuSynth {
    /// 事件派发（帧内；`frame` = 块内帧偏移，`block_start_abs` = 块首绝对位置）。
    pub(super) fn dispatch_event(&mut self, ev: &SynthEvent, frame: u32, block_start_abs: u64) {
        match ev {
            SynthEvent::NoteOn {
                channel,
                key,
                velocity,
                end_sample,
                track,
                ..
            } => self.note_on(
                *channel,
                *track,
                *key,
                *velocity,
                *end_sample,
                frame,
                block_start_abs,
            ),
            SynthEvent::NoteOff { channel, key, .. } => {
                self.note_off(*channel, *key, frame, block_start_abs)
            }
            SynthEvent::Control { channel, event, .. } => {
                self.process_control_channel(*channel, *event, frame, block_start_abs);
            }
        }
    }

    /// NoteOn：从 key map 快照创建 voice（该 (key,vel) 的每个 region 层一个
    /// voice，同组号绑定生命周期）；超限淘汰最老的 release 中组。
    #[allow(clippy::too_many_arguments)] // 事件字段 + 渲染上下文透传
    fn note_on(
        &mut self,
        channel: u8,
        track: u16,
        key: u8,
        vel: u8,
        end_sample: u64,
        frame: u32,
        block_start_abs: u64,
    ) {
        self.register_track(track, channel);
        let t_prof = prof_start();
        let Some(ch_idx) = dense_channel(channel as usize) else {
            return;
        };
        // SFZ keyswitch：落在开关区间的键不发声，只记录 `sw_last`。
        // 必须在 select 之前处理，否则开关键会按普通音触发。
        if self.update_keyswitch(ch_idx, key) {
            return;
        }
        let (bank, bank_lsb, program) = {
            let ch = &self.channels[ch_idx];
            (ch.bank, ch.bank_lsb, ch.program)
        };
        let maps = Arc::clone(&self.port_key_maps[ch_idx]);
        let entries = maps.as_slice();
        let t_sel = prof_start();
        let Some(sel) = sf_parser::select_layers_multi(entries, bank, bank_lsb, program, key, vel)
        else {
            return;
        };
        prof_add(&PROF_ON_SELECT_NS, t_sel);
        // 轮次计数（round-robin）：每 key 每次 note_on +1，先取后加。
        let slot = Self::key_slot(channel, key);
        let seq_counter = self.seq_counters[slot];
        self.seq_counters[slot] = seq_counter.wrapping_add(1);
        let rand = sf_parser::extra::hash_rand(channel, key, seq_counter);
        let infos = sel.infos;
        let extras = sel.extras;
        let group = self.next_group;
        self.next_group = self.next_group.wrapping_add(1);
        // 完全重复合批：单层时先在最近创建的活跃 voice 里找同参数者（黑乐谱重复
        // NoteOn 常态，tau 峰值段实测完全重复冗余 57.9%）。多层组不参与合批——
        // 各层独立命中会让组内层数不一致，note_off 整组释放会拆散音色。
        let batchable = infos.len() == 1;
        let mut spawned = 0usize;
        for info in infos {
            // SF2 exclusiveClass：同通道同类新音符掐掉旧 voice（鼓组闭镲/开镲互斥）。
            if info.exclusive_class != 0 {
                self.cut_exclusive(channel, info.exclusive_class, frame);
            }
            // SFZ 门控（xfin/xfout/on_cc/seq/sw/rand）：不命中则整层不发声。
            // pitch_random 以音分形式并入播放倍率（确定性，离线=实时）。
            let extra = info.extra_index().and_then(|i| extras.get(i));
            // 只改 region 基础倍率；通道弯音/调音倍率由 voice 内部乘上，
            // 不能被门控覆盖（否则 CPU 会丢弯音、与 GPU 不一致）。
            let mut gate_speed_scale = 1.0f32;
            let mut info_volume = info.volume;
            if let Some(extra) = extra {
                // 只借通道状态评估门控，避免把整个 ChannelState（约 400B）
                // 按 NoteOn 复制；评估结束即释放借用再做 voice/淘汰写操作。
                let gate = {
                    let ch = &self.channels[ch_idx];
                    let gate_ctx = sf_parser::GateCtx {
                        cc: &ch.cc,
                        sw_last: ch.sw_last,
                        seq_counter,
                        rand,
                    };
                    sf_parser::evaluate(extra, key, &gate_ctx)
                };
                let Some(gate) = gate else {
                    continue;
                };
                info_volume *= gate.gain;
                if gate.pitch_cents != 0.0 {
                    gate_speed_scale = 2.0f32.powf(gate.pitch_cents / 1200.0);
                }
                if extra.off_by != 0 {
                    self.cut_group(extra.off_by, group, frame);
                }
            }
            if batchable
                && self.early_key_reject
                && let Some(limit) = self.key_voice_limit
                && self.key_indices[slot].len() + 1 > limit
                && self.reject_single_layer_before_create(
                    slot,
                    limit,
                    group,
                    vel,
                    frame,
                    block_start_abs,
                )
            {
                // 新组会在出生帧被每键上限淘汰：起始包络为 0、同帧淡出，无音频贡献。
                // 先于合批扫描判定（若存在完全重复的可合批 voice，其力度>=最弱旧组，
                // 新组不可能严格弱于最弱组，因此提前拒绝条件不会与合批命中冲突）。
                continue;
            }
            if batchable {
                let pitch_mult = self.channels[ch_idx].pitch_multiplier();
                let speed = info.speed_mult * gate_speed_scale * pitch_mult;
                let scan = self.key_indices[slot].len().min(16);
                let hit = self.key_indices[slot]
                    .iter()
                    .rev()
                    .take(scan)
                    .find(|&&i| {
                        // 跨轨合批会把第二轨的声音送到第一轨的混音链。
                        let voice = &self.voices[i as usize];
                        voice.track == track
                            && voice.matches_batch(
                                &info.sample_data,
                                info.offset,
                                info.speed_mult * gate_speed_scale,
                                speed,
                                vel,
                                end_sample,
                                frame,
                            )
                    })
                    .copied();
                if let Some(i) = hit {
                    self.voices[i as usize].absorb();
                    continue;
                }
            }
            let t_new = prof_start();
            let mut voice = CpuVoice::new(
                info,
                channel,
                track,
                key,
                vel,
                group,
                end_sample,
                frame,
                self.sample_rate,
                &self.channels[ch_idx],
                block_start_abs,
            );
            // 门控增益/音高：只缩放 region 基础倍率（不动通道弯音倍率）。
            // 没有门控时不要调用：SF2 的 velocity/CC 调制已经在 `new` 里
            // 改写了 base_gain，用 `info.volume` 再覆盖会丢掉衰减。
            if extra.is_some() || gate_speed_scale != 1.0 {
                voice.apply_gate(gate_speed_scale, info_volume);
            }
            if let Some(extra) = extra {
                voice.one_shot = extra.one_shot;
                voice.off_group = extra.group;
                voice.apply_lfo(extra);
            }
            prof_add(&PROF_ON_NEW_NS, t_new);
            let new_index = self.voices.len();
            self.voices.push(voice);
            self.key_indices[slot].push(new_index as u32);
            spawned += 1;
        }

        // 每键 voice 上限：超限时按组杀最弱的旧组（同帧按力度竞争，跨帧保留重奏）。
        if spawned > 0
            && let Some(limit) = self.key_voice_limit
        {
            self.enforce_key_voice_limit(slot, limit, group, frame, block_start_abs);
        }

        prof_add(&PROF_NOTE_ON_NS, t_prof);
    }

    /// 预测单层新组是否在创建当帧就会被每键上限整组淘汰。
    ///
    /// 与 `enforce_key_voice_limit` 的首轮判定完全同口径：
    /// 1. `idxs.retain` 去掉 finished/killed 后若不超过上限 → 不淘汰；
    /// 2. 取最弱旧组的 rank `(是否未释放, 最低力度, 首 voice 下标, 组号)`；
    /// 3. 旧最弱组必须在同帧 pending（未开始渲染）才可能和新组竞争；
    /// 4. 新组 rank 更弱（被 `min` 选中）且淘汰它后旧组已不超限 → 新组必被淘汰。
    ///
    /// 不满足任一条件返回 false 走原路径。返回 true 时按原 retain 口径清理索引，
    /// 并保留淘汰计数/存活时长统计，不构造 voice。
    #[allow(clippy::too_many_arguments)] // 事件字段 + 渲染上下文透传
    fn reject_single_layer_before_create(
        &mut self,
        slot: usize,
        limit: usize,
        keep_group: u32,
        velocity: u8,
        frame: u32,
        block_start_abs: u64,
    ) -> bool {
        let abs = block_start_abs + u64::from(frame);
        let mut active_existing = 0usize;
        let mut best: Option<(u8, u8, usize, u32)> = None;
        {
            let idxs = &self.key_indices[slot];
            let mut i = 0usize;
            while i < idxs.len() {
                let first = idxs[i] as usize;
                let v0 = &self.voices[first];
                if v0.finished() || v0.is_killed() {
                    i += 1;
                    continue;
                }
                let group = v0.group;
                let (mut all_released, mut group_vel) = (true, u8::MAX);
                let mut group_len = 0usize;
                while i < idxs.len() {
                    let v = &self.voices[idxs[i] as usize];
                    if v.group != group {
                        break;
                    }
                    if !v.finished() && !v.is_killed() {
                        all_released &= v.is_release_pending_or_done(abs);
                        group_vel = group_vel.min(v.velocity);
                        group_len += 1;
                    }
                    i += 1;
                }
                if group_len == 0 {
                    continue;
                }
                active_existing += group_len;
                let rank = (u8::from(!all_released), group_vel, first, group);
                if best.is_none_or(|b| rank < b) {
                    best = Some(rank);
                }
            }
        }
        if active_existing < limit {
            return false;
        }
        let Some(candidate) = best else {
            return false;
        };
        if !self.voices[candidate.2].pending_at(frame) {
            return false;
        }
        let incoming = (1u8, velocity, self.voices.len(), keep_group);
        if incoming >= candidate {
            return false;
        }
        // 淘汰新组后仍超限（例如历史多层组本身超过上限）时走原循环处理全部淘汰。
        if active_existing > limit {
            return false;
        }
        // 与 enforce_key_voice_limit 的 retain 清理结果一致：只留活跃旧索引。
        let idxs = &mut self.key_indices[slot];
        idxs.retain(|&i| {
            let v = &self.voices[i as usize];
            !v.finished() && !v.is_killed()
        });
        self.voice_stats.evicted_per_key = self.voice_stats.evicted_per_key.saturating_add(1);
        let age = self.current_frames.saturating_sub(frame as usize) as u64;
        self.voice_lifetime.record(age, self.sample_rate, true);
        true
    }

    /// SFZ `off_by`：新音触发时掐掉同组的旧音（鼓组/断音互斥）。
    ///
    /// 只在该 region 声明了 `off_by` 时调用，热路径不扫描。组标签在 SFZ 里是
    /// 全局的（跨 channel 生效），因此按 voice 的 `off_group` 扫描。
    fn cut_group(&mut self, off_by: u16, keep_group: u32, frame: u32) {
        let sample_rate = self.sample_rate;
        let defer = self.defer_events.then_some(frame);
        for i in 0..self.voices.len() {
            let v = &self.voices[i];
            if v.off_group == off_by && v.group != keep_group && !v.finished() && !v.is_killed() {
                self.voices[i].signal_kill_at(sample_rate, defer);
            }
        }
    }

    /// SF2 `exclusiveClass`：同通道（同 class）的新音符掐掉旧 voice。
    ///
    /// 只在 region 声明了 exclusive class 时调用（鼓组），热路径不扫描；
    /// 与 SFZ `off_by` 的区别是 **按通道** 隔离（SF2 语义）。
    fn cut_exclusive(&mut self, channel: u8, class: u8, frame: u32) {
        let sample_rate = self.sample_rate;
        let defer = self.defer_events.then_some(frame);
        for i in 0..self.voices.len() {
            let v = &self.voices[i];
            if v.channel == channel && v.exclusive_class == class && !v.finished() && !v.is_killed()
            {
                self.voices[i].signal_kill_at(sample_rate, defer);
            }
        }
    }

    /// 把音色库的 `<control> set_ccN=v` 写进各通道的初始 CC。
    ///
    /// 必需：Starry 的琴键/锤/踏板三层全部由 `xfin_locc14/15/20` 门控，
    /// 初始 CC 为 0 时三层都会静音（或只剩一层），用户调 CC 也无效。
    pub(super) fn apply_cc_defaults(&mut self) {
        for (ch_idx, defaults) in self.channel_cc_defaults.iter().enumerate() {
            for &(cc, v) in defaults {
                self.channels[ch_idx].set_cc_default(cc, v);
            }
        }
    }

    /// SFZ keyswitch：`sw_lokey..sw_hikey` 区间内的键只切换 `sw_last` 不发声。
    ///
    /// 返回 true 表示该键是开关键、已吞掉。区间在加载音色库时缓存
    /// （`sw_ranges`），热路径只做最多几次区间比较。
    fn update_keyswitch(&mut self, ch_idx: usize, key: u8) -> bool {
        let hit = self.sw_ranges[ch_idx]
            .iter()
            .any(|&(lo, hi)| key >= lo && key <= hi);
        if hit {
            self.channels[ch_idx].sw_last = key;
        }
        hit
    }

    /// SFZ `trigger=release`：扫描块内到期（`end_sample` 落在本块）的音符，
    /// 为其创建释放层。
    ///
    /// 引擎事件表不生成 NoteOff（由 `end_sample` 取代），所以释放层只能在这里
    /// 按到期声音补齐。`release_spawned` 保证一个音符只触发一次。
    ///
    /// 同一次 NoteOn 的各层在 `voices` 里连续创建、组号单调递增，因此到期组
    /// 也按组号有序；用 `last_group` 去重即可。旧实现为每个到期组再全表扫一遍
    /// 标记 `release_spawned`（O(due × V)），在 1 tick 音符密集的文件上是主成本。
    pub(super) fn spawn_due_release_layers(&mut self, block_start: u64, frames: usize) {
        let block_end = block_start + frames as u64;
        let mut due: Vec<(u8, u16, u8, u8, u32, u32)> = Vec::new();
        let mut last_group: Option<u32> = None;
        for v in &mut self.voices {
            if v.is_release_trigger
                || v.release_spawned
                || v.finished()
                || v.killed
                || v.end_sample < block_start
                || v.end_sample >= block_end
                || last_group == Some(v.group)
            {
                continue;
            }
            last_group = Some(v.group);
            v.release_spawned = true;
            due.push((
                v.channel,
                v.track,
                v.key,
                v.velocity,
                (v.end_sample - block_start) as u32,
                v.group,
            ));
        }
        for (channel, track, key, vel, frame, _group) in due {
            self.spawn_release_layers(channel, track, key, vel, frame, block_start);
        }
    }

    /// 同帧没有先后优先权，避免文件内最后一个弱音挤掉强音。
    /// 不同帧保留新起音，单个多层音色超过上限时仍保留完整组。
    fn enforce_key_voice_limit(
        &mut self,
        slot: usize,
        max: usize,
        keep_group: u32,
        frame: u32,
        block_start_abs: u64,
    ) {
        let abs = block_start_abs + u64::from(frame);
        let sample_rate = self.sample_rate;
        let defer = self.defer_events.then_some(frame);
        loop {
            // 淡出保留在 voices 渲染，不再参与合批、选弱和 NoteOff。
            // 同帧密集重奏时，索引规模受活跃层数约束。
            let idxs = &mut self.key_indices[slot];
            if idxs.len() <= max {
                return;
            }
            idxs.retain(|&i| {
                let v = &self.voices[i as usize];
                !v.finished() && !v.is_killed()
            });
            if idxs.len() <= max {
                return;
            }
            // 同组 voice 在索引表里连续（NoteOn 循环 push）：按组聚合选最弱组。
            // 排序与旧单 voice 语义一致：release 中的组优先 → 力度低 → 最早。
            let mut best: Option<(u8, u8, usize, u32)> = None;
            let mut incoming = None;
            let mut i = 0;
            while i < idxs.len() {
                let first = idxs[i] as usize;
                let group = self.voices[first].group;
                let (mut all_released, mut vel) = (true, u8::MAX);
                while i < idxs.len() && self.voices[idxs[i] as usize].group == group {
                    let v = &self.voices[idxs[i] as usize];
                    all_released &= v.is_release_pending_or_done(abs);
                    vel = vel.min(v.velocity);
                    i += 1;
                }
                let rank = (u8::from(!all_released), vel, first, group);
                if group == keep_group {
                    incoming = Some(rank);
                } else if best.is_none_or(|b| rank < b) {
                    best = Some(rank);
                }
            }
            let Some(candidate) = best else {
                return;
            };
            let victim_group = if self.voices[candidate.2].pending_at(frame) {
                incoming.map_or(candidate, |new| new.min(candidate)).3
            } else {
                candidate.3
            };
            let mut killed = 0u64;
            for &i in idxs.iter() {
                let v = &mut self.voices[i as usize];
                if v.group == victim_group {
                    // 1ms 淡出（硬切会产生 click，用户实测）。
                    v.signal_kill_at(sample_rate, defer);
                    killed += 1;
                }
            }
            if killed == 0 {
                return;
            }
            self.voice_stats.evicted_per_key =
                self.voice_stats.evicted_per_key.saturating_add(killed);
        }
    }

    /// NoteOff：释放该 (channel, key) 最老的未释放**层组**（延音踏板按住时只
    /// 标记）。同一次 NoteOn 展开的所有层共享组号，必须整组释放，否则鼓的
    /// L/R 层会被拆开（右声道提前消失）。
    ///
    /// `one_shot` 层（SFZ `loop_mode=one_shot`）忽略 NoteOff：踏板/琴键噪声要
    /// 播到采样末尾，否则会被硬切。
    fn note_off(&mut self, channel: u8, key: u8, frame: u32, block_start_abs: u64) {
        let t_prof = prof_start();
        let Some(ch_idx) = dense_channel(channel as usize) else {
            return;
        };
        let damper = self.channels[ch_idx].damper;
        let defer_events = self.defer_events;
        let slot = Self::key_slot(channel, key);
        let abs_frame = block_start_abs + u64::from(frame);
        // 索引表按创建顺序：正向找第一个未释放 = 最老未释放（O(layer)）
        let idxs = &self.key_indices[slot];
        let target = idxs.iter().find_map(|&i| {
            let v = &self.voices[i as usize];
            (!v.finished()
                && !v.is_release_pending_or_done(abs_frame)
                && !v.held_by_damper
                && !v.is_release_trigger
                && !v.one_shot)
                .then_some((v.group, v.track, v.velocity))
        });
        if let Some((group, track, velocity)) = target {
            let mut last_reference = false;
            for &i in idxs.iter() {
                let i = i as usize;
                let v = &mut self.voices[i];
                if v.group != group
                    || v.finished()
                    || v.held_by_damper
                    || v.is_release_pending_or_done(abs_frame)
                {
                    continue;
                }
                if v.one_shot {
                    continue;
                }
                // 合批 voice：每个 NoteOff 只消耗一个引用，归 1 才真正释放
                if v.dup > 1 {
                    if defer_events {
                        // 整块快速路径：降 dup 的幅度变化须在 NoteOff 所在帧生效。
                        let new_dup = v.dup - 1;
                        v.dup = new_dup;
                        v.dup_steps.push((frame, new_dup));
                    } else {
                        v.dup -= 1;
                    }
                } else {
                    last_reference = true;
                    if damper {
                        v.held_by_damper = true;
                    } else if defer_events {
                        // 整块快速路径：释放推迟到渲染到该帧时生效（此前正常发声）。
                        v.deferred_release_frame = v.deferred_release_frame.min(frame);
                    } else {
                        v.signal_release(ENV_RELEASE);
                    }
                    v.release_spawned = true;
                }
            }
            // 索引留在原位，释放采样追加的索引不能被旧表覆盖。
            if last_reference {
                self.spawn_release_layers(channel, track, key, velocity, frame, block_start_abs);
            }
        }
        prof_add(&PROF_NOTE_OFF_NS, t_prof);
    }

    /// 创建 `trigger=release` 层（该 (channel, key) 的全部释放 region 各一个 voice）。
    ///
    /// 门控（`on_locc64` 等）在**释放时刻**求值——踏板噪声按当时的踏板状态选层，
    /// 这是 SFZ 的语义，也是它比 note_on 时刻求值更正确的地方。
    fn spawn_release_layers(
        &mut self,
        channel: u8,
        track: u16,
        key: u8,
        vel: u8,
        frame: u32,
        block_start_abs: u64,
    ) {
        let Some(ch_idx) = dense_channel(channel as usize) else {
            return;
        };
        let (bank, bank_lsb, program) = {
            let ch = &self.channels[ch_idx];
            (ch.bank, ch.bank_lsb, ch.program)
        };
        let maps = Arc::clone(&self.port_key_maps[ch_idx]);
        let entries = maps.as_slice();
        let Some(sel) =
            sf_parser::select_release_layers_multi(entries, bank, bank_lsb, program, key, vel)
        else {
            return;
        };
        let rand = sf_parser::extra::hash_rand(
            channel,
            key,
            self.seq_counters[ch_idx * 128 + key as usize],
        );
        let group = self.next_group;
        self.next_group = self.next_group.wrapping_add(1);
        let slot = Self::key_slot(channel, key);
        let mut spawned = 0usize;
        for info in sel.infos {
            let extra = info.extra_index().and_then(|i| sel.extras.get(i));
            let mut speed_scale = 1.0f32;
            let mut volume = info.volume;
            if let Some(extra) = extra {
                let gate = {
                    let ch = &self.channels[ch_idx];
                    let gate_ctx = sf_parser::GateCtx {
                        cc: &ch.cc,
                        sw_last: ch.sw_last,
                        seq_counter: 0,
                        rand,
                    };
                    sf_parser::evaluate(extra, key, &gate_ctx)
                };
                let Some(gate) = gate else {
                    continue;
                };
                volume *= gate.gain;
                if gate.pitch_cents != 0.0 {
                    speed_scale = 2.0f32.powf(gate.pitch_cents / 1200.0);
                }
            }
            let mut voice = CpuVoice::new(
                info,
                channel,
                track,
                key,
                if vel == 0 { info.lovel } else { vel },
                group,
                u64::MAX,
                frame,
                self.sample_rate,
                &self.channels[ch_idx],
                block_start_abs,
            );
            if extra.is_some() || speed_scale != 1.0 {
                voice.apply_gate(speed_scale, volume);
            }
            voice.is_release_trigger = true;
            voice.release_spawned = true;
            if let Some(extra) = extra {
                voice.one_shot = extra.one_shot;
                voice.off_group = extra.group;
                voice.apply_lfo(extra);
            }
            let idx = self.voices.len();
            self.voices.push(voice);
            self.key_indices[slot].push(idx as u32);
            spawned += 1;
        }
        // release 层同样计入每键活跃 voice 上限（与 NoteOn 口径一致）。
        if spawned > 0
            && let Some(limit) = self.key_voice_limit
        {
            self.enforce_key_voice_limit(slot, limit, group, frame, block_start_abs);
        }
    }

    /// 控制事件：更新通道状态并把变化传播到该通道的活跃 voice。
    pub(super) fn process_control_channel(
        &mut self,
        channel: u8,
        event: ControlEvent,
        frame: u32,
        block_start_abs: u64,
    ) {
        let Some(ch_idx) = dense_channel(channel as usize) else {
            return;
        };
        // CC121 Reset All Controllers：`ChannelState` 会回 GM 默认值（CC7=100 等），
        // 但 SFZ `<control> set_ccN=v` 定义的通道默认值必须保留——Starry Studio
        // Grand 用 CC14 当音量开关，被 CC121 清零后 xfin 门控整层静音。
        let is_reset = matches!(event, ControlEvent::Raw(0x79, _));
        let action = self.channels[ch_idx].process_control(event);
        if is_reset {
            let defaults = self.channel_cc_defaults[ch_idx].clone();
            for (cc, v) in defaults {
                self.channels[ch_idx].set_cc_default(cc, v);
            }
        }
        // CC120 All Sound Off：立即结束该通道全部 voice（1ms 淡出）。
        if action.all_sound_off {
            for v in self.voices.iter_mut() {
                if v.channel == channel && !v.finished() && !v.is_killed() {
                    v.signal_kill(self.sample_rate);
                }
            }
        }
        // CC123 All Notes Off：按键释放尊重当前延音踏板；踏板按住时标记
        // held_by_damper，等松踏板再释放（与 BASSMIDI/FluidSynth 实测一致）。
        if action.all_notes_off {
            let damper = self.channels[ch_idx].damper;
            for v in self.voices.iter_mut() {
                if v.channel == channel && !v.finished() && !v.held_by_damper && !v.released {
                    if damper {
                        v.held_by_damper = true;
                    } else {
                        v.signal_release(ENV_RELEASE);
                    }
                }
            }
        }
        if action.damper_released {
            // 松开延音踏板：释放被保持的 voice（与 GpuSynth apply_chase 同语义），
            // 并为其补上 SFZ `trigger=release` 层（踏板噪声正是在这一刻发声）。
            let mut held: Vec<(u8, u8, u8, u16)> = Vec::new();
            for v in self.voices.iter_mut() {
                if v.channel == channel && v.held_by_damper && !v.finished() {
                    v.held_by_damper = false;
                    v.signal_release(ENV_RELEASE);
                    if !v.is_release_trigger && !v.release_spawned {
                        v.release_spawned = true;
                        held.push((v.key, v.velocity, 0, v.track));
                    }
                }
            }
            for (key, vel, _, track) in held {
                self.spawn_release_layers(channel, track, key, vel, frame, block_start_abs);
            }
        }
        // 弯音/RPN0-2 变化：更新该通道活跃 voice 的速度（含 time 校正）。
        if action.pitch_changed {
            let mult = self.channels[ch_idx].pitch_multiplier();
            let ch = self.channels[ch_idx];
            let sr = self.sample_rate;
            for v in self.voices.iter_mut() {
                if v.channel == channel && !v.finished() {
                    if v.sf2_wants_pitch_wheel() {
                        v.apply_sf2_modulation(&ch, sr);
                    }
                    v.set_speed(mult, frame, block_start_abs);
                }
            }
        }

        // SF2 运行期 modulator：CC/通道压力/按键压力变化时，按新值重算
        // 该通道（或该键）活跃 voice 的衰减/声像/滤波/音高/包络/LFO/发送量。
        let ch = self.channels[ch_idx];
        let sr = self.sample_rate;
        if let Some(cc) = action.changed_cc {
            let reset = cc == 0x79;
            for v in self.voices.iter_mut() {
                if v.channel == channel && !v.finished() && (reset || v.sf2_wants_cc(cc)) {
                    v.apply_sf2_modulation(&ch, sr);
                    v.set_speed(ch.pitch_multiplier(), frame, block_start_abs);
                }
            }
        }
        match event {
            ControlEvent::ChannelPressure(_) => {
                for v in self.voices.iter_mut() {
                    if v.channel == channel && !v.finished() && v.sf2_wants_channel_pressure() {
                        v.apply_sf2_modulation(&ch, sr);
                        v.set_speed(ch.pitch_multiplier(), frame, block_start_abs);
                    }
                }
            }
            ControlEvent::KeyPressure { key, .. } => {
                for v in self.voices.iter_mut() {
                    if v.channel == channel
                        && v.key == key
                        && !v.finished()
                        && v.sf2_wants_key_pressure()
                    {
                        v.apply_sf2_modulation(&ch, sr);
                        v.set_speed(ch.pitch_multiplier(), frame, block_start_abs);
                    }
                }
            }
            _ => {}
        }
        // CC72/73/75/121（及 GM2 NRPN 包络别名）：重算活跃 voice 的包络时长。
        if action.env_changed {
            let ch = self.channels[ch_idx];
            let sr = self.sample_rate;
            for v in self.voices.iter_mut() {
                if v.channel == channel && !v.finished() {
                    v.apply_env_update(&ch, sr);
                }
            }
        }
        // CC76/77/78（及 GM2 NRPN 颤音别名）：更新 SF2 VibLFO。
        if action.vibrato_changed {
            let ch = self.channels[ch_idx];
            let sr = self.sample_rate;
            let mult = ch.pitch_multiplier();
            for v in self.voices.iter_mut() {
                if v.channel == channel && !v.finished() && v.has_sf2_runtime() {
                    v.apply_sf2_modulation(&ch, sr);
                    v.set_speed(mult, frame, block_start_abs);
                }
            }
        }
        // CC71/74：按新值重算活跃 voice 的滤波器系数。
        // 延迟到段边界由 `apply_filter_dirty` 统一消费（同一段内多次 CC 只算一次）。
        let _ = action.filter_changed;
    }

    /// 消费 CC71/74 的脏标记：对每个变化过的通道重算活跃 voice 的滤波器。
    /// 每段边界调用一次（同段内多次 CC 只重算一次，避免 O(V) × 事件数）。
    pub(super) fn apply_filter_dirty(&mut self) {
        for ch_idx in 0..MAX_CHANNELS {
            if !self.channels[ch_idx].filter_dirty {
                continue;
            }
            self.channels[ch_idx].filter_dirty = false;
            let ch = self.channels[ch_idx];
            let sr = self.sample_rate;
            for v in self.voices.iter_mut() {
                if v.channel as usize == ch_idx && !v.finished() {
                    v.apply_filter_cc(&ch, sr);
                }
            }
        }
    }
}
