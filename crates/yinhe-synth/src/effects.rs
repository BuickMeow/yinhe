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
    store: f32,
}

impl Comb {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            idx: 0,
            store: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, input: f32, feedback: f32, damp: f32) -> f32 {
        let out = self.buf[self.idx];
        self.store = out * (1.0 - damp) + self.store * damp;
        self.buf[self.idx] = input + self.store * feedback;
        self.idx += 1;
        if self.idx == self.buf.len() {
            self.idx = 0;
        }
        out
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

    #[inline]
    fn process(&mut self, input: f32) -> f32 {
        let buf_out = self.buf[self.idx];
        let out = -input + buf_out;
        self.buf[self.idx] = input + buf_out * 0.5;
        self.idx += 1;
        if self.idx == self.buf.len() {
            self.idx = 0;
        }
        out
    }
}

/// Freeverb：单输入，立体声输出。
pub(crate) struct Reverb {
    combs_l: Vec<Comb>,
    combs_r: Vec<Comb>,
    allpass_l: Vec<Allpass>,
    allpass_r: Vec<Allpass>,
    feedback: f32,
    damp: f32,
    wet: f32,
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
            damp: 0.0,
            wet: 0.9,
        }
    }

    /// 处理 `frames` 帧（输入/输出交错立体声）。
    pub(crate) fn process(&mut self, io: &mut [f32], frames: usize) {
        for i in 0..frames {
            let input = (io[i * 2] + io[i * 2 + 1]) * 0.015;
            let mut l = 0.0;
            let mut r = 0.0;
            for c in &mut self.combs_l {
                l += c.process(input, self.feedback, self.damp);
            }
            for c in &mut self.combs_r {
                r += c.process(input, self.feedback, self.damp);
            }
            for a in &mut self.allpass_l {
                l = a.process(l);
            }
            for a in &mut self.allpass_r {
                r = a.process(r);
            }
            io[i * 2] += l * self.wet;
            io[i * 2 + 1] += r * self.wet;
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
            let dry_l = io[i * 2];
            let dry_r = io[i * 2 + 1];
            let wet_l = read(&self.buf_l, self.idx, dl);
            let wet_r = read(&self.buf_r, self.idx, dr);
            self.buf_l[self.idx] = dry_l;
            self.buf_r[self.idx] = dry_r;
            self.idx += 1;
            if self.idx == len {
                self.idx = 0;
            }
            io[i * 2] += wet_l * self.wet;
            io[i * 2 + 1] += wet_r * self.wet;
        }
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
