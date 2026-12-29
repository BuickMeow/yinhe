/// Uniforms passed to the vertex / fragment shader.
#[repr(C, align(16))]
#[derive(Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Uniforms {
    pub width: f32,
    pub height: f32,
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub pixels_per_tick: f32,
    pub key_height: f32,
    pub keyboard_width: f32,
    pub mode: u32, // 0=pixel, 1=PR notes(tick→pixel+rounding), 2=AR notes(tick→pixel)
    pub min_border_width: f32,
    pub track_count: u32,    // number of valid tracks in track_colors
    pub sel_rect_count: u32, // number of valid selection rects
    pub note_outline: u32,   // 0=no outline (saves fill rate), 1=on
    pub lane_height: f32,    // AR: per-track lane height (PR unused, set to 0)
    /// Automation panel: vertical zoom factor (1.0 = full range visible).
    pub value_zoom: f32,
    /// Automation panel: vertical scroll offset in value space.
    pub value_scroll: f32,
    /// PR 视图方向：0=横向（时间轴=X，音高=Y），1=纵向瀑布流（时间轴=Y，音高=X）。
    /// 仅 PR 音符（mode==1）使用；AR / AM / pixel 模式应保持 0。
    pub orientation: u32,

    // ── 选区属性筛选（SelectionFilter，shader 端精确判定选中高亮）──
    // 范围编码：key/track/velocity = lo | hi<<8(16)；gate 用两个 u32。
    // 未设置的边界由 `filter_flags` 对应位为 0 表示（shader 不读取该范围）。
    pub filter_key: u32,
    pub filter_track: u32,
    pub filter_velocity: u32,
    pub filter_gate_lo: u32,
    pub filter_gate_hi: u32,
    /// bit0=key, bit1=track, bit2=velocity, bit3=gate, bit4=invert。
    pub filter_flags: u32,

    /// 排除表掩码（容量-1；0 = 禁用查表）。排除表见 `SelectionUniform` 注释。
    pub exclude_mask: u32,

    /// 当前主题是否暗基底（1=暗色）。PR 音符力度淡化方向与选中高对比方向
    /// 据此翻转：暗色向黑淡化/选中偏白，亮色向白淡化/选中偏黑。
    pub dark_theme: u32,

    // ── ghost 预览动画（只对带 GHOST_BIT 的实例生效）──
    /// ghost 层整体像素偏移：选区跳跃时从旧位置缓动到量化目标。
    pub ghost_dx: f32,
    pub ghost_dy: f32,
    /// 纵向键数：PR = 键总数（88/128/256）；AR = lane 音域（128/256，
    /// 含扩展音域音符时 256）。PR 还使用 `key_offset`（88 键从 A0=21 开始）。
    pub key_count: u32,
    pub key_offset: u32,

    // ── PR 音高布局（PitchLayout 查表，不再在 shader 里计算折叠公式）──
    /// 当前布局的行数（每行等高 1 单位）。
    pub row_count: u32,
    /// 布局身份哈希（渲染/剔除缓存失效用）。
    pub layout_hash: u32,
    /// PR 音名标签开关：0=关闭（默认/摘要档/纵向/移动端），1=原始层显示。
    pub note_label_enabled: u32,
    /// 时间轴相对坐标的整数视口原点 tick（GPU 只接收相对 tick，避免 f32 丢精度）。
    pub tick_origin: u32,
    /// 世界坐标自动化曲线的快照窗口起点 tick；实例 x 存相对该原点的 tick。
    pub automation_tick_origin: u32,
    /// 最终合成路径的绘制视口物理像素原点（egui callback 的 viewport 偏移）。
    /// 底图离屏渲染保持 0；片元由窗口物理坐标重建局部坐标时先扣除该原点。
    pub viewport_origin_x: f32,
    pub viewport_origin_y: f32,
    pub reserved: u32,
    /// PR 力度显示方式：0=底部向上填充，1=从左向右填充，2=深浅颜色。
    /// 编码见 `yinhe_editor_core::audio_settings::VelocityFillMode::shader_code`。
    pub velocity_fill_mode: u32,
    /// 保持 uniform 结构 16 字节对齐（WGSL 同名字段）。
    /// AM 力度圆点半径（屏幕物理像素；桌面 4，移动端 6）。
    pub velocity_marker_radius: f32,
    /// AM gate 横线宽度（屏幕物理像素）。
    pub velocity_line_width: f32,
    /// PR 力度未填充背景亮度系数（0..=1，1 = 与音符本色一致）。
    pub unfilled_factor: f32,
    /// 逻辑像素 / 渲染目标物理像素（供片元由窗口像素坐标精确重建局部坐标）。
    pub viewport_scale_x: f32,
    pub viewport_scale_y: f32,
    /// 横向条带额外 cull 裁剪区间（逻辑像素，min < max 时启用）。
    pub cull_clip_min_x: f32,
    pub cull_clip_max_x: f32,
    /// 256 键 → 行号表（每 vec4 打包 4 个键；隐藏键 = `HIDDEN_ROW`）。
    pub row_map: [[u32; 4]; 64],
}

