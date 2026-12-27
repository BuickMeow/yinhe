use std::time::Instant;

use yinhe_types::automation::ParamDevice;
use yinhe_types::{
    AnchorSelection, AutomationLane, AutomationTarget, NoteSource, TimelineViewBase,
};

use super::data_lines;
use super::ghost::{self, AutomationGhost};
use super::velocity_bars;
use crate::layer::layer_cache_key;
use crate::renderer::{InstanceRenderer, VelocityGeometry};
use crate::vertex::Uniforms;
use yinhe_types::AutomationPanelView;

/// ghost 层「无 ghost」时用的固定非零缓存键：首次清空后命中缓存不再上传。
/// 0 保留给「有 ghost」的强制每帧重建语义。
const EMPTY_GHOST_KEY: u64 = 0x9e37_0000_0000_0001;

/// 一次自动化渲染准备的观测数据（AM-0 基线指标）。
#[derive(Clone, Copy, Debug, Default)]
pub struct AutomationPrepStats {
    /// 数据层输入的 lane 数（展开 lane / PR 面板 lane）。
    pub lanes: usize,
    /// 数据层本次扫描的可见事件数（缓存命中时为 0，沿用 `instances` 观察当前层）。
    pub events: usize,
    /// 数据层当前实例数（缓存命中也能读取）。
    pub instances: usize,
    /// 折叠预览叠加层 lane 数。
    pub overlay_lanes: usize,
    /// 折叠预览本次扫描的可见事件数。
    pub overlay_events: usize,
    /// 折叠预览当前实例数。
    pub overlay_instances: usize,
    /// 本次真正重建的曲线层数量（数据层 + 折叠预览层；不含 ghost）。
    pub layers_rebuilt: usize,
    /// 闭包内纯 CPU 构建耗时（毫秒）。
    pub build_ms: f64,
    /// 曲线层上传调用扣除 CPU 构建后的耗时（毫秒，包含 queue.write_buffer）。
    pub upload_ms: f64,
    /// 本次提交的实例字节数。
    pub upload_bytes: u64,
    /// 本次实际写入 GPU buffer 的字节数。
    pub upload_write_bytes: u64,
}

/// Lane 渲染缓存键：各变体命名空间隔离（区间互不重叠），避免不同 target
/// 撞 hash 后复用错误的 GPU 实例。name 不参与（仅显示用）。
///
/// 编码：CC `[0x1_0000, 0x1_007F]`；PitchBend `0x5_0000`；Rpn `[0x2_0000, 0x2_FFFF]`；
/// Nrpn `[0x3_0000, 0x3_FFFF]`；Tempo `u64::MAX`；
/// Param `[0x4_0000_0000, ...]`（内置设备：channel @32 + id；插件乐器：uid @32 + id）。
/// 混音节点/发送目标的缓存键（LC / AP / Master）。
fn channel_id_key(id: yinhe_types::ChannelId) -> u64 {
    match id {
        yinhe_types::ChannelId::Lc(lc) => 0x10_0000 + u64::from(lc.0),
        yinhe_types::ChannelId::Ap(ap) => 0x20_0000 + u64::from(ap.group.0),
        yinhe_types::ChannelId::Master => 0x30_0000,
    }
}

fn target_hash(target: &AutomationTarget) -> u64 {
    match target {
        AutomationTarget::CC { controller } => 0x1_0000 + u64::from(*controller),
        AutomationTarget::PitchBend => 0x5_0000,
        AutomationTarget::Rpn { parameter } => 0x2_0000 + u64::from(*parameter),
        AutomationTarget::Nrpn { parameter } => 0x3_0000 + u64::from(*parameter),
        AutomationTarget::Tempo => u64::MAX,
        AutomationTarget::MixerGain { channel } => 0x7_0000 + channel_id_key(*channel),
        AutomationTarget::MixerPan { channel } => 0x8_0000 + channel_id_key(*channel),
        AutomationTarget::MixerSend { source, target } => {
            0x9_0000 + channel_id_key(*source) + channel_id_key(*target)
        }
        AutomationTarget::InsertParam {
            target, slot, id, ..
        } => 0xA_0000 + channel_id_key(*target) + ((*slot as u64) << 32) + u64::from(*id),
        AutomationTarget::Param { device, id, .. } => match device {
            // 内置设备：通道级。
            ParamDevice::ChannelInstrument { channel } => {
                0x4_0000_0000 + (u64::from(*channel) << 32) + u64::from(*id)
            }
            // 插件乐器：按实例 uid 区分（同通道可叠加多个乐器）。
            ParamDevice::PluginInstrument { uid, .. } => {
                0x8_0000_0000 + (uid.wrapping_shl(32)) + u64::from(*id)
            }
        },
    }
}

/// 固定层跳过键：ghost 覆盖哪条 lane 只需身份（track + target），与每帧
/// 变化的位移/形状补丁无关。固定层在拖拽期间无需逐帧重建。
fn ghost_skip_hash(ghost: Option<&AutomationGhost>) -> u64 {
    match ghost {
        Some(g) => layer_cache_key(&[1, u64::from(g.track), target_hash(&g.target)]),
        None => 0,
    }
}

/// Prepare an automation panel for rendering using the layered cache API.
///
/// Layers:
///   0 = data lines (or velocity bars when target is Velocity, or tempo curve)
///   1 = ghost (拖拽预览)
///
/// Grid lines 不再由 automation 面板绘制：automation 共享 pianoroll 顶部的时间标尺，
/// 标尺已经提供了"线 + 标签"的视觉锚点，面板内不再补 grid。
/// Background + center line 由 egui 在 wgpu 纹理前绘制。
///
/// When `lanes` is empty and the panel target is Velocity, velocity bars are
/// rendered directly from `midi` instead of from an automation lane.
///
/// `show_anchors`: 在每个事件位置画圆形锚点（铅笔工具下显示）。
/// `ghost`: 拖拽预览（Layer 1，有 ghost 时每帧重建，无 ghost 时清空后缓存）。
/// `anchor_selection`: 锚点选中状态（按事件身份/选框判定，选中样式保留轨道色）。
///
/// 返回：本次是否有层真正重建（Layer 0 未命中缓存，或 Layer 1 有 ghost）。
/// 上层据此在无变化时跳过一次离屏 GPU 重画。
///
/// `max_val`: 当前 panel 的值域上界。Tempo 由调用方按实际事件动态计算，
///            其他 target 由调用方按其值域给出。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub fn prepare(
    renderer: &mut InstanceRenderer,
    layer_base: usize,
    width: u32,
    height: u32,
    view: &AutomationPanelView,
    lanes: &[&AutomationLane],
    midi: Option<&dyn NoteSource>,
    track_visible: &[bool],
    track_selected: &std::collections::HashSet<u16>,
    track_colors: &[[f32; 4]],
    min_border_width: f32,
    velocity_marker_radius: f32,
    show_anchors: bool,
    anchor_scale: f32,
    max_val: f32,
    ghost: Option<AutomationGhost>,
    revision: u64,
    anchor_selection: AnchorSelection<'_>,
    selection: Option<&yinhe_core::Selection>,
    exclude_table: &[[u32; 2]],
    exclude_mask: u32,
) -> bool {
    let mut stats = AutomationPrepStats::default();
    prepare_with_stats(
        renderer,
        layer_base,
        width,
        height,
        view,
        lanes,
        midi,
        track_visible,
        track_selected,
        track_colors,
        min_border_width,
        velocity_marker_radius,
        show_anchors,
        anchor_scale,
        max_val,
        ghost,
        revision,
        anchor_selection,
        selection,
        exclude_table,
        exclude_mask,
        &mut stats,
    )
}

