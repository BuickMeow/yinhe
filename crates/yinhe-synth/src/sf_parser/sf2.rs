//! SF2 解析：preset/instrument/zone 展开为 (key, vel) 快照（含 modulator
//! 折算与加载期烘焙）。

use std::sync::Mutex;

use super::sf2_raw::{RawSampleHeader, RawSf2};
use super::*;

/// 立体声交错缓存：同一对 (left, right) 样本可能被多个 preset/region 引用
/// （GM 库常态），复用同一份交错数据，避免每 region 各拷一份
/// （实测 TWGMD Ultimate 311MB 的 sf2 曾膨胀到 15GB）。
type StereoCache = Mutex<HashMap<(usize, usize), Arc<[f32]>>>;
/// 样本峰值缓存：peak==0 的全静音层跳过（有些库把静音样本放在同 key/vel 候选
/// 前面，只取第一个匹配层会选中它导致整音静音）。
type PeakCache = Mutex<HashMap<usize, f32>>;

pub(super) fn build_key_maps_from_sf2(
    sf2_path: &Path,
    sample_rate: u32,
    interp: u32,
) -> Result<Vec<KeyMapEntry>, String> {
    // 直接以目标采样率加载，一次重采样到位（避免先转 44100 再转目标的双重重采样）
    let presets = Arc::new(
        xsynth_soundfonts::sf2::load_soundfont(sf2_path, sample_rate)
            .map_err(|e| format!("SF2 parse error: {}", e))?,
    );
    if presets.is_empty() {
        return Err("SF2: no presets found".to_string());
    }

    // 跨 preset 共享的去重缓存（惰性展开时多个 preset 可能并发/先后展开）。
    let stereo_cache: Arc<StereoCache> = Arc::new(Mutex::new(HashMap::new()));
    let peak_cache: Arc<PeakCache> = Arc::new(Mutex::new(HashMap::new()));
    // 原始采样只用于短循环的源采样率回放；解析失败不影响主路径。
    let raw_sf2 = RawSf2::load(sf2_path).ok().map(Arc::new);

    // 每个 preset 一个条目（bank, preset）→ key map，program 切换直接索引。
    // **惰性展开**：只有 program 命中该 (bank, preset) 时才真正展开，未用到的
    // preset 不再生成巨量 KeyInfo（GM 库常含数百个 preset，工程通常只用几个）。
    let mut entries = Vec::with_capacity(presets.len());
    for (i, preset) in presets.iter().enumerate() {
        let bank = preset.bank;
        let preset_num = preset.preset as u8;
        let presets = Arc::clone(&presets);
        let stereo_cache = Arc::clone(&stereo_cache);
        let peak_cache = Arc::clone(&peak_cache);
        let raw_sf2 = raw_sf2.clone();
        entries.push(KeyMapEntry::lazy(bank, preset_num, move || {
            expand_preset(
                &presets[i],
                sample_rate,
                interp,
                &stereo_cache,
                &peak_cache,
                raw_sf2.as_deref(),
            )
        }));
    }
    Ok(entries)
}

/// SF2 region 的循环点（xsynth：采样内绝对帧）→ KeyInfo（播放起点为 0）。
///
/// - 减 `offset`：播放器从 `offset` 开始读，loop 点必须同一坐标系。
/// - 重采样尾部补偿：xsynth 的 `resample_vec` 不 flush，输出比名义长度少
///   约 `18 × dst/src` 帧（实测 22050→48000 少 39 帧、44100→48000 少 19 帧）；
///   `loop_end` 在采样末尾时被 clamp 到缩短后的长度，短循环会因此变短
///   （22050Hz 库的合成器音色明显跑调/出怪声）。SF2 的 `loop_end` 通常是
///   采样最后一帧，所以把 `loop_start` 前移 `17 × dst/src` 帧，恢复原本的
///   循环长度。
///
/// 这是对 xsynth 重采样行为的临时补偿；根治要在自己的 SF2 加载里
/// flush 重采样器尾部（或直接保留源采样率，按 region 的 `sample_rate` 变速）。
fn sf2_loop_points(
    loop_start: u32,
    loop_end: u32,
    sample_end: u32,
    offset: u32,
    rendered_frames: u32,
    source_rate: u32,
    target_rate: u32,
) -> (u32, u32) {
    let mut start = loop_start.saturating_sub(offset);
    let mut end = loop_end.saturating_sub(offset);
    let playable = sample_end.saturating_sub(offset);
    // 只在重采样确实截断、且循环确实贴着采样末尾时补偿。
    let clamped =
        source_rate != target_rate && loop_end == sample_end && sample_end >= rendered_frames;
    if clamped && end > start {
        let missing = (17.0 * target_rate as f32 / source_rate as f32).round() as u32;
        start = start.saturating_sub(missing);
    }
    // 播放器把 loop_end 当**闭区间**末帧；clamp 到采样长度会得到
    // “最后一帧之后”的下标，循环每周多出一个静音帧（短循环音准变低/咔哒）。
    end = end.min(playable.saturating_sub(1));
    (start, end)
}

