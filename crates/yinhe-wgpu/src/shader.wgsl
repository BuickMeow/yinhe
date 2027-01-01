// ── Rendering constants ───────────────────────────────────────────────────
const BORDER_DARKEN_FACTOR: f32 = 0.4;
// 力度几何填充的「未填充区」亮度由 uniform `u.unfilled_factor` 控制（设置页可调）：
// 默认 0.75，比边框（BORDER_DARKEN_FACTOR=0.4）亮，又与音符本色保持适中差距。
const MAX_SEL_RECTS: u32 = 32u;
// 力度圆点抗锯齿覆盖半径 = r + 0.5；quad 额外留 1 逻辑像素确保边缘像素
// 进入片元着色器，且横线仍保持原几何范围。
const VELOCITY_AA_MARGIN: f32 = 1.0;
// 力度 gate 横线竖直方向 ±2 逻辑像素（AA 支撑到 ±1.5）。
const VELOCITY_LINE_HALF_H: f32 = 2.0;
// 力度选中 Ghost 外环 margin：与 yinhe_types::VELOCITY_GHOST_MARGIN 一致。
const VELOCITY_GHOST_MARGIN: f32 = 2.5;
// 填充色的力度淡化上限：力度 0 → 向背景方向混合 50%，力度 127 → 原色。
// 方向随主题翻转（暗色向黑、亮色向白），保留色相。用于 PR 的深浅颜色模式；
// 底部向上/从左向右模式改用 fill_ratio 几何填充（横纵向 PR 一致）。
// ghost 层保留源音符力度以沿用同一套样式。
const MAX_FILL_FADE: f32 = 0.5;
// 选中填充：向「与背景对比最强的一极」混合的比例（暗色偏白、亮色偏黑）。
const SELECTED_CONTRAST: f32 = 0.7;
// 音名标签内边距（逻辑像素，左右/上下同值）。
const LABEL_PAD: f32 = 2.0;
// WCAG 黑白墨色切换点：sqrt(1.05 * 0.05) - 0.05。
const LABEL_INK_THRESHOLD: f32 = 0.1791;

// 目标附着是否为 sRGB（pipeline override：1=是）。项目内所有颜色（调色板、
// 主题、打包的装饰色）都以 sRGB 分量表示；写入 sRGB 附着前必须先转线性，
// 否则硬件会再编码一次，整体变淡。
override SRGB_TARGET: u32 = 0u;

/// sRGB 分量转线性（逐通道；alpha 不变）。
fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(lo, hi, c > vec3<f32>(0.04045));
}

/// UNORM8 打包色（R|G<<8|B<<16|A<<24）→ sRGB 分量。
fn unpack_rgba(packed: u32) -> vec4<f32> {
    return vec4<f32>(
        f32((packed >> 0u) & 0xFFu) / 255.0,
        f32((packed >> 8u) & 0xFFu) / 255.0,
        f32((packed >> 16u) & 0xFFu) / 255.0,
        f32((packed >> 24u) & 0xFFu) / 255.0,
    );
}

/// 按目标附着做颜色空间转换（仅在 sRGB 附着时生效）。
fn to_target_space(c: vec4<f32>) -> vec4<f32> {
    if SRGB_TARGET == 1u {
        return vec4<f32>(srgb_to_linear(c.rgb), c.a);
    }
    return c;
}

struct Uniforms {
    width: f32,
    height: f32,
    scroll_x: f32,
    scroll_y: f32,
    pixels_per_tick: f32,
    key_height: f32,
    keyboard_width: f32,
    mode: u32, // 0=pixel, 1=PR notes(tick→pixel+rounding), 2=AR notes(tick→pixel)
    min_border_width: f32,
    track_count: u32, // number of valid tracks in track_colors
    sel_rect_count: u32, // number of valid selection rects
    note_outline: u32, // 0=no outline (saves fill rate), 1=on
    lane_height: f32, // AR: per-track lane height (PR unused)
    value_zoom: f32, // Automation panel: vertical zoom
    value_scroll: f32, // Automation panel: vertical scroll in value space
    orientation: u32, // PR 视图方向：0=横向（时间轴=X，音高=Y），1=纵向瀑布流（时间轴=Y，音高=X）

    // 选区属性筛选（与 Rust `SelectionFilter` 一致；未设置边界 = flags 位为 0）
    filter_key: u32,
    filter_track: u32,
    filter_velocity: u32,
    filter_gate_lo: u32,
    filter_gate_hi: u32,
    filter_flags: u32, // bit0=key, bit1=track, bit2=velocity, bit3=gate, bit4=invert
    exclude_mask: u32, // 排除表掩码（容量-1；0 = 禁用）
    dark_theme: u32, // 1=暗色主题（力度淡化/选中高对比方向翻转）
    ghost_dx: f32, // ghost 预览动画像素偏移（仅 GHOST_BIT 实例）
    ghost_dy: f32,
    key_count: u32,
    key_offset: u32,
    row_count: u32,
    layout_hash: u32,
    note_label_enabled: u32,
    tick_origin: u32,
    automation_tick_origin: u32, // 世界自动化曲线快照窗口起点 tick（实例 x 为相对 tick）
    viewport_origin_x: f32, // 合成视口物理像素原点，重建局部坐标前扣除
    viewport_origin_y: f32,
    reserved: u32,
    velocity_fill_mode: u32, // 0=bottom-up, 1=left-to-right, 2=color fade
    velocity_marker_radius: f32, // AM 力度圆点半径（屏幕 px；桌面 4，移动端 6）
    velocity_line_width: f32, // AM gate 横线宽度（屏幕 px）
    unfilled_factor: f32, // PR 力度未填充背景亮度系数（1=与音符本色相同）
    viewport_scale_x: f32, // 物理像素 / 逻辑像素，供片元精确重建局部坐标
    viewport_scale_y: f32,
    cull_clip_min_x: f32,
    cull_clip_max_x: f32,
    // 256 键 → 行号表（每 vec4 打包 4 个键；隐藏键 = HIDDEN_ROW）。
    row_map: array<vec4<u32>, 64>,
}

// ── 时间轴相对 tick：u32 先做整数差再转 f32，避免长工程后半段丢精度 ──
fn tick_delta_f32(tick: u32, origin: u32) -> f32 {
    if tick >= origin {
        return f32(tick - origin);
    }
    return -f32(origin - tick);
}

// ── PR 音高行几何（统一查表：CPU PitchLayout 生成，每行等高 1 单位）──
const HIDDEN_ROW: u32 = 0xFFFFFFFFu;

fn pr_key_row(key: u32) -> u32 {
    return u.row_map[key >> 2u][key & 3u];
}

fn pr_key_px(key: u32) -> vec2<f32> {
    let row = pr_key_row(key);
    if (row == HIDDEN_ROW) {
        return vec2<f32>(-1.0e9, 0.0);
    }
    let h_px = u.key_height;
    if (u.orientation == 1u) {
        let left = f32(row) * u.key_height - u.scroll_x;
        return vec2<f32>(left, h_px);
    }
    let total = f32(u.row_count) * u.key_height;
    let top = total - u.scroll_y - (f32(row) + 1.0) * u.key_height;
    return vec2<f32>(top, h_px);
}


// Track colors: runtime-sized storage buffer (allocated dynamically to actual
// track count, see pipeline.rs / renderer.rs).
@group(0) @binding(1)
var<storage> tc: array<vec4<f32>>;

// Track offsets: AR 模式下每个音轨主行的音乐坐标 y（像素），由展开状态决定；
// 未展开时等于 track * lane_height。PR 模式下不使用。
@group(0) @binding(3)
var<storage, read> track_offsets: array<f32>;

