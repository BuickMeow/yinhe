use serde::{Deserialize, Serialize};

use crate::param_table::{ParamInfo, ParamKind, param_info};

/// AR 自动化 lane 的静音试听状态。
///
/// 只影响该 lane 自动化效果是否发送：`mute` 为真时不发送。
/// 独奏是轨内一组 lane 的批量静音操作（只留目标 lane），不影响其他音轨
/// 与主音轨音符发声。
///
/// 纯试听状态：不进模型、不进 undo（与轨道听感同语义层级）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AmMuteState {
    pub mute: bool,
}

/// How to interpolate from one automation event to the next.
///
/// Stored per-event on `AutomationEvent::shape`, describing the segment
/// that *starts* at this event. The last event's shape has no effect
/// (no segment after it).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum SegmentShape {
    /// 离散：保持当前值，直到下个事件才瞬间跳变。MIDI CC 的原生语义。
    Step,
    /// 三次贝塞尔曲线（CSS handle 风格，偏移量参数化）。
    ///
    /// 归一化空间：起点 P0=(0,0) 对应本事件 (tick, value)，终点 P3=(1,1) 对应下一事件。
    /// 存储值为控制点相对各自锚点的归一化偏移量，内部 `*4` 放大得到实际贝塞尔参数：
    ///
    /// - `(x1, y1)`：P1 相对 P0 的偏移，实际位置 P1 = P0 + (P3-P0)·(x1·4, y1·4)
    /// - `(x2, y2)`：P2 相对 P3 的偏移，实际位置 P2 = P3 + (P3-P0)·(x2·4, y2·4)
    ///
    /// 每个分量 `∈ [-0.5, 0.5]`（DragValue/拖拽范围），内部 `*4` 后实际参数范围 `[-2, 2]`。
    /// 直线（退化）：`(0, 0, 0, 0)` — 0 为中性，偏离 0 即弯曲。
    ///
    /// 两个 handle 从各自锚点指出（P1 从 P0，P2 从 P3），符合 CSS 动画编辑器的视觉直觉。
    Curve { x1: f32, y1: f32, x2: f32, y2: f32 },
}

impl Default for SegmentShape {
    /// MIDI 文件导入与未指定时的默认值。Step 与 MIDI CC 原生语义一致。
    fn default() -> Self {
        SegmentShape::Step
    }
}

impl SegmentShape {
    /// 偏移量参数化的放大系数：存储值 `[-0.5, 0.5]` × 4 = 实际参数 `[-2, 2]`。
    pub const SCALE: f32 = 4.0;

    /// 直线 Curve 的默认偏移量：全部为 0（中性）。
    pub const LINEAR_X1: f32 = 0.0;
    pub const LINEAR_Y1: f32 = 0.0;
    pub const LINEAR_X2: f32 = 0.0;
    pub const LINEAR_Y2: f32 = 0.0;

    /// 直线 Curve 的快捷构造。
    pub const fn linear_curve() -> Self {
        SegmentShape::Curve {
            x1: Self::LINEAR_X1,
            y1: Self::LINEAR_Y1,
            x2: Self::LINEAR_X2,
            y2: Self::LINEAR_Y2,
        }
    }

    /// 在归一化进度 `t ∈ [0, 1]` 上计算插值因子 `f ∈ [0, 1]`。
    /// `value_at = v1 + (v2 - v1) * f`。
    ///
    /// 对于 Curve，t 是 tick 进度。三次贝塞尔的参数 u 不等于 t，
    /// 需要从 x(u)=t 反解 u（数值法），再代入 y(u)。
    #[inline]
    pub fn interpolate(self, t: f32) -> f32 {
        debug_assert!((0.0..=1.0).contains(&t), "interpolate t out of range: {t}");
        let t = t.clamp(0.0, 1.0);
        match self {
            SegmentShape::Step => 0.0, // Step: hold v1 until next event; segment value = v1
            SegmentShape::Curve { x1, y1, x2, y2 } => {
                if Self::is_linear_impl(x1, y1, x2, y2) {
                    return t;
                }
                // 实际控制点（归一化空间，P0=(0,0), P3=(1,1)）：
                // P1 = (x1*4, y1*4), P2 = (1+x2*4, 1+y2*4)
                let u = solve_cubic_bezier_u_for_x(t, x1, x2);
                let u1 = 1.0 - u;
                let p1y = y1 * Self::SCALE;
                let p2y = 1.0 + y2 * Self::SCALE;
                3.0 * u1 * u1 * u * p1y + 3.0 * u1 * u * u * p2y + u * u * u
            }
        }
    }

    /// 按时间进度 `t` 拆分本段（用于在曲线上插点保持原形状）。
    ///
    /// 返回 `(左段形状, 右段形状, 插值因子 f)`：新点值 = `v0 + f * (v1 - v0)`。
    /// Curve 使用 De Casteljau 分割并重新归一化到各自端点；Step/直线保持原语义。
    #[inline]
    pub fn split_at_x(self, t: f32) -> (Self, Self, f32) {
        let t = t.clamp(0.0, 1.0);
        match self {
            SegmentShape::Step => (SegmentShape::Step, SegmentShape::Step, 0.0),
            _ if self.is_linear() => (
                SegmentShape::linear_curve(),
                SegmentShape::linear_curve(),
                t,
            ),
            SegmentShape::Curve { x1, y1, x2, y2 } => {
                if t <= 1e-5 {
                    return (self, self, 0.0);
                }
                if t >= 1.0 - 1e-5 {
                    return (self, self, 1.0);
                }
                let u = solve_cubic_bezier_u_for_x(t, x1, x2);
                let p0 = (0.0f32, 0.0f32);
                let p1 = (x1 * Self::SCALE, y1 * Self::SCALE);
                let p2 = (1.0 + x2 * Self::SCALE, 1.0 + y2 * Self::SCALE);
                let p3 = (1.0f32, 1.0f32);
                let lerp = |a: (f32, f32), b: (f32, f32)| -> (f32, f32) {
                    (a.0 + (b.0 - a.0) * u, a.1 + (b.1 - a.1) * u)
                };
                let a = lerp(p0, p1);
                let b = lerp(p1, p2);
                let c = lerp(p2, p3);
                let d = lerp(a, b);
                let e = lerp(b, c);
                let f = lerp(d, e);
                let split_x = t;
                let split_y = f.1;
                let dx_l = split_x;
                let dx_r = 1.0 - split_x;
                let dy_l = split_y;
                let dy_r = 1.0 - split_y;
                let div =
                    |n: f32, den: f32| -> f32 { if den.abs() < 1e-5 { 0.0 } else { n / den } };
                let left = SegmentShape::Curve {
                    x1: div(a.0, dx_l) / Self::SCALE,
                    y1: div(a.1, dy_l) / Self::SCALE,
                    x2: div(d.0 - split_x, dx_l) / Self::SCALE,
                    y2: div(d.1 - split_y, dy_l) / Self::SCALE,
                };
                let right = SegmentShape::Curve {
                    x1: div(e.0 - split_x, dx_r) / Self::SCALE,
                    y1: div(e.1 - split_y, dy_r) / Self::SCALE,
                    x2: div(c.0 - 1.0, dx_r) / Self::SCALE,
                    y2: div(c.1 - 1.0, dy_r) / Self::SCALE,
                };
                (left, right, split_y)
            }
        }
    }

    /// 用 CSS `cubic-bezier(x1, y1, x2, y2)` 的绝对控制点构造 Curve。
    ///
    /// CSS 的控制点以段起止点 P0=(0,0)、P3=(1,1) 为参考；本类型存的是
    /// 相对各自锚点的偏移量，所以这里做一次换算：
    ///
    /// ```text
    /// x1_stored = css_x1 / 4
    /// y1_stored = css_y1 / 4
    /// x2_stored = (css_x2 - 1) / 4
    /// y2_stored = (css_y2 - 1) / 4
    /// ```
    #[inline]
    pub const fn from_css_bezier(x1: f32, y1: f32, x2: f32, y2: f32) -> Self {
        SegmentShape::Curve {
            x1: x1 / Self::SCALE,
            y1: y1 / Self::SCALE,
            x2: (x2 - 1.0) / Self::SCALE,
            y2: (y2 - 1.0) / Self::SCALE,
        }
    }

    /// 是否为直线（Curve 且偏移量全部 ≈ 0）。
    #[inline]
    pub fn is_linear(self) -> bool {
        matches!(self, SegmentShape::Curve { x1, y1, x2, y2 }
            if Self::is_linear_impl(x1, y1, x2, y2))
    }

    /// UI 统一编号：`0` = Step，`1` = 线性，`2..=25` = `EASING_PRESETS[i]`。
    ///
    /// 手动拖出来的非预设曲线返回 `None`（UI 不高亮任何预设）。
    pub fn ui_index(self) -> Option<usize> {
        match self {
            SegmentShape::Step => Some(0),
            _ if self.is_linear() => Some(1),
            _ => self.easing_preset_index().map(|i| i + 2),
        }
    }

    /// [`Self::ui_index`] 的逆映射。
    pub fn from_ui_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(SegmentShape::Step),
            1 => Some(SegmentShape::linear_curve()),
            _ => EASING_PRESETS.get(index - 2).map(|p| p.curve),
        }
    }

    /// 与缓动预设逐项近似比较，返回第一个匹配的索引。
    ///
    /// 用近似比较而不是 `==`：预设可能经过 `.yin` JSON / 手写常量往返，
    /// 精确浮点相等不可靠。
    pub fn easing_preset_index(self) -> Option<usize> {
        let SegmentShape::Curve { x1, y1, x2, y2 } = self else {
            return None;
        };
        EASING_PRESETS.iter().position(|p| {
            let SegmentShape::Curve {
                x1: px1,
                y1: py1,
                x2: px2,
                y2: py2,
            } = p.curve
            else {
                return false;
            };
            (x1 - px1).abs() < 1e-4
                && (y1 - py1).abs() < 1e-4
                && (x2 - px2).abs() < 1e-4
                && (y2 - py2).abs() < 1e-4
        })
    }

    #[inline]
    fn is_linear_impl(x1: f32, y1: f32, x2: f32, y2: f32) -> bool {
        x1.abs() < 1e-4 && y1.abs() < 1e-4 && x2.abs() < 1e-4 && y2.abs() < 1e-4
    }
}

/// 缓动曲线族（8 族 × 3 方向 = 24 种预设）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EasingFamily {
    Sine,
    Quad,
    Cubic,
    Quart,
    Quint,
    Expo,
    Circ,
    Back,
}