impl Default for Uniforms {
    fn default() -> Self {
        let mut u: Self = bytemuck::Zeroable::zeroed();
        // 测试与旧调用默认 PR 使用标准 128 键（行表 = 键号恒等映射）。
        u.key_count = 128;
        u.row_count = 128;
        for key in 0..256u16 {
            let row = if key < 128 {
                u32::from(key)
            } else {
                HIDDEN_LAYOUT_ROW
            };
            u.row_map[(key >> 2) as usize][(key & 3) as usize] = row;
        }
        // 桌面默认：基础半径 3pt（选中 3.75pt），移动端由调用方覆盖为 6pt。
        u.velocity_marker_radius = 3.0;
        u.velocity_line_width = 1.0;
        u.unfilled_factor = 0.75;
        // 自动化值域默认满量程（AR / 测试的默认 uniforms 可直接用于世界坐标曲线）。
        u.value_zoom = 1.0;
        u
    }
}

/// `row_map` 中的隐藏键哨兵（没有可见行）。
pub const HIDDEN_LAYOUT_ROW: u32 = u32::MAX;

impl Uniforms {
    /// PR 键 `key` 对应的等比行号；隐藏键返回 [`HIDDEN_LAYOUT_ROW`]。
    #[inline]
    pub fn key_row(&self, key: u8) -> u32 {
        self.row_map[(key >> 2) as usize][(key & 3) as usize]
    }

    /// 该键在当前 PR 布局中是否可见。非 PR 模式（mode != 1）不做隐藏判断。
    #[inline]
    pub fn pr_key_hidden(&self, key: u8) -> bool {
        self.mode == 1 && self.key_row(key) == HIDDEN_LAYOUT_ROW
    }

    /// 写入一份 PR 音高布局的行表并返回几何身份哈希（仅几何变化才失效剔除/缓存）。
    pub fn set_pitch_layout(&mut self, layout: &yinhe_types::PitchLayout) -> u32 {
        self.row_count = layout.row_count() as u32;
        for key in 0..256u16 {
            let row = layout.key_to_row(key).map_or(HIDDEN_LAYOUT_ROW, u32::from);
            self.row_map[(key >> 2) as usize][(key & 3) as usize] = row;
        }
        let hash = layout.geometry_hash() as u32;
        self.layout_hash = hash;
        hash
    }
}

/// Maximum number of tracks supported. Track indices are u16, so 65536 is the
/// hard cap. The track_colors storage buffer is allocated dynamically to the
/// actual track count (see pipeline.rs / renderer.rs).
pub const MAX_TRACKS: usize = 65536;

/// Maximum number of selection rects supported in uniform buffer.
pub const MAX_SEL_RECTS: usize = 32;

/// Selection rects uniform buffer: array of vec4<u32>.
/// Each rect uses 2 vec4 entries:
///   entry 0: (tick_start, tick_end, key_lo, key_hi)
///   entry 1: (track_lo, track_hi, 0, 0)
#[repr(C)]
#[derive(Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SelectionUniform {
    pub rects: [[u32; 4]; MAX_SEL_RECTS * 2],
}

/// Packed instance: 32 bytes.
/// Layout: xywh (vec4 f32) + packed (vec4 u32) = 2 vertex attributes.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct DrawInstance {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// RGBA packed as 4x UNORM8: R|G<<8|B<<16|A<<24
    pub rgba_packed: u32,
    /// corner_radius (f16 high) | border_width (f16 low)
    pub props_packed: u32,
    /// Reserved（decor 兼容布局字段）
    pub velocity: u32,
    /// Reserved（decor 兼容布局字段；旧 DrawInstance 音符 tag 路径已移除）
    pub tag: u32,
}