/// 在原始 `shdr` 里找当前 region 对应的 sample。
///
/// 只对 mono、源采样率 != 目标率、目标循环长度较短（< 4096 帧）的 region
/// 启用：短循环在目标率取整后 1 帧误差可达十几音分，改用源采样率数据可完全
/// 避开；长循环 1 帧误差 < 0.4 音分，继续用 xsynth 的目标率数据。
fn match_raw_sample(
    raw: &RawSf2,
    region: &xsynth_soundfonts::sf2::Sf2Region,
    target_rate: u32,
) -> Option<usize> {
    if region.sample.len() != 1 || region.sample_rate == target_rate {
        return None;
    }
    let ratio = target_rate as f64 / region.sample_rate as f64;
    let actual_len = region.sample[0].len() as f64;
    // xsynth 重采样不 flush 尾部，实际长度比名义少约 18×ratio。
    let tail = 18.0 * ratio;
    let mut best: Option<(usize, f64)> = None;
    for (i, h) in raw.samples.iter().enumerate() {
        if h.sample_rate != region.sample_rate || !h.is_mono() {
            continue;
        }
        let ideal_len = (h.end - h.start) as f64 * ratio;
        let len_err = (ideal_len - tail - actual_len).abs();
        if len_err > 2.0 * ratio + 4.0 {
            continue;
        }
        let conv_loop_start = (h.loop_start - h.start) as f64 * ratio;
        let start_err = (conv_loop_start - region.loop_start as f64).abs();
        if start_err > 2.5 {
            continue;
        }
        let ideal_loop_len = (h.loop_end - h.loop_start) as f64 * ratio;
        if ideal_loop_len < 1.0 || ideal_loop_len >= 4096.0 {
            continue;
        }
        let root_pen = if h.origpitch == region.root_key {
            0.0
        } else {
            10.0
        };
        let score = start_err * 4.0 + len_err / ratio + root_pen;
        if best.is_none_or(|(_, s)| score < s) {
            best = Some((i, score));
        }
    }
    best.map(|(i, _)| i)
}

/// 源采样率回放布局：offset/stop/loop 全部换算回源采样帧。
///
/// SF2 的 `dwEndloop` 是循环最后一帧（闭区间），这里不做 `-1`；播放器的
/// `idx > loop_end` 回绕语义正好读满这一帧。
fn native_sample_layout(
    region_loop_start: u32,
    region_loop_end: u32,
    region_sample_end: u32,
    region_offset: u32,
    h: &RawSampleHeader,
    target_rate: u32,
) -> Option<(u32, u32, u32, u32, f32)> {
    let ratio = h.sample_rate as f64 / target_rate as f64;
    let src_len = h.end - h.start;
    let offset = (region_offset as f64 * ratio).round() as u32;
    let stop = if region_loop_end == region_sample_end {
        src_len
    } else {
        (region_sample_end as f64 * ratio)
            .round()
            .min(src_len as f64) as u32
    };
    let loop_start = (region_loop_start as f64 * ratio).round() as u32;
    let loop_end_src = if region_loop_end == region_sample_end {
        h.loop_end - h.start
    } else {
        (region_loop_end as f64 * ratio).round() as u32
    }
    .min(src_len);
    let loop_start = loop_start.saturating_sub(offset);
    let loop_end = loop_end_src
        .saturating_sub(offset)
        .min(stop.saturating_sub(offset).saturating_sub(1));
    if loop_end <= loop_start || loop_end >= src_len {
        return None;
    }
    Some((offset, stop, loop_start, loop_end, ratio as f32))
}

