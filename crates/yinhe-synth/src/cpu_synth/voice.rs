//! CPU voice：采样播放（loop/插值）+ 7 阶段包络 + per-voice biquad。
//!
//! 逐帧语义与 WGSL shader（`shaders/voice_render.wgsl`）逐行对齐：
//! - 采样位置用**锚点解析式** `t = anchor_time + (绝对位置 − anchor_abs) × speed`，
//!   段边界换速时按 WGSL 公式校正 `time` 保持位置连续；
//! - 循环回绕 `idx > loop_end → (idx - end - 1) % len + start`（与 xsynth 一致）；
//! - 包络 7 阶段：Attack 线性、Decay/Release 指数 `(1-t)^8`；
//! - biquad **Transposed DirectForm2**（状态 2 个/声道），单声道样本右声道复用左声道输出；
//! - 块末 `time += speed * act_frames` 并回绕（避免长曲 f32 精度漂移）。
//!
//! 与 GPU 的差异（有意）：`time` 用 f64（对齐 xsynth 的 `position: f64`，
//! 无长曲漂移），采样长度按**帧**而非元素计算（修正 GPU 立体声样本的越界）。

use std::sync::Arc;

use crate::channel_state::ChannelState;
use crate::sf_parser::sf2_runtime::{
    GEN_ATTACK_VOLENV, GEN_ATTENUATION, GEN_COARSE_TUNE, GEN_DECAY_VOLENV, GEN_DELAY_VOLENV,
    GEN_FILTER_FC, GEN_FILTER_Q, GEN_FINE_TUNE, GEN_HOLD_VOLENV, GEN_PAN, GEN_RELEASE_VOLENV,
    GEN_SUSTAIN_VOLENV, centibels_to_amp, cents_to_hz,
};
use crate::sf_parser::{KeyInfo, LayerExtra, Lfo, Sf2Runtime, evaluate_mods};
use crate::voice_params::env_frames_for_cc;

/// LFO 增益/音高的重算网格（帧）。与块长无关是 CPU/GPU 一致的前提。
pub(super) const LFO_GRID: u32 = 64;

/// 包络结束阶段。
pub(super) const ENV_FINISHED: u32 = 6;
/// release 阶段（shader 的 mode 5）。
pub(super) const ENV_RELEASE: u32 = 5;

/// 单声道/立体声采样帧数（交错立体声按帧折算）。
fn frame_count(info: &KeyInfo) -> u32 {
    (info.sample_data.len() / (1 + info.is_stereo as usize)) as u32
}

/// SF2 运行期状态（每条 voice 一份；`runtime` 按 region 共享）。
pub(super) struct Sf2VoiceState {
    runtime: Arc<Sf2Runtime>,
    /// 有效键/力度（`keynum`/`velocity` generator 固定后）。
    key: u8,
    vel: u8,

    // 烘焙基准（KeyInfo 静态值；运行期 CC 调制在此之上加增量）
    base_gain: f32,
    project_gain: f32,
    base_pan: f32,
    base_cutoff_cents: f32,
    base_resonance: f32,
    static_speed: f32,
    base_speed: f32,
    base_env_sec: [f32; 5],
    base_sustain: f32,
    project_pan_l: f32,
    project_pan_r: f32,

    // 当前滤波基准（含运行期 CC 调制，未含 LFO/ModEnv）
    cutoff_cents: f32,
    resonance: f32,
    filter_cc_cents: f32,
    filter_cc_db: f32,
    project_filter: bool,

    // ModEnv/LFO/发送量（note-on 与 CC 变化时重算）
    mod_env: [f32; 6],
    mod_lfo_delay: f32,
    mod_lfo_freq: f32,
    vib_lfo_delay: f32,
    vib_lfo_freq: f32,
    mod_lfo_to_pitch: f32,
    vib_lfo_to_pitch: f32,
    mod_env_to_pitch: f32,
    mod_lfo_to_filter: f32,
    mod_env_to_filter: f32,
    mod_lfo_to_volume: f32,
    chorus_send: f32,
    reverb_send: f32,
}

pub(super) struct CpuVoice {
    pub(super) channel: u8,
    /// 来源音轨（AR 每轨电平表按它汇总；与音频输出无关）。
    pub(super) track: u16,
    pub(super) key: u8,
    /// NoteOn 力度（每键 voice 上限超限时优先杀最弱旧组）。
    pub(super) velocity: u8,
    /// 同一次 NoteOn 展开的层组号：note_off / layer 淘汰按组操作，
    /// 避免把鼓的 L/R 层或叠加强度层拆散（xsynth `VoiceGroup` 语义）。
    pub(super) group: u32,
    /// 音符结束时间（绝对 sample；到期自释，NoteOn 携带）。
    pub(super) end_sample: u64,
    pub(super) held_by_damper: bool,
    /// 已发 release（防止重复触发；damper 保持的 voice 不置位）。
    pub(super) released: bool,
    /// 已发 kill（淘汰中，1ms 淡出）：不再计入活跃数、不参与淘汰候选
    /// （xsynth `Voice::is_killed()` 语义）。
    pub(super) killed: bool,

    // 采样
    sample: Arc<[f32]>,
    is_stereo: bool,
    interp: u32,
    sample_length: u32,
    sample_offset: u32,
    speed: f32,
    base_speed: f32,
    base_gain: f32,
    /// 完全重复音符的合批引用数：N 个同参数 NoteOn 合成一个 voice，
    /// note_off 逐个递减，归 1 才真正释放。有效增益 = base_gain × dup。
    pub(super) dup: u32,
    /// 已开始渲染（合批判定：同帧未开始才能合并；替代旧的 time != 0 检查）。
    started: bool,
    /// 位置锚点：`anchor_abs`（绝对 sample，锚定时的块首）处采样进度为
    /// `anchor_time`。渲染时 `t = anchor_time + (当前绝对位置 − anchor_abs) ×
    /// speed` 解析计算——块末不再需要 O(V) 的 time 累加/回绕（WGSL 同语义）。
    anchor_abs: u64,
    anchor_time: f64,
    /// 块内起始帧（NoteOn 所在帧；块末清零）。
    start_offset: u32,