/// Note instance: 12 bytes = 3×u32.
/// Used by the note pipeline (PR notes, AR notes, ghost notes).
///
/// All pixel positions are computed in the GPU vertex shader from uniforms;
/// the CPU only stores semantic data (ticks, key, track).
///
/// Layout:
///   d0 = start_tick (u32)
///   d1 = end_tick   (u32)
///   d2 = packed: key(u9, bits 0..9) | track(u16, bits 9..25) | vel(7, bits 25..32)
///
/// 256 键（黑乐谱扩展音域）需要 9 位 key，track 保持完整 16 位。
/// 另两个标志位借用 tick 的最高位（tick 域 2^31，约 1037 小时 @480ppq/120bpm）：
///   - selected → `start_tick` bit31（只有 CPU 构建层会置位）
///   - ghost    → `end_tick` bit31（只有 ghost 层会置位）
///
/// GPU cull 全曲层不带任何标志位，读取前统一掩码。
///
/// 力度 0..=127（`packed` bits 25..32）。横向 PR 用填充高度表达力度；
/// 纵向 PR 仍用整块颜色淡化。GPU cull 全曲层的实例不带选中标志位
/// （不随选区重传），由 shader 用 `SelectionUniform` 矩形判定实时补位。
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct NoteInstance {
    pub start_tick: u32,
    pub end_tick: u32,
    /// key(u9, bits 0..9) | track(u16, bits 9..25) | vel(7, bits 25..32)
    pub packed: u32,
}

impl NoteInstance {
    /// `start_tick` 的 bit31：选中标记（CPU 构建层精确成员态）。
    pub const SELECTED_BIT: u32 = 1 << 31;
    /// `end_tick` 的 bit31：ghost 层标记，顶点着色器据此叠加动画偏移。
    pub const GHOST_BIT: u32 = 1 << 31;
    /// GPU cull 原始层用同一个 bit31 表示「本轮派发隐藏」：cull compute 直接
    /// 跳过该实例（ghost 层不经过 cull）；顶点着色器不会收到被跳过的实例。
    pub const HIDDEN_BIT: u32 = Self::GHOST_BIT;
    /// tick 真值掩码（去掉标志位）。
    pub const TICK_MASK: u32 = 0x7FFF_FFFF;

    /// 打包实例。`vel` 只取低 7 位（MIDI 力度语义），选中/ghost 位分别由
    /// [`NoteInstance::set_selected`] / [`NoteInstance::set_ghost`] 控制。
    pub fn pack(key: u8, track: u16, vel: u8) -> u32 {
        (key as u32) | ((track as u32) << 9) | (((vel & 0x7F) as u32) << 25)
    }

    /// 解出 key（0..255）。
    pub fn key(&self) -> u8 {
        (self.packed & 0x1FF) as u8
    }

    /// 解出 track（0..65535）。
    pub fn track(&self) -> u16 {
        ((self.packed >> 9) & 0xFFFF) as u16
    }

    /// 设置选中标记（`start_tick` bit31）。
    pub fn set_selected(&mut self, selected: bool) {
        if selected {
            self.start_tick |= Self::SELECTED_BIT;
        } else {
            self.start_tick &= !Self::SELECTED_BIT;
        }
    }

    pub fn is_selected(&self) -> bool {
        self.start_tick & Self::SELECTED_BIT != 0
    }

    /// 设置 ghost 标记（`end_tick` bit31）。
    pub fn set_ghost(&mut self, ghost: bool) {
        if ghost {
            self.end_tick |= Self::GHOST_BIT;
        } else {
            self.end_tick &= !Self::GHOST_BIT;
        }
    }

    /// 是否带 ghost 预览位（`end_tick` bit31）。
    pub fn is_ghost(&self) -> bool {
        self.end_tick & Self::GHOST_BIT != 0
    }

    /// 设置 GPU cull 原始层的隐藏标记（`end_tick` bit31）。
    pub fn set_hidden(&mut self, hidden: bool) {
        if hidden {
            self.end_tick |= Self::HIDDEN_BIT;
        } else {
            self.end_tick &= !Self::HIDDEN_BIT;
        }
    }