/// 缓动方向：缓入 / 缓出 / 缓入缓出。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EasingDirection {
    In,
    Out,
    InOut,
}

impl EasingFamily {
    /// 稳定显示名（与 CSS easings.net 一致）。
    pub const fn label(self) -> &'static str {
        match self {
            EasingFamily::Sine => "Sine",
            EasingFamily::Quad => "Quad",
            EasingFamily::Cubic => "Cubic",
            EasingFamily::Quart => "Quart",
            EasingFamily::Quint => "Quint",
            EasingFamily::Expo => "Expo",
            EasingFamily::Circ => "Circ",
            EasingFamily::Back => "Back",
        }
    }
}

impl EasingDirection {
    pub const fn label(self) -> &'static str {
        match self {
            EasingDirection::In => "In",
            EasingDirection::Out => "Out",
            EasingDirection::InOut => "InOut",
        }
    }
}

/// 一条缓动预设：族 + 方向 + 归一化曲线。
#[derive(Clone, Copy, Debug)]
pub struct EasingPreset {
    pub family: EasingFamily,
    pub direction: EasingDirection,
    pub curve: SegmentShape,
}

impl EasingPreset {
    /// `Sine In` 这类稳定英文名（动画/音乐软件通用写法，不随语言变化）。
    pub const fn name(self) -> (&'static str, &'static str) {
        (self.family.label(), self.direction.label())
    }
}

/// 缓动族顺序（菜单按此顺序分组）。
pub const EASING_FAMILIES: [EasingFamily; 8] = [
    EasingFamily::Sine,
    EasingFamily::Quad,
    EasingFamily::Cubic,
    EasingFamily::Quart,
    EasingFamily::Quint,
    EasingFamily::Expo,
    EasingFamily::Circ,
    EasingFamily::Back,
];

/// 缓动方向顺序（菜单每行按 In / Out / InOut 排列）。
pub const EASING_DIRECTIONS: [EasingDirection; 3] = [
    EasingDirection::In,
    EasingDirection::Out,
    EasingDirection::InOut,
];

/// 24 种标准缓动（CSS `cubic-bezier` 值，源自 easings.net）。
///
/// 单段三次贝塞尔无法表达 Elastic / Bounce，故不收录（它们需要多段）。
/// 所有分量都落在 `SegmentShape` 的存储范围 `[-0.5, 0.5]` 内。
pub const EASING_PRESETS: [EasingPreset; 24] = [
    EasingPreset {
        family: EasingFamily::Sine,
        direction: EasingDirection::In,
        curve: SegmentShape::from_css_bezier(0.12, 0.0, 0.39, 0.0),
    },
    EasingPreset {
        family: EasingFamily::Sine,
        direction: EasingDirection::Out,
        curve: SegmentShape::from_css_bezier(0.61, 1.0, 0.88, 1.0),
    },
    EasingPreset {
        family: EasingFamily::Sine,
        direction: EasingDirection::InOut,
        curve: SegmentShape::from_css_bezier(0.37, 0.0, 0.63, 1.0),
    },
    EasingPreset {
        family: EasingFamily::Quad,
        direction: EasingDirection::In,
        curve: SegmentShape::from_css_bezier(0.11, 0.0, 0.5, 0.0),
    },
    EasingPreset {
        family: EasingFamily::Quad,
        direction: EasingDirection::Out,
        curve: SegmentShape::from_css_bezier(0.5, 1.0, 0.89, 1.0),
    },
    EasingPreset {
        family: EasingFamily::Quad,
        direction: EasingDirection::InOut,
        curve: SegmentShape::from_css_bezier(0.45, 0.0, 0.55, 1.0),
    },
    EasingPreset {
        family: EasingFamily::Cubic,
        direction: EasingDirection::In,
        curve: SegmentShape::from_css_bezier(0.32, 0.0, 0.67, 0.0),
    },
    EasingPreset {
        family: EasingFamily::Cubic,
        direction: EasingDirection::Out,
        curve: SegmentShape::from_css_bezier(0.33, 1.0, 0.68, 1.0),
    },
    EasingPreset {
        family: EasingFamily::Cubic,
        direction: EasingDirection::InOut,
        curve: SegmentShape::from_css_bezier(0.65, 0.0, 0.35, 1.0),
    },
    EasingPreset {
        family: EasingFamily::Quart,
        direction: EasingDirection::In,
        curve: SegmentShape::from_css_bezier(0.5, 0.0, 0.75, 0.0),
    },
    EasingPreset {
        family: EasingFamily::Quart,
        direction: EasingDirection::Out,
        curve: SegmentShape::from_css_bezier(0.25, 1.0, 0.5, 1.0),
    },
    EasingPreset {
        family: EasingFamily::Quart,
        direction: EasingDirection::InOut,
        curve: SegmentShape::from_css_bezier(0.76, 0.0, 0.24, 1.0),
    },
    EasingPreset {
        family: EasingFamily::Quint,
        direction: EasingDirection::In,
        curve: SegmentShape::from_css_bezier(0.64, 0.0, 0.78, 0.0),
    },
    EasingPreset {
        family: EasingFamily::Quint,
        direction: EasingDirection::Out,
        curve: SegmentShape::from_css_bezier(0.22, 1.0, 0.36, 1.0),
    },
    EasingPreset {
        family: EasingFamily::Quint,
        direction: EasingDirection::InOut,
        curve: SegmentShape::from_css_bezier(0.83, 0.0, 0.17, 1.0),
    },
    EasingPreset {
        family: EasingFamily::Expo,
        direction: EasingDirection::In,
        curve: SegmentShape::from_css_bezier(0.7, 0.0, 0.84, 0.0),
    },
    EasingPreset {
        family: EasingFamily::Expo,
        direction: EasingDirection::Out,
        curve: SegmentShape::from_css_bezier(0.16, 1.0, 0.3, 1.0),
    },
    EasingPreset {
        family: EasingFamily::Expo,
        direction: EasingDirection::InOut,
        curve: SegmentShape::from_css_bezier(0.87, 0.0, 0.13, 1.0),
    },
    EasingPreset {
        family: EasingFamily::Circ,
        direction: EasingDirection::In,
        curve: SegmentShape::from_css_bezier(0.55, 0.0, 1.0, 0.45),
    },
    EasingPreset {
        family: EasingFamily::Circ,
        direction: EasingDirection::Out,
        curve: SegmentShape::from_css_bezier(0.0, 0.55, 0.45, 1.0),
    },
    EasingPreset {
        family: EasingFamily::Circ,
        direction: EasingDirection::InOut,
        curve: SegmentShape::from_css_bezier(0.85, 0.0, 0.15, 1.0),
    },
    EasingPreset {
        family: EasingFamily::Back,
        direction: EasingDirection::In,
        curve: SegmentShape::from_css_bezier(0.36, 0.0, 0.66, -0.56),
    },
    EasingPreset {
        family: EasingFamily::Back,
        direction: EasingDirection::Out,
        curve: SegmentShape::from_css_bezier(0.34, 1.56, 0.64, 1.0),
    },
    EasingPreset {
        family: EasingFamily::Back,
        direction: EasingDirection::InOut,
        curve: SegmentShape::from_css_bezier(0.68, -0.6, 0.32, 1.6),
    },
];

/// 解三次贝塞尔方程 B_x(u) = t 求 u（Newton 迭代）。
///
/// 偏移量参数化：P1.x = x1·4，P2.x = 1 + x2·4。
/// `B_x(u) = 3(1-u)²u·(x1·4) + 3(1-u)u²·(1+x2·4) + u³`
/// `B_x'(u) = 3(1-u)²·(x1·4) + 6(1-u)u·(1+x2·4 - x1·4) + 3u²·(1 - (1+x2·4))`
///
/// 初值用 u=t（直线时精确）。6 次迭代对 [0,1] 范围足够收敛。
#[inline]
fn solve_cubic_bezier_u_for_x(t: f32, x1: f32, x2: f32) -> f32 {
    let p1x = x1 * SegmentShape::SCALE;
    let p2x = 1.0 + x2 * SegmentShape::SCALE;
    let mut u = t.clamp(0.0, 1.0);
    for _ in 0..6 {
        let u1 = 1.0 - u;
        let f = 3.0 * u1 * u1 * u * p1x + 3.0 * u1 * u * u * p2x + u * u * u - t;
        let df = 3.0 * u1 * u1 * p1x + 6.0 * u1 * u * (p2x - p1x) + 3.0 * u * u * (1.0 - p2x);
        if df.abs() < 1e-6 {
            break;
        }
        u -= f / df;
        u = u.clamp(0.0, 1.0);
    }
    u
}

/// 自动化参数的宿主设备（统一参数模型，与 VST3/CLAP 的"设备 + 参数 id"对齐）。
///
/// 寻址不用效果器槽位序号（插入/删除/重排会变）：内置 DSP 参数是通道级的
/// （挂/删效果器不影响自动化归属）。第三方插入效果器的实例 uuid 寻址作为
/// 阶段 B 扩展（新增变体）。
///
/// 内置与第三方分开变体：两者参数 id 空间独立（内置 id 很小，第三方由插件
/// 定义），同一变体内混用会产生歧义。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ParamDevice {
    /// 通道内置 Yinhe 音源参数（id 见 [`BUILTIN_SYNTH_PARAMS`]）。
    ChannelInstrument { channel: u8 },
    /// 通道乐器插件（VST3/CLAP）参数（id 为插件原生 id）。
    /// `channel` = 所在 MIDI 通道；`uid` = 该通道链内乐器实例的稳定唯一 id
    /// （同一通道可叠加多个乐器，按 uid 区分）。
    PluginInstrument { channel: u8, uid: u64 },
}

/// 内置参数的 MIDI 绑定（导入/导出/回放的双向映射）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MidiBinding {
    /// CC 控制器号（0–127）。
    Cc(u8),
    /// Pitch Bend（14-bit，中心 8192）。
    PitchBend,
    /// RPN 参数号（0–16383）。
    Rpn(u16),
}