/// 与 [`prepare`] 相同，并输出本次准备的观测数据。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub fn prepare_with_stats(
    renderer: &mut InstanceRenderer,
    // 数据层起始下标；桌面面板用 0，Flutter AM 叠加层用 1（0 留给背景）。
    layer_base: usize,
    width: u32,
    height: u32,
    view: &AutomationPanelView,
    lanes: &[&AutomationLane],
    midi: Option<&dyn NoteSource>,
    track_visible: &[bool],
    track_selected: &std::collections::HashSet<u16>,
    track_colors: &[[f32; 4]],
    min_border_width: f32,
    // AM 力度圆点半径（与 shader 的像素空间一致；桌面传 4*ppp，移动端传 6）。
    velocity_marker_radius: f32,
    show_anchors: bool,
    anchor_scale: f32,
    max_val: f32,
    ghost: Option<AutomationGhost>,
    revision: u64,
    anchor_selection: AnchorSelection<'_>,
    selection: Option<&yinhe_core::Selection>,
    exclude_table: &[[u32; 2]],
    exclude_mask: u32,
    stats: &mut AutomationPrepStats,
) -> bool {
    *stats = AutomationPrepStats {
        lanes: lanes.len(),
        ..AutomationPrepStats::default()
    };
    let w = width as f32;
    let h = height as f32;
    let (tick_origin, scroll_x) =
        yinhe_types::split_time_scroll(view.base.scroll_x, view.base.pixels_per_tick);

    // Build track colors in GPU format (vec4) — needed for velocity pipeline
    // which fetches color via `tc[track]` in the shader.
    let tc_colors: Vec<[f32; 4]> = track_colors.to_vec();
    let track_count = tc_colors.len() as u32;

    // 选区变化只重画纹理，不重建力度实例层。
    let selection_hash = selection
        .map(yinhe_core::Selection::state_hash)
        .unwrap_or(0);
    let selection_changed = renderer.velocity_selection_hash() != selection_hash;
    if selection_changed {
        renderer.set_velocity_selection_hash(selection_hash);
    }

    let mut uniforms = Uniforms {
        width: w,
        height: h,
        scroll_x,
        scroll_y: 0.0,
        pixels_per_tick: view.base.pixels_per_tick as f32,
        key_height: 0.0,
        tick_origin,
        keyboard_width: view.base.left_panel_width,
        mode: 0, // pixel mode (automation uses rgba_packed directly)
        min_border_width,
        track_count,       // used by velocity pipeline for tc[track] bounds check
        sel_rect_count: 0, // velocity 选中判定用；普通 lane 忽略
        note_outline: 1,   // unused in pixel mode
        lane_height: 0.0,  // unused in pixel mode
        value_zoom: view.value_zoom,
        value_scroll: view.value_scroll,
        orientation: 0, // automation 面板恒为横向像素模式
        velocity_marker_radius,
        velocity_line_width: (velocity_marker_radius * 0.25).max(1.0),
        ..Default::default()
    };
    uniforms.exclude_mask = exclude_mask;
    if let Some(sel) = selection {
        uniforms.sel_rect_count = sel.rects.len().min(crate::vertex::MAX_SEL_RECTS) as u32;
        crate::pianoroll::fill_selection_filter(&mut uniforms, &sel.filter);
        renderer.upload_selection(&crate::pianoroll::build_selection_uniform(sel));
    } else {
        // 没有选择时显式清空，避免 AM renderer 残留上一次的选中矩形。
        renderer.upload_selection(&bytemuck::Zeroable::zeroed());
    }
    renderer.upload_selection_exclude(exclude_table);
    renderer.upload_uniforms(uniforms);
    renderer.upload_track_colors(&tc_colors);
    // Grid 已迁移到 egui（automation 面板不补 grid，共享 pianoroll 顶部 ruler），
    // wgpu 只剩 data + ghost 两层。
    renderer.ensure_layers(layer_base + 2);

    let vh = view.render_hash();
    let wh = crate::hash_f32s(&[w, h]);
    let snapshot_arc = if view.show_velocity {
        renderer.velocity_snapshot()
    } else {
        None
    };
    let tv_hash = crate::hash_bools(track_visible);
    let velocity_data_key = revision ^ tv_hash.rotate_left(32);
    let (vis_lo, vis_hi) = view.base.visible_tick_range(w);
    let sel_hash = track_selected.iter().fold(0u64, |acc, &t| {
        acc ^ (t as u64).wrapping_mul(0x9e3779b97f4a7c15)
    });
    let velocity_data_identity = layer_cache_key(&[velocity_data_key, sel_hash]);

    // Layer 0: data lines (curve pipeline) — or velocity bars (velocity pipeline)
    // Tempo 走和 CC/PB/RPN 一样的 curve pipeline，由调用方在 `lanes` 中
    // 传入 `conductor.tempo` lane。
    let is_velocity = view.show_velocity;
    let velocity_view_window = is_velocity.then(|| {
        let lo = vis_lo.max(0.0).floor().min(f64::from(u32::MAX)) as u32;
        let hi = vis_hi.max(0.0).ceil().min(f64::from(u32::MAX)) as u32;
        crate::automation::VelocitySummary::view_window(
            view.base.pixels_per_tick as f32,
            lo,
            hi.max(lo.saturating_add(1)),
        )
    });
    let summary_level = snapshot_arc
        .as_ref()
        .filter(|s| s.data_key() == velocity_data_key)
        .and_then(|s| {
            s.summary()
                .level_for_view_or_fallback(view.base.pixels_per_tick as f32, vis_lo, vis_hi)
        });
    let geometry_current = renderer
        .velocity_layer_geometry()
        .is_some_and(|g| g.data_identity == velocity_data_identity);
    let velocity_source = if !is_velocity {
        velocity_bars::VelocityDrawSource::Empty
    } else if let Some((snapshot, level)) = snapshot_arc
        .as_ref()
        .filter(|_| summary_level.is_some())
        .zip(summary_level)
    {
        velocity_bars::VelocityDrawSource::Summary { snapshot, level }
    } else if velocity_view_window.flatten().is_none() {
        velocity_bars::VelocityDrawSource::Raw
    } else if geometry_current {
        velocity_bars::VelocityDrawSource::Retained
    } else {
        velocity_bars::VelocityDrawSource::Empty
    };
    let summary_active = matches!(
        velocity_source,
        velocity_bars::VelocityDrawSource::Summary { .. }
    );
    let summary_geom_key = if summary_active {
        0
    } else {
        layer_cache_key(&[vh, wh])
    };
    // Conductor 颜色跟随主题主文字（text_primary）变化时，track_colors 会改变
    // （曲线颜色烘焙在 CurveInstance 里，不在 tc 缓冲），必须让 bars_key 失效重建
    let tc_hash = {
        let mut h: u64 = 0;
        for c in track_colors {
            h = h
                .wrapping_mul(0x9e3779b97f4a7c15)
                .wrapping_add(crate::hash_f32s(c));
        }
        h
    };
    // ghost_skip_hash：拖拽开始/结束/换 lane 时触发 Layer 0 重建（隐藏或恢复
    // 被覆盖的源 lane）；拖拽过程中位移变化不重建固定层。
    let ghost_lane_hash = ghost_skip_hash(ghost.as_ref());
    // 固定层 lane 内容变化由 revision 检测：所有 lane 编辑路径
    // (add/move/delete/set_shape/arrange_move/apply_automation_delta) 都 bump revision。
    // 拖拽 ghost 时 revision 不变，固定层 cache 复用——正是想要的行为。
    // 之前这里有 O(全事件数) 的 fixed_lanes_hash，与 revision 双重检测，纯冗余，已删除。
    // 选中轨道集合的序无关 hash：影响力度条/曲线的绘制顺序（选中置顶），
    // 选区变化时必须使该层缓存失效。
    let bars_key = layer_cache_key(&[
        summary_geom_key,
        tv_hash,
        tc_hash,
        sel_hash,
        target_hash(&view.selected_target),
        show_anchors as u64,
        crate::hash_f32s(&[anchor_scale]),
        view.show_velocity as u64,
        ghost_lane_hash,
        revision,
        // 摘要世代：后台摘要重建完成时 revision 不一定变化，必须靠它触发
        // 力度条层重建，否则停在旧摘要（滞后一拍，直到视口移动才刷新）。
        renderer.velocity_summary_gen(),
        anchor_selection.state_hash(),
    ]);
    let ghost_base_lane = ghost
        .as_ref()
        .and_then(|g| lanes.iter().copied().find(|l| g.matches_lane(l)));
    let ghost_ref = ghost.as_ref();
    let anchor_selection_for_layer0 = anchor_selection;
    let theme = renderer.theme();

    // Layer 0 是否真正重建（缓存命中时为 false）。上层据此跳过无变化的离屏重画。
    let mut velocity_retained_redraw = false;
    let layer0_rebuilt = if is_velocity {
        // Velocity bars via velocity pipeline (VelocityBarInstance, 16B)
        match velocity_source {
            velocity_bars::VelocityDrawSource::Retained => {
                // Pending：保留同数据身份下上一份有效 GPU 实例，shader 按新 ppu 变换。
                velocity_retained_redraw = true;
                false
            }
            velocity_bars::VelocityDrawSource::Empty => {
                renderer.upload_velocity_layer(layer_base, 0, |_| {});
                renderer.set_velocity_layer_geometry(Some(VelocityGeometry {
                    data_identity: velocity_data_identity,
                    tick_start: 0,
                    tick_end: 0,
                }));
                true
            }
            velocity_bars::VelocityDrawSource::Raw => {
                if let Some(midi) = midi {
                    let rebuilt = renderer.upload_velocity_layer(layer_base, bars_key, |out| {
                        velocity_bars::build_velocity_bars(
                            out,
                            w,
                            midi,
                            view,
                            track_visible,
                            track_selected,
                            velocity_bars::VelocityDrawSource::Raw,
                        );
                    });
                    renderer.set_velocity_layer_geometry(Some(VelocityGeometry {
                        data_identity: velocity_data_identity,
                        tick_start: vis_lo.max(0.0) as u32,
                        tick_end: vis_hi.max(0.0) as u32,
                    }));
                    rebuilt
                } else {
                    renderer.upload_velocity_layer(layer_base, 0, |_| {});
                    renderer.set_velocity_layer_geometry(None);
                    true
                }
            }
            velocity_bars::VelocityDrawSource::Summary { snapshot, level } => {
                if let Some(midi) = midi {
                    let source = velocity_bars::VelocityDrawSource::Summary { snapshot, level };
                    let rebuilt = renderer.upload_velocity_layer(layer_base, bars_key, |out| {
                        velocity_bars::build_velocity_bars(
                            out,
                            w,
                            midi,
                            view,
                            track_visible,
                            track_selected,
                            source,
                        );
                    });
                    let window = snapshot.window();
                    renderer.set_velocity_layer_geometry(Some(VelocityGeometry {
                        data_identity: velocity_data_identity,
                        tick_start: window.tick_lo,
                        tick_end: window.tick_hi,
                    }));
                    rebuilt
                } else {
                    renderer.upload_velocity_layer(layer_base, 0, |_| {});
                    renderer.set_velocity_layer_geometry(None);
                    true
                }
            }
        }
    } else {
        // Data lines + anchors via curve pipeline (CurveInstance)
        // Tempo 与 CC/PB/RPN 共用此路径；max_val 由调用方传入。
        let curve_start = Instant::now();
        let mut curve_build_ms = 0.0f64;
        let rebuilt = renderer.upload_curve_layer(layer_base, bars_key, |out| {
            let build_start = Instant::now();
            // 选中轨道置顶：lane 绘制顺序 = (未选中在前, 选中在后, 组内轨道号大的在前)。
            let mut ordered: Vec<&AutomationLane> = lanes.to_vec();
            ordered.sort_unstable_by(|a, b| {
                let sa = track_selected.contains(&a.track);
                let sb = track_selected.contains(&b.track);
                sa.cmp(&sb).then(b.track.cmp(&a.track))
            });
            let (vis_lo, vis_hi) = view.base.visible_tick_range(w);
            let pad_start = vis_lo.max(0.0) as u32;
            let pad_end = vis_hi.max(0.0) as u32;
            stats.events = ordered
                .iter()
                .filter(|lane| {
                    !ghost_base_lane
                        .is_some_and(|g| g.track == lane.track && g.target == lane.target)
                })
                .map(|lane| lane.events_in_range(pad_start, pad_end).len())
                .sum();
            data_lines::build_data_lines(
                out,
                w,
                h,
                view,
                &ordered,
                max_val,
                track_visible,
                track_colors,
                show_anchors,
                anchor_scale,
                ghost_base_lane,
                anchor_selection_for_layer0,
                data_lines::LINE_ALPHA,
                &theme,
            );
            curve_build_ms = build_start.elapsed().as_secs_f64() * 1000.0;
        });
        if rebuilt {
            stats.layers_rebuilt += 1;
            stats.build_ms += curve_build_ms;
            stats.upload_ms +=
                (curve_start.elapsed().as_secs_f64() * 1000.0 - curve_build_ms).max(0.0);
            if let Some(up) = renderer.curve_layer_upload_stats(layer_base) {
                stats.upload_bytes += up.prepared_bytes;
                stats.upload_write_bytes += up.write_bytes;
            }
        }
        rebuilt
    };
    if is_velocity {
        stats.layers_rebuilt += usize::from(layer0_rebuilt);
        stats.instances = renderer.velocity_markers().len();
    } else {
        stats.instances = renderer.curve_layer_instance_count(layer_base);
    }

    // Velocity 模式 Layer 1 = 选中 marker 置顶层：基础层跳过选中项，由本层
    // 从原始音符重新构建选中集合（LOD 摘要遗漏的选中音符也能显示）。
    // 选区变化只重建本层（key 混入选区指纹），不重建整层未选中 marker。
    // 普通 lane 模式 Layer 1 = ghost 拖拽预览。
    let extra_rebuilt = if is_velocity {
        let selection_geometry =
            selection.is_some_and(|s| !s.rects.is_empty() || s.has_explicit_members());
        let overlay_geom_key = if selection_geometry {
            layer_cache_key(&[vh, wh])
        } else {
            0
        };
        let overlay_key = layer_cache_key(&[bars_key, selection_hash, overlay_geom_key]);
        if let Some(midi) = midi {
            let members_only =
                selection.is_some_and(|s| s.has_explicit_members() && s.rects.is_empty());
            let fallback_markers = if members_only {
                renderer.velocity_markers().to_vec()
            } else {
                Vec::new()
            };
            renderer.upload_velocity_layer(layer_base + 1, overlay_key, |out| {
                if let Some(sel) = selection {
                    if sel.rects.is_empty() {
                        out.extend(fallback_markers.iter().map(|m| {
                            crate::vertex::VelocityBarInstance {
                                // 保留合并线/仅圆点类型位，只叠加选中置顶层位。
                                reserved: (m.reserved & !1) | 1,
                                ..*m
                            }
                        }));
                    } else {
                        velocity_bars::build_selected_velocity_bars(
                            out,
                            w,
                            midi,
                            view,
                            track_visible,
                            sel,
                        );
                    }
                }
            })
        } else {
            let _ = renderer.upload_velocity_layer(layer_base + 1, 0, |_| {});
            false
        }
    } else {
        // 有 ghost 时用 key=0 强制每帧重建；无 ghost 时用固定的非零 key，
        // 首次清空后即命中缓存不再上传。
        renderer.upload_curve_layer(
            layer_base + 1,
            if ghost.is_some() { 0 } else { EMPTY_GHOST_KEY },
            |out| {
                if let (Some(g), Some(base_lane)) = (ghost_ref, ghost_base_lane) {
                    ghost::build_ghost(
                        out,
                        g,
                        base_lane,
                        w,
                        view,
                        max_val,
                        show_anchors,
                        anchor_scale,
                        &theme,
                    );
                }
            },
        )
    };

    layer0_rebuilt || extra_rebuilt || selection_changed || velocity_retained_redraw
}