    pub fn is_hidden(&self) -> bool {
        self.end_tick & Self::HIDDEN_BIT != 0
    }

    /// 真实 start tick（去掉标志位）。
    pub fn start_tick(&self) -> u32 {
        self.start_tick & Self::TICK_MASK
    }

    /// 真实 end tick（去掉标志位）。
    pub fn end_tick(&self) -> u32 {
        self.end_tick & Self::TICK_MASK
    }

    /// MIDI 力度 0..=127。
    pub fn velocity(&self) -> u8 {
        ((self.packed >> 25) & 0x7F) as u8
    }
}

/// Velocity marker instance: 16 bytes = vec4<u32>.
/// Used by the velocity pipeline (automation panel velocity markers).
///
/// All pixel positions are computed in the GPU vertex shader from uniforms;
/// the CPU only stores semantic data (tick, length, track, velocity, key).
///
/// Layout:
///   d0 = tick      (u32) — start tick position
///   d1 = length    (u32) — note length in ticks (determines gate line width)
///   d2 = packed: track(u16, bits 0..16) | velocity(u7, bits 16..23) | key(u9, bits 23..32)
///   d3 = reserved  (u32)
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct VelocityBarInstance {
    pub tick: u32,
    pub length: u32,
    /// track(u16, bits 0..16) | velocity(u7, bits 16..23) | key(u9, bits 23..32)
    pub packed: u32,
    pub reserved: u32,
}

impl VelocityBarInstance {
    pub fn pack(track: u16, velocity: u8, key: u8) -> u32 {
        track as u32 | (((velocity & 0x7F) as u32) << 16) | ((key as u32) << 23)
    }

    #[inline]
    pub fn track(&self) -> u16 {
        (self.packed & 0xFFFF) as u16
    }

    #[inline]
    pub fn velocity(&self) -> u8 {
        ((self.packed >> 16) & 0x7F) as u8
    }

    #[inline]
    pub fn key(&self) -> u8 {
        ((self.packed >> 23) & 0x1FF) as u8
    }
}

/// 即时力度预览实例：32 字节。
///
/// 坐标为自动化面板局部逻辑像素（原点在面板左上角）。颜色为 sRGB RGBA8；
/// `flags` bit0=绘制 gate 横线，bit1=选中外环。由专属即时叠加 shader 直接
/// 合成到最终画面，不写入力度底图纹理。
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct VelocityGhostInstance {
    pub center: [f32; 2],
    pub line_to: [f32; 2],
    pub radius: f32,
    pub color: u32,
    pub ring_color: u32,
    pub flags: u32,
}

impl VelocityGhostInstance {
    pub const FLAG_LINE: u32 = 1;
    pub const FLAG_SELECTED: u32 = 2;
}