/// 内置参数条目：id 在所属设备内唯一。
///
/// 值域约定（统一参数模型）：事件 `value` 一律归一化 `0..1`；`default` 为
/// 归一化默认值；显示/导出/回放按 [`MidiBinding`] 换算回原始整数。
#[derive(Clone, Copy, Debug)]
pub struct BuiltinParamInfo {
    /// 设备内唯一参数 id（u32，与 VST3 ParamID / CLAP clap_id 对齐）。
    pub id: u32,
    /// 参数显示名（与效果器/合成器面板一致）。
    pub name: &'static str,
    /// MIDI 绑定（导入导出的双向映射）。
    pub midi: MidiBinding,
    /// 归一化默认值（0..1）。
    pub default: f32,
    /// 是否有中心参考线（归一化 0.5 中心）。
    pub center: bool,
    /// 开关类参数：新建事件默认 `Step` 形状。
    pub step: bool,
}

/// XSynth 内置参数 id（`ParamDevice::ChannelInstrument`）。
pub mod builtin_synth_param {
    /// Sustain（CC64）。
    pub const SUSTAIN: u32 = 0;
    /// Release（CC72）。
    pub const RELEASE: u32 = 1;
    /// Attack（CC73）。
    pub const ATTACK: u32 = 2;
    /// Pitch Bend（PB）。
    pub const PITCH_BEND: u32 = 3;
    /// Pitch Bend Sensitivity（RPN 0，半音数）。
    pub const PB_SENSITIVITY: u32 = 4;
    /// Fine Tune（RPN 1，14-bit 中心 8192）。
    pub const FINE_TUNE: u32 = 5;
    /// Coarse Tune（RPN 2，0..127 表示 -64..+63 半音）。
    pub const COARSE_TUNE: u32 = 6;
}

/// 通道 DSP 参数（ChannelGain/Pan）的 id 与 MIDI 绑定表。
///
/// 无 `ParamDevice` 承载：CC 广播方案下它们作为低层 `CC` 事件存储，
/// 本表供 UI 把 CC 号映射为参数名（如 CC7 ↔ "Volume"）与 dsp 一致性校验。
pub mod channel_dsp_param {
    /// 音量（CC7）。
    pub const VOLUME: u32 = 0;
    /// 表情（CC11）。
    pub const EXPRESSION: u32 = 1;
    /// 声像（CC10，中心 64）。
    pub const PAN: u32 = 2;
    //
    // 注：CC71/74（共振/亮度）不在通道 DSP 参数表里——它们是 GM2 的
    // per-voice 滤波偏移，归音源层（`yinhe-synth`）。作为普通 CC lane
    // 存储/导出，`AutomationTarget::CC` 的中心线语义仍然成立。
}

/// XSynth 内置参数表（权威唯一：导入/导出/引擎/UI 共用）。
pub const BUILTIN_SYNTH_PARAMS: &[BuiltinParamInfo] = &[
    BuiltinParamInfo {
        id: builtin_synth_param::SUSTAIN,
        name: "Sustain",
        midi: MidiBinding::Cc(64),
        default: 0.0,
        center: false,
        step: true,
    },
    BuiltinParamInfo {
        id: builtin_synth_param::RELEASE,
        name: "Release",
        midi: MidiBinding::Cc(72),
        default: 64.0 / 127.0,
        center: true,
        step: false,
    },
    BuiltinParamInfo {
        id: builtin_synth_param::ATTACK,
        name: "Attack",
        midi: MidiBinding::Cc(73),
        default: 64.0 / 127.0,
        center: true,
        step: false,
    },
    BuiltinParamInfo {
        id: builtin_synth_param::PITCH_BEND,
        name: "Pitch Bend",
        midi: MidiBinding::PitchBend,
        default: 8192.0 / 16383.0,
        center: true,
        step: false,
    },
    BuiltinParamInfo {
        id: builtin_synth_param::PB_SENSITIVITY,
        name: "PB Sensitivity",
        midi: MidiBinding::Rpn(0),
        default: 2.0 / 127.0,
        center: false,
        step: false,
    },
    BuiltinParamInfo {
        id: builtin_synth_param::FINE_TUNE,
        name: "Fine Tune",
        midi: MidiBinding::Rpn(1),
        default: 8192.0 / 16383.0,
        center: true,
        step: false,
    },
    BuiltinParamInfo {
        id: builtin_synth_param::COARSE_TUNE,
        name: "Coarse Tune",
        midi: MidiBinding::Rpn(2),
        default: 64.0 / 127.0,
        center: true,
        step: false,
    },
];

/// 通道内置 DSP 参数表。
///
/// 与 yinhe-dsp registry `EffectParamInfo` 的一致性由后者侧测试锁定
/// （id 顺序、名称、绑定 cc、默认值）。
pub const CHANNEL_DSP_PARAMS: &[BuiltinParamInfo] = &[
    BuiltinParamInfo {
        id: channel_dsp_param::VOLUME,
        name: "Volume",
        midi: MidiBinding::Cc(7),
        default: 1.0,
        center: false,
        step: false,
    },
    BuiltinParamInfo {
        id: channel_dsp_param::EXPRESSION,
        name: "Expression",
        midi: MidiBinding::Cc(11),
        default: 1.0,
        center: false,
        step: false,
    },
    BuiltinParamInfo {
        id: channel_dsp_param::PAN,
        name: "Pan",
        midi: MidiBinding::Cc(10),
        default: 64.0 / 127.0,
        center: true,
        step: false,
    },
];

impl ParamDevice {
    /// 设备的内置参数表（第三方插件返回空表，参数由插件定义）。
    pub fn builtin_params(&self) -> &'static [BuiltinParamInfo] {
        match self {
            ParamDevice::ChannelInstrument { .. } => BUILTIN_SYNTH_PARAMS,
            ParamDevice::PluginInstrument { .. } => &[],
        }
    }

    /// 宿主通道（MIDI 全局通道 0..255）。
    pub fn channel(&self) -> u8 {
        match self {
            ParamDevice::ChannelInstrument { channel }
            | ParamDevice::PluginInstrument { channel, .. } => *channel,
        }
    }
}

/// 查内置参数条目（`None` = 非内置参数，如第三方插件参数）。
pub fn builtin_param(device: &ParamDevice, id: u32) -> Option<&'static BuiltinParamInfo> {
    device.builtin_params().iter().find(|p| p.id == id)
}

/// MIDI 绑定 → XSynth 参数 id（导入映射）。
pub fn builtin_synth_param_id_for_midi(midi: MidiBinding) -> Option<u32> {
    BUILTIN_SYNTH_PARAMS
        .iter()
        .find(|p| p.midi == midi)
        .map(|p| p.id)
}

/// MIDI 绑定的原始值上限（7-bit / 14-bit）。
pub fn binding_max(midi: MidiBinding) -> f32 {
    match midi {
        MidiBinding::Cc(_) | MidiBinding::Rpn(2) => 127.0,
        MidiBinding::PitchBend | MidiBinding::Rpn(_) => 16383.0,
    }
}

/// Identifies an automatable parameter.
///
/// 统一参数模型（spec-yinhe-dsp）：设备参数走 [`AutomationTarget::Param`]
/// （值域归一化 0..1，与 VST3/CLAP 对齐）；无法归属到设备的低层 MIDI 数据
/// 保留 [`AutomationTarget::CC`]/[`AutomationTarget::Rpn`]/
/// [`AutomationTarget::Nrpn`]（值域同样归一化）；[`AutomationTarget::Tempo`]
/// 是时间轴数据，值保持 BPM 原值（唯一不归一化的量）。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AutomationTarget {
    /// 设备参数（内置 XSynth/DSP 或第三方插件）。`value` 归一化 0..1。
    Param {
        device: ParamDevice,
        /// 设备内唯一参数 id（内置设备见 [`BUILTIN_SYNTH_PARAMS`]/[`CHANNEL_DSP_PARAMS`]）。
        id: u32,
        /// 参数显示名（第三方插件参数必填；内置参数以表为准，可为空）。
        name: String,
    },
    /// 无设备归属的 MIDI CC（`value` 归一化 0..1）。
    CC { controller: u8 },
    /// 无设备归属的 Pitch Bend（`value` 归一化 0..1，0.5 = 中心）。
    PitchBend,
    /// 无设备归属的标准 RPN（`value` 归一化 0..1）。
    Rpn { parameter: u16 },
    /// NRPN（`value` 归一化 0..1）。
    Nrpn { parameter: u16 },
    /// Tempo（BPM）。全局唯一一条 lane，存于 `ConductorData.tempo`。
    /// `value` 直接装 bpm（f32），是唯一不归一化的量。
    Tempo,
    /// 任意混音节点的推子增益（归一化 0..1，1.0 = 0 dB）。
    MixerGain { channel: crate::ChannelId },
    /// 任意混音节点的声像（归一化 0..1，0.5 = 居中）。
    MixerPan { channel: crate::ChannelId },
    /// 任意混音节点到某个通道的发送量（归一化 0..1，1.0 = 满发送）。
    MixerSend {
        /// 发送的源节点。
        #[serde(rename = "node")]
        source: crate::ChannelId,
        target: crate::ChannelId,
    },
    /// 某个 insert 槽位的插件参数（值归一化 0..1）。
    InsertParam {
        target: crate::ChannelId,
        slot: usize,
        id: u32,
        name: String,
    },
}

impl AutomationTarget {
    /// 是否纯 MIDI 事件，可原样写入 SMF。
    ///
    /// 黑乐谱工作区只允许这类 target；`Param` 即使内置参数能映射到 CC/RPN，
    /// 也是 DAW 的友好封装，不在纯 MIDI 边界内。
    pub fn is_midi_native(&self) -> bool {
        matches!(
            self,
            AutomationTarget::CC { .. }
                | AutomationTarget::PitchBend
                | AutomationTarget::Rpn { .. }
                | AutomationTarget::Nrpn { .. }
                | AutomationTarget::Tempo
        )
    }

    /// 宿主通道（`Param` 取 device 的通道；其他变体由 lane 所在轨决定，返回 `None`）。
    pub fn channel(&self) -> Option<u8> {
        match self {
            AutomationTarget::Param { device, .. } => Some(device.channel()),
            _ => None,
        }
    }

    /// 统一 MIDI 控制参数（CC/RPN/NRPN）→ 自动化目标。
    ///
    /// Null / 设备保留值不可创建，返回 `None`；未知但合法的编号保留原编号。
    pub fn from_midi_param(kind: ParamKind, number: u16) -> Option<Self> {
        let info = param_info(kind, number)?;
        if !info.class.creatable() {
            return None;
        }
        Some(match kind {
            ParamKind::Cc => AutomationTarget::CC {
                controller: number as u8,
            },
            ParamKind::Rpn => AutomationTarget::Rpn { parameter: number },
            ParamKind::Nrpn => AutomationTarget::Nrpn { parameter: number },
        })
    }