    // 包络（字段与 WGSL VoiceState 对应；pub(super) 供交叉测试比对）
    pub(super) envelope: f32,
    pub(super) env_stage: u32,
    pub(super) stage_progress: f32,
    pub(super) env_level: f32,
    pub(super) sustain_level: f32,
    pub(super) env_start: f32,
    pub(super) decay_start: f32,
    pub(super) delay_frames: f32,
    pub(super) attack_frames: f32,
    pub(super) hold_frames: f32,
    pub(super) decay_frames: f32,
    pub(super) release_frames: f32,
    orig_attack_frames: f32,
    orig_decay_frames: f32,
    orig_release_frames: f32,

    // 声像（音色库基础声像；通道音量/声像在 yinhe-dsp）
    pan_l: f32,
    pan_r: f32,

    // per-voice biquad（Transposed DirectForm2；cutoff > 0 启用，状态 2 个/声道）
    pub(in crate::cpu_synth) cutoff: f32,
    /// 音色库自身 cutoff/resonance/filter_type（CC71/74 重算的基准）。
    base_cutoff: f32,
    base_resonance: f32,
    filter_type: u32,
    flt_b0: f32,
    flt_b1: f32,
    flt_b2: f32,
    flt_a1: f32,
    flt_a2: f32,
    flt_s1: f32,
    flt_s2: f32,
    flt_s1r: f32,
    flt_s2r: f32,

    // 循环
    loop_mode: u32,
    loop_start: u32,
    loop_end: u32,

    // ── SFZ 运行期附加行为 ──
    /// `trigger=release` 层：由音符结束/踏板松开创建，自己不再触发释放层。
    pub(super) is_release_trigger: bool,
    /// `one_shot`：忽略 note_off/踏板，播到采样结束。
    pub(super) one_shot: bool,
    /// SFZ `off_by` 按它掐音（0 = 不参与）。
    pub(super) off_group: u16,
    /// SF2 `exclusiveClass`（0 = 不参与）：同通道同类新音符掐掉旧 voice。
    pub(super) exclusive_class: u8,
    /// 该 voice 的释放层是否已创建（避免重复触发）。
    pub(super) release_spawned: bool,
    /// 整块快速渲染路径：NoteOff 应在块内哪一帧触发释放（u32::MAX = 无）。
    /// 事件在块首按时间顺序统一派发，voice 在整个块渲染时按该帧切片生效。
    pub(super) deferred_release_frame: u32,
    /// 整块快速渲染路径：淘汰/kill 应在块内哪一帧生效（u32::MAX = 无）。
    pub(super) deferred_kill_frame: u32,
    /// 整块快速渲染路径：合批 voice 的 NoteOff 延迟降 dup 步骤：
    /// `(块内帧, 该帧之后的 dup 值)`，按时间递增。渲染后清空。
    pub(super) dup_steps: Vec<(u32, u32)>,
    /// 振幅 LFO（dB 深度，正弦）；None = 无。
    amp_lfo: Option<Lfo>,
    /// 音高 LFO（cents 深度）；None = 无。
    pitch_lfo: Option<Lfo>,
    /// LFO 起始相位（0..1，来自 SFZ `phase`）。
    lfo_phase0: f32,
    /// 自 voice 起音以来已渲染的帧数（LFO 的时间基准）。
    ///
    /// **必须以"已渲染帧数"为唯一时间基准**：块长、分段边界、CPU/GPU 后端
    /// 都不影响结果，离线导出与实时回放逐样本一致。
    lfo_frames: u32,
    /// 已应用到 `lfo_gain`/LFO 调制的网格单元号（`lfo_frames / LFO_GRID`）。
    /// `u32::MAX` = 尚未计算。同一网格单元跨事件分段/块边界复用缓存值，
    /// 既避免每小段重复 sin/powf，也保证网格值按单元起点求值。
    lfo_cell: u32,
    /// 上次推进 SF2 ModEnv 时的 `lfo_frames`（网格/分段边界推进的增量基准）。
    lfo_refreshed_frames: u32,
    /// 本网格的振幅 LFO 增益（线性；无 LFO 时 1.0）。
    lfo_gain: f32,
    /// 弯音/调音倍率（`set_speed` 写入；与 LFO 倍率相乘得到最终 speed）。
    pitch_mult: f32,
    /// SF2 ModLFO/ModEnv/SFZ LFO 的最终音高倍率。
    lfo_pitch_mult: f32,
    /// SF2 ModLFO/ModEnv 对滤波器的音分偏移（网格重算）。
    lfo_filter_cents: f32,
    /// 采样率（LFO 时间基准换算）。
    sample_rate: u32,

    // ── SF2 运行期 ──
    sf2: Option<Sf2VoiceState>,
    /// 单元测试注入的效果发送量（生产不参与运行）。
    #[cfg(test)]
    pub(super) test_sends: (f32, f32),
    /// ModEnv 阶段：0 delay / 1 attack / 2 hold / 3 decay / 4 sustain / 5 release / 6 finished。
    mod_env_stage: u32,
    mod_env_progress: f32,
    mod_env_value: f32,
    mod_env_release_start: f32,
}

/// SF2 LFO：正弦，延迟前输出 0。
#[inline]
fn lfo_at(t: f32, delay: f32, freq: f32) -> f32 {
    if t < delay {
        0.0
    } else {
        (std::f32::consts::TAU * freq * (t - delay)).sin()
    }
}

/// GM2 CC76 颤音速率：64 = 原值，0 = 半速，127 ≈ 2 倍。
#[inline]
fn vib_rate_factor(cc: u8) -> f32 {
    2.0f32.powf((f32::from(cc) - 64.0) / 64.0)
}

/// GM2 CC77 颤音深度：64 = 原值，0 = 关闭，127 ≈ 2 倍。
#[inline]
fn vib_depth_factor(cc: u8) -> f32 {
    (f32::from(cc) / 64.0).clamp(0.0, 2.0)
}

/// GM2 CC78 颤音延迟：64 = 原值，0 = 不延迟，127 ≈ +1 秒。
#[inline]
fn vib_delay_offset(cc: u8) -> f32 {
    ((f32::from(cc) - 64.0) / 64.0).clamp(0.0, 1.0)
}

mod render;

