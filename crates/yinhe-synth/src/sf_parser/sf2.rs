//! SF2 → `KeyInfo` 展开：全部 generator + modulator 烘焙 + 源采样率回放。
//!
//! 与 xsynth 的差异（本模块自己解析 SF2 的原因）：
//! - 保留全部 generator（ModEnv/LFO/效果发送）；
//! - 保留运行期 modulator（CC/压力/弯音），note-on 与 CC 变化时求值；
//! - 采样保留源采样率，短循环不再经过目标率取整（音准完全对齐源文件）；
//! - 立体声采样在加载期直接交错，不依赖 xsynth 的 L/R zone 拆分。

use std::sync::Arc;

use super::sf2_raw::{RawPreset, RawRegion, RawSampleHeader, RawSf2};
use super::sf2_runtime::*;
use super::*;

pub(super) fn build_key_maps_from_sf2(
    sf2_path: &Path,
    sample_rate: u32,
    interp: u32,
) -> Result<Vec<KeyMapEntry>, String> {
    #[cfg(feature = "tracy")]
    let _parse_span = tracy_client::span!("SF::Parse");
    let raw = Arc::new(RawSf2::load(sf2_path)?);
    #[cfg(feature = "tracy")]
    drop(_parse_span);
    if raw.presets.is_empty() {
        return Err("SF2: no presets found".to_string());
    }
    let mut entries = Vec::with_capacity(raw.presets.len());
    for i in 0..raw.presets.len() {
        let bank = raw.presets[i].bank;
        let preset = raw.presets[i].preset as u8;
        let raw = Arc::clone(&raw);
        entries.push(KeyMapEntry::lazy(bank, preset, move || {
            expand_preset(&raw.presets[i], &raw, sample_rate, interp)
        }));
    }
    Ok(entries)
}

/// 采样内区间（相对 shdr.start），全部为闭区间/排他区间明确标注。
#[derive(Clone, Copy)]
struct SampleLayout {
    offset: u32,
    stop: u32,
    loop_start: u32,
    loop_end: u32,
    loop_mode: LoopMode,
}

fn clamp_i64(v: i64, lo: i64, hi: i64) -> i64 {
    v.clamp(lo, hi)
}

fn sample_layout(region: &RawRegion, h: &RawSampleHeader) -> SampleLayout {
    let sample_start = i64::from(h.start);
    let sample_end = i64::from(h.end);
    let gen_start = i64::from(region.gens[GEN_START_ADDROFS] as i32)
        + 32768 * i64::from(region.gens[GEN_START_ADDR_COARSE] as i32);
    let gen_end = i64::from(region.gens[GEN_END_ADDROFS] as i32)
        + 32768 * i64::from(region.gens[GEN_END_ADDR_COARSE] as i32);
    let begin_abs = clamp_i64(sample_start + gen_start, sample_start, sample_end);
    let end_abs = clamp_i64(
        sample_end + gen_end,
        (begin_abs + 1).min(sample_end),
        sample_end,
    );
    let loop_start_abs = clamp_i64(
        i64::from(h.loop_start)
            + i64::from(region.gens[GEN_STARTLOOP_ADDROFS] as i32)
            + 32768 * i64::from(region.gens[GEN_STARTLOOP_ADDR_COARSE] as i32),
        begin_abs,
        end_abs,
    );
    let loop_end_abs = clamp_i64(
        i64::from(h.loop_end)
            + i64::from(region.gens[GEN_ENDLOOP_ADDROFS] as i32)
            + 32768 * i64::from(region.gens[GEN_ENDLOOP_ADDR_COARSE] as i32),
        loop_start_abs,
        (end_abs - 1).max(loop_start_abs),
    );

    let offset = (begin_abs - sample_start) as u32;
    let stop = (end_abs - sample_start) as u32;
    let loop_start = (loop_start_abs - begin_abs) as u32;
    let loop_end = (loop_end_abs - begin_abs) as u32;
    let has_loop = loop_end > loop_start;
    let loop_mode = if !has_loop {
        LoopMode::NoLoop
    } else {
        match region.gens[GEN_SAMPLE_MODES] as i32 {
            1 => LoopMode::LoopContinuous,
            3 => LoopMode::LoopSustain,
            _ => LoopMode::NoLoop,
        }
    };
    SampleLayout {
        offset,
        stop,
        loop_start,
        loop_end,
        loop_mode,
    }
}