    /// MIDI 控制参数目标 → `(类别, 十进制编号)`；非 CC/RPN/NRPN 返回 `None`。
    pub fn midi_param(&self) -> Option<(ParamKind, u16)> {
        match self {
            AutomationTarget::CC { controller } => Some((ParamKind::Cc, u16::from(*controller))),
            AutomationTarget::Rpn { parameter } => Some((ParamKind::Rpn, *parameter)),
            AutomationTarget::Nrpn { parameter } => Some((ParamKind::Nrpn, *parameter)),
            _ => None,
        }
    }

    /// MIDI 控制参数目标的统一元数据。
    pub fn midi_param_info(&self) -> Option<ParamInfo> {
        let (kind, number) = self.midi_param()?;
        param_info(kind, number)
    }

    /// 显示值上限：把归一化 value 换算回原始整数用；`None` = 原值显示
    /// （Tempo 是 BPM；第三方插件参数范围未知，按归一化显示）。
    pub fn display_max(&self) -> Option<f32> {
        match self {
            AutomationTarget::Param { device, id, .. } => {
                builtin_param(device, *id).map(|p| binding_max(p.midi))
            }
            AutomationTarget::CC { controller } => Some(
                param_info(ParamKind::Cc, u16::from(*controller))
                    .map_or(127.0, |i| f32::from(i.value_max)),
            ),
            AutomationTarget::PitchBend => Some(16383.0),
            AutomationTarget::Rpn { parameter } => Some(
                param_info(ParamKind::Rpn, *parameter)
                    .filter(|i| i.value_max > 0)
                    .map_or(rpn_max(*parameter), |i| f32::from(i.value_max)),
            ),
            AutomationTarget::Nrpn { parameter } => Some(
                param_info(ParamKind::Nrpn, *parameter)
                    .filter(|i| i.value_max > 0)
                    .map_or(16383.0, |i| f32::from(i.value_max)),
            ),
            AutomationTarget::Tempo
            | AutomationTarget::MixerGain { .. }
            | AutomationTarget::MixerPan { .. }
            | AutomationTarget::MixerSend { .. }
            | AutomationTarget::InsertParam { .. } => None,
        }
    }

    /// 内置参数 → 自动化目标：统一为低层 MIDI 目标（CC / PitchBend / RPN）。
    ///
    /// 内置音源只吃 MIDI，不再生成 `ChannelInstrument` 设备参数；
    /// BUILTIN_SYNTH_PARAMS 与 CHANNEL_DSP_PARAMS 共用。
    pub fn from_builtin_param(p: &BuiltinParamInfo) -> Self {
        match p.midi {
            MidiBinding::Cc(cc) => AutomationTarget::CC { controller: cc },
            MidiBinding::PitchBend => AutomationTarget::PitchBend,
            MidiBinding::Rpn(n) => AutomationTarget::Rpn { parameter: n },
        }
    }

    /// Tempo 的显示/编辑上限（BPM 理论上限）。
    ///
    /// 统一参数模型里 Tempo 是唯一不归一化的量（`display_max() == None`），
    /// 但它仍需要一个可编辑上界（旧 `max_value()` 的语义）。
    pub const TEMPO_DISPLAY_MAX: f32 = 60_000_000.0;

    /// 值的显示上限：有 MIDI 绑定换算的返回原始上限（CC 127 / PB 16383），
    /// 无换算的按原值处理（Tempo 用理论上限，第三方插件参数用归一化 1.0）。
    pub fn display_max_or_bound(&self) -> f32 {
        match self.display_max() {
            Some(max) => max,
            None if matches!(self, AutomationTarget::Tempo) => Self::TEMPO_DISPLAY_MAX,
            None => 1.0,
        }
    }

    /// 默认值：归一化 0..1（Tempo 为 BPM 原值）。
    pub fn default_value(&self) -> f32 {
        match self {
            AutomationTarget::Param { device, id, .. } => {
                builtin_param(device, *id).map(|p| p.default).unwrap_or(0.0)
            }
            AutomationTarget::CC { .. } => param_info_from_target(self).map_or(0.0, |i| {
                if i.value_max > 0 {
                    f32::from(i.default_raw) / f32::from(i.value_max)
                } else {
                    0.0
                }
            }),
            AutomationTarget::PitchBend => 0.5,
            AutomationTarget::Rpn { .. } | AutomationTarget::Nrpn { .. } => {
                param_info_from_target(self).map_or(0.0, |i| {
                    if i.value_max > 0 {
                        f32::from(i.default_raw) / f32::from(i.value_max)
                    } else {
                        0.0
                    }
                })
            }
            AutomationTarget::Tempo => 120.0,
            AutomationTarget::MixerGain { .. } => 1.0,
            AutomationTarget::MixerPan { .. } => 0.5,
            AutomationTarget::MixerSend { .. } | AutomationTarget::InsertParam { .. } => 0.0,
        }
    }

    /// 是否有中心参考线（归一化 0.5 中心）。
    pub fn has_center_line(&self) -> bool {
        match self {
            AutomationTarget::Param { device, id, .. } => {
                builtin_param(device, *id).is_some_and(|p| p.center)
            }
            AutomationTarget::CC { .. }
            | AutomationTarget::Rpn { .. }
            | AutomationTarget::Nrpn { .. } => {
                param_info_from_target(self).is_some_and(|i| i.center_line)
            }
            AutomationTarget::PitchBend => true,
            AutomationTarget::MixerPan { .. } => true,
            _ => false,
        }
    }

    /// 新建事件默认形状：开关类 Step，其余直线 Curve。
    pub fn default_shape(&self) -> SegmentShape {
        match self {
            AutomationTarget::Param { device, id, .. } => {
                if builtin_param(device, *id).is_some_and(|p| p.step) {
                    SegmentShape::Step
                } else {
                    SegmentShape::linear_curve()
                }
            }
            AutomationTarget::CC { .. }
            | AutomationTarget::Rpn { .. }
            | AutomationTarget::Nrpn { .. } => {
                if param_info_from_target(self).is_some_and(|i| i.default_step) {
                    SegmentShape::Step
                } else {
                    SegmentShape::linear_curve()
                }
            }
            _ => SegmentShape::linear_curve(),
        }
    }

    /// 归一化值 → 显示值（UI 显示换算的唯一入口；`display_max` 为 `None`
    /// 时原样返回，如 Tempo 的 BPM、第三方插件参数的归一化值）。
    pub fn to_display_value(&self, value: f32) -> f32 {
        match self.display_max() {
            Some(max) => value * max,
            None => value,
        }
    }

    /// 显示值 → 归一化值（编辑写入换算的唯一入口，与
    /// [`AutomationTarget::to_display_value`] 互逆）。
    pub fn from_display_value(&self, display: f32) -> f32 {
        match self.display_max() {
            Some(max) if max > 0.0 => display / max,
            _ => display,
        }
    }

    /// 归一化值 → 显示文本（唯一格式化入口）。
    ///
    /// 有 MIDI 绑定换算的目标按原始整数显示（CC/PB/RPN），取整；
    /// Tempo（BPM）与第三方插件参数按小数显示。
    pub fn format_display_value(&self, value: f32) -> String {
        match self.display_max() {
            Some(_) => format!("{}", self.to_display_value(value).round()),
            None => format!("{value:.2}"),
        }
    }

    /// 值柱条（自动化表）的基线（归一化值域比例）：
    /// - `0.0`：底部起（一般参数，值越大越高）；
    /// - `0.5`：中部起（对称量：声像 / 弯音 / 调音类）。
    pub fn bar_baseline(&self) -> f32 {
        match self {
            AutomationTarget::PitchBend => 0.5,
            AutomationTarget::MixerPan { .. } => 0.5,
            AutomationTarget::MixerSend { .. } | AutomationTarget::InsertParam { .. } => 0.0,
            AutomationTarget::CC { controller: 10 } => 0.5,
            // 标准 RPN 0/1/2 = PB Sensitivity / Fine Tune / Coarse Tune（对称量）。
            AutomationTarget::Rpn { parameter } if *parameter <= 2 => 0.5,
            AutomationTarget::Param { id, .. }
                if matches!(
                    *id,
                    builtin_synth_param::PITCH_BEND
                        | builtin_synth_param::PB_SENSITIVITY
                        | builtin_synth_param::FINE_TUNE
                        | builtin_synth_param::COARSE_TUNE
                ) =>
            {
                0.5
            }
            _ => 0.0,
        }
    }
}

/// RPN 参数号的原始值上限：RPN 2（Coarse Tune）是 7-bit；RPN 0
/// （Pitch Bend Sensitivity，MSB 半音 + LSB 音分）与其余都是 14-bit。
fn rpn_max(parameter: u16) -> f32 {
    match parameter {
        2 => 127.0,
        _ => 16383.0,
    }
}

fn param_info_from_target(target: &AutomationTarget) -> Option<ParamInfo> {
    let (kind, number) = target.midi_param()?;
    param_info(kind, number)
}

/// 把语义化 RPN/NRPN 值拆成标准 MIDI CC 序列：
/// 选择器（RPN: 101/100；NRPN: 99/98）+ Data Entry（7-bit 用 CC6；
/// 14-bit 用 CC6(MSB) + CC38(LSB)）。
///
/// RPN/NRPN 参数号统一按 MIDI 14-bit 规则 `(MSB << 7) | LSB` 编码。
/// `full_lsb=false` 时 14-bit 且 LSB=0 可省略 CC38（导出选项兼容用）；
/// 播放/插件输出应传 `true`，确保 LSB 被明确清零而不是沿用设备上一次的值。
/// 返回（最多 4 条 `(controller, value)`，条数）。
pub fn rpn_cc_sequence(
    parameter: u16,
    value: f32,
    nrpn: bool,
    full_lsb: bool,
) -> ([(u8, u8); 4], usize) {
    let max = if nrpn { 16383.0 } else { rpn_max(parameter) };
    let raw = (value.clamp(0.0, 1.0) * max).round().clamp(0.0, max) as u16;
    let (sel_msb, sel_lsb) = if nrpn { (99u8, 98u8) } else { (101u8, 100u8) };
    let mut out = [(0u8, 0u8); 4];
    out[0] = (sel_msb, ((parameter >> 7) & 0x7F) as u8);
    out[1] = (sel_lsb, (parameter & 0x7F) as u8);
    if max <= 127.0 {
        out[2] = (6, raw as u8);
        (out, 3)
    } else {
        let msb = ((raw >> 7) & 0x7F) as u8;
        let lsb = (raw & 0x7F) as u8;
        out[2] = (6, msb);
        if full_lsb || lsb != 0 {
            out[3] = (38, lsb);
            (out, 4)
        } else {
            (out, 3)
        }
    }
}