impl CpuVoice {
    /// 由 key map 快照（`note_on` 时零公式计算）构造 voice。
    /// `end_sample`：音符结束的绝对 sample（到期自释）。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub(super) fn new(
        info: &KeyInfo,
        channel: u8,
        track: u16,
        key: u8,
        velocity: u8,
        group: u32,
        end_sample: u64,
        start_offset: u32,
        sample_rate: u32,
        ch: &ChannelState,
        block_start_abs: u64,
    ) -> Self {
        // 展开共享参数（speed/增益/声像/滤波/包络时长；公式唯一实现在
        // `voice_params::VoiceParams`，CPU/GPU 不再各写一份）。
        // 声像说明：等功率法则（与 xsynth stereo spawner 一致，左右各 1.42
        // 补偿，中心 pan → 1.0）。xsynth 的净输出另被其通道层无条件 pan=0.5
        // 衰减 √2，我们不做该层（声像保持标准正确）；响度差由输出软限幅兜底。
        // 增益在加载期烘焙（`sf_parser::pan_gains`），运行期零三角函数。
        let p = crate::voice_params::VoiceParams::from_key_info(info, ch, sample_rate);
        let sf2 = info.sf2.as_ref().map(|runtime| {
            let ekey = if runtime.key_fixed >= 0 {
                runtime.key_fixed as u8
            } else {
                key
            };
            let evel = if runtime.vel_fixed >= 0 {
                runtime.vel_fixed as u8
            } else {
                velocity
            };
            let attack_scale = ch.synth.attack_scale.clamp(0.1, 10.0);
            let release_scale = ch.synth.release_scale.clamp(0.1, 10.0);
            Sf2VoiceState {
                runtime: Arc::clone(runtime),
                key: ekey,
                vel: evel,
                base_gain: p.base_gain,
                project_gain: p.project_gain,
                base_pan: info.pan,
                base_cutoff_cents: info.cutoff_cents,
                base_resonance: info.resonance,
                static_speed: p.base_speed,
                base_speed: p.base_speed,
                base_env_sec: [
                    info.ampeg_delay,
                    info.ampeg_attack * attack_scale,
                    info.ampeg_hold,
                    info.ampeg_decay,
                    info.ampeg_release * release_scale,
                ],
                base_sustain: info.ampeg_sustain,
                project_pan_l: p.project_pan_l,
                project_pan_r: p.project_pan_r,
                cutoff_cents: info.cutoff_cents,
                resonance: info.resonance,
                filter_cc_cents: crate::voice_params::cutoff_cents_offset(ch.filter_cutoff_cc)
                    + ch.synth.brightness_cents,
                filter_cc_db: crate::voice_params::resonance_db_offset(ch.filter_resonance_cc)
                    + ch.synth.resonance_db,
                project_filter: ch.synth.brightness_cents != 0.0 || ch.synth.resonance_db != 0.0,
                mod_env: [0.0; 6],
                mod_lfo_delay: 0.0,
                mod_lfo_freq: 0.0,
                vib_lfo_delay: 0.0,
                vib_lfo_freq: 0.0,
                mod_lfo_to_pitch: 0.0,
                vib_lfo_to_pitch: 0.0,
                mod_env_to_pitch: 0.0,
                mod_lfo_to_filter: 0.0,
                mod_env_to_filter: 0.0,
                mod_lfo_to_volume: 0.0,
                chorus_send: 0.0,
                reverb_send: 0.0,
            }
        });

        let mut voice = Self {
            channel,
            track,
            key,
            velocity,
            group,
            end_sample,
            held_by_damper: false,
            released: false,
            killed: false,
            sample: Arc::clone(&info.sample_data),
            is_stereo: p.is_stereo,
            interp: p.interp,
            sample_length: 0,
            sample_offset: info.offset,
            speed: p.speed,
            base_speed: p.base_speed,
            base_gain: p.base_gain,
            dup: 1,
            started: false,
            // 锚点 = 起音绝对位置（t = 0 处）；`start_offset` 仅用于跳过起音前帧
            anchor_abs: block_start_abs + u64::from(start_offset),
            anchor_time: 0.0,
            start_offset,
            envelope: p.env_start,
            env_stage: 0,
            stage_progress: 0.0,
            env_level: 1.0,
            sustain_level: p.sustain_level,
            env_start: p.env_start,
            decay_start: p.env_start,
            delay_frames: p.delay_frames,
            attack_frames: p.attack_frames,
            hold_frames: p.hold_frames,
            decay_frames: p.decay_frames,
            release_frames: p.release_frames,
            orig_attack_frames: p.orig_attack_frames,
            orig_decay_frames: p.orig_decay_frames,
            orig_release_frames: p.orig_release_frames,
            pan_l: p.pan_l,
            pan_r: p.pan_r,
            cutoff: p.cutoff,
            base_cutoff: p.base_cutoff,
            base_resonance: p.base_resonance,
            filter_type: p.filter_type,
            flt_b0: 0.0,
            flt_b1: 0.0,
            flt_b2: 0.0,
            flt_a1: 0.0,
            flt_a2: 0.0,
            flt_s1: 0.0,
            flt_s2: 0.0,
            flt_s1r: 0.0,
            flt_s2r: 0.0,
            loop_mode: p.loop_mode,
            loop_start: p.loop_start,
            loop_end: p.loop_end,
            is_release_trigger: false,
            one_shot: false,
            off_group: 0,
            exclusive_class: info.exclusive_class,
            release_spawned: false,
            deferred_release_frame: u32::MAX,
            deferred_kill_frame: u32::MAX,
            dup_steps: Vec::new(),
            amp_lfo: None,
            pitch_lfo: None,
            lfo_phase0: 0.0,
            lfo_frames: 0,
            lfo_cell: u32::MAX,
            lfo_refreshed_frames: 0,
            lfo_gain: 1.0,
            pitch_mult: ch.pitch_multiplier(),
            lfo_pitch_mult: 1.0,
            lfo_filter_cents: 0.0,
            sample_rate,
            sf2,
            #[cfg(test)]
            test_sends: (0.0, 0.0),
            mod_env_stage: 0,
            mod_env_progress: 0.0,
            mod_env_value: 0.0,
            mod_env_release_start: 0.0,
        };
        // 播放长度（帧）：min(采样帧数, stop) - offset（stop=u32::MAX 表示无）。
        let total = frame_count(info);
        voice.sample_length = info.stop.min(total).saturating_sub(info.offset);
        // per-voice biquad 系数：加载期烘焙（`sf_parser::bake_biquad`，
        // RBJ cookbook 与 GPU/xsynth 一致）；cutoff=0 时无滤波器
        if let Some([b0, b1, b2, a1, a2]) = p.biquad {
            voice.flt_b0 = b0;
            voice.flt_b1 = b1;
            voice.flt_b2 = b2;
            voice.flt_a1 = a1;
            voice.flt_a2 = a2;
        }
        if voice.sf2.is_some() {
            voice.apply_sf2_modulation(ch, sample_rate);
            // 运行期 tune modulator 在 note-on 即生效；此时尚未渲染任何帧，
            // 直接按新 base_speed 求速度（无需锚点校正）。
            voice.speed = voice.base_speed * voice.pitch_mult * voice.lfo_pitch_mult;
        }
        voice
    }

    /// CC71/74 变化：按新值重算该 voice 的滤波器系数（保留滤波器状态，
    /// 与 BASSMIDI 的"对正在发声的音符也生效"一致）。
    pub(super) fn apply_filter_cc(&mut self, ch: &ChannelState, sample_rate: u32) {
        if self.sf2.is_some() {
            // SF2 的 cutoff 基准在 sf2 状态里（含运行期 modulator），CC71/74
            // 作为额外偏移在 update_sf2_filter 里叠加。
            self.apply_sf2_modulation(ch, sample_rate);
            return;
        }
        let (coeffs, cutoff) = crate::voice_params::filter_coeffs(
            self.base_cutoff,
            self.base_resonance,
            self.filter_type,
            ch,
            sample_rate,
        );
        self.cutoff = cutoff;
        let (b0, b1, b2, a1, a2) = coeffs
            .map(|b| (b[0], b[1], b[2], b[3], b[4]))
            .unwrap_or((0.0, 0.0, 0.0, 0.0, 0.0));
        self.flt_b0 = b0;
        self.flt_b1 = b1;
        self.flt_b2 = b2;
        self.flt_a1 = a1;
        self.flt_a2 = a2;
    }

    /// 运行期 SF2 modulator 求值：以 KeyInfo 静态值为基准，叠加
    /// CC/压力/弯音来源的增量；ModEnv/LFO/发送量从 generator 基础值重算。
    ///
    /// note-on 与相关 CC 变化时调用（不是逐帧）。调和后的 `speed` 由调用方
    /// 通过 `set_speed` 应用，避免事件边界上的相位跳变。
    pub(super) fn apply_sf2_modulation(&mut self, ch: &ChannelState, sample_rate: u32) {
        let Some(sf2) = self.sf2.as_mut() else {
            return;
        };
        let runtime = Arc::clone(&sf2.runtime);
        let (_, all) = evaluate_mods(&runtime.mods, sf2.key, sf2.vel, ch);

        self.base_gain = sf2.base_gain * centibels_to_amp(all.get(GEN_ATTENUATION));

        let pan = (sf2.base_pan + all.get(GEN_PAN)).clamp(-500.0, 500.0);
        let (pan_l, pan_r) = crate::sf_parser::pan_gains((pan / 500.0 + 1.0) * 0.5);
        self.pan_l = pan_l * sf2.project_pan_l;
        self.pan_r = pan_r * sf2.project_pan_r;

        let old_cutoff = sf2.cutoff_cents;
        let old_resonance = sf2.resonance;
        let old_cc_cents = sf2.filter_cc_cents;
        let old_cc_db = sf2.filter_cc_db;
        sf2.filter_cc_cents = crate::voice_params::cutoff_cents_offset(ch.filter_cutoff_cc)
            + ch.synth.brightness_cents;
        sf2.filter_cc_db = crate::voice_params::resonance_db_offset(ch.filter_resonance_cc)
            + ch.synth.resonance_db;
        sf2.project_filter = ch.synth.brightness_cents != 0.0 || ch.synth.resonance_db != 0.0;
        let cutoff_mod = all.get(GEN_FILTER_FC);
        sf2.cutoff_cents = if sf2.base_cutoff_cents > 0.0 {
            sf2.base_cutoff_cents + cutoff_mod
        } else if cutoff_mod != 0.0 {
            13_500.0 + cutoff_mod
        } else {
            0.0
        };
        let q_delta = all.get(GEN_FILTER_Q);
        sf2.resonance = if q_delta == 0.0 {
            sf2.base_resonance
        } else {
            sf2.base_resonance * 10.0f32.powf(q_delta / 10.0 / 20.0)
        }
        .clamp(0.1, 40.0);

        let tune = all.get(GEN_FINE_TUNE) + all.get(GEN_COARSE_TUNE) * 100.0;
        sf2.base_speed = if tune == 0.0 {
            sf2.static_speed
        } else {
            sf2.static_speed * 2.0f32.powf(tune / 1200.0)
        };

        let sec_scale = |tc: f32| {
            if tc == 0.0 {
                1.0
            } else {
                2.0f32.powf(tc / 1200.0)
            }
        };
        let sr = sample_rate as f32;
        self.delay_frames = sf2.base_env_sec[0] * sr * sec_scale(all.get(GEN_DELAY_VOLENV));
        let orig_attack = sf2.base_env_sec[1] * sr * sec_scale(all.get(GEN_ATTACK_VOLENV));
        let orig_decay = sf2.base_env_sec[3] * sr * sec_scale(all.get(GEN_DECAY_VOLENV));
        let orig_release = sf2.base_env_sec[4] * sr * sec_scale(all.get(GEN_RELEASE_VOLENV));
        self.orig_attack_frames = orig_attack;
        self.orig_decay_frames = orig_decay;
        self.orig_release_frames = orig_release;
        let attack = env_frames_for_cc(ch.env_attack, orig_attack, sample_rate);
        let decay = env_frames_for_cc(ch.env_decay, orig_decay, sample_rate);
        let release = env_frames_for_cc(ch.env_release, orig_release, sample_rate);
        let old_attack = self.attack_frames;
        let old_decay = self.decay_frames;
        let old_release = self.release_frames;
        self.attack_frames = attack;
        self.decay_frames = decay;
        self.release_frames = release;
        match self.env_stage {
            1 if old_attack > 0.0 => self.stage_progress *= attack / old_attack,
            3 if old_decay > 0.0 => self.stage_progress *= decay / old_decay,
            5 if old_release > 0.0 => self.stage_progress *= release / old_release,
            _ => {}
        }
        self.hold_frames = sf2.base_env_sec[2] * sr * sec_scale(all.get(GEN_HOLD_VOLENV));
        self.sustain_level =
            (sf2.base_sustain * centibels_to_amp(all.get(GEN_SUSTAIN_VOLENV))).clamp(0.0, 1.0);

        sf2.mod_env = runtime.mod_env_values(sf2.key, &all);
        let (mod_delay, mod_freq) = runtime.mod_lfo_values(&all);
        let (vib_delay, vib_freq) = runtime.vib_lfo_values(&all);
        sf2.mod_lfo_delay = mod_delay;
        sf2.mod_lfo_freq = mod_freq;
        sf2.vib_lfo_delay = vib_delay + vib_delay_offset(ch.vib_delay);
        sf2.vib_lfo_freq = vib_freq * vib_rate_factor(ch.vib_rate);
        sf2.mod_lfo_to_pitch = runtime.mod_lfo_to_pitch(&all);
        sf2.vib_lfo_to_pitch = runtime.vib_lfo_to_pitch(&all) * vib_depth_factor(ch.vib_depth);
        sf2.mod_env_to_pitch = runtime.mod_env_to_pitch(&all);
        sf2.mod_lfo_to_filter = runtime.mod_lfo_to_filter(&all);
        sf2.mod_env_to_filter = runtime.mod_env_to_filter(&all);
        sf2.mod_lfo_to_volume = runtime.mod_lfo_to_volume(&all);
        sf2.chorus_send = runtime.chorus_send(&all);
        sf2.reverb_send = runtime.reverb_send(&all);

        // 只有滤波相关参数真的变化时才重算 biquad（CC1 等常见调制器
        // 不应让每 voice 每次 CC 都跑一遍 sin/cos）。
        let filter_changed = (sf2.cutoff_cents - old_cutoff).abs() > 1e-4
            || (sf2.resonance - old_resonance).abs() > 1e-6
            || (sf2.filter_cc_cents - old_cc_cents).abs() > 1e-6
            || (sf2.filter_cc_db - old_cc_db).abs() > 1e-6;

        // CC77=0 或 CC1 回零可能让所有 LFO 目标归零；此时必须把网格状态
        // 复位，否则 `render_block` 走非 LFO 快路径后会保留旧的音高倍率。
        let had_filter_lfo = self.lfo_filter_cents != 0.0;
        let lfo_off = !self.sf2_has_lfo_effect();
        if lfo_off {
            self.lfo_pitch_mult = 1.0;
            self.lfo_gain = 1.0;
            self.lfo_filter_cents = 0.0;
            // 重新打开 LFO 时，下一个网格/事件边界必须重算一次。
            self.lfo_cell = u32::MAX;
            self.lfo_refreshed_frames = self.lfo_frames;
        }
        if filter_changed || (lfo_off && had_filter_lfo) {
            self.update_sf2_filter(sample_rate);
        }
    }

    /// 用当前 `cutoff_cents + LFO/ModEnv 偏移` 重算 biquad（保留滤波状态）。
    fn update_sf2_filter(&mut self, sample_rate: u32) {
        let Some(sf2) = &self.sf2 else {
            return;
        };
        if sf2.cutoff_cents <= 0.0 {
            self.cutoff = 0.0;
            self.flt_b0 = 0.0;
            self.flt_b1 = 0.0;
            self.flt_b2 = 0.0;
            self.flt_a1 = 0.0;
            self.flt_a2 = 0.0;
            return;
        }
        let cents = (sf2.cutoff_cents + self.lfo_filter_cents).clamp(1_500.0, 13_500.0);
        let hz = cents_to_hz(cents).clamp(1.0, sample_rate as f32 / 2.0 - 100.0);
        let (coeffs, cutoff) = crate::voice_params::filter_coeffs_at(
            hz,
            sf2.resonance,
            0,
            sf2.filter_cc_cents,
            sf2.filter_cc_db,
            sf2.project_filter,
            sample_rate,
        );
        self.cutoff = cutoff;
        self.base_cutoff = hz;
        self.base_resonance = sf2.resonance;
        let (b0, b1, b2, a1, a2) = coeffs
            .map(|b| (b[0], b[1], b[2], b[3], b[4]))
            .unwrap_or((0.0, 0.0, 0.0, 0.0, 0.0));
        self.flt_b0 = b0;
        self.flt_b1 = b1;
        self.flt_b2 = b2;
        self.flt_a1 = a1;
        self.flt_a2 = a2;
    }

    /// 该 voice 的 SF2 modulator 是否监听某个 CC。
    pub(super) fn sf2_wants_cc(&self, cc: u8) -> bool {
        self.sf2.as_ref().is_some_and(|s| s.runtime.wants_cc(cc))
    }

    pub(super) fn sf2_wants_channel_pressure(&self) -> bool {
        self.sf2
            .as_ref()
            .is_some_and(|s| s.runtime.uses_channel_pressure)
    }

    pub(super) fn sf2_wants_key_pressure(&self) -> bool {
        self.sf2
            .as_ref()
            .is_some_and(|s| s.runtime.uses_key_pressure)
    }

    pub(super) fn sf2_wants_pitch_wheel(&self) -> bool {
        self.sf2
            .as_ref()
            .is_some_and(|s| s.runtime.uses_pitch_wheel)
    }

    fn sf2_filter_modulated(&self) -> bool {
        self.sf2
            .as_ref()
            .is_some_and(|s| s.mod_lfo_to_filter != 0.0 || s.mod_env_to_filter != 0.0)
    }

    pub(super) fn sf2_send_levels(&self) -> (f32, f32) {
        #[cfg(test)]
        if self.test_sends != (0.0, 0.0) {
            return self.test_sends;
        }
        self.sf2
            .as_ref()
            .map(|s| (s.chorus_send, s.reverb_send))
            .unwrap_or((0.0, 0.0))
    }

    pub(in crate::cpu_synth) fn finished(&self) -> bool {
        self.env_stage >= ENV_FINISHED
    }

    /// 淘汰中（1ms 淡出），xsynth `Voice::is_killed()` 语义。
    pub(in crate::cpu_synth) fn is_killed(&self) -> bool {
        self.killed
    }

    /// 从起音绝对位置到 `now` 的帧数（voice 存活时长；诊断用）。
    pub(super) fn lifetime_frames(&self, now: u64) -> u64 {
        now.saturating_sub(self.anchor_abs)
    }

    pub(super) fn pending_at(&self, frame: u32) -> bool {
        !self.started && self.start_offset == frame
    }

    /// 完全重复合批判定（黑乐谱重复 NoteOn 常态）：同采样/播放倍率/力度/
    /// 结束时刻/起始帧且尚未渲染、未释放、未淡出时命中（线性系统里 N 个
    /// 同相位同参数 voice 之和 = 单个 × N，无损）。
    #[allow(clippy::too_many_arguments)] // 匹配键透传，见 AGENTS 约定
    pub(super) fn matches_batch(
        &self,
        sample: &Arc<[f32]>,
        sample_offset: u32,
        base_speed: f32,
        speed: f32,
        velocity: u8,
        end_sample: u64,
        start_offset: u32,
    ) -> bool {
        if self.released
            || self.killed
            || self.finished()
            || self.started
            || self.deferred_release_frame != u32::MAX
            || self.deferred_kill_frame != u32::MAX
        {
            return false;
        }
        self.velocity == velocity
            && self.end_sample == end_sample
            && self.start_offset == start_offset
            && self.sample_offset == sample_offset
            && self.base_speed == base_speed
            && self.speed == speed
            && Arc::ptr_eq(&self.sample, sample)
    }

    /// 合并一个完全重复的 NoteOn：引用数 +1，不再新建 voice。
    pub(super) fn absorb(&mut self) {
        self.dup += 1;
    }

    /// 应用 SFZ 门控结果（`xfin/xfout` 增益、`pitch_random` 音高）。
    ///
    /// 改写 voice 自身的 speed/base_gain，而不是 `KeyInfo` 快照：快照是
    /// 按 (key, vel) 共享的，门控只对本次 note_on 生效。
    pub(super) fn apply_gate(&mut self, speed_scale: f32, volume: f32) {
        self.base_gain = volume;
        self.base_speed *= speed_scale;
        self.speed = self.base_speed * self.pitch_mult * self.lfo_pitch_mult;
        if let Some(sf2) = &mut self.sf2 {
            sf2.base_gain = volume * sf2.project_gain;
            sf2.base_speed = self.base_speed;
        }
    }

    /// 挂上 SFZ LFO（`amplfo_*` / `pitchlfo_*`）。
    pub(super) fn apply_lfo(&mut self, extra: &LayerExtra) {
        self.amp_lfo = extra.amplfo;
        self.pitch_lfo = extra.pitchlfo;
        self.lfo_phase0 = extra
            .amplfo
            .or(extra.pitchlfo)
            .map(|l| l.phase / 360.0)
            .unwrap_or(0.0);
    }

    /// 是否有振幅 LFO（热路径跳过判定）。
    #[inline]
    pub(super) fn has_lfo(&self) -> bool {
        self.amp_lfo.is_some() || self.sf2_has_lfo_effect()
    }

    /// 是否挂有 SF2 运行期状态（CC76/77/78 更新 VibLFO 时预筛）。
    #[inline]
    pub(super) fn has_sf2_runtime(&self) -> bool {
        self.sf2.is_some()
    }

    /// SF2 只有 LFO/ModEnv 真正接到音高/滤波/音量时才需要网格路径。
    fn sf2_has_lfo_effect(&self) -> bool {
        self.sf2.as_ref().is_some_and(|s| {
            s.mod_lfo_to_pitch != 0.0
                || s.vib_lfo_to_pitch != 0.0
                || s.mod_env_to_pitch != 0.0
                || s.mod_lfo_to_filter != 0.0
                || s.mod_env_to_filter != 0.0
                || s.mod_lfo_to_volume != 0.0
        })
    }

    /// 网格边界处重算 LFO/ModEnv；返回本网格的振幅增益。
    ///
    /// 网格锚定在 voice 起音（`lfo_frames` 只按已渲染帧累加）：块长与分段边界
    /// 都不影响结果，离线导出 = 实时回放。
    #[inline]
    pub(super) fn refresh_lfo(&mut self, frames: u32) -> f32 {
        if self.sf2.is_some() {
            self.advance_mod_env(frames);
            let sr = self.sample_rate as f32;
            let t = self.lfo_frames as f32 / sr;
            let (
                mod_delay,
                mod_freq,
                vib_delay,
                vib_freq,
                to_pitch,
                vib_to_pitch,
                env_to_pitch,
                to_filter,
                env_to_filter,
                to_volume,
            ) = {
                let Some(sf2) = self.sf2.as_ref() else {
                    return 1.0;
                };
                (
                    sf2.mod_lfo_delay,
                    sf2.mod_lfo_freq,
                    sf2.vib_lfo_delay,
                    sf2.vib_lfo_freq,
                    sf2.mod_lfo_to_pitch,
                    sf2.vib_lfo_to_pitch,
                    sf2.mod_env_to_pitch,
                    sf2.mod_lfo_to_filter,
                    sf2.mod_env_to_filter,
                    sf2.mod_lfo_to_volume,
                )
            };
            let mod_lfo = lfo_at(t, mod_delay, mod_freq);
            let vib_lfo = lfo_at(t, vib_delay, vib_freq);
            let env = self.mod_env_value;
            let cents = mod_lfo * to_pitch + vib_lfo * vib_to_pitch + env * env_to_pitch;
            self.lfo_pitch_mult = 2.0f32.powf(cents / 1200.0);
            self.lfo_gain = 10.0f32.powf(-(mod_lfo * to_volume) / 200.0);
            self.lfo_filter_cents = mod_lfo * to_filter + env * env_to_filter;
            return self.lfo_gain;
        }

        let t = f64::from(self.lfo_frames) / f64::from(self.sample_rate);
        self.sfz_lfo_gain_at(t)
    }

    /// SFZ 振幅 LFO 在时间 `t`（秒，自起音起算）的线性增益。
    #[inline]
    fn sfz_lfo_gain_at(&mut self, t: f64) -> f32 {
        self.lfo_gain = match self.amp_lfo {
            Some(l) => {
                let phase =
                    std::f64::consts::TAU * (f64::from(l.phase) / 360.0 + f64::from(l.freq) * t);
                10.0f32.powf(l.depth * phase.sin() as f32 / 20.0)
            }
            None => 1.0,
        };
        self.lfo_gain
    }

    /// 进入新的 LFO 网格单元时按单元起点时间重算 SFZ 振幅增益。
    #[inline]
    fn refresh_sfz_lfo_cell(&mut self, cell: u32) {
        let t = f64::from(cell.saturating_mul(LFO_GRID)) / f64::from(self.sample_rate);
        self.sfz_lfo_gain_at(t);
    }

    /// ModEnv 按网格推进（线性段，与 FluidSynth `fluid_adsr_env` 一致）。
    fn advance_mod_env(&mut self, frames: u32) {
        if self.mod_env_stage >= 6 {
            return;
        }
        let Some(sf2) = &self.sf2 else {
            return;
        };
        let sr = self.sample_rate as f32;
        let delay = sf2.mod_env[0] * sr;
        let attack = sf2.mod_env[1] * sr;
        let hold = sf2.mod_env[2] * sr;
        let decay = sf2.mod_env[3] * sr;
        let sustain = sf2.mod_env[4];
        let release = sf2.mod_env[5] * sr;
        let n = frames as f32;
        match self.mod_env_stage {
            0 => {
                self.mod_env_progress += n;
                if self.mod_env_progress >= delay {
                    self.mod_env_stage = 1;
                    self.mod_env_progress = 0.0;
                }
            }
            1 => {
                if attack <= 0.0 {
                    self.mod_env_value = 1.0;
                    self.mod_env_stage = 2;
                    self.mod_env_progress = 0.0;
                } else {
                    self.mod_env_progress += n;
                    let t = (self.mod_env_progress / attack).min(1.0);
                    self.mod_env_value = t;
                    if t >= 1.0 {
                        self.mod_env_stage = 2;
                        self.mod_env_progress = 0.0;
                    }
                }
            }
            2 => {
                self.mod_env_progress += n;
                if self.mod_env_progress >= hold {
                    self.mod_env_stage = 3;
                    self.mod_env_progress = 0.0;
                }
            }
            3 => {
                if decay <= 0.0 {
                    self.mod_env_value = sustain;
                    self.mod_env_stage = 4;
                    self.mod_env_progress = 0.0;
                } else {
                    self.mod_env_progress += n;
                    let t = (self.mod_env_progress / decay).min(1.0);
                    self.mod_env_value = 1.0 + (sustain - 1.0) * t;
                    if t >= 1.0 {
                        self.mod_env_stage = 4;
                        self.mod_env_progress = 0.0;
                    }
                }
            }
            4 => self.mod_env_value = sustain,
            5 => {
                if release <= 0.0 {
                    self.mod_env_value = 0.0;
                    self.mod_env_stage = 6;
                } else {
                    self.mod_env_progress += n;
                    let t = (self.mod_env_progress / release).min(1.0);
                    self.mod_env_value = self.mod_env_release_start * (1.0 - t);
                    if t >= 1.0 {
                        self.mod_env_value = 0.0;
                        self.mod_env_stage = 6;
                    }
                }
            }
            _ => {}
        }
    }

    fn signal_sf2_modenv_release(&mut self) {
        if self.sf2.is_some() && self.mod_env_stage < 5 && self.mod_env_stage < 6 {
            self.mod_env_stage = 5;
            self.mod_env_progress = 0.0;
            self.mod_env_release_start = self.mod_env_value;
        }
    }

    /// 采样位置解析式：`abs_sample`（绝对 sample）处的采样帧进度。
    ///
    /// 时间差必须保留符号。voice 可能在块内非零 `start_offset` 起音，
    /// 此时块首或段首绝对位置早于 `anchor_abs`；释放层预创建也有同类场景。
    /// 用 `u64` 直接相减会下溢成巨大正数，插值后产生异常大采样。
    #[inline]
    pub(super) fn sample_time_at_abs(&self, abs_sample: u64) -> f64 {
        let delta = if abs_sample >= self.anchor_abs {
            (abs_sample - self.anchor_abs) as f64
        } else {
            -((self.anchor_abs - abs_sample) as f64)
        };
        self.anchor_time + delta * f64::from(self.speed)
    }

    /// 段边界换速（弯音/调音/LFO）：复刻 WGSL 的 time 校正，
    /// 保持"上一帧末 + 新速度"的位置连续。
    #[cfg(test)]
    pub(super) fn debug_pitch_mult_and_speed(&self) -> (f32, f32) {
        (self.pitch_mult, self.speed)
    }

    pub(super) fn set_speed(&mut self, multiplier: f32, block_frame: u32, block_start_abs: u64) {
        self.pitch_mult = multiplier;
        let new_speed = self.base_speed * multiplier * self.lfo_pitch_mult;
        if new_speed == self.speed {
            return;
        }
        let old_speed = self.speed;
        // 必须在写入新速度前按旧速度求块首采样进度（共享解析式，保留负时间差）。
        let time_at_block_start = self.sample_time_at_abs(block_start_abs);
        self.speed = new_speed;
        let base = if self.started { 0 } else { self.start_offset };
        let n = block_frame.saturating_sub(base) as f64;
        self.anchor_time = time_at_block_start + (n - 1.0) * (old_speed - new_speed) as f64;
        self.anchor_abs = block_start_abs;
    }

    /// kill：淘汰时 1ms 淡出（xsynth `ReleaseType::Kill` 语义——把 release 时长
    /// 改为 1ms 并从当前幅度衰减）。xsynth `fade_out_killing` 默认 false（立即
    /// 移除），但它无全局上限、淘汰罕见；我们淘汰频繁（全局 voice 上限 + 每键上限），
    /// 硬切会产生 click（用户实测）。
    pub(in crate::cpu_synth) fn signal_kill(&mut self, sample_rate: u32) {
        self.apply_kill_now(sample_rate);
    }

    /// 整块快速路径：把 kill 延迟到块内 `frame` 帧生效（此前正常发声）。
    pub(in crate::cpu_synth) fn signal_kill_at(
        &mut self,
        sample_rate: u32,
        defer_frame: Option<u32>,
    ) {
        match defer_frame {
            Some(frame) if !self.killed => {
                self.killed = true;
                self.deferred_kill_frame = self.deferred_kill_frame.min(frame);
            }
            Some(_) => {}
            None => self.apply_kill_now(sample_rate),
        }
    }

    fn apply_kill_now(&mut self, sample_rate: u32) {
        if self.env_stage >= ENV_FINISHED {
            self.deferred_release_frame = u32::MAX;
            self.deferred_kill_frame = u32::MAX;
            return;
        }
        self.signal_sf2_modenv_release();
        self.env_start = self.envelope;
        self.env_stage = ENV_RELEASE;
        self.stage_progress = 0.0;
        self.released = true;
        self.killed = true;
        self.release_frames = 0.001 * sample_rate as f32;
        self.deferred_release_frame = u32::MAX;
        self.deferred_kill_frame = u32::MAX;
    }

    /// 事件派发视角下该 voice 是否已经释放/将被释放（含整块快速路径
    /// 尚未在渲染中兑现的延迟释放、延迟 kill 与已在时间上到期的 end_sample）。
    pub(super) fn is_release_pending_or_done(&self, abs_frame: u64) -> bool {
        self.released
            || self.killed
            || self.deferred_release_frame != u32::MAX
            || self.deferred_kill_frame != u32::MAX
            || (self.end_sample != u64::MAX && self.end_sample < abs_frame)
    }

    /// release/kill：复刻 WGSL release 指令（env_start = 当前 amp，从当前阶段重走）。
    pub(in crate::cpu_synth) fn signal_release(&mut self, stage: u32) {
        self.signal_sf2_modenv_release();
        self.env_start = self.envelope;
        self.env_stage = stage;
        self.stage_progress = 0.0;
        if stage >= ENV_RELEASE {
            self.released = true;
        }
    }

    /// 更新三段包络时长；只对正在进行的对应阶段按比例保留进度，
    /// 不重启无关阶段（与 BASSMIDI 活跃 Voice 实测一致）。
    fn set_env_durations(&mut self, attack: f32, decay: f32, release: f32) {
        let old_attack = self.attack_frames;
        let old_decay = self.decay_frames;
        let old_release = self.release_frames;
        self.attack_frames = attack;
        self.decay_frames = decay;
        self.release_frames = release;
        match self.env_stage {
            1 if old_attack > 0.0 => {
                self.stage_progress *= attack / old_attack;
            }
            3 if old_decay > 0.0 => {
                self.stage_progress *= decay / old_decay;
            }
            5 if old_release > 0.0 => {
                self.stage_progress *= release / old_release;
            }
            _ => {}
        }
    }

    /// CC72/73/75：按新值重算三段时长并保留当前阶段进度比例。
    pub(super) fn apply_env_update(&mut self, ch: &ChannelState, sample_rate: u32) {
        let attack = env_frames_for_cc(ch.env_attack, self.orig_attack_frames, sample_rate);
        let decay = env_frames_for_cc(ch.env_decay, self.orig_decay_frames, sample_rate);
        let release = env_frames_for_cc(ch.env_release, self.orig_release_frames, sample_rate);
        self.set_env_durations(attack, decay, release);
    }

    /// 推进 1 帧包络（与 WGSL `advance_env` 逐行等价）。
    pub(in crate::cpu_synth) fn advance_env(&mut self) {
        if self.env_stage >= ENV_FINISHED {
            return;
        }
        let peak = self.env_level;
        let sus = self.sustain_level * peak;
        match self.env_stage {
            0 => {
                // Delay
                if self.stage_progress + 1.0 >= self.delay_frames {
                    self.env_stage = 1;
                    self.stage_progress = 0.0;
                } else {
                    self.stage_progress += 1.0;
                }
            }
            1 => {
                // Attack：线性
                let n = self.stage_progress + 1.0;
                if n >= self.attack_frames {
                    self.envelope = peak;
                    self.env_stage = 2;
                    self.stage_progress = 0.0;
                } else {
                    self.envelope =
                        self.env_start + (peak - self.env_start) * (n / self.attack_frames);
                    self.stage_progress = n;
                }
            }
            2 => {
                // Hold
                if self.stage_progress + 1.0 >= self.hold_frames {
                    self.env_stage = 3;
                    self.decay_start = self.envelope;
                    self.stage_progress = 0.0;
                } else {
                    self.stage_progress += 1.0;
                }
            }
            3 => {
                // Decay：指数 (1-t)^8
                let n = self.stage_progress + 1.0;
                if n >= self.decay_frames {
                    self.envelope = sus;
                    self.env_stage = 4;
                    self.stage_progress = 0.0;
                } else {
                    let t = n / self.decay_frames;
                    self.envelope = sus + (self.decay_start - sus) * (1.0 - t).powi(8);
                    self.stage_progress = n;
                }
            }
            4 => {
                // Sustain
                self.envelope = sus;
            }
            5 => {
                // Release：指数 (1-t)^8
                let n = self.stage_progress + 1.0;
                // 与 shader 一致：envelope < 1e-4（-80dB，听不见）提前结束释放尾音
                if n >= self.release_frames || self.envelope < 1e-4 {
                    self.envelope = 0.0;
                    self.env_stage = ENV_FINISHED;
                    self.stage_progress = 0.0;
                } else {
                    let t = n / self.release_frames;
                    self.envelope = self.env_start * (1.0 - t).powi(8);
                    self.stage_progress = n;
                }
            }
            _ => {}
        }
    }

    /// 块末：仅**尚未渲染过**的 voice（事件在块末、本块无渲染区间）需要把
    /// `start_offset` 前移一整个块；已渲染 voice 直接跳过（单布尔分支）。
    /// 位置进度由锚点解析计算，无需逐 voice 累加 time。
    pub(super) fn advance_block(&mut self, frames: u32) {
        if !self.started {
            if frames > self.start_offset {
                self.start_offset = 0;
            } else {
                self.start_offset -= frames;
            }
        }
    }
}