/// AR 共享纹理中一条可见的自动化 lane。
#[derive(Clone, Copy)]
pub struct ArrAutomationLane<'a> {
    pub lane: &'a AutomationLane,
    /// 子行顶部在 AR 纹理中的 y（像素）。
    pub y_top: f32,
    /// 子行高（= 音轨行高）。
    pub height: f32,
    /// 值域上限（Tempo 由调用方按事件动态算，其他由调用方按其值域给出）。
    pub max_val: f32,
    /// 锚点选中状态（按事件身份/选框判定）。
    pub selection: AnchorSelection<'a>,
    /// 折叠竖线需要隐藏的 tick（拖动 ghost 时原位置的选中锚点）。
    pub skip_ticks: &'a [u32],
    /// 是否绘制锚点/控制点。折叠预览为纯曲线，不画锚点。
    pub show_anchors: bool,
    /// 折叠预览：每个音轨收起时把其全部 lane 以全行高、半透明叠加显示，
    /// 且用「整层固定不透明度」的叠加管线（重叠不加深）。展开时为 false。
    pub translucent: bool,
}

/// 可见 lane 集合 + 位置 hash（混入 AR 自动化数据层的缓存键）。
///
/// 展开/收起只改变行布局，不 bump Document revision；调用方的 offsets_hash
/// 又只在后续轨道偏移变化时改变（单轨展开/收起时不变），因此必须单独检测
/// lane 集合与 y_top，否则缓存不失效、曲线不刷新。
fn lane_set_hash(lanes: &[ArrAutomationLane]) -> u64 {
    lanes.iter().fold(0u64, |acc, l| {
        let mut h = acc
            .wrapping_mul(0x9e3779b97f4a7c15)
            .wrapping_add(target_hash(&l.lane.target))
            .wrapping_mul(0x9e3779b97f4a7c15)
            .wrapping_add(u64::from(l.lane.track))
            .wrapping_mul(0x9e3779b97f4a7c15)
            .wrapping_add(l.y_top.to_bits() as u64)
            .wrapping_mul(0x9e3779b97f4a7c15)
            .wrapping_add(l.selection.state_hash());
        // 拖动 ghost 时 skip_ticks 从空变为选中 tick；不混入 key 的话
        // 折叠层命中缓存，原位置竖线不会被隐藏。
        for &t in l.skip_ticks {
            h = h
                .wrapping_mul(0x9e3779b97f4a7c15)
                .wrapping_add(u64::from(t));
        }
        h
    })
}