fn sample_frames(h: &RawSampleHeader) -> u32 {
    h.end - h.start
}

/// 是否为「CC10 → pan」调制器：声像由通道 DSP 单点处理，音源层跳过以免双算。
pub(super) fn is_cc10_pan_mod(m: &Modulator) -> bool {
    m.dest as usize == GEN_PAN && (is_cc10_source(&m.src1) || is_cc10_source(&m.src2))
}

fn is_cc10_source(src: &ModSource) -> bool {
    src.is_cc && src.index == 10
}

/// 生成运行期数据：只保留需要每 voice 求值的值（ModEnv/LFO/发送/调制器）。
fn build_runtime(
    region: &RawRegion,
    g: &[f32; NUM_GENERATORS],
    has_mod_env_mod: bool,
    has_lfo_mod: bool,
) -> Sf2Runtime {
    let tc = |i: usize| g[i];
    // CC10（声像）由通道 DSP（ChannelPan）统一处理；过滤掉源为 CC10、目标为 pan 的
    // SF2 调制器，避免与通道声像双重叠加（MSGS.sf2 等库自带 biCC10→pan amt=1000）。
    // 音色自身静态 pan（base_pan）与非 CC10 来源的 pan 调制器（如 LFO→pan）保持原样。
    let mods: Vec<Modulator> = region
        .mods
        .iter()
        .copied()
        .filter(|m| !is_cc10_pan_mod(m))
        .collect();
    let mut cc_mask = 0u128;
    let mut uses_key_pressure = false;
    let mut uses_channel_pressure = false;
    let mut uses_pitch_wheel = false;
    for m in &mods {
        if !m.is_runtime() {
            continue;
        }
        for src in [m.src1, m.src2] {
            if src.is_cc {
                cc_mask |= 1u128 << src.index;
            }
            match src.kind {
                SourceKind::KeyPressure => uses_key_pressure = true,
                SourceKind::ChannelPressure => uses_channel_pressure = true,
                SourceKind::PitchWheel | SourceKind::PitchWheelSens => uses_pitch_wheel = true,
                _ => {}
            }
        }
    }
    Sf2Runtime {
        mods: mods.into_boxed_slice(),
        key_fixed: g[GEN_KEYNUM] as i16,
        vel_fixed: g[GEN_VELOCITY] as i16,
        mod_env: [
            delay_timecents_to_sec(tc(GEN_DELAY_MODENV)),
            attack_timecents_to_sec(tc(GEN_ATTACK_MODENV)),
            hold_timecents_to_sec(tc(GEN_HOLD_MODENV)),
            timecents_to_sec(tc(GEN_DECAY_MODENV)),
            (1.0 - tc(GEN_SUSTAIN_MODENV) / 1000.0).clamp(0.0, 1.0),
            timecents_to_sec(tc(GEN_RELEASE_MODENV)),
        ],
        mod_env_tc: [
            tc(GEN_DELAY_MODENV),
            tc(GEN_ATTACK_MODENV),
            tc(GEN_HOLD_MODENV),
            tc(GEN_DECAY_MODENV),
            tc(GEN_SUSTAIN_MODENV),
            tc(GEN_RELEASE_MODENV),
        ],
        mod_env_key_hold: tc(GEN_KEY_TO_MODENV_HOLD),
        mod_env_key_decay: tc(GEN_KEY_TO_MODENV_DECAY),
        mod_env_has_mod: has_mod_env_mod,
        mod_lfo_delay: delay_timecents_to_sec(tc(GEN_DELAY_MODLFO)),
        mod_lfo_freq: lfo_freq_hz(tc(GEN_FREQ_MODLFO)),
        mod_lfo_delay_tc: tc(GEN_DELAY_MODLFO),
        mod_lfo_freq_tc: tc(GEN_FREQ_MODLFO),
        vib_lfo_delay: delay_timecents_to_sec(tc(GEN_DELAY_VIBLFO)),
        vib_lfo_freq: lfo_freq_hz(tc(GEN_FREQ_VIBLFO)),
        vib_lfo_delay_tc: tc(GEN_DELAY_VIBLFO),
        vib_lfo_freq_tc: tc(GEN_FREQ_VIBLFO),
        lfo_has_mod: has_lfo_mod,
        mod_lfo_to_pitch: tc(GEN_MODLFO_TO_PITCH),
        vib_lfo_to_pitch: tc(GEN_VIBLFO_TO_PITCH),
        mod_env_to_pitch: tc(GEN_MODENV_TO_PITCH),
        mod_lfo_to_filter: tc(GEN_MODLFO_TO_FILTER),
        mod_env_to_filter: tc(GEN_MODENV_TO_FILTER),
        mod_lfo_to_volume: tc(GEN_MODLFO_TO_VOLUME),
        chorus_send: (tc(GEN_CHORUS_SEND) / 1000.0).clamp(0.0, 1.0),
        reverb_send: (tc(GEN_REVERB_SEND) / 1000.0).clamp(0.0, 1.0),
        cc_mask,
        uses_key_pressure,
        uses_channel_pressure,
        uses_pitch_wheel,
    }
}