/// v10 的 RPN/NRPN 参数号按 `(MSB << 8) | LSB` 存储；v11 改为标准 MIDI
/// 14-bit 编号 `(MSB << 7) | LSB`。
fn migrate_v10_midi_parameter(parameter: u16) -> u16 {
    ((parameter >> 8) << 7) | (parameter & 0x7F)
}

/// 迁移 `.yin` v10 的自动化目标与数值域到 v11：
/// - 内置 `ChannelInstrument` 参数统一收敛为原生 MIDI target（CC/PitchBend/Rpn）；
/// - 旧 `Rpn`/`Nrpn` 参数号由 `(MSB << 8) | LSB` 转为标准 14-bit
///   `(MSB << 7) | LSB`（RPN 0/1/2 的高位为 0，编号不变）；
/// - 旧 RPN0（PB Sensitivity）按 0..127 半音归一化，v11 改为 14-bit 原始
///   `(MSB=半音, LSB=音分)`，这里把旧值重新编码为 14-bit 归一化值；
/// - 原生 `Rpn { parameter: 0 }` 在 v10 也是半音域，一并转换。
pub fn migrate_v10_automation_target(
    target: &mut AutomationTarget,
    events: &mut [AutomationEvent],
) {
    match target {
        AutomationTarget::Rpn { parameter } | AutomationTarget::Nrpn { parameter } => {
            *parameter = migrate_v10_midi_parameter(*parameter);
        }
        _ => {}
    }
    let mut legacy_pbs = matches!(target, AutomationTarget::Rpn { parameter: 0 });
    if let AutomationTarget::Param { device, id, .. } = target {
        let Some(info) = builtin_param(device, *id) else {
            return;
        };
        legacy_pbs = *id == builtin_synth_param::PB_SENSITIVITY;
        *target = match info.midi {
            MidiBinding::Cc(controller) => AutomationTarget::CC { controller },
            MidiBinding::PitchBend => AutomationTarget::PitchBend,
            MidiBinding::Rpn(parameter) => AutomationTarget::Rpn {
                parameter: migrate_v10_midi_parameter(parameter),
            },
        };
    }
    if legacy_pbs {
        for ev in events.iter_mut() {
            let semis = (ev.value.clamp(0.0, 1.0) * 127.0).clamp(0.0, 127.0);
            let msb = semis.floor().min(127.0) as u16;
            let cents = ((semis - f32::from(msb)) * 100.0).round().clamp(0.0, 127.0) as u16;
            let raw = (msb << 7) | cents;
            ev.value = (raw as f32 / 16383.0).clamp(0.0, 1.0);
        }
    }
}

/// 标准 RPN 名称。未收录的返回空串（非标准编号的显示由统一参数表补编号）。
pub fn rpn_name(parameter: u16) -> &'static str {
    param_info(ParamKind::Rpn, parameter)
        .filter(|i| i.class == crate::param_table::ParamClass::Standard)
        .map_or("", |i| i.name_en)
}

/// GM2 NRPN 别名名称。未收录的返回空串。
pub fn nrpn_name(parameter: u16) -> &'static str {
    param_info(ParamKind::Nrpn, parameter)
        .filter(|i| i.class == crate::param_table::ParamClass::Standard)
        .map_or("", |i| i.name_en)
}

/// 标准 MIDI CC 名称（GM/GS 约定），来自统一参数表。未定义（保留/空白）的
/// 返回空串，显示时退化为纯 `CC nnn`。CC10 沿用应用内叫法 "Pan"。
pub fn cc_name(cc: u8) -> &'static str {
    param_info(ParamKind::Cc, u16::from(cc)).map_or("", |i| i.name_en)
}

/// A single automation event: a value at a point in time.
///
/// Channel and track are not stored here — they are implied by the
/// owning `AutomationLane` (which mirrors `TrackData`'s per-track design).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AutomationEvent {
    /// 全局唯一身份（0 = 未分配）。
    ///
    /// 不落盘（`serde(skip)`）：postcard 非自描述，新增序列化字段会破坏旧
    /// `.yin` 文件；加载后由 `YinModel::renumber_automation_ids` 统一发号，
    /// 与 note id 的"会话内身份（选择集/undo/音频匹配）"设计一致。
    #[serde(skip)]
    pub id: u32,
    pub tick: u32,
    /// 归一化值 0..1（统一参数模型）；Tempo 例外，存 bpm（如 120.0）。
    /// 原始整数语义（CC 0..127、PB 0..16383）在导入时归一化，导出/回放时
    /// 按 target 的 [`AutomationTarget::display_max`] 还原（无损往返）。
    pub value: f32,
    /// 描述"从本事件到下一事件"的插值形状。
    /// 默认 `Step`（保留 MIDI 原生语义），编辑器新建事件时由
    /// `AutomationTarget::default_shape()` 提供更合适的默认。
    #[serde(default)]
    pub shape: SegmentShape,
}

/// A sorted lane of automation events for one parameter on one track.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutomationLane {
    pub target: AutomationTarget,
    /// Track index (matches `TrackData` position in `YinModel.tracks`).
    pub track: u16,
    /// Events sorted by `tick`.
    pub events: Vec<AutomationEvent>,
}

/// 在线段上插入锚点的结果：新点值、左段新形状与新点右段形状。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineInsertion {
    pub prev_tick: u32,
    pub prev_shape: SegmentShape,
    pub value: f32,
    pub left_shape: SegmentShape,
    pub right_shape: SegmentShape,
}

impl AutomationLane {
    /// 计算在 `tick` 的线段上插点的结果。
    ///
    /// Step 保持左值；直线插值；Curve 使用 De Casteljau 分割并归一化左右两段，
    /// 保证插点前后整条曲线形状不变。`tick` 不在两事件之间返回 `None`。
    pub fn line_insertion(&self, tick: u32) -> Option<LineInsertion> {
        Self::line_insertion_in(&self.events, tick)
    }

    /// 与 [`Self::line_insertion`] 同规则，直接作用于有序事件切片（供只持有 slice 的路径复用）。
    pub fn line_insertion_in(events: &[AutomationEvent], tick: u32) -> Option<LineInsertion> {
        let idx = events.partition_point(|e| e.tick <= tick);
        if idx == 0 || idx >= events.len() {
            return None;
        }
        let left = &events[idx - 1];
        let right = &events[idx];
        if right.tick <= left.tick {
            return None;
        }
        let t = (tick - left.tick) as f32 / (right.tick - left.tick) as f32;
        let (left_shape, right_shape, f) = left.shape.split_at_x(t);
        Some(LineInsertion {
            prev_tick: left.tick,
            prev_shape: left.shape,
            value: left.value + f * (right.value - left.value),
            left_shape,
            right_shape,
        })
    }

    /// 按 `(track 内的) target` 定位 lane 下标。
    ///
    /// AM 面板/AR lane 的唯一寻址方式是 `(track, AutomationTarget)`；
    /// 保存的 `lane_index` 只是某一帧的缓存，lane 增删后会漂移。所有寻址
    /// 都应走这里，而不是沿用旧的索引。
    pub fn index_by_target(lanes: &[AutomationLane], target: &AutomationTarget) -> Option<usize> {
        lanes.iter().position(|l| l.target == *target)
    }

    /// Returns a slice of events whose `tick` falls in `[start_tick, end_tick)`.
    ///
    /// Uses binary search since `events` is sorted by tick.
    pub fn events_in_range(&self, start_tick: u32, end_tick: u32) -> &[AutomationEvent] {
        let lo = self.events.partition_point(|e| e.tick < start_tick);
        let hi = self.events.partition_point(|e| e.tick < end_tick);
        &self.events[lo..hi]
    }

    /// 按 tick 有序插入（**不覆盖**同 tick 既有事件；用于"新增锚点"语义，
    /// 覆盖会丢失 undo 所需的旧事件信息）。要覆盖请用 [`Self::upsert`]。
    pub fn insert_sorted(&mut self, evt: AutomationEvent) -> usize {
        let pos = self.events.partition_point(|e| e.tick < evt.tick);
        self.events.insert(pos, evt);
        pos
    }

    /// 按 tick 有序 upsert：同 tick 覆盖旧事件并返回它（无序插入会破坏二分前提）。
    ///
    /// 所有自动化写入路径的统一入口（lane 内 tick 唯一且有序是模型不变量）。
    pub fn upsert(&mut self, evt: AutomationEvent) -> Option<AutomationEvent> {
        let pos = self.events.partition_point(|e| e.tick < evt.tick);
        if self.events.get(pos).is_some_and(|e| e.tick == evt.tick) {
            Some(std::mem::replace(&mut self.events[pos], evt))
        } else {
            self.events.insert(pos, evt);
            None
        }
    }

    /// 移除 `tick` 处事件（返回被移除的）。
    pub fn remove_at(&mut self, tick: u32) -> Option<AutomationEvent> {
        let pos = self.events.partition_point(|e| e.tick < tick);
        if self.events.get(pos).is_some_and(|e| e.tick == tick) {
            Some(self.events.remove(pos))
        } else {
            None
        }
    }

    /// 把 `incoming` 合并进当前 lane，保持 tick 严格唯一与升序。
    ///
    /// 同 tick 冲突按音频 dispatch 的既有规则保留较大值；值相等时保留
    /// 原有事件（身份稳定）。AR 搬运/复制与其它批量写入共用，避免出现
    /// 同 tick 重复锚点导致后续按 tick 删除一次删多颗。
    pub fn merge_max_events(&mut self, incoming: &[AutomationEvent]) {
        if incoming.is_empty() {
            return;
        }
        let mut all = Vec::with_capacity(self.events.len() + incoming.len());
        all.append(&mut self.events);
        all.extend_from_slice(incoming);
        // 稳定排序：同 tick 时原有事件排在 incoming 前，平局保留旧身份。
        all.sort_by_key(|e| e.tick);
        let mut out: Vec<AutomationEvent> = Vec::with_capacity(all.len());
        for evt in all {
            match out.last_mut() {
                Some(last) if last.tick == evt.tick => {
                    if evt.value > last.value {
                        *last = evt;
                    }
                }
                _ => out.push(evt),
            }
        }
        self.events = out;
    }