// Row heights（通道 AR）：每个「行 id」的实际行高。轨道 AR 全行 = lane_height，
// 通道 AR 展开的通道合并行变窄为半高，音符 key 空间随之压缩。PR 不使用。
@group(0) @binding(5)
var<storage, read> row_heights: array<f32>;

// 音名标签：R8 覆盖率图集 + 线性采样器 + 每 key 2 个 vec4 度量
// （[width_em, height_em, u0, v0] / [u1, v1, 0, 0]）。移动端不启用时
// uniform 关闭，不采样占位纹理。
@group(0) @binding(6)
var label_atlas: texture_2d<f32>;

@group(0) @binding(7)
var label_sampler: sampler;

@group(0) @binding(8)
var<storage, read> label_metrics: array<vec4<f32>>;

struct SelectionUniform {
    rects: array<vec4<u32>, MAX_SEL_RECTS * 2u>, // 2 vec4 per rect: (tick_start, tick_end, key_lo, key_hi) + (track_lo, track_hi, 0, 0)
}

// 选中矩形（binding 2）：GPU cull 全曲层实例不随选区重传（bit31 恒 0），
// 由此 uniform 在顶点着色器实时判定补选中位。
@group(0) @binding(2)
var<uniform> selection: SelectionUniform;

/// 选区属性筛选（与 CPU `SelectionFilter::accepts_note` 同语义）。
/// 无任何边界（flags==0）时恒通过（invert 无对象，与 CPU 一致）。
fn selection_filter_passes(key: u32, track: u32, vel: u32, gate: u32) -> bool {
    if u.filter_flags == 0u {
        return true;
    }
    var m = true;
    if (u.filter_flags & 1u) != 0u {
        m = m && key >= (u.filter_key & 0xFFu) && key <= ((u.filter_key >> 8u) & 0xFFu);
    }
    if (u.filter_flags & 2u) != 0u {
        m = m && track >= (u.filter_track & 0xFFFFu) && track <= (u.filter_track >> 16u);
    }
    if (u.filter_flags & 4u) != 0u {
        m = m && vel >= (u.filter_velocity & 0xFFu) && vel <= ((u.filter_velocity >> 8u) & 0xFFu);
    }
    if (u.filter_flags & 8u) != 0u {
        m = m && gate >= u.filter_gate_lo && gate <= u.filter_gate_hi;
    }
    let invert = (u.filter_flags & 16u) != 0u;
    return m != invert;
}

// 排除表（binding 4）：成员态下「矩形内但不在成员位图」的音符键
// （lo = key | track<<9，hi = start_tick），开放寻址、空槽 = u32::MAX。
// 哈希函数必须与 CPU `exclude_hash` 一致。
@group(0) @binding(4)
var<storage, read> exclude_table: array<vec2<u32>>;

fn in_exclude_table(lo: u32, hi: u32) -> bool {
    if u.exclude_mask == 0u {
        return false;
    }
    // WGSL 整数乘法即 wrapping（与 CPU 的 wrapping_mul 一致）。
    var slot = ((lo * 2654435761u) ^ (hi * 2246822519u)) & u.exclude_mask;
    for (var i = 0u; i <= u.exclude_mask; i = i + 1u) {
        let e = exclude_table[slot];
        if e.x == 0xFFFFFFFFu {
            return false; // 空槽（键的 lo 高位恒 0，不可能为 MAX）
        }
        if e.x == lo && e.y == hi {
            return true;
        }
        slot = (slot + 1u) & u.exclude_mask;
    }
    return false;
}

/// 矩形选区命中（tick 半开、key/track 闭区间，与 CPU `Selection::contains` 一致）。
/// GPU 侧为矩形 + 属性筛选判定；成员态另由排除表（CPU 位图差集）修正。
fn in_selection_rects(start_tick: u32, key: u32, track: u32) -> bool {
    let n = min(u.sel_rect_count, MAX_SEL_RECTS);
    for (var i = 0u; i < n; i = i + 1u) {
        let a = selection.rects[i * 2u];
        let b = selection.rects[i * 2u + 1u];
        if start_tick >= a.x && start_tick < a.y
            && key >= a.z && key <= a.w
            && (b.z & (1u << (key % 12u))) != 0u
            && track >= b.x && track <= b.y {
            return true;
        }
    }
    return false;
}

struct DrawInstance {
    @location(0) xywh: vec4<f32>,
    @location(1) packed: vec4<u32>,  // x=rgba(UNORM8), y=props(2xf16), z=velocity, w=tag
}

struct NoteInstance {
    @location(0) data: vec3<u32>,  // x=start_tick, y=end_tick, z=packed(key|track|vel)
}

// GPU storage 布局的 NoteInstance（与 cull.wgsl / Rust `NoteInstance` 一致）。
// all_instances（@group(1)）的元素类型。
struct NoteData {
    start_tick: u32,
    end_tick: u32,
    packed: u32,
}

struct VelocityBarInstance {
    @location(0) data: vec4<u32>,  // x=tick, y=length, z=packed(track|velocity), w=reserved
}

/// Curve/line/anchor instance (28 bytes).
/// See `CurveInstance` in vertex.rs for the CPU-side layout.
struct CurveInstance {
    @location(0) endp: vec4<f32>,      // 像素端点 / 世界 (tick1 bits, v1_norm, tick2 bits, v2_norm)
    @location(1) thickness: f32,       // line thickness / anchor radius
    @location(2) rgba: u32,             // UNORM8: R|G<<8|B<<16|A<<24
    @location(3) shape: u32,            // 低8位形状；bit8 ghost；bit9 world
    @location(4) y_offset: f32,         // 世界路径：行顶部 y（未减 scroll_y）
    @location(5) y_height: f32,         // 世界路径：行高
}

struct CurveOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) local: vec2<f32>,     // pixel-space position
    @location(1) p0: vec2<f32>,
    @location(2) p3: vec2<f32>,
    @location(3) thickness: f32,
    @location(4) color: vec4<f32>,
    @location(5) @interpolate(flat) shape: u32,
    /// 1 = 世界坐标路径；左侧固定控制区（keyboard_width 之前）必须裁掉。
    @location(6) @interpolate(flat) is_world: u32,
}

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) half_size: vec2<f32>,
    @location(3) radius: f32,
    @location(4) border_width: f32,
    /// 填充色（描边仍用 color）：PR 音符按选中/颜色淡化模式计算；
    /// AR 等其它路径等于 color.rgb。
    @location(5) fill_color: vec3<f32>,
    /// PR 几何填充模式的力度比例（0..1，横纵向一致）；AR、decor 恒为 1。
    @location(6) @interpolate(flat) fill_ratio: f32,
    /// 音名标签矩形 (left, top, width, height)，局部坐标（与 fragment 的 p 同系）；
    /// width<=0 表示不显示（非 PR/纵向/ghost/文字放不下）。
    @location(7) @interpolate(flat) label_rect: vec4<f32>,
    /// 标签图集 UV (u0, v0, u1, v1)。
    @location(8) @interpolate(flat) label_uv: vec4<f32>,
    /// quad 中心逻辑坐标（flat，供片元用窗口像素坐标精确重建局部坐标）。
    @location(9) @interpolate(flat) quad_center: vec2<f32>,
    /// 1=音符管线，使用窗口像素坐标精确计算局部坐标；0=decor/velocity 保持 uv。
    @location(10) @interpolate(flat) note_space: u32,
}

@group(0) @binding(0)
var<uniform> u: Uniforms;

// binding(1): track colors — declared above as `var<storage> tc: array<vec4<f32>>`.

@group(0) @binding(2)
var<uniform> sel: SelectionUniform;