/// 展开单个 SF2 preset 为 `map[key] = 力度层列表`。
fn expand_preset(
    preset: &xsynth_soundfonts::sf2::Sf2Preset,
    sample_rate: u32,
    interp: u32,
    stereo_cache: &StereoCache,
    peak_cache: &PeakCache,
    raw_sf2: Option<&RawSf2>,
) -> Vec<Vec<KeyInfo>> {
    let mut key_map: Vec<Vec<KeyInfo>> = vec![Vec::new(); 128];
    for region in &preset.regions {
        // 采样数据：单声道 Arc 共享零拷贝；立体声交错存储（左右声道各一个 Arc）
        let (sample_data, is_stereo): (Arc<[f32]>, bool) = if region.sample.len() == 2 {
            let left = &region.sample[0];
            let right = &region.sample[1];
            let key = (
                Arc::as_ptr(left) as *const f32 as usize,
                Arc::as_ptr(right) as *const f32 as usize,
            );
            let mut cache = stereo_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cached) = cache.get(&key) {
                (Arc::clone(cached), true)
            } else {
                let len = left.len().min(right.len());
                let mut interleaved = Vec::with_capacity(len * 2);
                for i in 0..len {
                    interleaved.push(left[i]);
                    interleaved.push(right[i]);
                }
                let arc: Arc<[f32]> = Arc::from(interleaved);
                cache.insert(key, Arc::clone(&arc));
                (arc, true)
            }
        } else if region.sample.len() == 1 {
            (Arc::clone(&region.sample[0]), false)
        } else {
            continue;
        };

        let loop_mode = if region.loop_start == region.loop_end {
            LoopMode::NoLoop
        } else {
            convert_loop_mode(region.loop_mode)
        };
        // 短循环优先走源采样率数据：目标率取整 1 帧误差在短循环上可达
        // 十几音分。长循环继续用 xsynth 的目标率数据（1 帧误差 < 0.4 音分）。
        let native = raw_sf2.and_then(|raw| {
            let idx = match_raw_sample(raw, region, sample_rate)?;
            let data = raw.sample_data(idx)?;
            let h = raw.samples.get(idx)?;
            let (offset, stop, loop_start, loop_end, scale) = native_sample_layout(
                region.loop_start,
                region.loop_end,
                region.sample_end,
                region.offset,
                h,
                sample_rate,
            )?;
            Some((data, offset, stop, loop_start, loop_end, scale))
        });

        let (sample_data, is_stereo, offset, stop, loop_start, loop_end, speed_scale) =
            if let Some((data, offset, stop, loop_start, loop_end, scale)) = native {
                (data, false, offset, stop, loop_start, loop_end, scale)
            } else {
                // KeyInfo 的 offset/loop 都以“播放起点”为 0：xsynth 的
                // loop_start/end 是采样内的绝对帧，播放器从 offset 开始读，
                // 不减 offset 会让有起始偏移的 region 永远进不了循环。
                let frames = (sample_data.len() / (1 + is_stereo as usize)) as u32;
                let (loop_start, loop_end) = sf2_loop_points(
                    region.loop_start,
                    region.loop_end,
                    region.sample_end,
                    region.offset,
                    frames,
                    region.sample_rate,
                    sample_rate,
                );
                (
                    sample_data,
                    is_stereo,
                    region.offset,
                    region.sample_end,
                    loop_start,
                    loop_end,
                    1.0,
                )
            };

        let sample_ptr = sample_data.as_ptr() as usize;
        let peak = {
            let mut cache = peak_cache.lock().unwrap_or_else(|e| e.into_inner());
            *cache
                .entry(sample_ptr)
                .or_insert_with(|| sample_data.iter().fold(0.0f32, |m, &v| m.max(v.abs())))
        };
        if peak == 0.0 {
            continue;
        }

        for key in region.keyrange.clone() {
            let key_f = key as f32;
            for vel in *region.velrange.start()..=*region.velrange.end() {
                // note_params 展开 SF2 modulator 系统（vel 曲线、包络 keytrack 等）
                let np = region.note_params(key, vel);
                let ampeg = np.ampeg_envelope;

                // 播放倍率（xsynth new_sf2: scale_tuning + fine/coarse tune + modulator）
                let tuned_key_cents = (key_f - region.root_key as f32) * region.scale_tuning as f32;
                let speed_mult = 2.0f32.powf(
                    (tuned_key_cents
                        + region.fine_tune as f32
                        + region.coarse_tune as f32 * 100.0
                        + np.tune_cents)
                        / 1200.0,
                ) * speed_scale;

                // BASSMIDI 不应用 SF2 默认的 velocity→initialFilterFc 调制
                // （实测：显式滤波音色在 vel 1..127 下亮度不变）。xsynth 会
                // 应用它，这里加回去抵消；自定义 velocity→filter 调制器仍保留。
                let default_vel_filter_cents = -2400.0 * (1.0 - f32::from(vel) / 127.0);
                let cutoff = np
                    .cutoff
                    .map(|c| {
                        let cents = 1200.0 * (c / 8.176).log2() - default_vel_filter_cents;
                        // SF2 生成器范围：1500..13500 绝对音分。
                        let cents = cents.clamp(1500.0, 13_500.0);
                        8.176 * 2.0f32.powf(cents / 1200.0)
                    })
                    .map(|c| c.clamp(1.0, sample_rate as f32 / 2.0 - 100.0))
                    .unwrap_or(0.0);
                let pan = ((np.pan as f32 / 500.0) + 1.0) / 2.0;
                // SF2 `initialFilterQ` 是峰值高度（0 dB = 无共振 → Q = 1.0）。
                // BASSMIDI 实测不乘 Butterworth 系数（0 dB 时 Q≈1）。
                let resonance = 10.0f32.powf(np.resonance / 20.0);
                let filter_type = FilterType::LowPass;
                let (pan_l, pan_r) = pan_gains(pan);
                key_map[key as usize].push(KeyInfo {
                    sample_data: sample_data.clone(),
                    is_stereo,
                    interp: interp as u8,
                    speed_mult,
                    volume: np.volume,
                    offset,
                    ampeg_start: ampeg.ampeg_start / 100.0,
                    ampeg_delay: ampeg.ampeg_delay,
                    ampeg_attack: ampeg.ampeg_attack.max(0.001),
                    ampeg_hold: ampeg.ampeg_hold,
                    ampeg_decay: ampeg.ampeg_decay.max(0.001),
                    ampeg_sustain: (ampeg.ampeg_sustain / 100.0).clamp(0.0, 1.0),
                    ampeg_release: ampeg.ampeg_release.max(0.001),
                    lovel: vel,
                    hivel: vel,
                    loop_mode,
                    loop_start,
                    loop_end,
                    stop,
                    cutoff,
                    resonance,
                    filter_type,
                    exclusive_class: region.exclusive_class.unwrap_or(0),
                    pan_l,
                    pan_r,
                    extra: u32::MAX,
                });
            }
        }
    }

    // 排序：lovel 升序；同 lovel 时**峰值大的层优先**——同 key/vel 有多个
    // 候选（多层采样）时，只取第一个匹配层会选中轻层/静音层（已过滤静音），
    // 优先取最强层使单层播放尽量接近 xsynth 的多层叠加响度。
    for layers in key_map.iter_mut() {
        layers.sort_by(|a, b| {
            a.lovel.cmp(&b.lovel).then_with(|| {
                let cache = peak_cache.lock().unwrap_or_else(|e| e.into_inner());
                let pa = cache
                    .get(&(a.sample_data.as_ptr() as usize))
                    .copied()
                    .unwrap_or(0.0);
                let pb = cache
                    .get(&(b.sample_data.as_ptr() as usize))
                    .copied()
                    .unwrap_or(0.0);
                pb.total_cmp(&pa)
            })
        });
    }
    key_map
}