/// 展开单个 SF2 preset 为 `map[key] = 力度层列表`。
///
/// 力度不逐 0..127 复制：先按 key 收集覆盖该 key 的 region，再按所有
/// velocity 边界切成互不重叠的区间，每个区间只生成一份 KeyInfo。
/// 力度相关 modulator 在 note-on 由 [`crate::sf2_runtime`] 统一求值，
/// 因此这里只需要 generator 基础值。
fn expand_preset(
    preset: &RawPreset,
    raw: &RawSf2,
    sample_rate: u32,
    interp: u32,
) -> Vec<Vec<KeyInfo>> {
    #[cfg(feature = "tracy")]
    let _build_span = tracy_client::span!("SF::BuildKeyMap");
    struct Prepared<'a> {
        region: &'a RawRegion,
        data: Arc<[f32]>,
        is_stereo: bool,
        layout: SampleLayout,
        peak: f32,
        runtime: Arc<Sf2Runtime>,
    }

    let regions =
        super::sf2_raw::build_preset_regions(&preset.zones, &raw.instruments, &raw.samples);
    // 预设内各 region 常反复引用同一批采样：按 sample 索引去重后并行解码/缓存，
    // 后续 Prepared 构建只查缓存（峰值也在缓存里只算一次）。
    let mut unique_samples: Vec<usize> = regions
        .iter()
        .map(|region| region.sample as usize)
        .collect();
    unique_samples.sort_unstable();
    unique_samples.dedup();
    {
        use rayon::prelude::*;
        unique_samples.par_iter().for_each(|&idx| {
            let _ = raw.sample_data(idx);
        });
    }
    let mut prepared: Vec<Prepared<'_>> = Vec::with_capacity(regions.len());
    for region in &regions {
        let Some(h) = raw.samples.get(region.sample as usize) else {
            continue;
        };
        let Some((data, peak)) = raw.sample_data(region.sample as usize) else {
            continue;
        };
        let src_frames = sample_frames(h);
        if src_frames == 0 {
            continue;
        }
        let is_stereo = data.len() == src_frames as usize * 2;
        let scale = 1 + is_stereo as usize;
        if data.len() != src_frames as usize * scale {
            continue;
        }
        if peak == 0.0 {
            continue;
        }
        let has_mod_env_mod = region
            .mods
            .iter()
            .any(|m| (GEN_DELAY_MODENV..=GEN_RELEASE_MODENV).contains(&(m.dest as usize)));
        let has_lfo_mod = region
            .mods
            .iter()
            .any(|m| (GEN_DELAY_MODLFO..=GEN_FREQ_VIBLFO).contains(&(m.dest as usize)));
        prepared.push(Prepared {
            region,
            data,
            is_stereo,
            layout: sample_layout(region, h),
            peak,
            runtime: Arc::new(build_runtime(
                region,
                &region.gens,
                has_mod_env_mod,
                has_lfo_mod,
            )),
        });
    }

    let mut key_map: Vec<Vec<KeyInfo>> = vec![Vec::new(); 128];
    for key in 0..128u8 {
        let covering: Vec<usize> = prepared
            .iter()
            .enumerate()
            .filter(|(_, p)| key >= p.region.key_low && key <= p.region.key_high)
            .map(|(i, _)| i)
            .collect();
        if covering.is_empty() {
            continue;
        }
        // 所有 velocity 边界 + 128 哨兵，切成互不重叠区间。
        let mut bounds: Vec<u16> = Vec::with_capacity(covering.len() * 2 + 1);
        for &i in &covering {
            let r = prepared[i].region;
            bounds.push(u16::from(r.vel_low));
            bounds.push(u16::from(r.vel_high) + 1);
        }
        bounds.push(128);
        bounds.sort_unstable();
        bounds.dedup();
        for w in bounds.windows(2) {
            let (lo, hi) = (w[0], w[1] - 1);
            if lo > hi || lo > 127 {
                continue;
            }
            let (lo, hi) = (lo as u8, hi.min(127) as u8);
            let mut group: Vec<(f32, usize)> = covering
                .iter()
                .filter(|&&i| {
                    let r = prepared[i].region;
                    u16::from(r.vel_low) <= u16::from(lo) && u16::from(r.vel_high) >= u16::from(lo)
                })
                .map(|&i| (prepared[i].peak, i))
                .collect();
            group.sort_by(|a, b| b.0.total_cmp(&a.0));
            for (_, i) in group {
                key_map[key as usize].push(make_key_info(
                    prepared[i].region,
                    &prepared[i].data,
                    prepared[i].is_stereo,
                    prepared[i].layout,
                    &prepared[i].runtime,
                    raw.samples
                        .get(prepared[i].region.sample as usize)
                        .expect("checked"),
                    key,
                    lo,
                    hi,
                    sample_rate,
                    interp,
                ));
            }
        }
    }
    key_map
}

