// GPU compute cull for NoteInstance (12 bytes each).
//
// Per-key architecture: each MIDI key (0..255) has its own resident
// `all_notes` storage buffer; visible indices and draw args are written into
// per-frame slices of the local candidate workspace (candidate_chunks chunks,
// only viewport-intersecting chunks dispatched).
//
// Output: fixed-slot sparse, **two-way partitioned by track selection**.
// Candidate chunk `wg` writes its visible indices to the fixed slots
// [wg*256, wg*256+256) of the bound `visible_indices` slice, unselected tracks
// first then selected tracks (each in input order via a workgroup prefix sum).
// Thread 0 writes two draw args:
//   A (unselected) at draw_args[wg]                    → first_instance = wg*256
//   B (selected)   at draw_args[wg + candidate_chunks] → first_instance = wg*256 + n0
// where n0 = unselected visible count in the chunk. The host draws list A for
// all chunks first, then list B — so every selected-track note lands on top of
// every unselected note (global z priority), not just within a chunk.
//
// Within each group, the workgroup prefix sum (Hillis-Steele scan) writes
// visible indices and chunk draw args in reverse input order (= descending
// tick order), so the topmost (last drawn in the old forward order) note is
// submitted first. Together with the monotonic depth encoding in shader.wgsl
// this lets early-Z / TBDR hidden-surface removal discard occluded fragments
// while the final pixels stay identical to forward overdraw; within a frame
// there is still no atomics or scheduling dependence.
//
// The vertex stage reads back the full NoteInstance from `all_instances`
// (bound via the same per-key bind group, @group(1) in shader.wgsl) using
// the 4-byte index — visible slots are 1/3 the size of the data itself.

struct Uniforms {
    width: f32,
    height: f32,
    scroll_x: f32,
    scroll_y: f32,
    pixels_per_tick: f32,
    key_height: f32,
    keyboard_width: f32,
    mode: u32,
    min_border_width: f32,
    track_count: u32,
    sel_rect_count: u32,
    note_outline: u32,
    lane_height: f32,
    value_zoom: f32,
    value_scroll: f32,
    orientation: u32,
    // 以下与 shader.wgsl / Rust `Uniforms` 同序（256 键 + 调式折叠）。
    filter_key: u32,
    filter_track: u32,
    filter_velocity: u32,
    filter_gate_lo: u32,
    filter_gate_hi: u32,
    filter_flags: u32,
    exclude_mask: u32,
    dark_theme: u32,
    ghost_dx: f32,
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
    velocity_marker_radius: f32,
    velocity_line_width: f32,
    unfilled_factor: f32,
    viewport_scale_x: f32,
    viewport_scale_y: f32,
    cull_clip_min_x: f32,
    cull_clip_max_x: f32,
    // 256 键 → 行号表（每 vec4 打包 4 个键；隐藏键 = HIDDEN_ROW）。
    row_map: array<vec4<u32>, 64>,
};

fn tick_delta_f32(tick: u32, origin: u32) -> f32 {
    if tick >= origin {
        return f32(tick - origin);
    }
    return -f32(origin - tick);
}

const HIDDEN_ROW: u32 = 0xFFFFFFFFu;

fn pr_key_row(key: u32) -> u32 {
    return u.row_map[key >> 2u][key & 3u];
}

/// PR 音高行底部像素 y（横向：`top + key_height`）。
fn pr_key_bottom(key: u32) -> f32 {
    return pr_key_px(key).x + u.key_height;
}

/// PR 音高行 → `(top, height)` 像素（横向 y / 纵向 x）。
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


struct NoteInstance {
    start_tick: u32,
    end_tick: u32,
    packed: u32, // key|track|vel
};

struct DrawIndexedIndirectArgs {
    index_count: u32,     // 6 (two triangles per note, shared index buffer)
    instance_count: u32,
    first_index: u32,     // 0
    base_vertex: i32,     // 0
    first_instance: u32,  // chunk * 256 (first sparse slot of this chunk)
};