    /// 整体替换事件列表并保持有序（undo 回放/批量搬运用）。返回旧列表。
    pub fn replace_all(&mut self, mut events: Vec<AutomationEvent>) -> Vec<AutomationEvent> {
        events.sort_by_key(|e| e.tick);
        std::mem::replace(&mut self.events, events)
    }

    /// 求 `target` 处生效的值（chase/预览/UI 共用，右连续语义）：
    /// - event tick <= target 的最后一条事件生效（tick == target 的事件已生效，
    ///   与播放 dispatch 在同一 tick 起点应用一致）；
    /// - Linear/Curve：target 落在段内时**实时插值**（真实值，与 flatten 的 density 无关）。
    ///
    /// 返回 `(value, tick)`；tick 用于与播放事件流一致的排序（曲线插值用 target）。
    pub fn value_at(&self, target: u32) -> Option<(f32, u32)> {
        let events = &self.events;
        let idx = events.partition_point(|e| e.tick <= target);
        if idx == 0 {
            return None; // target 及之前没有任何事件
        }
        let e = &events[idx - 1];
        if idx < events.len() {
            let next = &events[idx];
            if !matches!(e.shape, SegmentShape::Step) && next.tick > target {
                // 曲线段内：插值真实值（事件 tick 用 target，排序时位于本段生效点）
                let frac = (target - e.tick) as f32 / (next.tick - e.tick) as f32;
                let v = e.value + (next.value - e.value) * e.shape.interpolate(frac);
                return Some((v, target));
            }
        }
        // 同 tick 多事件的代表值与播放端 aggregate_max_reps 一致：
        // PitchBend 与 RPN1/2 取最后到达，其余（CC/RPN0 等）取 max。
        let group_start = events[..idx].partition_point(|x| x.tick < e.tick);
        let group = &events[group_start..idx];
        let last_wins = matches!(
            self.target,
            AutomationTarget::PitchBend | AutomationTarget::Rpn { parameter: 1 | 2 }
        );
        let value = if last_wins {
            group.last().map_or(e.value, |ev| ev.value)
        } else {
            group.iter().map(|ev| ev.value).fold(f32::MIN, f32::max)
        };
        Some((value, e.tick))
    }
}

/// 用户在 automation 面板上的编辑操作。
///
/// 由 automation 面板产生，由 `Document::apply_automation_edits` 应用。
///
/// `target` 字段在所有变体上都存在，让 `apply_automation_edits` 可以直接
/// 根据 target 分派到 `track.automation_lanes` 或 `conductor.tempo`，
/// 不依赖 `lane_idx` 来推断存储位置。
#[derive(Clone, Debug)]
pub enum AutomationEdit {
    /// 添加新事件。如果 lane 不存在会自动创建。
    Add {
        track_idx: u16,
        target: AutomationTarget,
        tick: u32,
        value: f32,
        shape: SegmentShape,
    },
    /// 移动已有事件。
    Move {
        track_idx: u16,
        lane_idx: usize,
        target: AutomationTarget,
        old_tick: u32,
        new_tick: u32,
        new_value: f32,
    },
    /// 批量移动同一 lane 上的多个事件（一次 undo 快照）。
    ///
    /// `moves = [(old_tick, new_tick, new_value)]`。
    /// 用于 Select 工具拖拽多个选中锚点：先移除所有 old_tick，
    /// 再按 new_tick 排序后插入，避免逐个 Move 导致链式覆盖
    /// （如 1→2, 2→3 时 1→2 会删掉原 2，2→3 找不到原 2）。
    MoveBatch {
        track_idx: u16,
        lane_idx: usize,
        target: AutomationTarget,
        moves: Vec<(u32, u32, f32)>,
    },
    /// 切换已有事件的 shape（双击）。
    CycleShape {
        track_idx: u16,
        lane_idx: usize,
        target: AutomationTarget,
        tick: u32,
    },
    /// 直接设置已有事件的 shape（用于控制点拖拽）。
    SetShape {
        track_idx: u16,
        lane_idx: usize,
        target: AutomationTarget,
        tick: u32,
        shape: SegmentShape,
    },
    /// 删除已有事件。
    Delete {
        track_idx: u16,
        lane_idx: usize,
        target: AutomationTarget,
        tick: u32,
    },

    // ── 任意 MixerNode automation（LC / Master）──
    NodeAdd {
        node: crate::ChannelId,
        target: AutomationTarget,
        tick: u32,
        value: f32,
        shape: SegmentShape,
    },
    NodeMove {
        node: crate::ChannelId,
        lane_idx: usize,
        target: AutomationTarget,
        old_tick: u32,
        new_tick: u32,
        new_value: f32,
    },
    NodeMoveBatch {
        node: crate::ChannelId,
        lane_idx: usize,
        target: AutomationTarget,
        moves: Vec<(u32, u32, f32)>,
    },
    NodeCycleShape {
        node: crate::ChannelId,
        lane_idx: usize,
        target: AutomationTarget,
        tick: u32,
    },
    NodeSetShape {
        node: crate::ChannelId,
        lane_idx: usize,
        target: AutomationTarget,
        tick: u32,
        shape: SegmentShape,
    },
    NodeDelete {
        node: crate::ChannelId,
        lane_idx: usize,
        target: AutomationTarget,
        tick: u32,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_lane(target: AutomationTarget, ticks: &[u32]) -> AutomationLane {
        AutomationLane {
            target,
            track: 0,
            events: ticks
                .iter()
                .map(|&t| AutomationEvent {
                    id: 0,
                    tick: t,
                    value: 64.0,
                    shape: SegmentShape::Step,
                })
                .collect(),
        }
    }

    /// 自动化表基线：对称量（弯音/声像/调音 RPN 与内置 PB/调音参数）
    /// 中部起；其余（CC、Tempo 等）底部起。
    #[test]
    fn bar_baseline_by_target() {
        assert_eq!(AutomationTarget::PitchBend.bar_baseline(), 0.5);
        assert_eq!(AutomationTarget::CC { controller: 10 }.bar_baseline(), 0.5);
        assert_eq!(AutomationTarget::CC { controller: 7 }.bar_baseline(), 0.0);
        assert_eq!(AutomationTarget::Rpn { parameter: 1 }.bar_baseline(), 0.5);
        assert_eq!(AutomationTarget::Rpn { parameter: 3 }.bar_baseline(), 0.0);
        assert_eq!(AutomationTarget::Tempo.bar_baseline(), 0.0);
        let pb = AutomationTarget::Param {
            device: ParamDevice::ChannelInstrument { channel: 0 },
            id: builtin_synth_param::PITCH_BEND,
            name: String::new(),
        };
        assert_eq!(pb.bar_baseline(), 0.5);
    }

    #[test]
    fn test_events_in_range() {
        let lane = make_lane(
            AutomationTarget::CC { controller: 7 },
            &[100, 200, 300, 400, 500],
        );
        let slice = lane.events_in_range(150, 450);
        assert_eq!(slice.len(), 3);
        assert_eq!(slice[0].tick, 200);
        assert_eq!(slice[2].tick, 400);
    }

    #[test]
    fn test_events_in_range_empty() {
        let lane = make_lane(AutomationTarget::CC { controller: 7 }, &[100, 200]);
        assert!(lane.events_in_range(300, 400).is_empty());
    }

    /// 内置参数表一致性：id 与 MIDI 绑定在表内唯一、默认值在 0..1。
    #[test]
    fn test_builtin_param_tables_are_consistent() {
        for table in [BUILTIN_SYNTH_PARAMS, CHANNEL_DSP_PARAMS] {
            let mut ids: Vec<u32> = table.iter().map(|p| p.id).collect();
            ids.sort_unstable();
            let total = ids.len();
            ids.dedup();
            assert_eq!(ids.len(), total, "参数 id 必须唯一");

            let mut binds: Vec<String> = table.iter().map(|p| format!("{:?}", p.midi)).collect();
            binds.sort();
            let total = binds.len();
            binds.dedup();
            assert_eq!(binds.len(), total, "MIDI 绑定必须唯一");

            for p in table {
                assert!(
                    (0.0..=1.0).contains(&p.default),
                    "{} 默认值必须在 0..1",
                    p.name
                );
            }
        }
    }

    /// 导入映射：MIDI 绑定 → 内置参数 id（含不命中的否定断言）。
    #[test]
    fn test_midi_reverse_lookup() {
        assert_eq!(
            builtin_synth_param_id_for_midi(MidiBinding::Cc(64)),
            Some(builtin_synth_param::SUSTAIN)
        );
        assert_eq!(
            builtin_synth_param_id_for_midi(MidiBinding::PitchBend),
            Some(builtin_synth_param::PITCH_BEND)
        );
        assert_eq!(
            builtin_synth_param_id_for_midi(MidiBinding::Rpn(0)),
            Some(builtin_synth_param::PB_SENSITIVITY)
        );
        assert_eq!(builtin_synth_param_id_for_midi(MidiBinding::Cc(7)), None);
    }

    fn param(device: &ParamDevice, id: u32) -> AutomationTarget {
        AutomationTarget::Param {
            device: device.clone(),
            id,
            name: String::new(),
        }
    }

    /// 设备参数：内置查表（显示名/上限/默认/中心/形状），第三方走缓存名。
    #[test]
    fn test_param_target_methods() {
        let xs = ParamDevice::ChannelInstrument { channel: 0 };
        let sus = param(&xs, builtin_synth_param::SUSTAIN);
        assert_eq!(sus.default_shape(), SegmentShape::Step);
        assert_eq!(sus.display_max(), Some(127.0));
        assert!(!sus.has_center_line());

        let pb = param(&xs, builtin_synth_param::PITCH_BEND);
        assert_eq!(pb.display_max(), Some(16383.0));
        assert!(pb.has_center_line());

        // 第三方插件参数：无内置表 → 归一化显示（无换算上限），名字用缓存。
        let plug = AutomationTarget::Param {
            device: ParamDevice::PluginInstrument { channel: 2, uid: 1 },
            id: 42,
            name: "Cutoff".into(),
        };
        assert_eq!(plug.display_max(), None);
        assert_eq!(plug.default_value(), 0.0);
        assert!(!plug.has_center_line());
    }

    /// 低层变体：CC/RPN/NRPN 的显示与换算上限；Tempo 原值。
    #[test]
    fn test_low_level_targets() {
        let cc7 = AutomationTarget::CC { controller: 7 };
        assert_eq!(cc7.display_max(), Some(127.0));
        assert_eq!(cc7.default_value(), 0.0);
        assert!(!cc7.has_center_line());
        assert_eq!(
            AutomationTarget::CC { controller: 64 }.default_shape(),
            SegmentShape::Step
        );
        assert_eq!(
            AutomationTarget::CC { controller: 7 }.default_shape(),
            SegmentShape::linear_curve()
        );

        assert_eq!(
            AutomationTarget::Rpn { parameter: 5 }.display_max(),
            Some(16383.0)
        );
        assert_eq!(
            AutomationTarget::Rpn { parameter: 0 }.display_max(),
            Some(16383.0)
        );
        assert_eq!(
            AutomationTarget::Nrpn { parameter: 1 }.display_max(),
            Some(16383.0)
        );
        assert_eq!(AutomationTarget::Tempo.display_max(), None);
        assert_eq!(AutomationTarget::Tempo.default_value(), 120.0);
        assert_eq!(
            AutomationTarget::Tempo.default_shape(),
            SegmentShape::linear_curve()
        );
    }

    #[test]
    fn test_segment_shape_interpolate_endpoints() {
        // Step 在区间内始终返回 0（值仍为 v1，由调用方处理）
        assert_eq!(SegmentShape::Step.interpolate(0.0), 0.0);
        assert_eq!(SegmentShape::Step.interpolate(0.5), 0.0);
        assert_eq!(SegmentShape::Step.interpolate(1.0), 0.0);

        // 直线 Curve（偏移量全 0）端点和中点
        let lin = SegmentShape::linear_curve();
        assert_eq!(lin.interpolate(0.0), 0.0);
        assert_eq!(lin.interpolate(1.0), 1.0);
        assert!((lin.interpolate(0.5) - 0.5).abs() < 1e-6);

        // 贝塞尔端点：无论控制点位置，端点始终为 0 和 1
        // 偏移量 (x1,y1,x2,y2)：P1=(x1*4,y1*4), P2=(1+x2*4, 1+y2*4)
        assert_eq!(
            SegmentShape::Curve {
                x1: 0.1,
                y1: 0.2,
                x2: -0.1,
                y2: -0.2
            }
            .interpolate(0.0),
            0.0
        );
        assert_eq!(
            SegmentShape::Curve {
                x1: 0.1,
                y1: 0.2,
                x2: -0.1,
                y2: -0.2
            }
            .interpolate(1.0),
            1.0
        );
        assert_eq!(
            SegmentShape::Curve {
                x1: 0.25,
                y1: -0.5,
                x2: -0.25,
                y2: 0.5
            }
            .interpolate(0.0),
            0.0
        );
        assert_eq!(
            SegmentShape::Curve {
                x1: 0.25,
                y1: -0.5,
                x2: -0.25,
                y2: 0.5
            }
            .interpolate(1.0),
            1.0
        );
    }

    #[test]
    fn test_segment_shape_bezier_midpoint() {
        // 直线（偏移量全 0）：B_y(0.5) = 0.5
        assert!((SegmentShape::linear_curve().interpolate(0.5) - 0.5).abs() < 1e-6);

        // ease-in-out 近似 CSS cubic-bezier(0.42, 0, 0.58, 1)
        // → 偏移量 (x1=0.42/4, y1=0, x2=(0.58-1)/4, y2=(1-1)/4) = (0.105, 0, -0.105, 0)
        // B_y(0.5) 接近 0.5
        let ease_io = SegmentShape::Curve {
            x1: 0.105,
            y1: 0.0,
            x2: -0.105,
            y2: 0.0,
        };
        let v = ease_io.interpolate(0.5);
        assert!(
            (v - 0.5).abs() < 0.02,
            "ease-in-out mid expected ~0.5, got {v}"
        );

        // 控制点全部偏到 v_end（实际 y1=y2=1）：
        // P1.y = y1*4 = 1 → y1 = 0.25；P2.y = 1 + y2*4 = 1 → y2 = 0
        // B_y(0.5) = 0.375*1 + 0.375*1 + 0.125 = 0.875
        let v_end = SegmentShape::Curve {
            x1: 0.075,
            y1: 0.25,
            x2: -0.075,
            y2: 0.0,
        }
        .interpolate(0.5);
        assert!((v_end - 0.875).abs() < 1e-6, "expected 0.875, got {v_end}");

        // 控制点全部偏到 v_start（实际 y1=y2=0）：
        // P1.y = y1*4 = 0 → y1 = 0；P2.y = 1 + y2*4 = 0 → y2 = -0.25
        // B_y(0.5) = 0.125
        let v_start = SegmentShape::Curve {
            x1: 0.075,
            y1: 0.0,
            x2: -0.075,
            y2: -0.25,
        }
        .interpolate(0.5);
        assert!(
            (v_start - 0.125).abs() < 1e-6,
            "expected 0.125, got {v_start}"
        );
    }

    #[test]
    fn test_segment_shape_is_linear() {
        assert!(SegmentShape::linear_curve().is_linear());
        assert!(
            !SegmentShape::Curve {
                x1: 0.0,
                y1: 0.1,
                x2: 0.0,
                y2: 0.0
            }
            .is_linear()
        );
        assert!(
            !SegmentShape::Curve {
                x1: 0.1,
                y1: 0.0,
                x2: 0.0,
                y2: 0.0
            }
            .is_linear()
        );
        assert!(
            !SegmentShape::Curve {
                x1: 0.0,
                y1: 0.0,
                x2: 0.1,
                y2: 0.0
            }
            .is_linear()
        );
        assert!(!SegmentShape::Step.is_linear());
    }
}

#[cfg(test)]
mod easing_presets_tests {
    use super::*;