@vertex
fn vs_main(
    @builtin(vertex_index) vertex_index: u32,
    instance: DrawInstance,
) -> VertexOutput {
    var out: VertexOutput;

    // Decor（网格/键盘/光标等）一律使用像素坐标；音符走 NoteInstance 管线。
    let pixel_x = instance.xywh.x;
    let pixel_y = instance.xywh.y;
    let pixel_w = instance.xywh.z;
    let pixel_h = instance.xywh.w;

    var pos = array<vec2<f32>, 6>(
        vec2<f32>(pixel_x + pixel_w, pixel_y),
        vec2<f32>(pixel_x + pixel_w, pixel_y + pixel_h),
        vec2<f32>(pixel_x,           pixel_y),
        vec2<f32>(pixel_x + pixel_w, pixel_y + pixel_h),
        vec2<f32>(pixel_x,           pixel_y + pixel_h),
        vec2<f32>(pixel_x,           pixel_y),
    );

    var uv = array<vec2<f32>, 6>(
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 0.0),
    );

    let pixel_pos = pos[vertex_index];
    let ndc_x = (pixel_pos.x / u.width) * 2.0 - 1.0;
    let ndc_y = 1.0 - (pixel_pos.y / u.height) * 2.0;

    out.clip_position = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);

    // Decor 颜色与圆角/边框直接取实例自带字段，不参与力度/选区逻辑。
    let base_color = to_target_space(unpack_rgba(instance.packed.x));
    out.color = base_color;
    out.fill_color = base_color.rgb;

    let props = instance.packed.y;
    out.radius = unpack2x16float(props).x;
    out.border_width = unpack2x16float(props).y;
    out.fill_ratio = 1.0;

    out.uv = uv[vertex_index];
    out.half_size = vec2<f32>(pixel_w, pixel_h) * 0.5;
    out.quad_center = vec2<f32>(0.0);
    out.note_space = 0u;
    out.label_rect = vec4<f32>(0.0);
    out.label_uv = vec4<f32>(0.0);

    return out;
}

// ── Note pipeline vertex shader ───────────────────────────────────────────
// Handles PR notes (mode==1) and AR notes (mode==2).
// CPU only stores semantic data (start_tick, end_tick, key, track);
// all pixel positions are computed here from uniforms.
// Color is fetched from track_colors storage buffer.
// ── Note pipeline vertex shader ───────────────────────────────────────────
// GPU-cull 路径：vertex buffer 每实例 4B u32 索引，从 per-key 的顶点专用
// bind group (@group(1)) 的 all_instances 间接读回完整 NoteInstance。
// visible 槽位从 12B 降到 4B（全曲稀疏槽显存 -67%）。
@group(1) @binding(0)
var<storage, read> all_instances: array<NoteData>;

