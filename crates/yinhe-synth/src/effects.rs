//! SF2 效果发送的简单实现：立体声合唱 + Freeverb 混响。
//!
//! 每个输出音轨一份独立状态（而不是全局一份）：yinhe 的混音台按轨道/通道路由，
//! 全局效果返回无法正确回到各通道条，因此按轨处理，发送量仍来自 SF2 的
//! `chorusEffectsSend` / `reverbEffectsSend` 与 CC91/93 调制器。
//!
//! 参数取 FluidSynth 默认量级（合唱 0.5、混响 0.9，房间 0.2/damp 0），
//! 不引入额外开关；发送为 0 时状态不创建、不消耗 CPU。

/// Freeverb 的 8 个 comb（44.1kHz 下的采样长度）。
const COMB_TUNING: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASS_TUNING: [usize; 4] = [556, 441, 341, 225];
const STEREO_SPREAD: usize = 23;

struct Comb {
    buf: Vec<f32>,
    idx: usize,
}

impl Comb {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            idx: 0,
        }
    }

    /// 连续处理一整块，输出累加到 `out`（不按帧重复算取模/回绕分支）。
    fn process_block(&mut self, input: &[f32], out: &mut [f32], feedback: f32) {
        let len = self.buf.len();
        let frames = input.len().min(out.len());
        let mut fi = 0usize;
        let mut idx = self.idx;
        while fi < frames {
            let n = (len - idx).min(frames - fi);
            let seg = &mut self.buf[idx..idx + n];
            let inp = &input[fi..fi + n];
            let dst = &mut out[fi..fi + n];
            for ((slot, &xin), acc) in seg.iter_mut().zip(inp.iter()).zip(dst.iter_mut()) {
                let out = *slot;
                *slot = xin + out * feedback;
                *acc += out;
            }
            idx += n;
            if idx == len {
                idx = 0;
            }
            fi += n;
        }
        self.idx = idx;
    }
}

struct Allpass {
    buf: Vec<f32>,
    idx: usize,
}

impl Allpass {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            idx: 0,
        }
    }

    /// 连续处理一整块：输入/输出共用 `signal`（逐帧串联状态不变）。
    fn process_block(&mut self, signal: &mut [f32]) {
        let len = self.buf.len();
        let frames = signal.len();
        let mut fi = 0usize;
        let mut idx = self.idx;
        while fi < frames {
            let n = (len - idx).min(frames - fi);
            let seg = &mut self.buf[idx..idx + n];
            let dst = &mut signal[fi..fi + n];
            for (slot, s) in seg.iter_mut().zip(dst.iter_mut()) {
                let buf_out = *slot;
                let input = *s;
                *s = -input + buf_out;
                *slot = input + buf_out * 0.5;
            }
            idx += n;
            if idx == len {
                idx = 0;
            }
            fi += n;
        }
        self.idx = idx;
    }
}

/// Freeverb：单输入，立体声输出。
pub(crate) struct Reverb {
    combs_l: Vec<Comb>,
    combs_r: Vec<Comb>,
    allpass_l: Vec<Allpass>,
    allpass_r: Vec<Allpass>,
    feedback: f32,
    wet: f32,
    /// 块处理临时区：单声道输入、左右 comb 累加。
    input: Vec<f32>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
}

impl Reverb {
    pub(crate) fn new(sample_rate: u32) -> Self {
        let scale = sample_rate as f32 / 44_100.0;
        let mk = |extra: usize| -> Vec<Comb> {
            COMB_TUNING
                .iter()
                .map(|&len| Comb::new(((len + extra) as f32 * scale) as usize))
                .collect()
        };
        let mk_ap = |extra: usize| -> Vec<Allpass> {
            ALLPASS_TUNING
                .iter()
                .map(|&len| Allpass::new(((len + extra) as f32 * scale) as usize))
                .collect()
        };
        Self {
            combs_l: mk(0),
            combs_r: mk(STEREO_SPREAD),
            allpass_l: mk_ap(0),
            allpass_r: mk_ap(STEREO_SPREAD),
            // room-size 0.2 / damp 0.0 的 Freeverb 参数化。
            feedback: 0.756,
            wet: 0.9,
            input: Vec::new(),
            out_l: Vec::new(),
            out_r: Vec::new(),
        }
    }