    fn css_of(shape: SegmentShape) -> (f32, f32, f32, f32) {
        match shape {
            SegmentShape::Curve { x1, y1, x2, y2 } => (
                x1 * SegmentShape::SCALE,
                y1 * SegmentShape::SCALE,
                1.0 + x2 * SegmentShape::SCALE,
                1.0 + y2 * SegmentShape::SCALE,
            ),
            SegmentShape::Step => panic!("预设不应是 Step"),
        }
    }

    fn assert_close(got: f32, want: f32) {
        assert!((got - want).abs() < 1e-5, "期望 {want}，实际 {got}");
    }

    /// 每个预设都能精确还原成书写时的 CSS 控制点。
    #[test]
    fn presets_roundtrip_css_control_points() {
        let expected = [
            (0.12, 0.0, 0.39, 0.0),
            (0.61, 1.0, 0.88, 1.0),
            (0.37, 0.0, 0.63, 1.0),
            (0.11, 0.0, 0.5, 0.0),
            (0.5, 1.0, 0.89, 1.0),
            (0.45, 0.0, 0.55, 1.0),
            (0.32, 0.0, 0.67, 0.0),
            (0.33, 1.0, 0.68, 1.0),
            (0.65, 0.0, 0.35, 1.0),
            (0.5, 0.0, 0.75, 0.0),
            (0.25, 1.0, 0.5, 1.0),
            (0.76, 0.0, 0.24, 1.0),
            (0.64, 0.0, 0.78, 0.0),
            (0.22, 1.0, 0.36, 1.0),
            (0.83, 0.0, 0.17, 1.0),
            (0.7, 0.0, 0.84, 0.0),
            (0.16, 1.0, 0.3, 1.0),
            (0.87, 0.0, 0.13, 1.0),
            (0.55, 0.0, 1.0, 0.45),
            (0.0, 0.55, 0.45, 1.0),
            (0.85, 0.0, 0.15, 1.0),
            (0.36, 0.0, 0.66, -0.56),
            (0.34, 1.56, 0.64, 1.0),
            (0.68, -0.6, 0.32, 1.6),
        ];
        assert_eq!(EASING_PRESETS.len(), expected.len());
        for (preset, want) in EASING_PRESETS.iter().zip(expected) {
            let got = css_of(preset.curve);
            assert_close(got.0, want.0);
            assert_close(got.1, want.1);
            assert_close(got.2, want.2);
            assert_close(got.3, want.3);
        }
    }

    /// 8 族 × 3 方向，不重不漏。
    #[test]
    fn presets_cover_all_families_and_directions() {
        let families = [
            EasingFamily::Sine,
            EasingFamily::Quad,
            EasingFamily::Cubic,
            EasingFamily::Quart,
            EasingFamily::Quint,
            EasingFamily::Expo,
            EasingFamily::Circ,
            EasingFamily::Back,
        ];
        let directions = [
            EasingDirection::In,
            EasingDirection::Out,
            EasingDirection::InOut,
        ];
        for family in families {
            for direction in directions {
                assert!(
                    EASING_PRESETS
                        .iter()
                        .any(|p| p.family == family && p.direction == direction),
                    "{family:?} {direction:?} 缺失"
                );
            }
        }
    }

    /// 存储分量必须落在 SegmentShape 的合法范围，否则 UI 手柄拖拽会越界。
    #[test]
    fn presets_fit_storage_range() {
        for preset in EASING_PRESETS {
            let SegmentShape::Curve { x1, y1, x2, y2 } = preset.curve else {
                panic!("预设不应是 Step");
            };
            for v in [x1, y1, x2, y2] {
                assert!(
                    (-0.5..=0.5).contains(&v),
                    "{:?} 分量 {v} 超出 [-0.5, 0.5]",
                    preset.name()
                );
            }
        }
    }

    /// UI 编号 0/1/2.. 与形状一一往返；手动曲线没有编号。
    #[test]
    fn ui_index_roundtrips_presets() {
        assert_eq!(SegmentShape::Step.ui_index(), Some(0));
        assert_eq!(SegmentShape::linear_curve().ui_index(), Some(1));
        for (i, preset) in EASING_PRESETS.iter().enumerate() {
            assert_eq!(preset.curve.ui_index(), Some(i + 2));
            assert_eq!(SegmentShape::from_ui_index(i + 2), Some(preset.curve));
        }
        let custom = SegmentShape::Curve {
            x1: 0.123,
            y1: 0.0,
            x2: 0.0,
            y2: 0.0,
        };
        assert_eq!(custom.ui_index(), None);
        assert_eq!(SegmentShape::from_ui_index(99), None);
    }