// 共享的几何计算：tick/key/track → 像素矩形 → NDC。
// 方向分支见 u.orientation：
// - 0 横向（默认）：时间轴沿 X（起点 keyboard_width），音高沿 Y。
//   视口左边界 = keyboard_width（键盘列/轨道面板列由 egui 层绘制）。
// - 1 纵向瀑布流：时间轴沿 Y（tick 0 在顶部，向下增长），音高沿 X（key 0 在左）。
fn note_geometry(
    vertex_index: u32,
    order_index: u32,
    start_tick: u32,
    end_tick: u32,
    packed: u32,
) -> VertexOutput {
    var out: VertexOutput;
    out.label_rect = vec4<f32>(0.0);
    out.label_uv = vec4<f32>(0.0);
    out.quad_center = vec2<f32>(0.0);
    out.note_space = 1u;

    // tick 最高位可能是 selected/ghost 标志：几何只看真 tick。
    let is_ghost = (end_tick & 0x80000000u) != 0u;
    let s_tick = start_tick & 0x7FFFFFFFu;
    let e_tick = end_tick & 0x7FFFFFFFu;

    // key 9 位（256 键）| track 16 位 | vel 7 位。
    let key = packed & 0x1FFu;
    let track = (packed >> 9u) & 0xFFFFu;
    // vel 字段拆位：bit7 = 选中（填充加深），bit0..7 = MIDI 力度。
    let vel = (packed >> 25u) & 0x7Fu;
    var selected = (start_tick & 0x80000000u) != 0u;
    // GPU cull 全曲层的实例不随选区重传（bit31 恒 0）→ 用矩形选区 uniform
    // 实时补位；B 路径已带 CPU 精确位（含成员态）则取或。
    if u.mode == 1u && !selected {
        let gate = e_tick - min(s_tick, e_tick);
        selected = in_selection_rects(s_tick, key, track)
            && !in_exclude_table(key | (track << 9u), s_tick)
            && selection_filter_passes(key, track, vel, gate);
    }

    let ppu = u.pixels_per_tick;

    var pixel_x: f32;
    var right: f32;
    var pixel_y: f32;
    var pixel_h: f32;
    var pixel_w: f32;

    if u.orientation == 1u {
        // 纵向瀑布流：音高沿 X（key * key_height - scroll_x，从 0 开始），
        // 时间沿 Y 反转（tick 0 在底部、越大越靠上，键盘在底部 = 当前时刻）。
        let kpx = pr_key_px(key);
        pixel_x = kpx.x;
        right = pixel_x + kpx.y;
        pixel_w = kpx.y;
        let y_a = u.height - (tick_delta_f32(s_tick, u.tick_origin) * ppu - u.scroll_y);
        let y_b = u.height - (tick_delta_f32(e_tick, u.tick_origin) * ppu - u.scroll_y);
        pixel_y = min(y_a, y_b);
        pixel_h = max(max(y_a, y_b) - pixel_y, 2.0);
    } else {
        let x_offset = u.keyboard_width - u.scroll_x;

        // 右边界直接算（与相邻音符的左边界完全相同的表达式），杜绝 1px 缝隙。
        var raw_x = x_offset + tick_delta_f32(s_tick, u.tick_origin) * ppu;
        var raw_right = x_offset + tick_delta_f32(e_tick, u.tick_origin) * ppu;
        // ghost 的时间轴偏移要先参与可见性判断（下面不再重复叠加 dx）。
        if is_ghost {
            raw_x += u.ghost_dx;
            raw_right += u.ghost_dx;
        }
        // 完全在视口左/右侧的音符直接退化。legacy 路径（GPU cull 未就绪）
        // 只靠顶点几何，若不剔除，滚出左边界的长音符会在键盘列右缘留下
        // 1~2px 的“旧音符”残影。
        // 横向 PR 使用连续世界几何：视口左缘不截断音符本体，最小可视宽度
        // 按真实起点向右延展；视口边界只负责裁剪。这样单纹理增量复用的
        // 既有像素与整帧绘制保持逐像素一致。
        if u.mode == 1u {
            // 宽度用整数 tick 差直接乘 ppu，避免用两个大坐标相减造成
            // 亚像素宽度误差；环形切片与整帧因此得到完全一致的边框/最小宽度。
            let duration_ticks = select(0u, e_tick - s_tick, e_tick > s_tick);
            let note_w = max(f32(duration_ticks) * ppu, 2.0);
            if raw_x + note_w <= u.keyboard_width || raw_x >= u.width {
                pixel_x = u.width + 100.0;
                pixel_w = 0.0;
            } else {
                pixel_x = raw_x;
                pixel_w = note_w;
            }
        } else if raw_right <= u.keyboard_width || raw_x >= u.width {
            pixel_x = u.width + 100.0;
            pixel_w = 0.0;
        } else {
            pixel_x = max(raw_x, u.keyboard_width);
            // AR 保留 1px 可视下限，避免短音符消失。
            pixel_w = max(raw_right - pixel_x, 1.0);
        }

        if u.mode == 1u {
            // PR: 256 键 + 调式折叠
            let kpx = pr_key_px(key);
            pixel_y = kpx.x;
            pixel_h = kpx.y;
        } else {
            // AR (mode == 2u): lane_height based vertical layout
            // 行高 per-row（通道 AR 的窄合并行）：`row_heights[track]`；
            // 轨道 AR 由 CPU 上传全 lane_height，行为不变。
            // 音域 = key_count（常规 128；项目含扩展音域音符时 256），
            // 否则 key ≥ 128 的音符会画出 lane 外压到上一条轨。
            let row_idx = min(track, arrayLength(&row_heights) - 1u);
            let lh = row_heights[row_idx];
            let lh_per_key = lh / max(f32(u.key_count), 1.0);
            let track_y = track_offsets[min(track, arrayLength(&track_offsets) - 1u)];
            pixel_y = -u.scroll_y + track_y + lh - (f32(key) + 1.0) * lh_per_key;
            pixel_h = max(lh_per_key, 1.0);
        }
    }

    // ghost 动画偏移必须在构造顶点之前叠加。横向分支的 dx 已参与上面的
    // 可见性判断，这里只补纵向（瀑布流）和两个方向的 y 偏移。
    if is_ghost {
        if u.orientation == 1u {
            pixel_x += u.ghost_dx;
        }
        pixel_y += u.ghost_dy;
    }
    right = pixel_x + pixel_w;

    // 4 顶点 + 共享 index buffer（[0,1,2, 1,3,2]）：0=TL, 1=TR, 2=BL, 3=BR。
    var pos = array<vec2<f32>, 4>(
        vec2<f32>(pixel_x, pixel_y),
        vec2<f32>(right,   pixel_y),
        vec2<f32>(pixel_x, pixel_y + pixel_h),
        vec2<f32>(right,   pixel_y + pixel_h),
    );

    var uv = array<vec2<f32>, 4>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 1.0),
    );

    let pixel_pos = pos[vertex_index];
    var ndc_x: f32;
    var ndc_y: f32;
    if u.orientation == 1u {
        ndc_x = (pixel_pos.x / u.width) * 2.0 - 1.0;
        ndc_y = 1.0 - (pixel_pos.y / u.height) * 2.0;
    } else {
        ndc_x = (pixel_pos.x / u.width) * 2.0 - 1.0;
        ndc_y = 1.0 - (pixel_pos.y / u.height) * 2.0;
    }
    // 不透明音符按绘制顺序编码深度：同组内 order_index 越大越靠近相机，
    // 选中组整体比未选中组更靠近。直接递减正浮点数位模式，得到严格单调
    // 且互不重叠的两段（未选中 [0x37800001, 0x3F800000]，选中
    // [0x2F800001, 0x37800000]），不依赖 f32 在 1.0 附近的有限步长。
    // 配合 LessEqual，即使极端数量触到截断上限也仍是后绘制覆盖先绘制。
    // 关闭 discard 后 GPU（尤其 Apple TBDR HSR/早期深度）可跳过被完全
    // 覆盖的片元，消除小 ppu 下最小 2px 宽度造成的大量重复填充。
    let order = min(order_index, 0x07FFFFFEu) + 1u;
    let depth_bits = select(0x3F800000u, 0x37800000u, selected) - order;
    out.clip_position = vec4<f32>(ndc_x, ndc_y, bitcast<f32>(depth_bits), 1.0);

    // Color: from track_colors storage buffer
    var base_color: vec4<f32>;
    if track < u.track_count {
        base_color = tc[track];
    } else {
        base_color = vec4<f32>(0.5, 0.5, 0.5, 1.0);
    }
    base_color = to_target_space(base_color);
    out.color = base_color;

    // 填充色：仅 PR（mode==1）按选中/力度变化；AR 等其它模式保持原色。
    // 几何填充模式：力度由 fill_ratio 表达，填充色保持稳定；
    // 深浅颜色模式：整块颜色淡化。横/纵向都遵守同一设置，选中态只是换个
    // 高对比底色，仍然叠加力度淡化，改动力度时立刻能看出来。
    let fade_target = select(vec3<f32>(1.0), vec3<f32>(0.0), u.dark_theme != 0u);
    let selected_target = select(vec3<f32>(0.0), vec3<f32>(1.0), u.dark_theme != 0u);
    let geometry_fill = u.mode == 1u && u.velocity_fill_mode != 2u;
    if u.mode == 1u {
        var fill_source = base_color.rgb;
        if selected {
            fill_source = mix(base_color.rgb, selected_target, SELECTED_CONTRAST);
        }
        if u.velocity_fill_mode == 2u {
            let fade = (1.0 - f32(vel) / 127.0) * MAX_FILL_FADE;
            out.fill_color = mix(fill_source, fade_target, fade);
        } else {
            out.fill_color = fill_source;
        }
    } else {
        out.fill_color = base_color.rgb;
    }

    // 几何填充：力度沿短轴填充，横/纵向 PR 都启用。
    if geometry_fill {
        out.fill_ratio = clamp(f32(vel) / 127.0, 0.0, 1.0);
    } else {
        out.fill_ratio = 1.0;
    }

    // No rounded corners; border based on vertical dimension (key/lane height).
    // PR (mode==1): border = 0.05 * pixel_h (narrowed from 0.1).
    // AR (mode==2): border = 0.1 * pixel_h (unchanged).
    // 纵向瀑布流：音符高度是时间长度，border 改基于宽度（key_height 方向），
    // 避免长音符的竖直边缘过宽。
    out.radius = 0.0;
    // PR 的音符行高可能被调式折叠压成细条，描边仍按主键高（key_height）算，
    // 否则细条会变成"细边框"，与其它音符不一致。AR 维持按实际行高。
    var border_dim = select(pixel_h, pixel_w, u.orientation == 1u);
    if u.mode == 1u {
        border_dim = u.key_height;
    }
    let border_factor = select(0.1, 0.05, u.mode == 1u);
    out.border_width = select(0.0, max(border_factor * border_dim, u.min_border_width), u.note_outline != 0u);

    out.uv = uv[vertex_index];
    out.half_size = vec2<f32>(pixel_w, pixel_h) * 0.5;
    out.quad_center = vec2<f32>(pixel_x + pixel_w * 0.5, pixel_y + pixel_h * 0.5);

    // 音名标签：只在横向 PR 原始层、非 ghost 预览时参与；适配判断在顶点阶段
    // 一次算出标签矩形，fragment 只采样图集（不给每个像素重复读度量 buffer）。
    let label_on = u.note_label_enabled != 0u
        && !is_ghost
        && u.mode == 1u
        && u.orientation == 0u
        && key <= 255u;
    if label_on {
        let m0 = label_metrics[key * 2u];
        let m1 = label_metrics[key * 2u + 1u];
        let font_px = clamp(u.key_height * 0.5, 8.0, 14.0);
        let label_w = m0.x * font_px;
        let label_h = m0.y * font_px;
        let inner_w = max(out.half_size.x * 2.0 - out.border_width * 2.0, 0.0);
        let inner_h = max(out.half_size.y * 2.0 - out.border_width * 2.0, 0.0);
        if (label_w > 0.0
            && label_h > 0.0
            && inner_w >= label_w + 2.0 * LABEL_PAD
            && inner_h >= label_h + 2.0 * LABEL_PAD) {
            let left = -out.half_size.x + out.border_width + LABEL_PAD;
            let top = -out.half_size.y
                + out.border_width
                + (inner_h - label_h) * 0.5;
            out.label_rect = vec4<f32>(left, top, label_w, label_h);
            out.label_uv = vec4<f32>(m0.z, m0.w, m1.x, m1.y);
        }
    }

    return out;
}

@vertex
fn vs_main_note(
    @builtin(vertex_index) vertex_index: u32,
    @location(0) idx: u32,
) -> VertexOutput {
    let inst = all_instances[idx];
    return note_geometry(
        vertex_index,
        idx,
        inst.start_tick,
        inst.end_tick,
        inst.packed,
    );
}