/// Curve/line/anchor instance: 28 bytes.
///
/// One instance renders one of:
/// - **Line segment** (`shape == 0`): straight line from P0=(x1,y1) to P3=(x2,y2).
///   Cubic Bézier curves are flattened on CPU into a polyline of line instances
///   (one per screen pixel column), so the GPU only ever draws straight lines.
///   For `SegmentShape::Step`, CPU pushes **two** instances: a horizontal
///   segment (y1->y1) plus a vertical segment (x2,x2 with y1->y2).
/// - **Filled circle** (`shape == 1`): Curve 锚点 at (x1, y1) with
///   `thickness` = radius. Other fields ignored.
/// - **Filled square** (`shape == 2`): Step 锚点 at (x1, y1) with
///   `thickness` = half-size. Other fields ignored.
/// - **Hollow circle** (`shape == 3`): 贝塞尔控制点 at (x1, y1) with
///   `thickness` = outer radius. Other fields ignored.
/// - **Filled diamond** (`shape == 4`): 缓动曲线锚点 at (x1, y1) with
///   `thickness` = half-diagonal. Other fields ignored.
///
/// Layout (matches `vs_main_curve` in shader.wgsl):
///   - `@location(0)`: Float32x4 = (x1, y1, x2, y2)   — 像素端点 / 世界端点
///   - `@location(1)`: Float32   = thickness
///   - `@location(2)`: Uint32    = rgba UNORM8 (R|G<<8|B<<16|A<<24)
///   - `@location(3)`: Uint32    = shape tag（bit8 ghost，bit9 world）
///   - `@location(4)`: Float32   = world 路径的行顶部 y（像素路径为 0）
///   - `@location(5)`: Float32   = world 路径的行高（像素路径为 0）
///
/// 像素路径（旧/ghost/Flutter 折叠层）：x1/y1/x2/y2 已是目标像素坐标。
///
/// 世界路径（自动曲线缓存层，`shape & WORLD_BIT != 0`）：
/// - `x1`/`x2` 是相对快照窗口原点（`Uniforms::automation_tick_origin`）的 f32 tick
///   （可含亚 tick 小数），完整覆盖 u32 工程时间范围；窗口像素跨度有限，f32
///   相对精度保持亚像素级；
/// - `y1`/`y2` 是归一化值 `value / max_val`；
/// - 顶点着色器按 uniforms 做 tick→x 与值→y 变换（含 `scroll_y`/`value_zoom`/`value_scroll`），
///   因此平移/缩放只需更新 uniforms，不用重建实例层。
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct CurveInstance {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
    pub thickness: f32,
    pub rgba_packed: u32,
    /// 低 8 位：0 = line segment, 1 = filled circle, 2 = filled square,
    /// 3 = hollow circle, 4 = filled diamond；bit8 = ghost；bit9 = world。
    pub shape: u32,
    pub y_offset: f32,
    pub y_height: f32,
}

impl CurveInstance {
    /// shape 的高位：ghost 层标记（顶点着色器据此叠加预览动画偏移）。
    pub const GHOST_BIT: u32 = 1 << 8;
    /// shape 的高位：世界坐标（tick/value）实例，由顶点着色器按 uniforms 变换。
    pub const WORLD_BIT: u32 = 1 << 9;

    /// Construct a straight-line segment instance（像素坐标路径）。
    pub fn line(x1: f32, y1: f32, x2: f32, y2: f32, thickness: f32, color: [f32; 4]) -> Self {
        CurveInstance {
            x1,
            y1,
            x2,
            y2,
            thickness,
            rgba_packed: pack_rgba(color[0], color[1], color[2], color[3]),
            shape: 0,
            y_offset: 0.0,
            y_height: 0.0,
        }
    }

    /// Construct a filled-circle anchor instance at `(cx, cy)` with `radius`.
    pub fn circle(cx: f32, cy: f32, radius: f32, color: [f32; 4]) -> Self {
        CurveInstance {
            x1: cx,
            y1: cy,
            x2: cx,
            y2: cy, // AABB collapses to a single point; pad handles the rest
            thickness: radius,
            rgba_packed: pack_rgba(color[0], color[1], color[2], color[3]),
            shape: 1,
            y_offset: 0.0,
            y_height: 0.0,
        }
    }

    /// Construct a filled-square anchor instance at `(cx, cy)` with `half_size`.
    pub fn square(cx: f32, cy: f32, half_size: f32, color: [f32; 4]) -> Self {
        CurveInstance {
            x1: cx,
            y1: cy,
            x2: cx,
            y2: cy,
            thickness: half_size,
            rgba_packed: pack_rgba(color[0], color[1], color[2], color[3]),
            shape: 2,
            y_offset: 0.0,
            y_height: 0.0,
        }
    }

    /// Construct a filled-diamond anchor instance at `(cx, cy)` with `radius`
    /// （中心到四个顶点的距离）。
    pub fn diamond(cx: f32, cy: f32, radius: f32, color: [f32; 4]) -> Self {
        CurveInstance {
            x1: cx,
            y1: cy,
            x2: cx,
            y2: cy,
            thickness: radius,
            rgba_packed: pack_rgba(color[0], color[1], color[2], color[3]),
            shape: 4,
            y_offset: 0.0,
            y_height: 0.0,
        }
    }

    /// Construct a hollow-circle (ring) instance at `(cx, cy)` with outer `radius`.
    /// 内环厚度固定为 1px（由 shader 处理）。
    pub fn hollow_circle(cx: f32, cy: f32, radius: f32, color: [f32; 4]) -> Self {
        CurveInstance {
            x1: cx,
            y1: cy,
            x2: cx,
            y2: cy,
            thickness: radius,
            rgba_packed: pack_rgba(color[0], color[1], color[2], color[3]),
            shape: 3,
            y_offset: 0.0,
            y_height: 0.0,
        }
    }