#[cfg(test)]
mod tests {
    use super::{RawSampleHeader, native_sample_layout, sf2_loop_points};

    #[test]
    fn native_layout_keeps_inclusive_loop_end() {
        // MSGS Synth Bass 2：源 loop 2956..2998，dwEndloop 是最后一帧。
        let h = RawSampleHeader {
            start: 1_369_146,
            end: 1_372_145,
            loop_start: 1_372_102,
            loop_end: 1_372_144,
            sample_rate: 22_050,
            origpitch: 72,
            sample_type: 1,
        };
        let (offset, stop, start, end, scale) =
            native_sample_layout(6435, 6490, 6490, 0, &h, 48_000).expect("native");
        assert_eq!((offset, stop, start, end), (0, 2999, 2956, 2998));
        assert!((scale - 22_050.0 / 48_000.0).abs() < 1e-6);
        // 43 帧闭区间循环；少一帧会高约 42 音分。
        assert_eq!(end - start + 1, 43);
    }

    #[test]
    fn loop_points_follow_play_start_offset() {
        // 采样绝对 loop 100..200，播放从 50 开始 → KeyInfo 50..150。
        assert_eq!(
            sf2_loop_points(100, 200, 300, 50, 300, 48_000, 48_000),
            (50, 150)
        );
        // 无重采样、循环不贴末尾：原样减去 offset。
        assert_eq!(
            sf2_loop_points(100, 200, 300, 0, 300, 48_000, 48_000),
            (100, 200)
        );
    }

    #[test]
    fn truncated_resample_tail_restores_loop_length() {
        // MSGS 合成贝斯：22050→48000 后实际 6729 帧，名义 loop 6026..6729
        // （末尾被 clamp）。补偿后循环长度应接近名义的 740 帧。
        let (start, end) = sf2_loop_points(6026, 6729, 6729, 0, 6729, 22_050, 48_000);
        assert_eq!(end, 6728, "闭区间末帧不能落在采样长度之外");
        assert!(
            (end - start) >= 735 && (end - start) <= 745,
            "循环长度应恢复到 ~740 帧，实际 {}",
            end - start
        );
    }

    #[test]
    fn loop_not_at_sample_end_is_not_shifted() {
        // loop 在采样中部（如 GeneralUser 的钢琴），尾部缺失不影响循环长度。
        assert_eq!(
            sf2_loop_points(1000, 2000, 30_000, 0, 30_000, 44_100, 48_000),
            (1000, 2000)
        );
    }
}