// Per-key dispatch info (binding 4). Host-written every frame; shares the
// 256-byte slot with the dispatch_workgroups_indirect args (first 12 bytes).
// c_lo is the first dispatched chunk of the frame: chunk c of the key covers
// notes [c*256, min((c+1)*256, count)), contiguous, so the input index is
// computed directly — no lookup table.
struct DispatchInfo {
    wg_x: u32,
    wg_y: u32,
    wg_z: u32,
    count: u32,
    c_lo: u32,
    // 本帧该 key 实际派发的候选 chunk 数（局部工作区容量/两段 args 偏移依据）。
    candidate_chunks: u32,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var<storage, read> all_instances: array<NoteInstance>;
// 可见索引缓冲：每槽 4B（u32），存「该 key 的 all_instances 内的本地索引」。
// 顶点阶段从 @group(1) 的 all_instances 间接读回完整数据。
@group(0) @binding(2) var<storage, read_write> visible_indices: array<u32>;
@group(0) @binding(3) var<storage, read_write> draw_args: array<DrawIndexedIndirectArgs>;
@group(0) @binding(4) var<storage, read> dispatch_info: DispatchInfo;
// Per-track visibility bitmask (1 bit per track). Track 显隐变化时由宿主写入；
// track 显隐全量重建期间，旧 buffer + 此 mask 双重过滤保证显示正确。
@group(0) @binding(5) var<storage, read> track_mask: array<u32>;
// Per-track selection bitmask (1 bit per track)。选中轨道置顶：cull 把可见
// 实例二分为「未选中组 / 选中组」，宿主先画未选中、再画选中（全局置顶）。
@group(0) @binding(6) var<storage, read> track_selected_mask: array<u32>;

// Workgroup shared memory for the two prefix sums.
// After the scan, wg_prefix[i] = unselected visible count in [0..=i];
// wg_sel[i] = selected visible count in [0..=i].
var<workgroup> wg_prefix: array<u32, 256>;
var<workgroup> wg_sel: array<u32, 256>;

@compute @workgroup_size(256)
fn main(
    @builtin(workgroup_id) wg_id: vec3<u32>,
    @builtin(local_invocation_id) local_id: vec3<u32>,
) {
    // Chunk = c_lo + global workgroup id; workgroups beyond 65535 are packed
    // into wg_id.y by the host's dispatch args (wg_y = ceil(count/65535)).
    let wg = wg_id.x + wg_id.y * 65535u;
    // 输出工作区按局部 chunk 编号 wg 写入；源数据仍按全曲 chunk 读 c_lo + wg，
    // 局部索引只是源数组下标（顶点阶段仍从全曲 all_instances 取 NoteInstance）。
    if wg >= dispatch_info.candidate_chunks {
        return;
    }
    let out_chunk = wg;
    let src_chunk = dispatch_info.c_lo + wg;
    let index = src_chunk * 256u + local_id.x;
    // `count` is the note count at upload time (host-written in the dispatch
    // args slot). The buffer capacity can exceed it (grown buffers, shrunk
    // keys), and the tail holds stale/uninitialized data — culling those would
    // render ghost notes, so the scan bound must be `count`, not arrayLength.
    let in_range = index < dispatch_info.count;

    var visible: u32 = 0u;
    var selected: u32 = 0u;

    if in_range {
        let inst = all_instances[index];
        // tick 最高位可能是 selected/ghost 标志（ghost 层不进 cull，仍防御性掩码）。
        let start_tick = inst.start_tick & 0x7FFFFFFFu;
        let end_tick = inst.end_tick & 0x7FFFFFFFu;
        let packed = inst.packed;
        // key 9 位（256 键）| track 16 位。
        let key = packed & 0x1FFu;
        let track = (packed >> 9u) & 0xFFFFu;
        // Track 显隐 mask：隐藏轨道的音符直接跳过。mask 始终反映当前
        // track_visible（上传数据也按构建时的 track_visible 过滤过），
        // 双重过滤无害——这是「后台重建期间显示不闪错」的保证。
        let track_visible = (track_mask[track >> 5u] & (1u << (track & 31u))) != 0u;

        // Raw-layer hidden flag (bit31 of end_tick): skip without moving/copying.
        let hidden = (inst.end_tick & 0x80000000u) != 0u;
        // Skip zero-length notes (deleted/placeholder)
        if !hidden && track_visible && end_tick > start_tick {
            if u.orientation == 1u {
                // 纵向瀑布流：音高沿 X（折叠后的行位置），时间沿 Y。
                let kpx = pr_key_px(key);
                let key_x = kpx.x;
                let key_x_right = key_x + kpx.y;
                let tick_y =
                    tick_delta_f32(start_tick, u.tick_origin) * u.pixels_per_tick - u.scroll_y;
                let tick_y_bottom =
                    tick_delta_f32(end_tick, u.tick_origin) * u.pixels_per_tick - u.scroll_y;
                if key_x_right >= 0.0 && key_x <= u.width && tick_y_bottom >= 0.0 && tick_y <= u.height
                {
                    visible = 1u;
                }
            } else {
                let ppu = u.pixels_per_tick;
                let x_offset = u.keyboard_width - u.scroll_x;

                // X bounds in pixels. 视口左边界 = keyboard_width（键盘列/轨道面板列
                // 由 egui 层绘制，音符不画到其下方，避免浪费填充率）。
                let pixel_x = x_offset + tick_delta_f32(start_tick, u.tick_origin) * ppu;
                let pixel_right = x_offset + tick_delta_f32(end_tick, u.tick_origin) * ppu;
                // 与 shader.wgsl 横向 PR 连续世界几何一致：最小 2px 可视宽度
                // 从真实起点向右延展，视口左缘不截断音符本体。
                var x_visible = pixel_right >= u.keyboard_width && pixel_x <= u.width;
                if u.mode == 1u {
                    let note_w = max(f32(end_tick - start_tick) * ppu, 2.0);
                    x_visible = pixel_x + note_w > u.keyboard_width && pixel_x < u.width;
                    if u.cull_clip_max_x > u.cull_clip_min_x {
                        x_visible = x_visible
                            && pixel_x + note_w > u.cull_clip_min_x
                            && pixel_x < u.cull_clip_max_x;
                    }
                }

                if x_visible {
                    // Y bounds in pixels
                    var pixel_y: f32;
                    var pixel_bottom: f32;

                    if u.mode == 1u {
                        // PR: 256 键 + 调式折叠后的行位置
                        pixel_bottom = pr_key_bottom(key);
                        pixel_y = pr_key_px(key).x;
                    } else {
                        // AR: lane_height based
                        // 音域与 shader.wgsl 一致：常规 128，扩展音域 256。
                        let lh = u.lane_height;
                        let lh_per_key = lh / max(f32(u.key_count), 1.0);
                        pixel_bottom = -u.scroll_y + lh - f32(key) * lh_per_key + f32(track) * lh;
                        pixel_y = -u.scroll_y + lh - (f32(key) + 1.0) * lh_per_key + f32(track) * lh;
                    }

                    if pixel_bottom >= 0.0 && pixel_y <= u.height {
                        visible = 1u;
                    }
                }
            }
        }
        if visible == 1u {
            selected = select(0u, 1u, (track_selected_mask[track >> 5u] & (1u << (track & 31u))) != 0u);
        }
    }

    // Phase 1: two inclusive prefix sums (Hillis-Steele scan, 8 steps for 256
    // threads). wg_prefix = unselected visible count in [0..=i]; wg_sel =
    // selected visible count in [0..=i]. Selected tracks are partitioned to the
    // back of the chunk's slots so the host can draw all unselected chunks
    // before all selected chunks (global selected-on-top).
    wg_prefix[local_id.x] = visible & (1u - selected);
    wg_sel[local_id.x] = visible & selected;
    workgroupBarrier();

    var stride: u32 = 1u;
    while stride < 256u {
        var val0: u32 = 0u;
        var val1: u32 = 0u;
        if local_id.x >= stride {
            val0 = wg_prefix[local_id.x - stride];
            val1 = wg_sel[local_id.x - stride];
        }
        workgroupBarrier();
        wg_prefix[local_id.x] += val0;
        wg_sel[local_id.x] += val1;
        workgroupBarrier();
        stride *= 2u;
    }

    // Phase 2: thread 0 writes this chunk's two draw args lists (A = unselected
    // at relative index `wg`, B = selected at `wg + candidate_chunks`), so list B
    // sits after list A in the workspace args slice. Visible threads write to
    // fixed sparse slots relative to the workspace visible slice: unselected at
    // wg*256 + rank - 1, selected at wg*256 + n0 + rank - 1. The slice capacity
    // is candidate_chunks * 256, so these slots are always in range.
    let n0 = wg_prefix[255u];
    let n1 = wg_sel[255u];
    let candidate_chunks = dispatch_info.candidate_chunks;
    let draw_slot = candidate_chunks - 1u - out_chunk;
    if local_id.x == 0u {
        draw_args[draw_slot] = DrawIndexedIndirectArgs(6u, n0, 0u, 0i, out_chunk * 256u);
        draw_args[draw_slot + candidate_chunks] =
            DrawIndexedIndirectArgs(6u, n1, 0u, 0i, out_chunk * 256u + n0);
    }
    if visible == 1u {
        var dst: u32;
        if selected == 1u {
            // 槽位内按输入索引降序排列：先画最上层（原顺序最后绘制）的音符。
            dst = out_chunk * 256u + n0 + (n1 - wg_sel[local_id.x]);
        } else {
            dst = out_chunk * 256u + (n0 - wg_prefix[local_id.x]);
        }
        visible_indices[dst] = index;
    }
}



// ── GPU 同几何重音压紧（实验：仅 D 局部工作区启用） ─────────────────────────
// 几何键 = 同 key buffer 内的 (raw start_tick, raw end_tick)。输入按 start 排序、
// 同起点按 end 降序，故同几何在输入顺序中连续；显隐/选中置顶在每帧 shader 内
// 重新判定，不删除工程数据，也不缓存世界坐标覆盖。
// 1) prepass：每个 256-note chunk 记录首几何及首几何内可见的
//    unselected/selected 标志，供前一块处理跨 256 跨块重音。
// 2) main_compact：块内按 run 保留最后可见的选中音符；无选中时保留最后可见的
//    未选音符；跨块链中若下一块首几何同几何且有可见层，则跳过当前块尾几何的
//    可见输出（只保留链上最后一个可见块），像素顺序与未压紧一致。
var<workgroup> prep_flags: atomic<u32>;

fn note_track_selected(inst: NoteInstance) -> bool {
    let track = (inst.packed >> 9u) & 0xFFFFu;
    return (track_selected_mask[track >> 5u] & (1u << (track & 31u))) != 0u;
}

fn note_classify(inst: NoteInstance) -> u32 {
    // bit0 = visible，bit1 = selected track（仅 visible 时有效）
    let start_tick = inst.start_tick & 0x7FFFFFFFu;
    let end_tick = inst.end_tick & 0x7FFFFFFFu;
    if (inst.end_tick & 0x80000000u) != 0u {
        return 0u;
    }
    let packed = inst.packed;
    let key = packed & 0x1FFu;
    let track = (packed >> 9u) & 0xFFFFu;
    let track_visible = (track_mask[track >> 5u] & (1u << (track & 31u))) != 0u;
    if !track_visible || end_tick <= start_tick {
        return 0u;
    }
    let ppu = u.pixels_per_tick;
    if u.orientation == 1u {
        let kpx = pr_key_px(key);
        let key_x = kpx.x;
        let key_x_right = key_x + kpx.y;
        let tick_y = tick_delta_f32(start_tick, u.tick_origin) * ppu - u.scroll_y;
        let tick_y_bottom = tick_delta_f32(end_tick, u.tick_origin) * ppu - u.scroll_y;
        if !(key_x_right >= 0.0 && key_x <= u.width && tick_y_bottom >= 0.0 && tick_y <= u.height) {
            return 0u;
        }
    } else {
        let x_offset = u.keyboard_width - u.scroll_x;
        let pixel_x = x_offset + tick_delta_f32(start_tick, u.tick_origin) * ppu;
        let pixel_right = x_offset + tick_delta_f32(end_tick, u.tick_origin) * ppu;
        if !(pixel_right >= u.keyboard_width && pixel_x <= u.width) {
            return 0u;
        }
        var pixel_y: f32;
        var pixel_bottom: f32;
        if u.mode == 1u {
            pixel_bottom = pr_key_bottom(key);
            pixel_y = pr_key_px(key).x;
        } else {
            let lh = u.lane_height;
            let lh_per_key = lh / max(f32(u.key_count), 1.0);
            pixel_bottom = -u.scroll_y + lh - f32(key) * lh_per_key + f32(track) * lh;
            pixel_y = -u.scroll_y + lh - (f32(key) + 1.0) * lh_per_key + f32(track) * lh;
        }
        if !(pixel_bottom >= 0.0 && pixel_y <= u.height) {
            return 0u;
        }
    }
    return select(1u, 3u, note_track_selected(inst));
}

@compute @workgroup_size(256)
fn prepass(
    @builtin(workgroup_id) wg_id: vec3<u32>,
    @builtin(local_invocation_id) local_id: vec3<u32>,
) {
    let wg = wg_id.x + wg_id.y * 65535u;
    let candidate_chunks = dispatch_info.candidate_chunks;
    if wg >= candidate_chunks {
        return;
    }
    let source_chunk = dispatch_info.c_lo + wg;
    let base = source_chunk * 256u;
    if local_id.x == 0u {
        atomicStore(&prep_flags, 0u);
    }
    workgroupBarrier();
    if base < dispatch_info.count {
        let lead = all_instances[base];
        let lead_start = lead.start_tick & 0x7FFFFFFFu;
        let lead_end = lead.end_tick & 0x7FFFFFFFu;
        let idx = base + local_id.x;
        if idx < dispatch_info.count {
            let inst = all_instances[idx];
            let st = inst.start_tick & 0x7FFFFFFFu;
            let et = inst.end_tick & 0x7FFFFFFFu;
            if st == lead_start && et == lead_end {
                let state = note_classify(inst);
                if (state & 1u) != 0u {
                    let flag = select(1u, 2u, (state & 2u) != 0u);
                    atomicOr(&prep_flags, flag);
                }
            }
        }
        workgroupBarrier();
        if local_id.x == 0u {
            let flags = atomicLoad(&prep_flags);
            draw_args[2u * candidate_chunks + wg] =
                DrawIndexedIndirectArgs(lead_start, lead_end, flags, 0i, 0u);
        }
    } else {
        workgroupBarrier();
        if local_id.x == 0u {
            draw_args[2u * candidate_chunks + wg] = DrawIndexedIndirectArgs(0u, 0u, 0u, 0i, 0u);
        }
    }
}

var<workgroup> cmp_start: array<u32, 256>;
var<workgroup> cmp_end: array<u32, 256>;
var<workgroup> cmp_run: array<u32, 256>;
var<workgroup> cmp_last_sel: array<atomic<u32>, 256>;
var<workgroup> cmp_last_unsel: array<atomic<u32>, 256>;

@compute @workgroup_size(256)
fn main_compact(
    @builtin(workgroup_id) wg_id: vec3<u32>,
    @builtin(local_invocation_id) local_id: vec3<u32>,
) {
    let wg = wg_id.x + wg_id.y * 65535u;
    let candidate_chunks = dispatch_info.candidate_chunks;
    if wg >= candidate_chunks {
        return;
    }
    let out_chunk = wg;
    let src_chunk = dispatch_info.c_lo + wg;
    let index = src_chunk * 256u + local_id.x;
    let in_range = index < dispatch_info.count;
    let state = select(0u, note_classify(all_instances[index]), in_range);
    let original_visible = (state & 1u) != 0u;
    let selected = (state & 2u) != 0u;
    var st = 0xFFFFFFFFu;
    var et = 0xFFFFFFFFu;
    if in_range {
        st = all_instances[index].start_tick & 0x7FFFFFFFu;
        et = all_instances[index].end_tick & 0x7FFFFFFFu;
    }
    cmp_start[local_id.x] = st;
    cmp_end[local_id.x] = et;
    cmp_run[local_id.x] = 0u;
    atomicStore(&cmp_last_sel[local_id.x], 0u);
    atomicStore(&cmp_last_unsel[local_id.x], 0u);
    workgroupBarrier();

    if in_range {
        var boundary = 1u;
        if local_id.x > 0u {
            if cmp_start[local_id.x - 1u] == st && cmp_end[local_id.x - 1u] == et {
                boundary = 0u;
            }
        }
        cmp_run[local_id.x] = boundary;
    }
    workgroupBarrier();
    var stride = 1u;
    while stride < 256u {
        var add = 0u;
        if local_id.x >= stride {
            add = cmp_run[local_id.x - stride];
        }
        workgroupBarrier();
        cmp_run[local_id.x] += add;
        workgroupBarrier();
        stride *= 2u;
    }
    let run_id = select(0u, cmp_run[local_id.x] - 1u, in_range);
    if in_range && original_visible {
        if selected {
            atomicMax(&cmp_last_sel[run_id], local_id.x + 1u);
        } else {
            atomicMax(&cmp_last_unsel[run_id], local_id.x + 1u);
        }
    }
    workgroupBarrier();

    var keep = false;
    if original_visible {
        let last_sel = atomicLoad(&cmp_last_sel[run_id]);
        let last_unsel = atomicLoad(&cmp_last_unsel[run_id]);
        if selected {
            keep = local_id.x + 1u == last_sel;
        } else {
            keep = last_sel == 0u && local_id.x + 1u == last_unsel;
        }
        if keep {
            let chunk_base = src_chunk * 256u;
            let chunk_end = min((src_chunk + 1u) * 256u, dispatch_info.count);
            if chunk_end > chunk_base && out_chunk + 1u < candidate_chunks {
                let tail = all_instances[chunk_end - 1u];
                let tail_start = tail.start_tick & 0x7FFFFFFFu;
                let tail_end = tail.end_tick & 0x7FFFFFFFu;
                if st == tail_start && et == tail_end {
                    let next_info = draw_args[2u * candidate_chunks + out_chunk + 1u];
                    if next_info.index_count == st && next_info.instance_count == et {
                        let flags = next_info.first_index;
                        let next_any = (flags & 3u) != 0u;
                        let next_sel = (flags & 2u) != 0u;
                        if selected {
                            if next_sel {
                                keep = false;
                            }
                        } else if next_any {
                            keep = false;
                        }
                    }
                }
            }
        }
    }

    let visible = keep;
    let vis_u = select(0u, 1u, visible);
    wg_prefix[local_id.x] = vis_u & (1u - select(0u, 1u, selected));
    wg_sel[local_id.x] = vis_u & select(0u, 1u, selected);
    workgroupBarrier();

    var stride2 = 1u;
    while stride2 < 256u {
        var val0 = 0u;
        var val1 = 0u;
        if local_id.x >= stride2 {
            val0 = wg_prefix[local_id.x - stride2];
            val1 = wg_sel[local_id.x - stride2];
        }
        workgroupBarrier();
        wg_prefix[local_id.x] += val0;
        wg_sel[local_id.x] += val1;
        workgroupBarrier();
        stride2 *= 2u;
    }

    let n0 = wg_prefix[255u];
    let n1 = wg_sel[255u];
    let draw_slot = candidate_chunks - 1u - out_chunk;
    if local_id.x == 0u {
        draw_args[draw_slot] = DrawIndexedIndirectArgs(6u, n0, 0u, 0i, out_chunk * 256u);
        draw_args[draw_slot + candidate_chunks] =
            DrawIndexedIndirectArgs(6u, n1, 0u, 0i, out_chunk * 256u + n0);
    }
    if visible {
        var dst: u32;
        if selected {
            dst = out_chunk * 256u + n0 + (n1 - wg_sel[local_id.x]);
        } else {
            dst = out_chunk * 256u + (n0 - wg_prefix[local_id.x]);
        }
        visible_indices[dst] = index;
    }
}