    /// Construct a world-coordinate straight-line segment.
    /// `tick_rel1`/`tick_rel2` 为相对快照窗口原点 `automation_tick_origin` 的 tick。
    #[allow(clippy::too_many_arguments)]
    pub fn world_line(
        tick_rel1: f32,
        value_norm1: f32,
        tick_rel2: f32,
        value_norm2: f32,
        thickness: f32,
        color: [f32; 4],
        y_offset: f32,
        y_height: f32,
    ) -> Self {
        CurveInstance {
            x1: tick_rel1,
            y1: value_norm1,
            x2: tick_rel2,
            y2: value_norm2,
            thickness,
            rgba_packed: pack_rgba(color[0], color[1], color[2], color[3]),
            shape: Self::WORLD_BIT,
            y_offset,
            y_height,
        }
    }

    /// Construct a world-coordinate anchor shape (1/2/3/4) at `(tick_rel, value_norm)`.
    #[allow(clippy::too_many_arguments)]
    pub fn world_anchor(
        shape: u32,
        tick_rel: f32,
        value_norm: f32,
        thickness: f32,
        color: [f32; 4],
        y_offset: f32,
        y_height: f32,
    ) -> Self {
        CurveInstance {
            x1: tick_rel,
            y1: value_norm,
            x2: tick_rel,
            y2: value_norm,
            thickness,
            rgba_packed: pack_rgba(color[0], color[1], color[2], color[3]),
            shape: Self::WORLD_BIT | (shape & 0xFF),
            y_offset,
            y_height,
        }
    }
}

impl DrawInstance {}