// CPU-built note layers（ghost / legacy CPU 渲染路径）：12B 实例数据直接从
// 顶点缓冲读取，无需索引间接。
@vertex
fn vs_main_note_direct(
    @builtin(vertex_index) vertex_index: u32,
    instance: NoteInstance,
) -> VertexOutput {
    return note_geometry(vertex_index, 0u, instance.data.x, instance.data.y, instance.data.z);
}

// ── Velocity marker pipeline vertex shader ────────────────────────────────
// Renders velocity markers in the automation panel:
// one circle at (note start, velocity) plus a horizontal gate line.
// CPU stores semantic data (tick, length, track, velocity, key);
// GPU computes pixel positions from uniforms.
@vertex
fn vs_main_velocity(
    @builtin(vertex_index) vertex_index: u32,
    instance: VelocityBarInstance,
) -> VertexOutput {
    var out: VertexOutput;

    let tick = instance.data.x;
    let length = instance.data.y;
    let packed = instance.data.z;
    let track = packed & 0xFFFFu;
    let velocity = (packed >> 16u) & 0x7Fu;
    let key = (packed >> 23u) & 0x1FFu;
    // reserved bit0 = 置顶层：选中的 marker 单独在 overlay 层绘制（压在所有未选中之上）。
    // 基础层跳过选中项，避免同一圆点被 alpha 混合两次导致边缘发暗/变粗。
    // reserved: bit0 = 选中置顶层；bit1 = 合并后的线层；bit2 = 仅圆点。
    let is_overlay = (instance.data.w & 1u) != 0u;
    let line_only = (instance.data.w & 2u) != 0u;
    let dot_only = (instance.data.w & 4u) != 0u;
    // 合并横线实例的 packed key 为 0 且区间可能跨多个音符，无法用矩形/排除表
    // 精确判断成员：基础层横线统一按普通色，选中覆盖层（bit0）统一按选中色。
    // 圆点仍按真实 key/tick 与共享排除表精确过滤。
    let dot_selected = in_selection_rects(tick, key, track)
        && !in_exclude_table(key | (track << 9u), tick)
        && selection_filter_passes(key, track, velocity, length);
    let selected = select(dot_selected, is_overlay, line_only);
    // 合并线层属于基础层且覆盖多个音符，由 CPU 合并后统一绘制，不按代表音符
    // 的选择态整段丢弃；圆点/选中层仍按精确选择态过滤。
    if !line_only && ((is_overlay && !selected) || (!is_overlay && selected)) {
        out.clip_position = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }

    let ppu = u.pixels_per_tick;
    let x_offset = u.keyboard_width - u.scroll_x;

    let marker_x = x_offset + tick_delta_f32(tick, u.tick_origin) * ppu;
    let gate_px = select(f32(length) * ppu, 0.0, dot_only || line_only);
    // 选中略微放大（CPU 命中留足余量，不依赖此视觉半径）。
    let r = select(
        max(u.velocity_marker_radius * select(1.0, 1.25, selected), 2.0),
        0.0,
        line_only,
    );
    // 圆点抗锯齿在 r±0.5 处非零，quad 必须额外留出覆盖范围；横线本身
    // 只有竖直方向 1.5px 抗锯齿，不能因圆点留白而把 gate 向左右拉长。
    let dot_extent = r + VELOCITY_AA_MARGIN;
    // line_only 实例把 gate_px 置 0，横线终点必须直接取原始 length；
    // 组合实例按 gate_px 止于音符终点，不能因圆点 quad 留白拉长。
    let line_end_x = select(
        marker_x + max(gate_px, 1.0),
        marker_x + max(f32(length) * ppu, 1.0),
        line_only,
    );
    let true_left = select(marker_x - dot_extent, marker_x, line_only);
    let true_right = select(
        select(max(marker_x + dot_extent, line_end_x), marker_x + dot_extent, dot_only),
        line_end_x,
        line_only,
    );
    if true_right <= u.keyboard_width || true_left >= u.width {
        out.clip_position = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    // quad 左缘可按视口裁剪，但圆心保持真实坐标（通过 label_rect.x 传给片元）。
    // 旧实现把左缘夹到 keyboard_width 后仍把圆心算在 quad 左端，长音符滑出
    // 左边界时会在视口最左侧生成一个假圆点。
    let pixel_x = max(true_left, u.keyboard_width);
    let pixel_w = max(true_right - pixel_x, 1.0);
    let quad_center_x = pixel_x + pixel_w * 0.5;
    let center_local_x = marker_x - quad_center_x;
    // 横线终点单独传入局部坐标，quad 为圆点扩大后 gate 仍精确止于音符终点。
    let line_end_local_x = line_end_x - quad_center_x;

    // Y from velocity: 1..=127 全量程（含 vel=1），上下留出选中圆点与
    // 选中 Ghost 外环的完整抗锯齿范围，与 `AutomationPanelView::velocity_to_y`
    // 共用同一映射。
    let panel_h = u.height;
    let pad = u.velocity_marker_radius * 1.25 + VELOCITY_GHOST_MARGIN;
    let usable = max(panel_h - pad * 2.0, 0.0);
    let vel_f = f32(max(velocity, 1u) - 1u);
    let t = (vel_f - u.value_scroll) * u.value_zoom / 126.0;
    let center_y = pad + (1.0 - t) * usable;
    let half_h = select(r + VELOCITY_AA_MARGIN, VELOCITY_LINE_HALF_H, line_only);
    let pixel_y = center_y - half_h;
    let pixel_h = half_h * 2.0;

    // 4 顶点 + 共享 index buffer（与 note 相同：[0,1,2, 1,3,2]）。
    var pos = array<vec2<f32>, 4>(
        vec2<f32>(pixel_x, pixel_y),
        vec2<f32>(pixel_x + pixel_w, pixel_y),
        vec2<f32>(pixel_x, pixel_y + pixel_h),
        vec2<f32>(pixel_x + pixel_w, pixel_y + pixel_h),
    );

    var uv = array<vec2<f32>, 4>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 1.0),
    );

    let pixel_pos = pos[vertex_index];
    let ndc_x = (pixel_pos.x / u.width) * 2.0 - 1.0;
    let ndc_y = 1.0 - (pixel_pos.y / u.height) * 2.0;

    out.clip_position = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);

    // Color: from track_colors storage buffer.
    // color = 描边/横线色；fill_color = 圆点填充色。
    var base_color: vec4<f32>;
    if track < u.track_count {
        base_color = tc[track];
    } else {
        base_color = vec4<f32>(0.5, 0.5, 0.5, 1.0);
    }
    base_color = to_target_space(base_color);

    var line_color = base_color.rgb * BORDER_DARKEN_FACTOR;
    var fill_color = base_color.rgb;
    if selected {
        // 保留轨道色，仅提亮；不再使用纯白/纯黑描边（与 PR 音符、CC 锚点一致）。
        let selected_target = select(vec3<f32>(0.0), vec3<f32>(1.0), u.dark_theme != 0u);
        fill_color = mix(base_color.rgb, selected_target, SELECTED_CONTRAST);
        line_color = mix(base_color.rgb * BORDER_DARKEN_FACTOR, selected_target, SELECTED_CONTRAST);
    }
    out.color = vec4<f32>(line_color, base_color.a);
    out.fill_color = fill_color;

    out.radius = r;
    out.border_width = max(u.velocity_line_width, 1.0);
    // fill_ratio 在力度管线里复用为模式：1=圆点+线，2=仅线，3=仅圆点。
    out.fill_ratio = select(select(1.0, 3.0, dot_only), 2.0, line_only);

    out.uv = uv[vertex_index];
    out.half_size = vec2<f32>(pixel_w, pixel_h) * 0.5;
    out.label_rect = vec4<f32>(center_local_x, line_end_local_x, 0.0, 0.0);
    out.label_uv = vec4<f32>(0.0);
    out.quad_center = vec2<f32>(0.0);
    out.note_space = 0u;

    // key 目前未参与着色；保留解析以保证 packed 布局变化时不会静默错位。
    let _key = key;

    return out;
}