    /// 处理 `frames` 帧（输入/输出交错立体声）。
    ///
    /// 按效果块处理：每个 comb 连续扫完整块（只在缓冲回绕处切段），再按
    /// 串联顺序跑 allpass，每帧的运算顺序与逐帧版本一致，但去掉每帧每效果的
    /// 边界分支/索引重算，利于编译器向量化。
    pub(crate) fn process(&mut self, io: &mut [f32], frames: usize) {
        if frames == 0 {
            return;
        }
        self.input.resize(frames, 0.0);
        self.out_l.clear();
        self.out_l.resize(frames, 0.0);
        self.out_r.clear();
        self.out_r.resize(frames, 0.0);
        for i in 0..frames {
            self.input[i] = (io[i * 2] + io[i * 2 + 1]) * 0.015;
        }
        let feedback = self.feedback;
        for c in &mut self.combs_l {
            c.process_block(&self.input, &mut self.out_l, feedback);
        }
        for c in &mut self.combs_r {
            c.process_block(&self.input, &mut self.out_r, feedback);
        }
        for a in &mut self.allpass_l {
            a.process_block(&mut self.out_l);
        }
        for a in &mut self.allpass_r {
            a.process_block(&mut self.out_r);
        }
        let wet = self.wet;
        for i in 0..frames {
            io[i * 2] += self.out_l[i] * wet;
            io[i * 2 + 1] += self.out_r[i] * wet;
        }
    }
}

/// 简易立体声合唱：两路调制延迟，左右 LFO 相位错开。
pub(crate) struct Chorus {
    buf_l: Vec<f32>,
    buf_r: Vec<f32>,
    idx: usize,
    phase: f32,
    rate: f32,
    base_delay: f32,
    depth: f32,
    wet: f32,
}

impl Chorus {
    pub(crate) fn new(sample_rate: u32) -> Self {
        let max_delay = (0.05 * sample_rate as f32) as usize;
        Self {
            buf_l: vec![0.0; max_delay.max(4)],
            buf_r: vec![0.0; max_delay.max(4)],
            idx: 0,
            phase: 0.0,
            rate: 0.3,
            base_delay: 0.012,
            depth: 0.004,
            wet: 0.5,
        }
    }

    pub(crate) fn process(&mut self, io: &mut [f32], frames: usize, sample_rate: u32) {
        let sr = sample_rate as f32;
        let len = self.buf_l.len();
        let step = self.rate / sr;
        let base = self.base_delay * sr;
        let depth = self.depth * sr;
        let max_delay = (len - 2) as f32;
        let mut idx = self.idx;
        for i in 0..frames {
            self.phase += step;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
            }
            let lfo_l = (std::f32::consts::TAU * self.phase).sin();
            let lfo_r = (std::f32::consts::TAU * (self.phase + 0.25)).sin();
            let dl = (base + depth * lfo_l).clamp(1.0, max_delay);
            let dr = (base + depth * lfo_r).clamp(1.0, max_delay);
            let dry_l = io[i * 2];
            let dry_r = io[i * 2 + 1];
            // pos = idx - delay ∈ (-len, len)：无需 rem_euclid 取模。
            let read = |buf: &[f32], delay: f32| -> f32 {
                let pos = idx as f32 - delay;
                let p0 = pos.floor();
                let frac = pos - p0;
                let p0i = p0 as isize;
                let i0 = if p0i < 0 {
                    (p0i + len as isize) as usize
                } else {
                    p0i as usize
                };
                let i1 = if i0 + 1 == len { 0 } else { i0 + 1 };
                buf[i0] + (buf[i1] - buf[i0]) * frac
            };
            let wet_l = read(&self.buf_l, dl);
            let wet_r = read(&self.buf_r, dr);
            self.buf_l[idx] = dry_l;
            self.buf_r[idx] = dry_r;
            idx += 1;
            if idx == len {
                idx = 0;
            }
            io[i * 2] += wet_l * self.wet;
            io[i * 2 + 1] += wet_r * self.wet;
        }
        self.idx = idx;
    }
}

/// 每轨效果器：合唱 + 混响。
pub(crate) struct TrackFx {
    chorus: Chorus,
    reverb: Reverb,
    sample_rate: u32,
    scratch_chorus: Vec<f32>,
    scratch_reverb: Vec<f32>,
}

impl TrackFx {
    pub(crate) fn new(sample_rate: u32) -> Self {
        Self {
            chorus: Chorus::new(sample_rate),
            reverb: Reverb::new(sample_rate),
            sample_rate,
            scratch_chorus: Vec::new(),
            scratch_reverb: Vec::new(),
        }
    }