    #[test]
    fn mixer_targets_have_expected_defaults() {
        // LC 身份已是独立 u16，owner 需经 MixerParams 解析，不再从 target 反推；
        // 这里只验证与 owner 无关的默认值/中心线。
        let midi = AutomationTarget::MixerGain {
            channel: crate::ChannelId::Lc(crate::LogicalChannelId(3)),
        };
        assert_eq!(midi.default_value(), 1.0);

        let pan = AutomationTarget::MixerPan {
            channel: crate::ChannelId::Master,
        };
        assert_eq!(pan.default_value(), 0.5);
        assert!(pan.has_center_line());
    }

    /// v10→v11 迁移：内置 Param 收敛为原生 MIDI target，旧 RPN0 半音域
    /// 重新编码为 14-bit（MSB 半音 + LSB 音分）。
    #[test]
    fn migrate_v10_automation_targets_and_pbs_values() {
        let mut events = vec![AutomationEvent {
            id: 0,
            tick: 0,
            value: 5.5 / 127.0,
            shape: SegmentShape::Step,
        }];
        let mut target = AutomationTarget::Param {
            device: ParamDevice::ChannelInstrument { channel: 3 },
            id: builtin_synth_param::PB_SENSITIVITY,
            name: String::new(),
        };
        migrate_v10_automation_target(&mut target, &mut events);
        assert_eq!(target, AutomationTarget::Rpn { parameter: 0 });
        assert!((events[0].value * 16383.0 - ((5u16 << 7) | 50) as f32).abs() < 1.0);

        let mut pb_events = vec![AutomationEvent {
            id: 0,
            tick: 0,
            value: 8192.0 / 16383.0,
            shape: SegmentShape::Step,
        }];
        let mut pb_target = AutomationTarget::Param {
            device: ParamDevice::ChannelInstrument { channel: 0 },
            id: builtin_synth_param::PITCH_BEND,
            name: String::new(),
        };
        migrate_v10_automation_target(&mut pb_target, &mut pb_events);
        assert_eq!(pb_target, AutomationTarget::PitchBend);
        assert!((pb_events[0].value - 8192.0 / 16383.0).abs() < 1e-7);

        // v10 参数号 (MSB<<8)|LSB → 标准 (MSB<<7)|LSB；RPN 0/1/2 不变。
        let mut nrpn_events = vec![];
        let mut nrpn = AutomationTarget::Nrpn { parameter: 0x0108 };
        migrate_v10_automation_target(&mut nrpn, &mut nrpn_events);
        assert_eq!(nrpn, AutomationTarget::Nrpn { parameter: 0x0088 });
        let mut rpn = AutomationTarget::Rpn { parameter: 0x0123 };
        migrate_v10_automation_target(&mut rpn, &mut nrpn_events);
        assert_eq!(rpn, AutomationTarget::Rpn { parameter: 0x00A3 });
    }

    /// 曲线两端必须精确落在 0 / 1，否则相邻段会跳变。
    #[test]
    fn presets_hit_segment_endpoints() {
        for preset in EASING_PRESETS {
            assert_close(preset.curve.interpolate(0.0), 0.0);
            assert_close(preset.curve.interpolate(1.0), 1.0);
        }
    }
    #[test]
    fn midi_native_classification() {
        assert!(AutomationTarget::CC { controller: 7 }.is_midi_native());
        assert!(AutomationTarget::PitchBend.is_midi_native());
        assert!(AutomationTarget::Rpn { parameter: 0 }.is_midi_native());
        assert!(AutomationTarget::Nrpn { parameter: 0 }.is_midi_native());
        assert!(AutomationTarget::Tempo.is_midi_native());
        assert!(
            !AutomationTarget::Param {
                device: ParamDevice::ChannelInstrument { channel: 0 },
                id: 0,
                name: String::new(),
            }
            .is_midi_native()
        );
        assert!(
            !AutomationTarget::MixerGain {
                channel: crate::ChannelId::Master
            }
            .is_midi_native()
        );
    }

    /// RPN/NRPN 统一拆 CC：参数号按 14-bit `(MSB<<7)|LSB`，14-bit 值
    /// 按需带 CC38；RPN2 仍是 7-bit 只发 CC6。
    #[test]
    fn rpn_cc_sequence_matches_midi_layout() {
        // RPN1 14-bit 0.75 -> raw 12287 = msb 95 lsb 127
        let (buf, n) = rpn_cc_sequence(1, 0.75, false, true);
        assert_eq!(&buf[..n], &[(101, 0), (100, 1), (6, 95), (38, 127)][..]);
        // 14-bit LSB=0：full_lsb=true 明确发送 CC38=0
        let (buf, n) = rpn_cc_sequence(0, 0.5, false, true);
        assert_eq!(&buf[..n], &[(101, 0), (100, 0), (6, 64), (38, 0)][..]);
        let (buf, n) = rpn_cc_sequence(0, 0.5, false, false);
        assert_eq!(&buf[..n], &[(101, 0), (100, 0), (6, 64)][..]);
        // RPN2 7-bit：64 -> 只发选择器 + CC6
        let (buf, n) = rpn_cc_sequence(2, 64.0 / 127.0, false, true);
        assert_eq!(&buf[..n], &[(101, 0), (100, 2), (6, 64)][..]);
        // NRPN 参数号 0x0120 标准 14-bit：msb=0x02 lsb=0x20
        let (buf, n) = rpn_cc_sequence(0x0120, 0.25, true, true);
        assert_eq!(&buf[..n], &[(99, 0x02), (98, 0x20), (6, 32), (38, 0)][..]);
    }

    /// De Casteljau 曲线分点后左右两段在任意横坐标上保持原曲线值。
    #[test]
    fn split_curve_preserves_shape_on_both_sides() {
        let curve = SegmentShape::from_css_bezier(0.42, 0.0, 0.58, 1.0);
        let (left, right, f) = curve.split_at_x(0.3);
        assert!((f - curve.interpolate(0.3)).abs() < 1e-4);
        let (v0, v1) = (0.2f32, 0.8f32);
        let vm = v0 + f * (v1 - v0);
        for s in [0.02f32, 0.1, 0.2, 0.28] {
            let orig = v0 + curve.interpolate(s) * (v1 - v0);
            let got = v0 + left.interpolate(s / 0.3) * (vm - v0);
            assert!((orig - got).abs() < 2e-3, "left s={s}: {orig} vs {got}");
        }
        for s in [0.32f32, 0.5, 0.8, 0.98] {
            let orig = v0 + curve.interpolate(s) * (v1 - v0);
            let got = vm + right.interpolate((s - 0.3) / 0.7) * (v1 - vm);
            assert!((orig - got).abs() < 2e-3, "right s={s}: {orig} vs {got}");
        }
        // Step 保持左值；直线拆分仍是直线
        let (l, r, f) = SegmentShape::Step.split_at_x(0.4);
        assert_eq!((l, r, f), (SegmentShape::Step, SegmentShape::Step, 0.0));
        let (l, r, f) = SegmentShape::linear_curve().split_at_x(0.4);
        assert!(l.is_linear() && r.is_linear());
        assert!((f - 0.4).abs() < 1e-6);
    }

    #[test]
    fn display_max_or_bound_reuses_binding_limits_and_tempo_cap() {
        assert_eq!(
            AutomationTarget::CC { controller: 7 }.display_max_or_bound(),
            127.0
        );
        assert_eq!(AutomationTarget::PitchBend.display_max_or_bound(), 16383.0);
        assert_eq!(
            AutomationTarget::Tempo.display_max_or_bound(),
            AutomationTarget::TEMPO_DISPLAY_MAX
        );
        let plugin = AutomationTarget::Param {
            device: ParamDevice::PluginInstrument { channel: 0, uid: 1 },
            id: 42,
            name: "cutoff".into(),
        };
        assert_eq!(plugin.display_max_or_bound(), 1.0);
    }

    #[test]
    fn from_builtin_param_maps_to_midi_targets() {
        fn find(table: &[BuiltinParamInfo], id: u32) -> &BuiltinParamInfo {
            table.iter().find(|p| p.id == id).expect("参数表应含该 id")
        }
        assert_eq!(
            AutomationTarget::from_builtin_param(find(
                BUILTIN_SYNTH_PARAMS,
                builtin_synth_param::SUSTAIN
            )),
            AutomationTarget::CC { controller: 64 }
        );
        assert_eq!(
            AutomationTarget::from_builtin_param(find(
                BUILTIN_SYNTH_PARAMS,
                builtin_synth_param::PITCH_BEND
            )),
            AutomationTarget::PitchBend
        );
        assert_eq!(
            AutomationTarget::from_builtin_param(find(
                CHANNEL_DSP_PARAMS,
                channel_dsp_param::VOLUME
            )),
            AutomationTarget::CC { controller: 7 }
        );
    }

    #[test]
    fn format_display_value_formats_midi_integers_and_decimal_bpm() {
        assert_eq!(
            AutomationTarget::CC { controller: 7 }.format_display_value(0.5),
            "64"
        );
        assert_eq!(
            AutomationTarget::Tempo.format_display_value(120.5),
            "120.50"
        );
        let plugin = AutomationTarget::Param {
            device: ParamDevice::PluginInstrument { channel: 0, uid: 1 },
            id: 42,
            name: "cutoff".into(),
        };
        assert_eq!(plugin.format_display_value(0.25), "0.25");
    }
}

#[cfg(test)]
mod value_at_same_tick_tests {
    use super::*;

    fn lane(target: AutomationTarget, vals: &[(u32, f32)]) -> AutomationLane {
        AutomationLane {
            target,
            track: 0,
            events: vals
                .iter()
                .map(|&(tick, value)| AutomationEvent {
                    id: 0,
                    tick,
                    value,
                    shape: SegmentShape::Step,
                })
                .collect(),
        }
    }

    #[test]
    fn same_tick_cc_value_at_uses_max_like_live_aggregate() {
        let l = lane(
            AutomationTarget::CC { controller: 11 },
            &[(480, 62.0 / 127.0), (480, 0.0)],
        );
        // 实时 aggregate_max_reps 对 CC 取 max=62：播放与 chase 都必须看到 62/127。
        assert!((l.value_at(480).unwrap().0 - 62.0 / 127.0).abs() < 1e-6);
        assert!((l.value_at(600).unwrap().0 - 62.0 / 127.0).abs() < 1e-6);
    }

    #[test]
    fn same_tick_pitch_bend_value_at_keeps_last_write() {
        let l = lane(AutomationTarget::PitchBend, &[(480, 0.8), (480, 0.2)]);
        assert!((l.value_at(480).unwrap().0 - 0.2).abs() < 1e-6);
    }
}