// SDF rounded box
fn sd_rounded_box(p: vec2<f32>, half_size: vec2<f32>, r: f32) -> f32 {
    let d = abs(p) - half_size + r;
    return length(max(d, vec2<f32>(0.0))) + min(max(d.x, d.y), 0.0) - r;
}

// Border + 未填充 + fill 三层 alpha 合成 — 音符全不透明（轨道色 alpha=1 时）
// 相邻音符共享边界 right==next.left 时，若外缘用 smoothstep 0.5 会与透明 clear
// 混合出 0.25 漏底细线；此处用硬边 select 保证内侧 alpha=1。
// `unfilled_a` 是内区里没被力度填到的部分；没有未填充概念时传 0。
fn composite_border_fill(
    fill_a: f32,
    unfilled_a: f32,
    border_a: f32,
    base_alpha: f32,
    border_color: vec3<f32>,
    unfilled_color: vec3<f32>,
    fill_color: vec3<f32>,
) -> vec4<f32> {
    let total_a = fill_a + unfilled_a + border_a;
    // 不透明音符片元都在四边形内部，这里的零覆盖率分支不可达；不用
    // discard 以保留 GPU 对 Depth Compare=Less 的早期深度测试。
    if total_a <= 0.0 {
        return vec4<f32>(0.0);
    }
    let rgb = (
        fill_color * fill_a + unfilled_color * unfilled_a + border_color * border_a
    ) / total_a;
    return vec4(rgb, base_alpha * total_a);
}

/// PR 力度的几何填充：0=从底部向上，1=从左向右。
/// `fill_ratio >= 1` 或 `mode == 2`（深浅颜色）直接返回原 inner_a。
fn note_fill_alpha(
    inner_a: f32,
    inner_half: vec2<f32>,
    p: vec2<f32>,
    fill_ratio: f32,
    velocity_fill_mode: u32,
) -> f32 {
    if fill_ratio >= 1.0 || velocity_fill_mode == 2u {
        return inner_a;
    }
    let ratio = clamp(fill_ratio, 0.0, 1.0);
    if velocity_fill_mode == 1u {
        // 从左向右：filled 区域是 [-inner_half.x, fill_right]。
        let fill_right = -inner_half.x + 2.0 * inner_half.x * ratio;
        let fill_edge = smoothstep(-0.5, 0.5, fill_right - p.x);
        return inner_a * fill_edge;
    }
    // 从底部向上：filled 区域是 [fill_top, inner_half.y]。
    let fill_top = inner_half.y - 2.0 * inner_half.y * ratio;
    let fill_edge = 1.0 - smoothstep(-0.5, 0.5, fill_top - p.y);
    return inner_a * fill_edge;
}

/// 音名标签墨色：按音符实际填充色取 WCAG 相对亮度（先线性化 sRGB）。
fn note_label_luminance(c: vec3<f32>) -> f32 {
    let linear = select(c, srgb_to_linear(c), SRGB_TARGET == 0u);
    return dot(linear, vec3<f32>(0.2126, 0.7152, 0.0722));
}

/// 在音符颜色上叠加音名标签。`p` 为局部像素坐标（与填充/边框同一坐标系）。
fn apply_note_label(in: VertexOutput, p: vec2<f32>, color: vec4<f32>) -> vec4<f32> {
    if in.label_rect.z <= 0.0 {
        return color;
    }
    let lp = p - in.label_rect.xy;
    if lp.x < 0.0 || lp.y < 0.0 || lp.x >= in.label_rect.z || lp.y >= in.label_rect.w {
        return color;
    }
    let uv = mix(in.label_uv.xy, in.label_uv.zw, lp / in.label_rect.zw);
    let coverage = textureSampleLevel(label_atlas, label_sampler, uv, 0.0).r;
    if coverage <= 0.0 {
        return color;
    }
    // 暗底白字、亮底黑字（与 AR 轨道色带同一对比判据）；整条标签统一颜色。
    let bg_lum = note_label_luminance(in.fill_color);
    let ink = select(vec3<f32>(0.0), vec3<f32>(1.0), bg_lum <= LABEL_INK_THRESHOLD);
    return vec4<f32>(mix(color.rgb, ink, coverage), color.a);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let base_color = in.color;
    // 几何填充模式（PR + 力度高度/宽度，横纵向一致）：未填充体也是一块可见面积。
    let geometry_fill = u.mode == 1u && u.velocity_fill_mode != 2u;
    // 边框色：有描边时向黑加深；无描边（border_width==0，如 AR）时直接用填充色，
    // 否则抗锯齿边缘仍会混入暗化色（BORDER_DARKEN_FACTOR=0.4），窄音符整体偏暗。
    var border_color = select(
        in.fill_color,
        base_color.rgb * BORDER_DARKEN_FACTOR,
        in.border_width > 0.0,
    );
    // 几何填充模式：未填充体不能沿用“无描边就用填充色”的退化，
    // 否则关闭 note_outline 后力度高度会完全看不见。
    // 边框环：有描边时保持 0.4；无描边时与未填充体同色，不出现暗边。
    if geometry_fill {
        border_color = base_color.rgb
            * select(u.unfilled_factor, BORDER_DARKEN_FACTOR, in.border_width > 0.0);
    }
    // 未填充色：有描边或几何填充时由 u.unfilled_factor 控制，未填充区和边框
    // 才分得开；无描边（AR 等）沿用 border_color（= 填充色），观感不变。
    var unfilled_color = border_color;
    if in.border_width > 0.0 || geometry_fill {
        unfilled_color = base_color.rgb * u.unfilled_factor;
    }

    var p = (in.uv - 0.5) * in.half_size * 2.0;
    if in.note_space != 0u {
        // 音符由窗口物理像素坐标与 flat 中心精确重建局部坐标，避免大矩形
        // 裁剪/平移时线性插值产生的 1 ulp 抖动。合成回调的 viewport 原点非零，
        // 必须先扣除再换算到局部逻辑坐标；底图离屏渲染原图为 (0,0)。
        let scale = vec2<f32>(u.viewport_scale_x, u.viewport_scale_y);
        let local_px = in.clip_position.xy - vec2<f32>(u.viewport_origin_x, u.viewport_origin_y);
        p = local_px * scale - in.quad_center;
    }

    // Fast path: no rounded corners — 外缘保守 0.5px 硬边防漏底+消 epsilon 闪，内缘平滑保留 <1px 边框平均色
    if in.radius < 0.5 {
        let d_outer = max(abs(p.x) - in.half_size.x, abs(p.y) - in.half_size.y);
        let outer_a = select(0.0, 1.0, d_outer <= 0.5);

        let inner_half = max(in.half_size - vec2(in.border_width), vec2(0.0));
        var fill_a: f32 = 0.0;
        var unfilled_a: f32 = 0.0;
        var border_a: f32 = outer_a;

        if inner_half.x > 0.0 && inner_half.y > 0.0 {
            let d_inner = max(abs(p.x) - inner_half.x, abs(p.y) - inner_half.y);
            let inner_a = 1.0 - smoothstep(-0.5, 0.5, d_inner);
            fill_a = note_fill_alpha(inner_a, inner_half, p, in.fill_ratio, u.velocity_fill_mode);
            // 内区拆三份：已填充 / 未填充 / 真正的边框环。
            unfilled_a = max(inner_a - fill_a, 0.0);
            border_a = max(outer_a - inner_a, 0.0);
        }

        return apply_note_label(
            in,
            p,
            composite_border_fill(
                fill_a,
                unfilled_a,
                border_a,
                base_color.a,
                border_color,
                unfilled_color,
                in.fill_color,
            ),
        );
    }

    // Slow path: SDF rounded rectangle — 同上
    let d_outer = sd_rounded_box(p, in.half_size, in.radius);
    let outer_a = select(0.0, 1.0, d_outer <= 0.5);

    let inner_half = max(in.half_size - vec2(in.border_width), vec2(0.0));
    let inner_r = max(in.radius - in.border_width, 0.0);

    var fill_a: f32 = 0.0;
    var unfilled_a: f32 = 0.0;
    var border_a: f32 = outer_a;

    if inner_half.x > 0.0 && inner_half.y > 0.0 {
        let d_inner = sd_rounded_box(p, inner_half, inner_r);
        let inner_a = 1.0 - smoothstep(-0.5, 0.5, d_inner);
        fill_a = note_fill_alpha(inner_a, inner_half, p, in.fill_ratio, u.velocity_fill_mode);
        // 圆角实例的 fill_ratio 恒为 1（见 vs_main / note_geometry），unfilled_a 恒为 0。
        unfilled_a = max(inner_a - fill_a, 0.0);
        border_a = max(outer_a - inner_a, 0.0);
    }

    return apply_note_label(
        in,
        p,
        composite_border_fill(
            fill_a,
            unfilled_a,
            border_a,
            base_color.a,
            border_color,
            unfilled_color,
            in.fill_color,
        ),
    );
}