    /// `block` 为 6 float/帧的轨道块：
    /// [L, R, chorusL, chorusR, reverbL, reverbR]；湿声直接加到 L/R。
    pub(crate) fn process(&mut self, block: &mut [f32], frames: usize) {
        let n = frames;
        self.scratch_chorus.resize(n * 2, 0.0);
        self.scratch_reverb.resize(n * 2, 0.0);
        for i in 0..n {
            self.scratch_chorus[i * 2] = block[i * 6 + 2];
            self.scratch_chorus[i * 2 + 1] = block[i * 6 + 3];
            self.scratch_reverb[i * 2] = block[i * 6 + 4];
            self.scratch_reverb[i * 2 + 1] = block[i * 6 + 5];
        }
        self.chorus
            .process(&mut self.scratch_chorus, n, self.sample_rate);
        self.reverb.process(&mut self.scratch_reverb, n);
        for i in 0..n {
            block[i * 6] += self.scratch_chorus[i * 2] + self.scratch_reverb[i * 2];
            block[i * 6 + 1] += self.scratch_chorus[i * 2 + 1] + self.scratch_reverb[i * 2 + 1];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct RefComb {
        buf: Vec<f32>,
        idx: usize,
        store: f32,
    }
    impl RefComb {
        fn new(n: usize) -> Self {
            Self {
                buf: vec![0.0; n.max(1)],
                idx: 0,
                store: 0.0,
            }
        }
        fn process(&mut self, input: f32, fb: f32, damp: f32) -> f32 {
            let out = self.buf[self.idx];
            self.store = out * (1.0 - damp) + self.store * damp;
            self.buf[self.idx] = input + self.store * fb;
            self.idx += 1;
            if self.idx == self.buf.len() {
                self.idx = 0;
            }
            out
        }
    }
    struct RefAllpass {
        buf: Vec<f32>,
        idx: usize,
    }
    impl RefAllpass {
        fn new(n: usize) -> Self {
            Self {
                buf: vec![0.0; n.max(1)],
                idx: 0,
            }
        }
        fn process(&mut self, input: f32) -> f32 {
            let bo = self.buf[self.idx];
            let out = -input + bo;
            self.buf[self.idx] = input + bo * 0.5;
            self.idx += 1;
            if self.idx == self.buf.len() {
                self.idx = 0;
            }
            out
        }
    }
    struct RefReverb {
        combs_l: Vec<RefComb>,
        combs_r: Vec<RefComb>,
        aps_l: Vec<RefAllpass>,
        aps_r: Vec<RefAllpass>,
    }
    impl RefReverb {
        fn new(sr: u32) -> Self {
            let scale = sr as f32 / 44_100.0;
            let mk = |extra: usize| -> Vec<RefComb> {
                COMB_TUNING
                    .iter()
                    .map(|&l| RefComb::new(((l + extra) as f32 * scale) as usize))
                    .collect()
            };
            let mka = |extra: usize| -> Vec<RefAllpass> {
                ALLPASS_TUNING
                    .iter()
                    .map(|&l| RefAllpass::new(((l + extra) as f32 * scale) as usize))
                    .collect()
            };
            Self {
                combs_l: mk(0),
                combs_r: mk(STEREO_SPREAD),
                aps_l: mka(0),
                aps_r: mka(STEREO_SPREAD),
            }
        }
        fn process(&mut self, io: &mut [f32], frames: usize) {
            for i in 0..frames {
                let input = (io[i * 2] + io[i * 2 + 1]) * 0.015;
                let mut l = 0.0;
                let mut r = 0.0;
                for c in &mut self.combs_l {
                    l += c.process(input, 0.756, 0.0);
                }
                for c in &mut self.combs_r {
                    r += c.process(input, 0.756, 0.0);
                }
                for a in &mut self.aps_l {
                    l = a.process(l);
                }
                for a in &mut self.aps_r {
                    r = a.process(r);
                }
                io[i * 2] += l * 0.9;
                io[i * 2 + 1] += r * 0.9;
            }
        }
    }
    struct RefChorus {
        bl: Vec<f32>,
        br: Vec<f32>,
        idx: usize,
        phase: f32,
    }
    impl RefChorus {
        fn new(sr: u32) -> Self {
            let n = (0.05 * sr as f32) as usize;
            Self {
                bl: vec![0.0; n],
                br: vec![0.0; n],
                idx: 0,
                phase: 0.0,
            }
        }
        fn process(&mut self, io: &mut [f32], frames: usize, sr: u32) {
            let srf = sr as f32;
            let len = self.bl.len();
            let step = 0.3 / srf;
            let base = 0.012 * srf;
            let depth = 0.004 * srf;
            for i in 0..frames {
                self.phase += step;
                if self.phase >= 1.0 {
                    self.phase -= 1.0;
                }
                let lfo_l = (std::f32::consts::TAU * self.phase).sin();
                let lfo_r = (std::f32::consts::TAU * (self.phase + 0.25)).sin();
                let dl = (base + depth * lfo_l).clamp(1.0, (len - 2) as f32);
                let dr = (base + depth * lfo_r).clamp(1.0, (len - 2) as f32);
                let read = |buf: &[f32], idx: usize, delay: f32| -> f32 {
                    let pos = idx as f32 - delay;
                    let p0 = pos.floor();
                    let frac = pos - p0;
                    let i0 = (p0 as isize).rem_euclid(len as isize) as usize;
                    let i1 = (i0 + 1) % len;
                    buf[i0] + (buf[i1] - buf[i0]) * frac
                };
                let wx = read(&self.bl, self.idx, dl);
                let wy = read(&self.br, self.idx, dr);
                let dry_l = io[i * 2];
                let dry_r = io[i * 2 + 1];
                self.bl[self.idx] = dry_l;
                self.br[self.idx] = dry_r;
                self.idx += 1;
                if self.idx == len {
                    self.idx = 0;
                }
                io[i * 2] += wx * 0.5;
                io[i * 2 + 1] += wy * 0.5;
            }
        }
    }

    fn pseudo_signal(frames: usize, seed: &mut u32) -> Vec<f32> {
        let mut v = vec![0.0f32; frames * 2];
        for x in &mut v {
            *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *x = ((*seed >> 8) as f32 / 16_777_216.0) - 0.5;
        }
        v
    }

    #[test]
    fn optimized_reverb_chorus_match_reference() {
        let sr = 48_000u32;
        let mut seed = 0x1234_5678u32;
        for frames in [64usize, 512, 513] {
            let blocks = 12;
            let mut reverb = Reverb::new(sr);
            let mut ref_reverb = RefReverb::new(sr);
            let mut max_rev = 0.0f32;
            for _ in 0..blocks {
                let mut x = pseudo_signal(frames, &mut seed);
                let mut y = x.clone();
                reverb.process(&mut x, frames);
                ref_reverb.process(&mut y, frames);
                max_rev = max_rev.max(
                    x.iter()
                        .zip(&y)
                        .fold(0.0f32, |m, (u, v)| m.max((u - v).abs())),
                );
            }
            assert!(
                max_rev <= 1e-6,
                "优化后的 Reverb 与逐帧参考不一致: max_diff={max_rev}"
            );

            let mut chorus = Chorus::new(sr);
            let mut ref_chorus = RefChorus::new(sr);
            let mut max_cho = 0.0f32;
            for _ in 0..blocks {
                let mut x = pseudo_signal(frames, &mut seed);
                let mut y = x.clone();
                chorus.process(&mut x, frames, sr);
                ref_chorus.process(&mut y, frames, sr);
                max_cho = max_cho.max(
                    x.iter()
                        .zip(&y)
                        .fold(0.0f32, |m, (u, v)| m.max((u - v).abs())),
                );
            }
            assert!(
                max_cho <= 1e-5,
                "优化后的 Chorus 与逐帧参考不一致: max_diff={max_cho}"
            );
        }
    }

    #[test]
    fn reverb_and_chorus_are_finite() {
        let sr = 48_000;
        let mut fx = TrackFx::new(sr);
        let frames = 2048;
        let mut block = vec![0.0f32; frames * 6];
        for i in 0..frames {
            let v = if i < 64 { 0.5 } else { 0.0 };
            block[i * 6 + 2] = v;
            block[i * 6 + 3] = v;
            block[i * 6 + 4] = v;
            block[i * 6 + 5] = v;
        }
        fx.process(&mut block, frames);
        assert!(block.iter().all(|v| v.is_finite()));
        assert!(block.iter().any(|v| v.abs() > 1e-5), "应产生湿声");
    }
}
