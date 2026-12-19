//! PR 音符音名标签的图集输入（由 UI 层用自身字体栈栅格化后上传）。
//!
//! `yinhe-wgpu` 不依赖字体栈：桌面 egui 生成 `NoteLabelAtlas`，移动端
//! 保持空占位 + `Uniforms::note_label_enabled = 0`，着色器不采样。

/// 支持的 MIDI key 数（0..=255）。
pub const NOTE_LABEL_ATLAS_KEYS: usize = 256;

/// 每个 key 占 2 个 vec4 度量项：`[width_em, height_em, u0, v0]` 与
/// `[u1, v1, 0, 0]`。
pub const NOTE_LABEL_METRIC_VECS: usize = NOTE_LABEL_ATLAS_KEYS * 2;

/// 音名标签图集：R8 覆盖率纹理 + 每个 key 的墨迹尺寸/UV。
#[derive(Clone, Debug, Default)]
pub struct NoteLabelAtlas {
    pub width: u32,
    pub height: u32,
    /// R8 覆盖率像素，行优先，长度必须等于 `width * height`。
    pub coverage: Vec<u8>,
    /// 长度必须等于 [`NOTE_LABEL_METRIC_VECS`]。
    pub metrics: Vec<[f32; 4]>,
}

impl NoteLabelAtlas {
    pub fn is_valid(&self) -> bool {
        self.width > 0
            && self.height > 0
            && self.coverage.len() == self.width as usize * self.height as usize
            && self.metrics.len() == NOTE_LABEL_METRIC_VECS
    }
}