// Velocity markers: 圆点 + gate 横线。
// 圆点填充用 `fill_color`，描边/横线用 `color`；两者都可以由顶点着色器
// 根据选中态替换。横线画在圆点下方，圆点覆盖横线起点。
@fragment
fn fs_main_velocity(in: VertexOutput) -> @location(0) vec4<f32> {
    let p = (in.uv - 0.5) * in.half_size * 2.0;
    let r = max(in.radius, 2.0);
    let border = max(in.border_width, 1.0);

    // 圆心由顶点阶段传入 quad 局部坐标（quad 左缘被视口裁剪时仍保持真实位置）。
    let mode = in.fill_ratio;
    let draw_circle = abs(mode - 2.0) > 0.5;
    let draw_line = abs(mode - 3.0) > 0.5;
    let center = vec2<f32>(in.label_rect.x, 0.0);
    let d = length(p - center);

    // 圆点：外圈描边 + 内部填充。
    var outer = 0.0;
    var inner = 0.0;
    if (draw_circle) {
        outer = 1.0 - smoothstep(r - 0.5, r + 0.5, d);
        let inner_r = max(r - border, 0.0);
        inner = 1.0 - smoothstep(inner_r - 0.5, inner_r + 0.5, d);
    }
    let border_a = max(outer - inner, 0.0);
    let fill_a = inner;

    // gate 横线：从圆心到实际音符终点（label_rect.y），y=0。
    let line_lo = center.x;
    let line_hi = in.label_rect.y;
    let in_line = select(0.0, 1.0, p.x >= line_lo && p.x <= line_hi);
    let line_d = abs(p.y);
    // 横线使用不透明轨道色，仅边缘覆盖率保留抗锯齿；避免重叠数量与
    // LOD 档位改变透明度叠加深度（核心 alpha 恒为 1）。
    let line_a = select(
        0.0,
        (1.0 - smoothstep(0.5, 1.5, line_d)) * in_line * in.color.a,
        draw_line,
    );

    var rgb = in.color.rgb;
    var alpha = line_a;

    let circle_a = clamp(fill_a + border_a, 0.0, 1.0);
    if circle_a > 0.0 {
        let circle_rgb = (in.fill_color * fill_a + in.color.rgb * border_a)
            / max(fill_a + border_a, 1e-5);
        rgb = mix(rgb, circle_rgb, circle_a);
        alpha = alpha + circle_a * (1.0 - alpha);
    }

    if alpha <= 0.0 {
        discard;
    }
    return vec4(rgb, alpha);
}

// ── Immediate velocity preview (AM drag ghost) ─────────────────────────────
// 独立几何/着色器：使用面板局部逻辑坐标与即时叠加共享 index buffer，
// 外观保持原 egui 预览：gate 线 70% 色、圆点 90% 填充 + 全色描边、选中外环。
struct VelocityGhostInstance {
    @location(0) center: vec2<f32>,
    @location(1) line_to: vec2<f32>,
    @location(2) radius: f32,
    @location(3) color: u32,
    @location(4) ring_color: u32,
    @location(5) flags: u32,
}

struct VelocityGhostOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) @interpolate(flat) base_srgb: vec4<f32>,
    @location(2) @interpolate(flat) ring_srgb: vec4<f32>,
    @location(3) @interpolate(flat) radius: f32,
    @location(4) @interpolate(flat) line_len: f32,
    @location(5) @interpolate(flat) flags: u32,
}

@vertex
fn vs_main_velocity_ghost(
    @builtin(vertex_index) vertex_index: u32,
    instance: VelocityGhostInstance,
) -> VelocityGhostOutput {
    var out: VelocityGhostOutput;
    let r = max(instance.radius, 0.0);
    let margin = r + VELOCITY_GHOST_MARGIN;
    let has_line = (instance.flags & 1u) != 0u;
    let line_len = max(instance.line_to.x - instance.center.x, 0.0);
    let left = instance.center.x - margin;
    let right = max(
        instance.center.x + margin,
        select(instance.center.x + margin, instance.line_to.x + 2.0, has_line),
    );
    let top = instance.center.y - margin;
    let bottom = instance.center.y + margin;

    var pos = array<vec2<f32>, 4>(
        vec2<f32>(left, top),
        vec2<f32>(right, top),
        vec2<f32>(left, bottom),
        vec2<f32>(right, bottom),
    );
    let pixel_pos = pos[vertex_index];
    let ndc_x = (pixel_pos.x / max(u.width, 1.0)) * 2.0 - 1.0;
    let ndc_y = 1.0 - (pixel_pos.y / max(u.height, 1.0)) * 2.0;
    out.clip_position = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.local = pixel_pos - instance.center;
    out.base_srgb = unpack_rgba(instance.color);
    out.ring_srgb = unpack_rgba(instance.ring_color);
    out.radius = r;
    out.line_len = select(-1.0, line_len, has_line);
    out.flags = instance.flags;
    return out;
}

@fragment
fn fs_main_velocity_ghost(in: VelocityGhostOutput) -> @location(0) vec4<f32> {
    let p = in.local;
    let r = max(in.radius, 1.0);
    let d = length(p);
    let base = in.base_srgb;
    // 与原 egui 预览相同的 gamma 空间缩放：gate 线 0.7、圆点填充 0.9。
    let line_color = to_target_space(base * vec4<f32>(0.7, 0.7, 0.7, 0.7));
    let fill_color = to_target_space(base * vec4<f32>(0.9, 0.9, 0.9, 0.9));
    let stroke_color = to_target_space(base);
    let ring_color = to_target_space(in.ring_srgb);

    var premul = vec3<f32>(0.0);
    var alpha = 0.0;

    // gate 横线：1.5px 粗，圆心到 line_to，位于圆点之下。
    if (in.line_len >= 0.0) {
        let cx = clamp(p.x, 0.0, in.line_len);
        let ld = length(p - vec2<f32>(cx, 0.0));
        let cov = clamp(1.25 - ld, 0.0, 1.0) * line_color.a;
        premul = line_color.rgb * cov + premul * (1.0 - cov);
        alpha = cov + alpha * (1.0 - cov);
    }

    // 圆点填充（半径 r）。
    let fill_cov = (1.0 - smoothstep(r - 0.5, r + 0.5, d)) * fill_color.a;
    premul = fill_color.rgb * fill_cov + premul * (1.0 - fill_cov);
    alpha = fill_cov + alpha * (1.0 - fill_cov);

    // 圆点描边：1.0px 粗，居中于半径 r。
    let stroke_cov = clamp(1.0 - abs(d - r), 0.0, 1.0) * stroke_color.a;
    premul = stroke_color.rgb * stroke_cov + premul * (1.0 - stroke_cov);
    alpha = stroke_cov + alpha * (1.0 - stroke_cov);

    // 选中外环：半径 r+1，1.5px 粗，对比色。
    if ((in.flags & 2u) != 0u) {
        let ring_cov = clamp(1.25 - abs(d - (r + 1.0)), 0.0, 1.0) * ring_color.a;
        premul = ring_color.rgb * ring_cov + premul * (1.0 - ring_cov);
        alpha = ring_cov + alpha * (1.0 - ring_cov);
    }

    if (alpha <= 0.0001) {
        discard;
    }
    return vec4<f32>(premul / alpha, alpha);
}