#[allow(clippy::too_many_arguments)] // 展开上下文透传
fn make_key_info(
    region: &RawRegion,
    data: &Arc<[f32]>,
    is_stereo: bool,
    layout: SampleLayout,
    runtime: &Arc<Sf2Runtime>,
    h: &RawSampleHeader,
    key: u8,
    vel_low: u8,
    vel_high: u8,
    sample_rate: u32,
    interp: u32,
) -> KeyInfo {
    let g = &region.gens;
    let effective_key = if g[GEN_KEYNUM] >= 0.0 {
        g[GEN_KEYNUM] as u8
    } else {
        key
    };
    let root = if g[GEN_OVERRIDING_ROOT_KEY] >= 0.0 {
        g[GEN_OVERRIDING_ROOT_KEY] as u8
    } else {
        h.origpitch
    };
    let key_cents = (f32::from(effective_key) - f32::from(root)) * g[GEN_SCALE_TUNING];
    let tune_cents =
        key_cents + g[GEN_FINE_TUNE] + f32::from(h.pitchadj) + g[GEN_COARSE_TUNE] * 100.0;
    let rate_scale = h.sample_rate as f32 / sample_rate as f32;
    let speed_mult = 2.0f32.powf(tune_cents / 1200.0) * rate_scale;

    let attenuation_cb = g[GEN_ATTENUATION].clamp(0.0, 1440.0);
    let volume = centibels_to_amp(attenuation_cb);
    let pan_units = g[GEN_PAN].clamp(-500.0, 500.0);
    let pan = (pan_units / 500.0 + 1.0) * 0.5;
    let (pan_l, pan_r) = pan_gains(pan);

    let cutoff_cents = g[GEN_FILTER_FC];
    let cutoff = if region.has_filter {
        filter_cents_to_hz(cutoff_cents).clamp(1.0, sample_rate as f32 / 2.0 - 100.0)
    } else {
        0.0
    };
    let resonance = 10.0f32.powf(g[GEN_FILTER_Q] / 10.0 / 20.0);

    let delay = delay_timecents_to_sec(g[GEN_DELAY_VOLENV]);
    let attack = attack_timecents_to_sec(g[GEN_ATTACK_VOLENV]);
    let hold_tc =
        g[GEN_HOLD_VOLENV] + (60.0 - f32::from(effective_key)) * g[GEN_KEY_TO_VOLENV_HOLD];
    let decay_tc =
        g[GEN_DECAY_VOLENV] + (60.0 - f32::from(effective_key)) * g[GEN_KEY_TO_VOLENV_DECAY];
    let sustain_cb = g[GEN_SUSTAIN_VOLENV].max(0.0);

    KeyInfo {
        sample_data: Arc::clone(data),
        is_stereo,
        interp: interp as u8,
        speed_mult,
        volume,
        offset: layout.offset,
        stop: layout.stop,
        ampeg_start: 0.0,
        ampeg_delay: delay,
        ampeg_attack: attack.max(0.001),
        ampeg_hold: hold_timecents_to_sec(hold_tc),
        ampeg_decay: timecents_to_sec(decay_tc).max(0.001),
        ampeg_sustain: centibels_to_amp(sustain_cb).clamp(0.0, 1.0),
        ampeg_release: timecents_to_sec(g[GEN_RELEASE_VOLENV]).max(0.001),
        lovel: vel_low,
        hivel: vel_high,
        loop_mode: layout.loop_mode,
        loop_start: layout.loop_start,
        loop_end: layout.loop_end,
        cutoff,
        resonance,
        filter_type: FilterType::LowPass,
        exclusive_class: (g[GEN_EXCLUSIVE_CLASS] as i32).clamp(0, 255) as u8,
        pan_l,
        pan_r,
        pan: pan_units,
        cutoff_cents,
        extra: u32::MAX,
        sf2: Some(Arc::clone(runtime)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header() -> RawSampleHeader {
        RawSampleHeader {
            start: 1000,
            end: 2000,
            loop_start: 1200,
            loop_end: 1500,
            sample_rate: 22_050,
            origpitch: 60,
            pitchadj: 0,
            sample_link: 0,
            sample_type: 1,
        }
    }

    fn region() -> RawRegion {
        RawRegion {
            gens: default_generators(),
            has_filter: false,
            mods: Vec::new(),
            sample: 0,
            key_low: 0,
            key_high: 127,
            vel_low: 0,
            vel_high: 127,
        }
    }

    #[test]
    fn layout_uses_shdr_loop_and_offsets() {
        let r = region();
        let h = header();
        let l = sample_layout(&r, &h);
        assert_eq!((l.offset, l.stop), (0, 1000));
        assert_eq!((l.loop_start, l.loop_end), (200, 500));
        assert_eq!(l.loop_mode, LoopMode::NoLoop);
    }

    #[test]
    fn layout_loop_is_closed_interval_relative_to_start() {
        let mut r = region();
        r.gens[GEN_SAMPLE_MODES] = 1.0;
        r.gens[GEN_START_ADDROFS] = 100.0;
        let l = sample_layout(&r, &header());
        assert_eq!(l.offset, 100);
        assert_eq!(l.loop_start, 100);
        assert_eq!(l.loop_end, 400);
        assert_eq!(l.loop_mode, LoopMode::LoopContinuous);
    }
    #[test]
    fn cc10_pan_modulator_filtered_but_other_pan_sources_kept() {
        let cc10 = ModSource {
            kind: SourceKind::None,
            is_cc: true,
            index: 10,
            negative: false,
            bipolar: true,
            curve: Curve::Linear,
        };
        let lfo = ModSource {
            kind: SourceKind::None,
            is_cc: false,
            index: 0,
            negative: false,
            bipolar: false,
            curve: Curve::Linear,
        };
        let mut m = Modulator {
            src1: cc10,
            src2: ModSource {
                kind: SourceKind::None,
                is_cc: false,
                index: 0,
                negative: false,
                bipolar: false,
                curve: Curve::Linear,
            },
            dest: GEN_PAN as u8,
            amount: 1000.0,
            absolute: false,
        };
        assert!(is_cc10_pan_mod(&m), "CC10→pan 调制器必须由通道 DSP 接管");
        m.dest = GEN_ATTENUATION as u8;
        assert!(
            !is_cc10_pan_mod(&m),
            "CC10 对其它目标（如衰减）的调制不能被误删"
        );
        m.dest = GEN_PAN as u8;
        m.src1 = lfo;
        assert!(!is_cc10_pan_mod(&m), "非 CC10 来源的 pan 调制器不受影响");
        let mut m2 = m;
        m2.src2 = cc10;
        assert!(is_cc10_pan_mod(&m2), "src2 为 CC10 的 pan 调制同样过滤");
    }
}
