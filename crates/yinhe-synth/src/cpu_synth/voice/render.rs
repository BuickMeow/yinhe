//! voice 渲染路径：块级包络切片、常数段快路径、逐帧采样/插值/滤波/输出。
//!
//! 拆自 voice.rs（文件过长）。字段仍是 `CpuVoice` 的（父模块）私有字段，
//! 子模块可直接访问；被本模块调用的父模块方法（advance_env 等）放宽为
//! `pub(in crate::cpu_synth)`。

use super::*;

impl CpuVoice {
    /// 块级渲染：把 `[0, frames)`（区间内帧）按**包络阶段切片**渲染，
    /// 输出**累加**到交错立体声缓冲 `out`（长度 = frames × 2）。
    ///
    /// 核心优化：Delay/Hold/Sustain 是**常数包络段**——整段一次跳过，不再逐帧
    /// 调用 `advance_env`（成本分解实测：tau 峰值段 87% 成本在逐帧包络+控制流，
    /// 采样只占 10%、滤波 5%）。Attack/Decay/Release 仍逐帧推进。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub(in crate::cpu_synth) fn render_block(
        &mut self,
        out: &mut [f32],
        frames: usize,
        fi_start: usize,
        sample_start: u64,
        damper: bool,
        profile_mode: u8,
    ) {
        if frames == 0 || self.env_stage >= ENV_FINISHED {
            return;
        }
        // `start_offset` 与 `fi_start` 同为"本次 render_range 调用内的帧坐标"：
        // 段终点 = fi_start + frames；voice 从 begin 起渲染（之前未开始的帧跳过，
        // 不推进包络——与逐帧语义一致）。start_offset 的跨段前移由调用方
        // `advance_block` 统一处理。
        // 创建块用 start_offset 跳过起音前帧；此后 begin 恒 0（渲染后已 started）
        let begin = if self.started {
            0
        } else {
            self.start_offset as usize
        };
        let seg_end = fi_start + frames;
        if begin >= seg_end {
            return;
        }
        self.started = true;
        // 锚点解析出段首采样进度（替代块末 advance_block 的逐 voice 累加）：
        // `time0` 每次换速后重算，所以放在循环里（见下）。与控制事件切段共用
        // `sample_time_at_abs`：进入本函数的 `sample_start` 是段首绝对位置
        // （fi_start > 0 时也成立），块首绝对位置 = sample_start - fi_start。
        let block_start_abs = sample_start.saturating_sub(fi_start as u64);
        // 到期释放的段内帧（未释放且未被踏板保持时有效；<= 段首表示段首已到期）。
        // 释放点在包络切片边界应用——取代逐帧 O(V×frames) 的到期扫描
        //（8139 voice × 512 帧 × 1723 块 = 72 亿次比较，实测主导成本）。
        // 触发后置 `usize::MAX`：局部变量不随 `self.released` 更新，不置位会
        // 每帧重复 `signal_release`（progress 反复清零 → release 曲线退化为
        // 乘法累积，与 GPU/xsynth 的逐帧 release 不一致）。
        // `one_shot` 忽略 note_off 与到期释放（播到采样末尾），与 GPU 一致。
        let mut release_at: usize = if !self.released && !self.held_by_damper && !self.one_shot {
            self.end_sample.saturating_sub(sample_start) as usize
        } else {
            usize::MAX
        };
        if self.deferred_release_frame != u32::MAX {
            let f = self.deferred_release_frame.saturating_sub(fi_start as u32) as usize;
            release_at = release_at.min(f);
        }
        let mut kill_at: usize = if self.deferred_kill_frame != u32::MAX {
            self.deferred_kill_frame.saturating_sub(fi_start as u32) as usize
        } else {
            usize::MAX
        };
        let mut done = begin.saturating_sub(fi_start);
        let rendered_frames = frames.saturating_sub(done);
        // 合批 dup 的延迟降幅步骤（仅整块快速路径有值）。
        let mut dup_steps = std::mem::take(&mut self.dup_steps);
        let final_dup = self.dup;
        let mut dup_cursor = 0usize;
        if !dup_steps.is_empty() {
            // 首个步骤之前应使用原始 dup（首个步骤值 = 原始 dup - 1）。
            self.dup = dup_steps[0].1.saturating_add(1);
            while dup_cursor < dup_steps.len() && dup_steps[dup_cursor].0 as usize <= done {
                self.dup = dup_steps[dup_cursor].1;
                dup_cursor += 1;
            }
        }
        // kill 早于 release：旧路径里 kill 先置 released，后续 release 不再生效。
        if kill_at < release_at {
            release_at = usize::MAX;
        }
        if release_at <= done {
            if damper {
                self.held_by_damper = true;
            } else {
                self.signal_release(ENV_RELEASE);
            }
            self.deferred_release_frame = u32::MAX;
            release_at = usize::MAX;
        }
        if kill_at <= done {
            self.apply_kill_now(self.sample_rate);
            kill_at = usize::MAX;
        }
        // LFO/ModEnv 在整段内是否启用（网格子段在下面切）。
        let lfo_on = self.has_lfo();
        let is_sf2 = self.sf2.is_some();
        while done < frames {
            // SFZ/SF2 LFO：网格（每 `LFO_GRID` 帧）锚定在 voice 起音，子段在
            // 网格边界处切开，因此增益/音高只与"已渲染帧数"有关，与块长无关。
            // 同一网格单元只重算一次：事件分段/块边界落在单元中点时不重复
            // refresh（否则 SF2 音高 LFO/ModEnv 会随块长改变相位）。
            let (mut sub, constant) = self.env_slice(frames - done);
            if lfo_on {
                let cell = self.lfo_frames / LFO_GRID;
                if self.lfo_cell != cell {
                    if is_sf2 {
                        let delta = self.lfo_frames.saturating_sub(self.lfo_refreshed_frames);
                        self.refresh_lfo(delta);
                        self.lfo_refreshed_frames = self.lfo_frames;
                        if self.sf2_filter_modulated() {
                            self.update_sf2_filter(self.sample_rate);
                        }
                    } else {
                        self.refresh_sfz_lfo_cell(cell);
                    }
                    self.lfo_cell = cell;
                    self.set_speed(self.pitch_mult, (fi_start + done) as u32, block_start_abs);
                }
                let next_grid = (cell + 1) * LFO_GRID;
                let to_grid = (next_grid - self.lfo_frames) as usize;
                sub = sub.min(to_grid.max(1));
            }
            if sub == 0 {
                break;
            }
            if dup_cursor < dup_steps.len() {
                let at = dup_steps[dup_cursor].0 as usize;
                if at <= done + sub {
                    sub = at.saturating_sub(done).max(1);
                }
            }
            let mut do_release = false;
            if release_at != usize::MAX && release_at <= done + sub {
                sub = release_at.saturating_sub(done).max(1);
                do_release = true;
            }
            let mut do_kill = false;
            if kill_at != usize::MAX && kill_at <= done + sub {
                sub = kill_at.saturating_sub(done).max(1);
                do_kill = true;
            }
            let time0 = self.sample_time_at_abs(sample_start);
            self.render_sub(out, done, sub, fi_start, time0, constant, profile_mode);
            if lfo_on {
                self.lfo_frames += sub as u32;
            }
            done += sub;
            while dup_cursor < dup_steps.len() && dup_steps[dup_cursor].0 as usize <= done {
                self.dup = dup_steps[dup_cursor].1;
                dup_cursor += 1;
            }
            if do_release {
                if damper {
                    self.held_by_damper = true;
                } else {
                    self.signal_release(ENV_RELEASE);
                }
                self.deferred_release_frame = u32::MAX;
                release_at = usize::MAX;
            }
            if do_kill {
                self.apply_kill_now(self.sample_rate);
                kill_at = usize::MAX;
            }
        }
        // SF2 的 LFO delay/ModEnv 以 note-on 为起点：即使当前没有可听效果，
        // 也要推进时间轴，之后 CC1 打开颤音时相位/包络才是正确的。
        if !lfo_on && is_sf2 {
            self.lfo_frames += rendered_frames as u32;
            self.advance_mod_env(rendered_frames as u32);
            self.lfo_refreshed_frames = self.lfo_frames;
        }
        // dup 步骤已按帧消费完毕；逻辑值恢复为事件派发后的最终 dup。
        dup_steps.clear();
        self.dup_steps = dup_steps;
        self.dup = final_dup;
    }

    /// 包络推进到下一阶段边界：返回 `(子段帧数, 包络是否常数)`。
    ///
    /// 常数段（Delay/Hold/Sustain）在 `render_sub` 里不逐帧推进；非常数段
    /// （Attack/Decay/Release）逐帧推进（增益逐帧变化）。逐帧语义与
    /// `advance_env` 完全一致（子段边界 = 阶段切换的帧）。
    fn env_slice(&mut self, frames_left: usize) -> (usize, bool) {
        if self.env_stage >= ENV_FINISHED || frames_left == 0 {
            return (0, true);
        }
        match self.env_stage {
            0 => {
                // Delay：包络不变
                let remaining = (self.delay_frames - self.stage_progress).max(0.0);
                let to_boundary = remaining.ceil() as usize;
                let n = frames_left.min(to_boundary.max(1));
                self.stage_progress += n as f32;
                if self.stage_progress + 1.0 >= self.delay_frames {
                    self.env_stage = 1;
                    self.stage_progress = 0.0;
                }
                (n, true)
            }
            1 => {
                // Attack：线性，逐帧
                let remaining = (self.attack_frames - self.stage_progress).max(0.0);
                let to_boundary = remaining.ceil() as usize;
                (frames_left.min(to_boundary.max(1)), false)
            }
            2 => {
                // Hold：包络不变
                let remaining = (self.hold_frames - self.stage_progress).max(0.0);
                let to_boundary = remaining.ceil() as usize;
                let n = frames_left.min(to_boundary.max(1));
                self.stage_progress += n as f32;
                if self.stage_progress + 1.0 >= self.hold_frames {
                    self.env_stage = 3;
                    self.decay_start = self.envelope;
                    self.stage_progress = 0.0;
                }
                (n, true)
            }
            3 => {
                // Decay：指数，逐帧
                let remaining = (self.decay_frames - self.stage_progress).max(0.0);
                let to_boundary = remaining.ceil() as usize;
                (frames_left.min(to_boundary.max(1)), false)
            }
            4 => {
                // Sustain：常数，整段一次跳过（最大收益点）
                let peak = self.env_level;
                self.envelope = self.sustain_level * peak;
                (frames_left, true)
            }
            5 => {
                // Release：指数，逐帧
                let remaining = (self.release_frames - self.stage_progress).max(0.0);
                let to_boundary = remaining.ceil() as usize;
                (frames_left.min(to_boundary.max(1)), false)
            }
            _ => (0, true),
        }
    }

    /// 渲染一个子段：逐帧采样/插值/滤波/输出；非常数包络段逐帧推进包络。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    fn render_sub(
        &mut self,
        out: &mut [f32],
        offset: usize,
        n: usize,
        fi_start: usize,
        time0: f64,
        constant_env: bool,
        profile_mode: u8,
    ) {
        let gain = self.base_gain * self.dup as f32 * self.lfo_gain;
        let (chorus_send, reverb_send) = self.sf2_send_levels();
        // 发送量为 0 时（SFZ 恒 0、多数 SF2 region 也是 0）不写合唱/混响 4 路：
        // 目标 scratch 每段开头已清零，累加 0 是空操作。省掉每帧 4 次读改写
        // 与 4 次乘法，scratch 写带宽降到 1/3。
        let sends_on = chorus_send != 0.0 || reverb_send != 0.0;
        // 循环不变量提出：self 是 &mut 且循环内有 advance_env 调用，
        // LLVM 无法证明这些字段不被改，逐帧字段 load 全部省掉。
        let max_idx = self.sample_length.saturating_sub(1);
        let loop_cont = self.loop_mode == 1;
        let loop_sus_mode = self.loop_mode == 2;
        let loop_avail = self.loop_end > self.loop_start;
        let loop_start = self.loop_start;
        let loop_end = self.loop_end;
        let loop_len = loop_end.saturating_sub(loop_start);
        let scale = 1 + self.is_stereo as u32;
        let sample_offset = self.sample_offset;
        let sample_length = self.sample_length;
        let is_stereo = self.is_stereo;
        let linear = self.interp == 1;
        let cubic = self.interp == 2;
        let cutoff_on = self.cutoff > 0.0;
        let speed = f64::from(self.speed);
        let pan_l = self.pan_l;
        let pan_r = self.pan_r;
        let fi0 = fi_start + offset;
        let loop_active =
            (loop_cont || (loop_sus_mode && self.env_stage < ENV_RELEASE)) && loop_avail;
        // 常数段快路径（Delay/Hold/Sustain，profile 采样关闭）：通用循环里的
        // 包络/循环/profile 分支每帧都在判断，但条件在子段内恒定，编译器
        // 无法从通用循环里消掉——这里独立一份精简循环，把采样 slice、包络
        // 增益、滤波状态全部寄存器化（通用路径因 advance_env 的 &mut self
        // 借用无法这样借）。循环回绕是否生效由循环外的 `loop_active` 布尔
        // 控制（恒定分支，预测稳定）。
        if constant_env && profile_mode == 0 {
            let sample: &[f32] = &self.sample;
            let env = self.envelope;
            let (b0, b1, b2, a1, a2) = (
                self.flt_b0,
                self.flt_b1,
                self.flt_b2,
                self.flt_a1,
                self.flt_a2,
            );
            let (mut s1, mut s2) = (self.flt_s1, self.flt_s2);
            let (mut s1r, mut s2r) = (self.flt_s1r, self.flt_s2r);
            let end_when_over = !loop_cont;
            let mut finished = false;
            // 常数包络 + 线性 + 立体声 + 无循环/发送（Starry/钢琴等多数音符）：
            // 用 [L,R] 帧切片缩小样本视图，消除循环/声道/插值/发送分支，
            // 让编译器对双声道做向量化。
            let base = sample_offset as usize;
            let valid_frames = base.saturating_add(sample_length as usize);
            let stereo_ok = linear
                && is_stereo
                && !loop_active
                && !sends_on
                && sample.len().is_multiple_of(2)
                && valid_frames <= sample.len() / 2;
            if stereo_ok {
                let stereo = &sample.as_chunks::<2>().0[..valid_frames];
                let max_frame = max_idx as usize;
                for i in 0..n {
                    let t = time0 + (offset + i) as f64 * speed;
                    let idx = t as u64 as usize;
                    let frac = (t - idx as f64) as f32;
                    if idx < sample_length as usize {
                        let f = base + idx;
                        let x = stereo[f];
                        let mut l = x[0];
                        let mut r = x[1];
                        if idx < max_frame {
                            let nxt = stereo[f + 1];
                            l += (nxt[0] - l) * frac;
                            r += (nxt[1] - r) * frac;
                        }
                        let mut s_l = l * gain * env;
                        let mut s_r = r * gain * env;
                        if cutoff_on {
                            let out_l = b0 * s_l + s1;
                            s1 = b1 * s_l - a1 * out_l + s2;
                            s2 = b2 * s_l - a2 * out_l;
                            s_l = out_l;
                            let out_r = b0 * s_r + s1r;
                            s1r = b1 * s_r - a1 * out_r + s2r;
                            s2r = b2 * s_r - a2 * out_r;
                            s_r = out_r;
                        }
                        let oi = (offset + i) * 6;
                        out[oi] += s_l * pan_l;
                        out[oi + 1] += s_r * pan_r;
                    } else if end_when_over {
                        finished = true;
                        break;
                    }
                }
                if cutoff_on {
                    self.flt_s1 = s1;
                    self.flt_s2 = s2;
                    self.flt_s1r = s1r;
                    self.flt_s2r = s2r;
                }
                if finished {
                    self.env_stage = ENV_FINISHED;
                }
                return;
            }
            for i in 0..n {
                let fi = (fi0 + i) as u32;
                // t 以段起点为基准（time0 对齐到 sample_start；fi 为块内坐标）
                let t = time0 + (fi as usize - fi_start) as f64 * speed;
                let mut idx = t as u64;
                // frac 必须取**未回绕**位置的尾数：回绕后的 idx 是循环内坐标，
                // 用 t - idx 会得到从循环起点累计的巨大小数，线性/四点插值
                // 会把样本放大成爆炸值（长音进入 Sustain 常数段后触发）。
                let frac = (t - idx as f64) as f32;
                if loop_active && idx > loop_end as u64 {
                    idx = (idx - loop_end as u64 - 1) % loop_len as u64 + loop_start as u64;
                }
                if idx < sample_length as u64 {
                    let si = ((sample_offset as u64 + idx) * scale as u64) as usize;
                    let mut l0 = sample.get(si).copied().unwrap_or(0.0);
                    let mut r0 = if is_stereo {
                        sample.get(si + 1).copied().unwrap_or(0.0)
                    } else {
                        l0
                    };
                    if cubic {
                        // 4 点 Catmull-Rom：邻居沿循环回绕（否则每个 loop 周期在
                        // 接缝处出现一次咔哒）。`l0/r0` 已是 idx 处的值，只需补
                        // idx-1 / idx+1 / idx+2 三个邻居。
                        let p0 = read_frame(
                            sample,
                            sample_offset as u64,
                            scale,
                            is_stereo,
                            idx.wrapping_sub(1),
                            loop_active,
                            loop_start,
                            loop_end,
                            sample_length,
                        );
                        let p2 = read_frame(
                            sample,
                            sample_offset as u64,
                            scale,
                            is_stereo,
                            idx + 1,
                            loop_active,
                            loop_start,
                            loop_end,
                            sample_length,
                        );
                        let p3 = read_frame(
                            sample,
                            sample_offset as u64,
                            scale,
                            is_stereo,
                            idx + 2,
                            loop_active,
                            loop_start,
                            loop_end,
                            sample_length,
                        );
                        l0 = catmull_rom(p0.0, l0, p2.0, p3.0, frac);
                        r0 = if is_stereo {
                            catmull_rom(p0.1, r0, p2.1, p3.1, frac)
                        } else {
                            l0
                        };
                    } else if linear && idx < max_idx as u64 {
                        let i1 = si + scale as usize;
                        let l1 = sample.get(i1).copied().unwrap_or(0.0);
                        let r1 = if is_stereo {
                            sample.get(i1 + 1).copied().unwrap_or(0.0)
                        } else {
                            l1
                        };
                        l0 += (l1 - l0) * frac;
                        r0 += (r1 - r0) * frac;
                    }
                    let mut s_l = l0 * gain * env;
                    let mut s_r = r0 * gain * env;
                    if cutoff_on {
                        let out_l = b0 * s_l + s1;
                        s1 = b1 * s_l - a1 * out_l + s2;
                        s2 = b2 * s_l - a2 * out_l;
                        s_l = out_l;
                        if is_stereo {
                            let out_r = b0 * s_r + s1r;
                            s1r = b1 * s_r - a1 * out_r + s2r;
                            s2r = b2 * s_r - a2 * out_r;
                            s_r = out_r;
                        } else {
                            s_r = s_l;
                        }
                    }
                    let oi = (offset + i) * 6;
                    let ol = s_l * pan_l;
                    let or = s_r * pan_r;
                    out[oi] += ol;
                    out[oi + 1] += or;
                    if sends_on {
                        out[oi + 2] += ol * chorus_send;
                        out[oi + 3] += or * chorus_send;
                        out[oi + 4] += ol * reverb_send;
                        out[oi + 5] += or * reverb_send;
                    }
                } else if end_when_over {
                    finished = true;
                    break;
                }
            }
            if cutoff_on {
                self.flt_s1 = s1;
                self.flt_s2 = s2;
                self.flt_s1r = s1r;
                self.flt_s2r = s2r;
            }
            if finished {
                self.env_stage = ENV_FINISHED;
            }
            return;
        }
        for i in 0..n {
            let fi = (fi0 + i) as u32;

            // 成本分解：3 = 仅包络推进（无采样位置/循环控制流）
            if profile_mode == 3 {
                if !constant_env {
                    self.advance_env();
                }
                continue;
            }

            let t = time0 + (fi as usize - fi_start) as f64 * speed;
            let mut idx = t as u64;
            let frac = (t - idx as f64) as f32;

            // 循环处理（与 xsynth 一致）：1=Continuous 恒循环；2=Sustain 仅未 release 循环
            let released = self.env_stage >= ENV_RELEASE;
            let loop_sus = loop_sus_mode && !released;
            let has_loop = (loop_cont || loop_sus) && loop_avail;
            if has_loop && idx > loop_end as u64 {
                idx = (idx - loop_end as u64 - 1) % loop_len as u64 + loop_start as u64;
            }

            // 成本分解：2 = 保留采样位置/循环控制流，跳过数据读取/插值/滤波/输出
            if profile_mode == 2 {
                if !constant_env {
                    self.advance_env();
                }
                continue;
            }

            if idx < sample_length as u64 {
                let si = ((sample_offset as u64 + idx) * scale as u64) as usize;
                let mut l0 = self.sample.get(si).copied().unwrap_or(0.0);
                let mut r0 = if is_stereo {
                    self.sample.get(si + 1).copied().unwrap_or(0.0)
                } else {
                    l0
                };
                if cubic {
                    let p0 = read_frame(
                        &self.sample,
                        sample_offset as u64,
                        scale,
                        is_stereo,
                        idx.wrapping_sub(1),
                        has_loop,
                        loop_start,
                        loop_end,
                        sample_length,
                    );
                    let p2 = read_frame(
                        &self.sample,
                        sample_offset as u64,
                        scale,
                        is_stereo,
                        idx + 1,
                        has_loop,
                        loop_start,
                        loop_end,
                        sample_length,
                    );
                    let p3 = read_frame(
                        &self.sample,
                        sample_offset as u64,
                        scale,
                        is_stereo,
                        idx + 2,
                        has_loop,
                        loop_start,
                        loop_end,
                        sample_length,
                    );
                    l0 = catmull_rom(p0.0, l0, p2.0, p3.0, frac);
                    r0 = if is_stereo {
                        catmull_rom(p0.1, r0, p2.1, p3.1, frac)
                    } else {
                        l0
                    };
                } else if linear && idx < max_idx as u64 {
                    let i1 = si + scale as usize;
                    let l1 = self.sample.get(i1).copied().unwrap_or(0.0);
                    let r1 = if is_stereo {
                        self.sample.get(i1 + 1).copied().unwrap_or(0.0)
                    } else {
                        l1
                    };
                    l0 += (l1 - l0) * frac;
                    r0 += (r1 - r0) * frac;
                }
                let mut s_l = l0 * gain * self.envelope;
                let mut s_r = r0 * gain * self.envelope;
                // 成本分解：1 = 无滤波
                if cutoff_on && profile_mode != 1 {
                    // Transposed DirectForm2 biquad：y = b0*x + s1;
                    // s1 = b1*x - a1*y + s2; s2 = b2*x - a2*y（状态 2 个/声道）
                    let out_l = self.flt_b0 * s_l + self.flt_s1;
                    self.flt_s1 = self.flt_b1 * s_l - self.flt_a1 * out_l + self.flt_s2;
                    self.flt_s2 = self.flt_b2 * s_l - self.flt_a2 * out_l;
                    s_l = out_l;
                    if is_stereo {
                        let out_r = self.flt_b0 * s_r + self.flt_s1r;
                        self.flt_s1r = self.flt_b1 * s_r - self.flt_a1 * out_r + self.flt_s2r;
                        self.flt_s2r = self.flt_b2 * s_r - self.flt_a2 * out_r;
                        s_r = out_r;
                    } else {
                        // 单声道样本只用一组滤波器，右声道复用左输出（与 xsynth mono 一致）
                        s_r = s_l;
                    }
                }
                let oi = (offset + i) * 6;
                let ol = s_l * pan_l;
                let or = s_r * pan_r;
                out[oi] += ol;
                out[oi + 1] += or;
                if sends_on {
                    out[oi + 2] += ol * chorus_send;
                    out[oi + 3] += or * chorus_send;
                    out[oi + 4] += ol * reverb_send;
                    out[oi + 5] += or * reverb_send;
                }
            } else if !loop_cont {
                // 采样播完（NoLoop/OneShot/LoopSustain release 后）：结束 voice
                self.env_stage = ENV_FINISHED;
            }

            if !constant_env {
                self.advance_env();
            }
        }
    }
}