/// 构造单条 AR lane 的临时 panel view 并烘焙曲线实例。
///
/// y_offset 把曲线平移到所属子行顶部；`alpha` 为该 lane 的不透明度。
/// 展开 lane（`translucent=false`）走 `build_data_lines`（完整折线 + 锚点）；
/// 折叠预览（`translucent=true`）走 `build_folded_stems`（仅竖线）。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
fn build_lane_data(
    out: &mut Vec<crate::vertex::CurveInstance>,
    l: &ArrAutomationLane<'_>,
    base: &TimelineViewBase,
    width: f32,
    height: f32,
    track_visible: &[bool],
    track_colors: &[[f32; 4]],
    skip_lane: Option<&AutomationLane>,
    alpha: f32,
    anchor_scale: f32,
    theme: &yinhe_theme::GpuTheme,
) {
    let view = AutomationPanelView {
        base: base.clone(),
        panel_height: l.height,
        y_offset: l.y_top,
        selected_target: l.lane.target.clone(),
        show_velocity: false,
        value_zoom: 1.0,
        value_scroll: 0.0,
        ..Default::default()
    };
    if l.translucent {
        // 折叠预览：只画竖线（从基线到值），无横线/锚点。
        data_lines::build_folded_stems(
            out,
            width,
            &view,
            l.lane,
            l.max_val,
            track_visible,
            track_colors,
            alpha,
            l.skip_ticks,
        );
    } else {
        data_lines::build_data_lines(
            out,
            width,
            height,
            &view,
            &[l.lane],
            l.max_val,
            track_visible,
            track_colors,
            l.show_anchors,
            anchor_scale,
            skip_lane,
            l.selection,
            alpha,
            theme,
        );
    }
}