/// Pack RGBA floats (0.0-1.0) into a single u32 (UNORM8 x 4).
pub fn pack_rgba(r: f32, g: f32, b: f32, a: f32) -> u32 {
    let r8 = (r.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let g8 = (g.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let b8 = (b.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let a8 = (a.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    r8 | (g8 << 8) | (b8 << 16) | (a8 << 24)
}

/// Pack corner_radius and border_width (both f32) into a single u32 (2x f16).
pub fn pack_props(corner_radius: f32, border_width: f32) -> u32 {
    let cr = half::f16::from_f32(corner_radius);
    let bw = half::f16::from_f32(border_width);
    (cr.to_bits() as u32) | ((bw.to_bits() as u32) << 16)
}

/// Unpack a u32 into RGBA floats (0.0-1.0).  Inverse of `pack_rgba`.
pub fn unpack_rgba(packed: u32) -> (f32, f32, f32, f32) {
    let r = (packed & 0xff) as f32 / 255.0;
    let g = ((packed >> 8) & 0xff) as f32 / 255.0;
    let b = ((packed >> 16) & 0xff) as f32 / 255.0;
    let a = ((packed >> 24) & 0xff) as f32 / 255.0;
    (r, g, b, a)
}

/// Unpack a u32 into corner_radius and border_width f32 values.  Inverse of `pack_props`.
#[cfg(test)]
fn unpack_props(packed: u32) -> (f32, f32) {
    let cr = half::f16::from_bits(packed as u16);
    let bw = half::f16::from_bits((packed >> 16) as u16);
    (cr.to_f32(), bw.to_f32())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pack_rgba_roundtrip() {
        let colors = [
            (0.0, 0.0, 0.0, 0.0),
            (1.0, 1.0, 1.0, 1.0),
            (0.5, 0.5, 0.5, 1.0),
            (0.2, 0.4, 0.6, 0.8),
        ];
        for &(r, g, b, a) in &colors {
            let packed = pack_rgba(r, g, b, a);
            let (r2, g2, b2, a2) = unpack_rgba(packed);
            assert!((r - r2).abs() < 0.005, "r mismatch: {} vs {}", r, r2);
            assert!((g - g2).abs() < 0.005, "g mismatch: {} vs {}", g, g2);
            assert!((b - b2).abs() < 0.005, "b mismatch: {} vs {}", b, b2);
            assert!((a - a2).abs() < 0.005, "a mismatch: {} vs {}", a, a2);
        }
    }

    #[test]
    fn test_pack_rgba_clamps() {
        let packed = pack_rgba(-0.5, 2.0, 0.5, 1.5);
        let (r, g, b, a) = unpack_rgba(packed);
        assert!((r - 0.0).abs() < 0.01);
        assert!((g - 1.0).abs() < 0.01);
        assert!((b - 0.5).abs() < 0.01);
        assert!((a - 1.0).abs() < 0.01);
    }

    #[test]
    fn test_pack_props_roundtrip() {
        let cases = [(0.0, 0.0), (2.0, 0.5), (1.5, 1.0), (60.0, 3.0)];
        for &(cr, bw) in &cases {
            let packed = pack_props(cr, bw);
            let (cr2, bw2) = unpack_props(packed);
            assert!((cr - cr2).abs() < 0.01, "cr mismatch: {} vs {}", cr, cr2);
            assert!((bw - bw2).abs() < 0.01, "bw mismatch: {} vs {}", bw, bw2);
        }
    }

    #[test]
    fn test_note_instance_size() {
        assert_eq!(std::mem::size_of::<DrawInstance>(), 32);
        assert_eq!(std::mem::size_of::<NoteInstance>(), 12);
        assert_eq!(std::mem::size_of::<VelocityBarInstance>(), 16);
        // 4×f32 (endp) + f32 (thickness) + u32 (rgba) + u32 (shape)
        // + f32 (y_offset) + f32 (y_height) = 16+4+4+4+4+4 = 36
        assert_eq!(std::mem::size_of::<CurveInstance>(), 36);
    }

    #[test]
    fn test_velocity_bar_instance_roundtrip() {
        for &(track, velocity, key) in &[(0u16, 2u8, 0u8), (1, 64, 60), (u16::MAX, 127, 255)] {
            let inst = VelocityBarInstance {
                tick: 123,
                length: 456,
                packed: VelocityBarInstance::pack(track, velocity, key),
                reserved: 0,
            };
            assert_eq!(inst.track(), track);
            assert_eq!(inst.velocity(), velocity);
            assert_eq!(inst.key(), key);
        }
    }

    #[test]
    fn test_uniforms_trait_bounds() {
        fn assert_pod<T: bytemuck::Pod + bytemuck::Zeroable>() {}
        assert_pod::<Uniforms>();
        assert_pod::<DrawInstance>();
        assert_pod::<NoteInstance>();
        assert_pod::<VelocityBarInstance>();
        assert_pod::<CurveInstance>();
    }

    /// vel 字段拆位：高 7 位（bit24..31）是力度，bit31 是选中标记。
    #[test]
    fn test_note_instance_selected_bit() {
        let mut inst = NoteInstance {
            start_tick: 10,
            end_tick: 20,
            packed: NoteInstance::pack(60, 3, 100),
        };
        assert!(!inst.is_selected());
        assert_eq!(inst.velocity(), 100);
        assert_eq!(inst.track(), 3, "track 不受影响");
        assert_eq!(inst.key(), 60, "key 不受影响");

        inst.set_selected(true);
        assert!(inst.is_selected());
        assert_eq!(inst.velocity(), 100, "选中位不得污染力度");
        assert!(inst.start_tick & NoteInstance::SELECTED_BIT != 0);

        inst.set_selected(false);
        assert!(!inst.is_selected());
        assert_eq!(inst.velocity(), 100);

        // 力度只取低 7 位：高位（bit31）不会被力度值污染
        let inst = NoteInstance {
            start_tick: 0,
            end_tick: 1,
            packed: NoteInstance::pack(60, 0, 0xFF),
        };
        assert!(!inst.is_selected(), "力度入参的高位必须被掩掉");
        assert_eq!(inst.velocity(), 127);
    }
}

#[cfg(test)]
mod uniform_layout_tests {
    use super::Uniforms;

    /// WGSL `Uniforms` 基础字段 176 字节 + 256 键行表 `row_map`（64×vec4<u32> = 1024 字节）；
    /// uniform struct 必须 16 字节对齐。改字段时如果忘记同步 shader，这里会先失败。
    #[test]
    fn uniform_size_matches_shader() {
        assert_eq!(std::mem::size_of::<Uniforms>(), 176 + 1024);
    }
}