/// 按帧索引读一个采样（立体声返回 (l, r)）；循环启用时先回绕到循环区。
///
/// 越界（含 cubic 在采样末尾探测 idx+1/idx+2）返回 0：只在最后两帧发生，
/// 听感可忽略。
#[inline]
#[allow(clippy::too_many_arguments)]
fn read_frame(
    sample: &[f32],
    sample_offset: u64,
    scale: u32,
    is_stereo: bool,
    frame: u64,
    loop_active: bool,
    loop_start: u32,
    loop_end: u32,
    sample_length: u32,
) -> (f32, f32) {
    // 循环区内双向回绕：上界 `> loop_end` 与下界 `< loop_start` 都要落回循环区，
    // 否则接缝处取到循环区外的样本（每个周期一次咔哒）。
    let frame = if loop_active && loop_end > loop_start {
        let loop_len = (loop_end - loop_start) as u64;
        if frame > loop_end as u64 {
            (frame - loop_end as u64 - 1) % loop_len + loop_start as u64
        } else if frame < loop_start as u64 {
            (frame + loop_len - loop_start as u64) % loop_len + loop_start as u64
        } else {
            frame
        }
    } else {
        frame
    };
    if frame >= sample_length as u64 {
        return (0.0, 0.0);
    }
    let si = ((sample_offset + frame) * scale as u64) as usize;
    let l = sample.get(si).copied().unwrap_or(0.0);
    let r = if is_stereo {
        sample.get(si + 1).copied().unwrap_or(0.0)
    } else {
        l
    };
    (l, r)
}

/// 4 点 Catmull-Rom（与音频素材取帧同款，`t` ∈ 0..1，p1 为当前点）。
#[inline]
fn catmull_rom(p0: f32, p1: f32, p2: f32, p3: f32, t: f32) -> f32 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * p1)
        + (-p0 + p2) * t
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
        + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3)
}