/// 只准备 AR 折叠自动化竖线层（layer 3，普通 alpha 混合）。
///
/// 与 [`prepare_arr_automation`] 的 folded 分支相同，但移动端 AR 背景是不透明
/// 的，不能使用 layer 4 的 Max 预乘 alpha（会被浅色背景吃掉）；这里改用普通
/// alpha 的 Curve 层。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub fn prepare_folded_automation(
    renderer: &mut InstanceRenderer,
    width: f32,
    height: f32,
    base: &TimelineViewBase,
    lanes: &[ArrAutomationLane<'_>],
    track_visible: &[bool],
    track_colors: &[[f32; 4]],
    background: [f32; 4],
    stripe_background: [f32; 4],
    cache_key: u64,
) {
    let tc_hash = {
        let mut h: u64 = 0;
        for c in track_colors {
            h = h
                .wrapping_mul(0x9e3779b97f4a7c15)
                .wrapping_add(crate::hash_f32s(c));
        }
        h
    };
    let bg_hash =
        crate::hash_f32s(&background) ^ crate::hash_f32s(&stripe_background).rotate_left(17);
    let folded_key = layer_cache_key(&[cache_key, tc_hash, bg_hash, lane_set_hash(lanes)]);
    let theme = renderer.theme();
    renderer.upload_curve_layer(3, folded_key, |out| {
        for l in lanes {
            let start = out.len();
            build_lane_data(
                out,
                l,
                base,
                width,
                height,
                track_visible,
                track_colors,
                None,
                data_lines::FOLDED_ALPHA,
                1.0,
                &theme,
            );
            // 预乘到行背景并输出不透明颜色：AA/搭接像素不会重复叠加变深，
            // 视觉上等价于“整层统一 alpha”，同时避免 Max 混合被背景吃掉。
            let bg = if l.lane.track % 2 == 0 {
                stripe_background
            } else {
                background
            };
            for inst in &mut out[start..] {
                let (r, g, b, a) = crate::vertex::unpack_rgba(inst.rgba_packed);
                inst.rgba_packed = crate::vertex::pack_rgba(
                    r * a + bg[0] * (1.0 - a),
                    g * a + bg[1] * (1.0 - a),
                    b * a + bg[2] * (1.0 - a),
                    1.0,
                );
            }
        }
    });
}

/// 只准备 AR 自动化竖线的拖动 ghost（layer 4，普通 alpha）。
///
/// ghost lane 的 `lane.track` 已在调用方改成移动后的目标轨；这里只画事件
/// 竖线，不画横线/锚点。空列表时上传一次空层，清掉上一帧残影。
pub fn prepare_folded_automation_ghost(
    renderer: &mut InstanceRenderer,
    width: f32,
    base: &TimelineViewBase,
    lanes: &[ArrAutomationLane<'_>],
    track_visible: &[bool],
    track_colors: &[[f32; 4]],
) {
    let key = if lanes.is_empty() {
        EMPTY_GHOST_KEY
    } else {
        0 // 拖动中每帧重建
    };
    renderer.upload_curve_layer(4, key, |out| {
        for l in lanes {
            let view = AutomationPanelView {
                base: base.clone(),
                panel_height: l.height,
                y_offset: l.y_top,
                selected_target: l.lane.target.clone(),
                show_velocity: false,
                value_zoom: 1.0,
                value_scroll: 0.0,
                ..Default::default()
            };
            data_lines::build_folded_stems(
                out,
                width,
                &view,
                l.lane,
                l.max_val,
                track_visible,
                track_colors,
                data_lines::LINE_ALPHA,
                &[],
            );
        }
        for inst in out.iter_mut() {
            inst.shape |= crate::vertex::CurveInstance::GHOST_BIT;
        }
    });
}

/// Prepare AR 展开自动化 lane 的曲线渲染（画在 AR 共享走带纹理上）。
///
/// Layers:
///   2 = 展开 lane 数据层（线段 + 锚点，按 cache_key 缓存）
///   3 = ghost（拖拽预览，无缓存，每帧重建）
///   4 = 折叠预览叠加层（收起音轨的全 lane，整层固定不透明度）
///
/// 不碰 uniforms / track_colors：AR 的 view_ui 已上传；curve shader 只用
/// width/height/scroll，与 AR 的 uniforms 兼容。
///
/// cache_key：调用方算（含 render 相关 hash + revision——任何编辑都 bump
/// revision，展开/布局变化进布局 hash）。ghost 覆盖哪条 lane 的身份 hash 在本
/// 函数内部额外混入数据层 key（拖拽不 bump revision，见 prepare 的 ghost_lane_hash）；
/// 可见 lane 集合/位置 hash 也由本函数内部混入（展开/收起不一定改变调用方 hash）。
///
/// ghost：(ghost, y_top, height, max_val)——ghost lane 画在哪个子行。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub fn prepare_arr_automation(
    renderer: &mut InstanceRenderer,
    width: f32,
    height: f32,
    base: &TimelineViewBase,
    lanes: &[ArrAutomationLane],
    track_visible: &[bool],
    track_colors: &[[f32; 4]],
    show_anchors: bool,
    anchor_scale: f32,
    ghost: Option<(AutomationGhost, f32, f32, f32)>,
    cache_key: u64,
) {
    let mut stats = AutomationPrepStats::default();
    prepare_arr_automation_with_stats(
        renderer,
        width,
        height,
        base,
        lanes,
        track_visible,
        track_colors,
        show_anchors,
        anchor_scale,
        ghost,
        cache_key,
        &mut stats,
    );
}