// ── Curve / line pipeline ─────────────────────────────────────────────────
// Renders automation segments as per-pixel SDF lines / anchors.
// CPU pushes one CurveInstance per segment; the fragment shader computes
// the per-pixel distance to the line segment via sd_line.
// Bézier curves are flattened into a polyline of line instances on the CPU
// (one per screen pixel column), so no GPU-side curve evaluation is needed.

/// Distance from point `p` to line segment `a → b`.
fn sd_line(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let h = clamp(dot(pa, ba) / max(dot(ba, ba), 1e-8), 0.0, 1.0);
    return length(pa - ba * h);
}

fn world_curve_x(tick_rel: f32) -> f32 {
    // 先做 u32 整数差求快照原点相对视口原点的距离，再加实例相对 tick（f32）。
    // 这样高 PPQ / 大 tick 不丢精度，也不限制工程时间轴最大 tick。
    let origin_diff = tick_delta_f32(u.automation_tick_origin, u.tick_origin);
    return (u.keyboard_width - u.scroll_x)
        + (origin_diff + tick_rel) * u.pixels_per_tick;
}

fn world_curve_point(
    tick_rel: f32,
    value_norm: f32,
    y_offset: f32,
    y_height: f32,
) -> vec2<f32> {
    let x = world_curve_x(tick_rel);
    // value_norm = value/max_val；u.value_scroll 在曲线路径下也按 max_val 归一化。
    let y_norm = 1.0 - (value_norm - u.value_scroll) * u.value_zoom;
    let y = y_offset + y_height * y_norm - u.scroll_y;
    return vec2<f32>(x, y);
}

@vertex
fn vs_main_curve(
    @builtin(vertex_index) vertex_index: u32,
    instance: CurveInstance,
) -> CurveOutput {
    let is_world = (instance.shape & 0x200u) != 0u;
    let is_ghost = (instance.shape & 0x100u) != 0u;
    let ghost_offset = select(vec2<f32>(0.0), vec2<f32>(u.ghost_dx, u.ghost_dy), is_ghost);
    var p0: vec2<f32>;
    var p3: vec2<f32>;
    if is_world {
        p0 = world_curve_point(
            instance.endp.x,
            instance.endp.y,
            instance.y_offset,
            instance.y_height,
        );
        p3 = world_curve_point(
            instance.endp.z,
            instance.endp.w,
            instance.y_offset,
            instance.y_height,
        );
    } else {
        p0 = instance.endp.xy + ghost_offset;  // P0
        p3 = instance.endp.zw + ghost_offset;  // P3
    }

    // AABB 包含 P0, P3（对 circle/square/hollow，全部重合）
    let pad = instance.thickness + 1.0;
    let min_x = min(p0.x, p3.x) - pad;
    let max_x = max(p0.x, p3.x) + pad;
    let min_y = min(p0.y, p3.y) - pad;
    let max_y = max(p0.y, p3.y) + pad;

    var pos = array<vec2<f32>, 6>(
        vec2<f32>(max_x, min_y),
        vec2<f32>(max_x, max_y),
        vec2<f32>(min_x, min_y),
        vec2<f32>(max_x, max_y),
        vec2<f32>(min_x, max_y),
        vec2<f32>(min_x, min_y),
    );

    let p = pos[vertex_index];
    let ndc_x = (p.x / u.width) * 2.0 - 1.0;
    let ndc_y = 1.0 - (p.y / u.height) * 2.0;

    var out: CurveOutput;
    out.clip_position = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.local = p;
    out.p0 = p0;
    out.p3 = p3;
    out.thickness = instance.thickness;
    out.shape = instance.shape & 0xFFu;
    out.is_world = u32(is_world);

    out.color = to_target_space(unpack_rgba(instance.rgba));
    return out;
}

@fragment
fn fs_main_curve(in: CurveOutput) -> @location(0) vec4<f32> {
    return vec4<f32>(in.color.rgb, in.color.a * curve_coverage(in));
}

// 折叠预览叠加层：预乘 alpha 输出，配合 Max 混合实现「整层 0.35 不透明度、
// 重叠不加深」。同一轨所有折叠 lane 共享 track 颜色，Max 即取并集覆盖。
@fragment
fn fs_main_curve_premul(in: CurveOutput) -> @location(0) vec4<f32> {
    let a = in.color.a * curve_coverage(in);
    return vec4<f32>(in.color.rgb * a, a);
}

/// 曲线/线段/锚点的覆盖度 alpha（0..1，含 1px AA）。
fn curve_coverage(in: CurveOutput) -> f32 {
    let p = in.local;
    if (in.is_world != 0u && p.x < u.keyboard_width) {
        return 0.0;
    }

    var d: f32;
    if (in.shape == 1u) {
        // Filled circle: distance from center minus radius.
        d = length(p - in.p0) - in.thickness;
    } else if (in.shape == 2u) {
        // Filled square (axis-aligned box SDF).
        let q = abs(p - in.p0) - in.thickness;
        d = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0);
    } else if (in.shape == 3u) {
        // Hollow circle (ring): outer radius = thickness, ring width = 1.5px.
        let r = length(p - in.p0);
        let ring_width = 1.5;
        let inner = in.thickness - ring_width;
        d = max(r - in.thickness, inner - r);
    } else if (in.shape == 4u) {
        // Filled diamond (L1 ball SDF): half-diagonal = thickness.
        let q = abs(p - in.p0);
        d = q.x + q.y - in.thickness;
    } else {
        // shape == 0: line segment (Bézier curves are flattened on CPU).
        d = sd_line(p, in.p0, in.p3);
    }

    // 约 1 个物理像素的抗锯齿。`in.local` / uniforms 使用逻辑坐标，
    // fwidth(d) 会随 DPR 自动换算；固定 1.0 在高 DPI 上会把小圆环糊得过宽。
    let fw = max(fwidth(d), 0.0001);
    let aa = fw * 0.5;
    // shape 0（曲线/线段）: d 是到曲线的 unsigned 距离（≥0）。
    // shape 1/2/3/4（圆/方/环/菱形）: d 是 signed distance（d=0 在几何边界）。
    if (in.shape == 0u) {
        return 1.0 - smoothstep(in.thickness - aa, in.thickness + aa, d);
    }
    return 1.0 - smoothstep(-aa, aa, d);
}
// ── 全屏占位几何：时间戳收尾标记 pass 使用，不写可见像素 ──
@vertex
fn vs_clear(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    var pos = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
    );
    // 局部矩形清屏同时写深度=1（最远），让该矩形内音符重新按深度排序。
    return vec4<f32>(pos[vi], 1.0, 1.0);
}

@fragment
fn fs_clear() -> @location(0) vec4<f32> {
    return vec4<f32>(0.0, 0.0, 0.0, 0.0);
}