/// 与 [`prepare_arr_automation`] 相同，并输出本次准备的观测数据。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub fn prepare_arr_automation_with_stats(
    renderer: &mut InstanceRenderer,
    width: f32,
    height: f32,
    base: &TimelineViewBase,
    lanes: &[ArrAutomationLane],
    track_visible: &[bool],
    track_colors: &[[f32; 4]],
    show_anchors: bool,
    anchor_scale: f32,
    ghost: Option<(AutomationGhost, f32, f32, f32)>,
    cache_key: u64,
    stats: &mut AutomationPrepStats,
) {
    *stats = AutomationPrepStats::default();
    // ghost_lane_hash：拖拽 ghost 不经 Document 编辑、revision 不 bump，
    // 需单独混入被覆盖 lane 的身份以触发数据层重建（逻辑同 prepare）。
    let ghost_lane_hash = ghost_skip_hash(ghost.as_ref().map(|(g, ..)| g));
    // Conductor 颜色跟随主题主文字变化时，曲线烘焙色需重建（同 prepare 的 tc_hash）
    let tc_hash = {
        let mut h: u64 = 0;
        for c in track_colors {
            h = h
                .wrapping_mul(0x9e3779b97f4a7c15)
                .wrapping_add(crate::hash_f32s(c));
        }
        h
    };
    // 可见 lane 集合 + 位置 hash：展开/收起只改变 AR 行布局，不 bump Document
    // revision；调用方的 offsets_hash 又只在后续轨道偏移变化时改变（单轨展开/
    // 收起时不变）。缺此 hash 会导致数据层缓存不失效（回归：单轨展开/收起
    // 自动化不刷新 GPU、lane 曲线不出现）。
    //
    // 展开 lane（curve 层）与折叠预览（overlay 层）分属两层，各自的缓存键只混入
    // 自己那一半的 lane 集合，避免一边变化导致另一边无谓重建。
    let (expanded, folded): (Vec<_>, Vec<_>) = lanes.iter().copied().partition(|l| !l.translucent);
    // 空 lane 层用稳定键缓存，避免没有展开/折叠自动化时仍随视口哈希每帧
    // 重建空上传；从非空切到空时键不同仍会覆盖清空旧层。
    const EMPTY_CURVE_LAYER_KEY: u64 = 0x9e37_0000_0000_0002;
    let expanded_key = if expanded.is_empty() {
        EMPTY_CURVE_LAYER_KEY
    } else {
        layer_cache_key(&[
            cache_key,
            ghost_lane_hash,
            tc_hash,
            crate::hash_f32s(&[anchor_scale]),
            lane_set_hash(&expanded),
        ])
    };
    let folded_key = if folded.is_empty() {
        EMPTY_CURVE_LAYER_KEY
    } else {
        layer_cache_key(&[cache_key, tc_hash, lane_set_hash(&folded)])
    };

    // 数据层 skip_lane：被 ghost 覆盖的源 lane 由 ghost 层按 patch 重画。
    let skip_lane = ghost.as_ref().and_then(|(g, ..)| {
        lanes
            .iter()
            .find(|l| !l.translucent && g.matches_lane(l.lane))
            .map(|l| l.lane)
    });

    let theme = renderer.theme();
    let (vis_lo, vis_hi) = base.visible_tick_range(width);
    let pad_start = vis_lo.max(0.0) as u32;
    let pad_end = vis_hi.max(0.0) as u32;
    stats.lanes = expanded.len();
    stats.overlay_lanes = folded.len();

    // Layer 2: 展开 lane 数据层——每条可见 lane 构造一个临时 panel view，
    // y_offset 把曲线平移到所属子行顶部（upload_curve_layer 内部已
    // ensure_layer(2, Curve)，无需显式调用）。
    let data_start = Instant::now();
    let mut data_build_ms = 0.0f64;
    let data_rebuilt = renderer.upload_curve_layer(2, expanded_key, |out| {
        let build_start = Instant::now();
        stats.events = expanded
            .iter()
            .filter(|l| {
                track_visible
                    .get(l.lane.track as usize)
                    .copied()
                    .unwrap_or(true)
                    && !skip_lane
                        .is_some_and(|sl| sl.track == l.lane.track && sl.target == l.lane.target)
            })
            .map(|l| l.lane.events_in_range(pad_start, pad_end).len())
            .sum();
        for l in &expanded {
            build_lane_data(
                out,
                l,
                base,
                width,
                height,
                track_visible,
                track_colors,
                skip_lane,
                data_lines::LINE_ALPHA,
                anchor_scale,
                &theme,
            );
        }
        data_build_ms = build_start.elapsed().as_secs_f64() * 1000.0;
    });
    if data_rebuilt {
        stats.layers_rebuilt += 1;
        stats.build_ms += data_build_ms;
        stats.upload_ms += (data_start.elapsed().as_secs_f64() * 1000.0 - data_build_ms).max(0.0);
        if let Some(up) = renderer.curve_layer_upload_stats(2) {
            stats.upload_bytes += up.prepared_bytes;
            stats.upload_write_bytes += up.write_bytes;
        }
    }
    stats.instances = renderer.curve_layer_instance_count(2);

    // Layer 4: 折叠预览叠加层——收起音轨的全部 lane 以全行高、无锚点、整层
    // 固定不透明度叠加（预乘 alpha + Max 混合，重叠不加深）。画在本层之上、
    // 音符层之下。
    let overlay_start = Instant::now();
    let mut overlay_build_ms = 0.0f64;
    let overlay_rebuilt = renderer.upload_curve_overlay_layer(4, folded_key, |out| {
        let build_start = Instant::now();
        stats.overlay_events = folded
            .iter()
            .filter(|l| {
                track_visible
                    .get(l.lane.track as usize)
                    .copied()
                    .unwrap_or(true)
            })
            .map(|l| l.lane.events_in_range(pad_start, pad_end).len())
            .sum();
        for l in &folded {
            build_lane_data(
                out,
                l,
                base,
                width,
                height,
                track_visible,
                track_colors,
                None,
                data_lines::FOLDED_ALPHA,
                1.0,
                &theme,
            );
        }
        overlay_build_ms = build_start.elapsed().as_secs_f64() * 1000.0;
    });
    if overlay_rebuilt {
        stats.layers_rebuilt += 1;
        stats.build_ms += overlay_build_ms;
        stats.upload_ms +=
            (overlay_start.elapsed().as_secs_f64() * 1000.0 - overlay_build_ms).max(0.0);
        if let Some(up) = renderer.curve_layer_upload_stats(4) {
            stats.upload_bytes += up.prepared_bytes;
            stats.upload_write_bytes += up.write_bytes;
        }
    }
    stats.overlay_instances = renderer.curve_layer_instance_count(4);

    // Layer 3: ghost（拖拽预览无缓存；无 ghost 时用稳定键跳过空上传）。
    let ghost_key = if ghost.is_some() { 0 } else { EMPTY_GHOST_KEY };
    renderer.upload_curve_layer(3, ghost_key, |out| {
        if let (Some((g, y_top, h, max_val)), Some(base_lane)) = (ghost.as_ref(), skip_lane) {
            let view = AutomationPanelView {
                base: base.clone(),
                panel_height: *h,
                y_offset: *y_top,
                show_velocity: false,
                value_zoom: 1.0,
                value_scroll: 0.0,
                ..Default::default()
            };
            ghost::build_ghost(
                out,
                g,
                base_lane,
                width,
                &view,
                *max_val,
                show_anchors,
                anchor_scale,
                &theme,
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::{AutomationEvent, SegmentShape};

    /// 回归：切换主题后 Conductor 曲线颜色变化必须使 layer cache 失效
    /// （track_colors 烘焙在 CurveInstance 里，bars_key 必须包含 tc_hash）
    #[test]
    fn automation_bars_key_changes_with_conductor_color() {
        let wh = crate::hash_f32s(&[800.0, 80.0]);
        let tv_hash = crate::hash_bools(&[true, true, true]);
        let target = target_hash(&yinhe_types::AutomationTarget::Tempo);
        let dark = [220.0 / 255.0, 220.0 / 255.0, 220.0 / 255.0, 1.0];
        let light = [30.0 / 255.0, 30.0 / 255.0, 34.0 / 255.0, 1.0];
        let dark_hash = crate::hash_f32s(&dark);
        let light_hash = crate::hash_f32s(&light);
        assert_ne!(
            dark_hash, light_hash,
            "不同 Conductor 颜色 tc_hash 必须不同"
        );
        let vh = 12345u64;
        let bars_dark = layer_cache_key(&[vh, wh, tv_hash, dark_hash, target, 1, 0, 0, 0, 0]);
        let bars_light = layer_cache_key(&[vh, wh, tv_hash, light_hash, target, 1, 0, 0, 0, 0]);
        assert_ne!(
            bars_dark, bars_light,
            "bars_key 必须包含 tc_hash，否则主题切换后曲线沿用旧纹理"
        );
        // AR 数据层同理
        let data_dark = layer_cache_key(&[vh, 0, dark_hash]);
        let data_light = layer_cache_key(&[vh, 0, light_hash]);
        assert_ne!(data_dark, data_light);
    }

    /// 回归：固定层缓存键只随 ghost 覆盖的 lane 身份变化，不随每帧位移变化，
    /// 避免拖拽时整层数据每帧重建。
    #[test]
    fn ghost_skip_hash_is_stable_across_patch_changes() {
        let lane = AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: vec![yinhe_types::AutomationEvent {
                id: 1,
                tick: 40,
                value: 0.5,
                shape: yinhe_types::SegmentShape::Step,
            }],
        };
        let moved_a = AutomationGhost::move_anchor(&lane, 40, 80, 0.5, [1.0; 3]);
        let moved_b = AutomationGhost::move_anchor(&lane, 40, 120, 0.7, [1.0; 3]);
        assert_eq!(
            ghost_skip_hash(Some(&moved_a)),
            ghost_skip_hash(Some(&moved_b)),
            "位移变化不应让固定层重建"
        );
        assert_ne!(ghost_skip_hash(Some(&moved_a)), 0);
        assert_ne!(ghost_skip_hash(None), ghost_skip_hash(Some(&moved_a)));
        let mut other_track = moved_a.clone();
        other_track.track = 1;
        assert_ne!(
            ghost_skip_hash(Some(&moved_a)),
            ghost_skip_hash(Some(&other_track))
        );
        let mut other_target = moved_a.clone();
        other_target.target = AutomationTarget::CC { controller: 8 };
        assert_ne!(
            ghost_skip_hash(Some(&moved_a)),
            ghost_skip_hash(Some(&other_target))
        );
    }

    /// 回归：统一参数模型的 target_hash 命名空间必须隔离。撞 hash 会让
    /// 不同 target 的 lane 复用同一份 GPU 实例缓存（渲染出错的 lane）。
    #[test]
    fn target_hash_namespaces_must_not_collide() {
        let targets = [
            AutomationTarget::CC { controller: 0 },
            AutomationTarget::CC { controller: 127 },
            AutomationTarget::Rpn { parameter: 0 },
            AutomationTarget::Rpn {
                parameter: u16::MAX,
            },
            AutomationTarget::Nrpn { parameter: 0 },
            AutomationTarget::Nrpn {
                parameter: u16::MAX,
            },
            AutomationTarget::Tempo,
            AutomationTarget::Param {
                device: ParamDevice::ChannelInstrument { channel: 0 },
                id: 0,
                name: String::new(),
            },
            AutomationTarget::Param {
                device: ParamDevice::ChannelInstrument { channel: 255 },
                id: u32::MAX,
                name: "内置参数".into(),
            },
            AutomationTarget::Param {
                device: ParamDevice::PluginInstrument { channel: 0, uid: 1 },
                id: 0,
                name: String::new(),
            },
        ];
        for (i, a) in targets.iter().enumerate() {
            for b in &targets[i + 1..] {
                assert_ne!(target_hash(a), target_hash(b), "{a:?} 与 {b:?} 撞 hash");
            }
        }
    }

    /// Param 的 device 类型 / 乐器 uid / id 任一不同都必须区分。
    #[test]
    fn target_hash_param_components_distinguish() {
        let make = |device: ParamDevice, id: u32| AutomationTarget::Param {
            device,
            id,
            name: String::new(),
        };
        let inst = |uid: u64| ParamDevice::PluginInstrument { channel: 0, uid };
        assert_ne!(
            target_hash(&make(inst(1), 1)),
            target_hash(&make(inst(1), 2))
        );
        assert_ne!(
            target_hash(&make(inst(1), 1)),
            target_hash(&make(inst(2), 1))
        );
        assert_ne!(
            target_hash(&make(ParamDevice::ChannelInstrument { channel: 0 }, 3)),
            target_hash(&make(
                ParamDevice::PluginInstrument { channel: 0, uid: 1 },
                3
            ))
        );
    }

    /// 回归：单轨展开/收起自动化（如 CC64 踏板）只改变可见 lane 集合与
    /// y_top，不改变 Document revision、也不改变单轨的 track_offsets。
    /// lane_set_hash 必须随展开/收起变化，否则数据层缓存不失效、曲线不显示。
    #[test]
    fn lane_set_hash_changes_on_expand_collapse() {
        let lane = AutomationLane {
            target: AutomationTarget::CC { controller: 64 },
            track: 0,
            events: Vec::new(),
        };
        let make = |y_top: f32| ArrAutomationLane {
            lane: &lane,
            y_top,
            height: 40.0,
            max_val: 1.0,
            selection: AnchorSelection::None,
            skip_ticks: &[],
            show_anchors: false,
            translucent: true,
        };
        let collapsed = lane_set_hash(&[]);
        let expanded = lane_set_hash(std::slice::from_ref(&make(40.0)));
        assert_ne!(
            collapsed, expanded,
            "展开 lane 后 hash 必须变化（触发数据层重建）"
        );
        let moved = lane_set_hash(std::slice::from_ref(&make(0.0)));
        assert_ne!(expanded, moved, "lane 行位置（y_top）变化必须使 hash 变化");
    }

    fn dense_lane(track: u16, count: usize, step: u32) -> AutomationLane {
        AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track,
            events: (0..count)
                .map(|i| AutomationEvent {
                    id: i as u32 + 1,
                    tick: i as u32 * step,
                    value: ((i * 37) % 101) as f32 / 100.0,
                    shape: SegmentShape::Step,
                })
                .collect(),
        }
    }

    fn bench_line(name: &str, frames: usize, stats: &[AutomationPrepStats], total_ms: &[f64]) {
        let mut total = total_ms.to_vec();
        total.sort_by(|a, b| a.total_cmp(b));
        let pct = |p: f64| total[((total.len() - 1) as f64 * p).round() as usize];
        let rebuilt = stats.iter().filter(|s| s.layers_rebuilt > 0).count();
        let last = stats.last().copied().unwrap_or_default();
        let build_avg = stats.iter().map(|s| s.build_ms).sum::<f64>() / frames as f64;
        let upload_avg = stats.iter().map(|s| s.upload_ms).sum::<f64>() / frames as f64;
        let write_bytes: u64 = stats.iter().map(|s| s.upload_write_bytes).sum();
        println!(
            "[am_bench][{name}] frames={frames} rebuilds={rebuilt} total_ms[p50={:.2} p95={:.2} max={:.2}] build_avg={:.2} upload_avg={:.2} | lanes={} events={} instances={} overlay_lanes={} overlay_events={} overlay_instances={} write_bytes={}",
            pct(0.5),
            pct(0.95),
            total.last().copied().unwrap_or(0.0),
            build_avg,
            upload_avg,
            last.lanes,
            last.events,
            last.instances,
            last.overlay_lanes,
            last.overlay_events,
            last.overlay_instances,
            write_bytes,
        );
    }

    /// AM-0 合成密集 CC 基线：每帧平移都会重建当前 PR/AR 曲线层。
    /// 运行：`cargo test --release -p yinhe-wgpu automation_prepare_bench -- --ignored --nocapture`
    #[test]
    #[ignore = "需要真实/headless GPU（release 运行）"]
    fn automation_prepare_bench() {
        let Some((device, queue)) = crate::cull::tests::headless_device() else {
            eprintln!("[am_bench] no wgpu adapter; skipped");
            return;
        };
        let mut renderer = InstanceRenderer::new(
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        let frames = 120usize;

        // PR AM 面板：8 条 lane × 40k 事件，平移 120 帧。
        let pr_lanes: Vec<AutomationLane> = (0..8).map(|t| dense_lane(t, 40_000, 40)).collect();
        let pr_refs: Vec<&AutomationLane> = pr_lanes.iter().collect();
        let colors: Vec<[f32; 4]> = (0..8)
            .map(|i| [0.2 + i as f32 * 0.08, 0.4, 0.8, 1.0])
            .collect();
        let visible = vec![true; 8];
        let selected = std::collections::HashSet::new();
        let mut view = AutomationPanelView {
            base: TimelineViewBase {
                pixels_per_tick: 0.05,
                scroll_x: 30_000.0,
                scroll_y: 0.0,
                left_panel_width: 60.0,
                dirty: false,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            panel_height: 200.0,
            selected_target: AutomationTarget::CC { controller: 7 },
            show_velocity: false,
            dirty: false,
            value_zoom: 1.0,
            value_scroll: 0.0,
            y_offset: 0.0,
            anchor_sel_rects: Vec::new(),
            anchor_members: None,
            materialized_anchor_rects: 0,
        };
        let mut stats = Vec::with_capacity(frames);
        let mut total_ms = Vec::with_capacity(frames);
        for f in 0..frames {
            view.base.scroll_x = 30_000.0 + f as f64 * 24.0;
            let mut s = AutomationPrepStats::default();
            let t = Instant::now();
            prepare_with_stats(
                &mut renderer,
                0,
                1280,
                200,
                &view,
                &pr_refs,
                None,
                &visible,
                &selected,
                &colors,
                1.0,
                3.0,
                true,
                0.5,
                1.0,
                None,
                1,
                AnchorSelection::None,
                None,
                &[],
                0,
                &mut s,
            );
            total_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            stats.push(s);
        }
        bench_line("pr_am_pan", frames, &stats, &total_ms);

        // AR 折叠预览：32 条 lane × 40k 事件（全部折叠竖线），平移 120 帧。
        let ar_lanes: Vec<AutomationLane> = (0..32).map(|t| dense_lane(t, 40_000, 40)).collect();
        let colors32: Vec<[f32; 4]> = (0..32)
            .map(|i| [0.2 + (i % 8) as f32 * 0.08, 0.4, 0.8, 1.0])
            .collect();
        let visible32 = vec![true; 32];
        let mut base = view.base.clone();
        base.pixels_per_tick = 0.05;
        base.left_panel_width = 200.0;
        let mut stats = Vec::with_capacity(frames);
        let mut total_ms = Vec::with_capacity(frames);
        for f in 0..frames {
            base.scroll_x = 30_000.0 + f as f64 * 24.0;
            let lanes: Vec<ArrAutomationLane<'_>> = ar_lanes
                .iter()
                .enumerate()
                .map(|(i, lane)| ArrAutomationLane {
                    lane,
                    y_top: i as f32 * 40.0,
                    height: 40.0,
                    max_val: 1.0,
                    selection: AnchorSelection::None,
                    skip_ticks: &[],
                    show_anchors: false,
                    translucent: true,
                })
                .collect();
            let mut s = AutomationPrepStats::default();
            let t = Instant::now();
            prepare_arr_automation_with_stats(
                &mut renderer,
                1280.0,
                400.0,
                &base,
                &lanes,
                &visible32,
                &colors32,
                false,
                0.5,
                None,
                f as u64 + 1,
                &mut s,
            );
            total_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            stats.push(s);
        }
        bench_line("ar_am_folded_pan", frames, &stats, &total_ms);
    }
}
