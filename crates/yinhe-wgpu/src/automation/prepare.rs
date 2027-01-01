use std::time::Instant;

use yinhe_types::automation::ParamDevice;
use yinhe_types::{
    AnchorSelection, AutomationLane, AutomationTarget, NoteSource, TimelineViewBase,
};

use super::data_lines;
use super::ghost::{self, AutomationGhost};
use super::velocity_bars;
use super::world::{
    AutomationCurveInput, AutomationCurveLaneInput, AutomationCurvePlan, AutomationCurveWake,
    AutomationCurveWindow,
};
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
    /// UI 线程构造构建输入（收集/复制窗口事件）耗时（毫秒）。
    pub input_ms: f64,
    /// 本次输入构造复制的事件数（含窗口前后边界事件）；未构造输入时为 0。
    pub input_events: usize,
    /// 闭包内纯 CPU 构建耗时（毫秒）。
    pub build_ms: f64,
    /// 曲线层上传调用扣除 CPU 构建后的耗时（毫秒，包含 queue.write_buffer）。
    pub upload_ms: f64,
    /// 本次提交的实例字节数。
    pub upload_bytes: u64,
    /// 本次实际写入 GPU buffer 的字节数。
    pub upload_write_bytes: u64,
    /// 本次是否在 UI 线程同步构建了自动化快照。
    pub sync_build: bool,
    /// 本次是否采纳了后台预取完成的快照。
    pub prefetch_accepted: bool,
    /// 采纳后台快照时该快照在 worker 的构建耗时（仅观测）。
    pub worker_build_ms: f64,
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
/// 构造自动化面板 GPU uniforms（基础层与即时预览共用同一套坐标映射）。
pub(crate) fn panel_uniforms(
    view: &AutomationPanelView,
    width: u32,
    height: u32,
    min_border_width: f32,
    velocity_marker_radius: f32,
    max_val: f32,
) -> Uniforms {
    let w = width as f32;
    let h = height as f32;
    let (tick_origin, scroll_x) =
        yinhe_types::split_time_scroll(view.base.scroll_x, view.base.pixels_per_tick);
    Uniforms {
        width: w,
        height: h,
        scroll_x,
        scroll_y: 0.0,
        pixels_per_tick: view.base.pixels_per_tick as f32,
        key_height: 0.0,
        tick_origin,
        keyboard_width: view.base.left_panel_width,
        mode: 0,
        min_border_width,
        lane_height: 0.0,
        value_zoom: view.value_zoom,
        value_scroll: if view.show_velocity {
            view.value_scroll
        } else if max_val.is_finite() && max_val > 0.0 {
            view.value_scroll / max_val
        } else {
            0.0
        },
        orientation: 0,
        velocity_marker_radius,
        velocity_line_width: (velocity_marker_radius * 0.25).max(1.0),
        ..Default::default()
    }
}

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
    velocity_data_key: u64,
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
        velocity_data_key,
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
    velocity_data_key: u64,
    anchor_selection: AnchorSelection<'_>,
    selection: Option<&yinhe_core::Selection>,
    exclude_table: &[[u32; 2]],
    exclude_mask: u32,
    stats: &mut AutomationPrepStats,
) -> bool {
    prepare_with_stats_and_wake(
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
        velocity_data_key,
        anchor_selection,
        selection,
        exclude_table,
        exclude_mask,
        stats,
        None,
    )
}

/// 当前可见时间窗内是否还有可见轨音符。求值为“是否合法空内容”，命中一个
/// 音符即可提前返回，避免为了保留过期力度预览而误显示已删除目标。
fn velocity_window_has_visible_notes(
    midi: &dyn NoteSource,
    track_visible: &[bool],
    tick_lo: u32,
    tick_hi: u32,
) -> bool {
    if tick_hi <= tick_lo || !track_visible.iter().any(|&v| v) {
        return false;
    }
    for key in 0..=yinhe_types::MAX_KEY {
        for note in midi.key_notes_in_range(key, tick_lo, tick_hi) {
            if note.start_tick >= tick_hi {
                break;
            }
            if note.end_tick <= tick_lo {
                continue;
            }
            if track_visible
                .get(note.track as usize)
                .copied()
                .unwrap_or(true)
            {
                return true;
            }
        }
    }
    false
}

/// Raw 力度层的世界坐标窗口：按可见跨度对齐、固定覆盖 2 个可见跨度，总能
/// 包含当前可见范围（上界约 2×可见量）。窗口只依赖可见 tick 范围，不依赖
/// 滚动像素；滚动、缩放只要仍落在已构建窗口内就直接复用已上传实例，由
/// shader uniforms 重投影。
fn raw_velocity_window(view: &AutomationPanelView, w: f32) -> (u32, u32) {
    let (lo, hi) = view.base.visible_tick_range(w);
    let lo_u = lo.max(0.0).floor().min(f64::from(u32::MAX)) as u32;
    let hi_u = (hi.max(0.0).ceil().min(f64::from(u32::MAX)) as u32).max(lo_u.saturating_add(1));
    let span = f64::from(hi_u.saturating_sub(lo_u)).max(1.0);
    // 对齐到可见跨度整数倍，固定保留 2 个跨度：滚动一屏才换窗口，
    // 实例数上界约 2×可见量，避免 3× 冗余内存/上传。
    let start = ((f64::from(lo_u) / span).floor() * span)
        .max(0.0)
        .min(f64::from(u32::MAX)) as u32;
    let end = (f64::from(start) + span * 2.0).min(f64::from(u32::MAX)) as u32;
    (start, end.max(start.saturating_add(1)))
}

/// 与 [`prepare_with_stats`] 相同，并允许后台预取完成后主动唤醒重绘。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub fn prepare_with_stats_and_wake(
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
    // 力度摘要的当前预期数据键（由调用方用 `velocity_data_key` 统一构造）。
    // 只用于力度分支校验快照；CC/Tempo/PB/RPN 仍由 `revision` 判断失效。
    velocity_data_key: u64,
    anchor_selection: AnchorSelection<'_>,
    selection: Option<&yinhe_core::Selection>,
    exclude_table: &[[u32; 2]],
    exclude_mask: u32,
    stats: &mut AutomationPrepStats,
    wake: Option<AutomationCurveWake>,
) -> bool {
    *stats = AutomationPrepStats {
        lanes: lanes.len(),
        ..AutomationPrepStats::default()
    };
    let w = width as f32;
    let h = height as f32;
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

    let mut uniforms = panel_uniforms(
        view,
        width,
        height,
        min_border_width,
        velocity_marker_radius,
        max_val,
    );
    uniforms.track_count = track_count;
    uniforms.exclude_mask = exclude_mask;
    if let Some(sel) = selection {
        uniforms.sel_rect_count = sel.rects.len().min(crate::vertex::MAX_SEL_RECTS) as u32;
        crate::pianoroll::fill_selection_filter(&mut uniforms, &sel.filter);
        renderer.upload_selection(&crate::pianoroll::build_selection_uniform(sel));
    } else {
        // 没有选择时显式清空，避免 AM renderer 残留上一次的选中矩形。
        renderer.upload_selection(&bytemuck::Zeroable::zeroed());
    }
    // 排除表可能在选区哈希不变时单独变化（例如 AM 框选释放：本帧先以旧
    // 排除表绘制，下一帧 PR/AM 共同拿到新表）。排除表更新必须同样触发
    // 力度纹理重画，否则 shader 会长期按旧排除表漏画/误亮非成员。
    let exclude_changed = renderer.upload_selection_exclude(exclude_table);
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
    let (vis_lo, vis_hi) = view.base.visible_tick_range(w);
    let vis_lo_u = vis_lo.max(0.0).floor().min(f64::from(u32::MAX)) as u32;
    let vis_hi_u =
        (vis_hi.max(0.0).ceil().min(f64::from(u32::MAX)) as u32).max(vis_lo_u.saturating_add(1));
    let sel_hash = super::velocity_manager::velocity_track_selection_hash(track_selected);
    let velocity_data_identity =
        super::velocity_manager::velocity_data_identity(velocity_data_key, sel_hash);

    // Layer 0: data lines (curve pipeline) — or velocity bars (velocity pipeline)
    // Tempo 走和 CC/PB/RPN 一样的 curve pipeline，由调用方在 `lanes` 中
    // 传入 `conductor.tempo` lane。
    let is_velocity = view.show_velocity;
    let velocity_view_window = is_velocity.then(|| {
        crate::automation::VelocitySummary::view_window(
            view.base.pixels_per_tick as f32,
            vis_lo_u,
            vis_hi_u,
        )
    });
    let summary_level = snapshot_arc
        .as_ref()
        .filter(|s| s.data_key() == velocity_data_key)
        .and_then(|s| {
            s.summary()
                .level_for_view_or_fallback(view.base.pixels_per_tick as f32, vis_lo, vis_hi)
        });
    // 只要 GPU 层还保有上一份有效实例（同数据键或过期预览），新身份
    // 尚未到达前都保留它继续显示，不得上传空实例覆盖整层；几何身份仍保持
    // 旧数据键，不会被当成当前精确覆盖。真正的合法空内容走 Summary/Raw 上传。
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
    } else if (renderer.velocity_layer_geometry().is_some()
        || !renderer.velocity_markers().is_empty())
        && midi.is_some_and(|midi| {
            velocity_window_has_visible_notes(midi, track_visible, vis_lo_u, vis_hi_u)
        })
    {
        velocity_bars::VelocityDrawSource::Retained
    } else {
        // 合法空内容（删掉最后一个可见音符/无模型）必须真正清空，不能沿用旧条。
        velocity_bars::VelocityDrawSource::Empty
    };
    let summary_active = matches!(
        velocity_source,
        velocity_bars::VelocityDrawSource::Summary { .. }
    );
    let raw_velocity_window = if is_velocity && !summary_active {
        let (planned_lo, planned_hi) = raw_velocity_window(view, w);
        if let Some(g) = renderer.velocity_layer_geometry()
            && g.raw_window
            && g.data_identity == velocity_data_identity
            && g.covers(vis_lo_u, vis_hi_u)
        {
            (g.tick_start, g.tick_end)
        } else {
            (planned_lo, planned_hi)
        }
    } else {
        (0, 0)
    };
    let summary_geom_key = if summary_active {
        0
    } else if is_velocity {
        layer_cache_key(&[
            u64::from(raw_velocity_window.0),
            u64::from(raw_velocity_window.1),
        ])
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
    // 力度层只跟内容数据键（含显隐）与摘要世代失效，不被轨名等非音符
    // revision 触发；CC/Tempo/PB/RPN 曲线继续由文档 revision 判断。
    let bars_data_key = if is_velocity {
        velocity_data_key
    } else {
        revision
    };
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
        bars_data_key,
        // 摘要世代：后台摘要重建完成时具体数据键不一定变化，必须靠它触发
        // 力度条层重建，否则停在旧摘要（滞后一拍，直到视口移动才刷新）。
        renderer.velocity_summary_gen(),
        anchor_selection.state_hash(),
    ]);
    // 清空后的固定缓存键按数据身份隔离：同一身份重复 Empty 命中缓存不重建，
    // 身份变化后的第一次 Empty 会真正清掉上一份实例。
    let empty_velocity_key = layer_cache_key(&[0x5645_4C45_4D50_5459, velocity_data_identity]);
    let ghost_base_lane = ghost
        .as_ref()
        .and_then(|g| lanes.iter().copied().find(|l| g.matches_lane(l)));
    let ghost_ref = ghost.as_ref();
    let theme = renderer.theme();

    // Layer 0 是否真正重建（缓存命中时为 false）。上层据此跳过无变化的离屏重画。
    let mut automation_tick_origin = 0u32;
    let layer0_rebuilt = if is_velocity {
        // Velocity bars via velocity pipeline (VelocityBarInstance, 16B)
        match velocity_source {
            velocity_bars::VelocityDrawSource::Retained => {
                // 保留上一份有效 GPU 实例，shader 按当前 uniforms 变换；
                // 视图变化由 panel.dirty / 目标重建驱动重画，不强制每帧空画。
                false
            }
            velocity_bars::VelocityDrawSource::Empty => {
                // 还没有可用的摘要/旧实例：清空当前层，但不写入可复用的假覆盖。
                let rebuilt =
                    renderer.upload_velocity_layer(layer_base, empty_velocity_key, |_| {});
                renderer.set_velocity_layer_geometry(None);
                rebuilt
            }
            velocity_bars::VelocityDrawSource::Raw => {
                if let Some(midi) = midi {
                    let (raw_lo, raw_hi) = raw_velocity_window;
                    let rebuilt = renderer.upload_velocity_layer(layer_base, bars_key, |out| {
                        velocity_bars::build_velocity_bars_in_range(
                            out,
                            midi,
                            track_visible,
                            track_selected,
                            velocity_bars::VelocityDrawSource::Raw,
                            f64::from(raw_lo),
                            f64::from(raw_hi),
                        );
                    });
                    renderer.set_velocity_layer_geometry(Some(VelocityGeometry {
                        data_identity: velocity_data_identity,
                        tick_start: raw_lo,
                        tick_end: raw_hi,
                        raw_window: true,
                    }));
                    rebuilt
                } else {
                    let rebuilt =
                        renderer.upload_velocity_layer(layer_base, empty_velocity_key, |_| {});
                    renderer.set_velocity_layer_geometry(None);
                    rebuilt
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
                        raw_window: false,
                    }));
                    rebuilt
                } else {
                    let rebuilt =
                        renderer.upload_velocity_layer(layer_base, empty_velocity_key, |_| {});
                    renderer.set_velocity_layer_geometry(None);
                    rebuilt
                }
            }
        }
    } else {
        // 世界坐标自动化曲线快照：平移/缩放只改 uniforms；分页变化由后台预取。
        let (vis_lo_f, vis_hi_f) = view.base.visible_tick_range(w);
        let vis_lo_u = vis_lo_f.max(0.0).floor().min(f64::from(u32::MAX)) as u32;
        let vis_hi_u = (vis_hi_f.max(0.0).ceil().min(f64::from(u32::MAX)) as u32)
            .max(vis_lo_u.saturating_add(1));
        let ppu = view.base.pixels_per_tick as f32;
        let mut lane_identity = 0xA000_0000_0000_0001u64;
        for lane in lanes {
            lane_identity = layer_cache_key(&[
                lane_identity,
                u64::from(lane.track),
                target_hash(&lane.target),
                lane.events.len() as u64,
            ]);
        }
        let model_tag = midi
            .map(|m| m as *const dyn NoteSource as *const () as usize as u64)
            .unwrap_or(0);
        let identity = layer_cache_key(&[
            0xA000_0000_0000_0002u64,
            model_tag,
            revision,
            target_hash(&view.selected_target),
            tv_hash,
            tc_hash,
            lane_identity,
            ghost_lane_hash,
            sel_hash,
            crate::hash_f32s(&[anchor_scale, view.panel_height, view.y_offset]),
            anchor_selection.state_hash(),
            u64::from(show_anchors),
            u64::from(theme.dark_mode),
            u64::from(max_val.to_bits()),
        ]);
        let plan = AutomationCurvePlan::new(identity, vis_lo_u, vis_hi_u, ppu);
        let mut input_ms = 0.0f64;
        let mut input_events = 0usize;
        let update = renderer.update_automation_curves(
            plan,
            |window: AutomationCurveWindow| {
                let started = Instant::now();
                // 选中轨道置顶：lane 绘制顺序 = (未选中在前, 选中在后, 组内轨道号大的在前)。
                let mut ordered: Vec<&AutomationLane> = lanes.to_vec();
                ordered.sort_unstable_by(|a, b| {
                    let sa = track_selected.contains(&a.track);
                    let sb = track_selected.contains(&b.track);
                    sa.cmp(&sb).then(b.track.cmp(&a.track))
                });
                let lanes = ordered
                    .into_iter()
                    .filter(|lane| {
                        !ghost_base_lane
                            .is_some_and(|g| g.track == lane.track && g.target == lane.target)
                    })
                    .map(|lane| {
                        AutomationCurveLaneInput::collect(
                            lane,
                            window,
                            max_val,
                            view.y_offset,
                            view.panel_height,
                            track_colors,
                            show_anchors,
                            false,
                            &[],
                            anchor_selection,
                        )
                    })
                    .collect::<Vec<_>>();
                input_events = lanes.iter().map(|lane| lane.events.len()).sum();
                let input = AutomationCurveInput {
                    window,
                    anchor_scale,
                    dark_mode: theme.dark_mode,
                    lanes,
                };
                input_ms = started.elapsed().as_secs_f64() * 1000.0;
                input
            },
            wake,
        );
        stats.input_ms = input_ms;
        stats.input_events = input_events;
        stats.sync_build = update.sync_built;
        stats.prefetch_accepted = update.accepted_prefetch;
        match update.snapshot {
            Some(snapshot) => {
                automation_tick_origin = snapshot.window.tick_lo;
                if update.sync_built {
                    stats.build_ms = snapshot.stats.build_ms;
                }
                if update.accepted_prefetch {
                    stats.worker_build_ms = snapshot.stats.build_ms;
                }
                let curve_start = Instant::now();
                let rebuilt =
                    renderer.upload_curve_layer(layer_base, snapshot.layer_key(1), |out| {
                        out.extend_from_slice(&snapshot.instances)
                    });
                stats.lanes = snapshot.stats.lanes;
                stats.events = snapshot.stats.events;
                if rebuilt {
                    stats.layers_rebuilt += 1;
                    stats.upload_ms = curve_start.elapsed().as_secs_f64() * 1000.0;
                    if let Some(up) = renderer.curve_layer_upload_stats(layer_base) {
                        stats.upload_bytes += up.prepared_bytes;
                        stats.upload_write_bytes += up.write_bytes;
                    }
                }
                rebuilt
            }
            None => false,
        }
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
        let members_only =
            selection.is_some_and(|s| s.has_explicit_members() && s.rects.is_empty());
        let selection_geometry =
            selection.is_some_and(|s| !s.rects.is_empty() || s.has_explicit_members());
        // Raw 世界窗口下选中层与基础层同窗口重建，滚动/缩放在窗口内只改 uniforms；
        // 成员态直接复制基础层实例，与视口无关。其余情况（摘要页矩形选中）
        // 仍按可见范围构建。
        let raw_window_active =
            matches!(velocity_source, velocity_bars::VelocityDrawSource::Raw) && midi.is_some();
        let overlay_geom_key = if selection_geometry && !members_only && !raw_window_active {
            layer_cache_key(&[vh, wh])
        } else {
            0
        };
        let overlay_key = layer_cache_key(&[bars_key, selection_hash, overlay_geom_key]);
        if let Some(midi) = midi {
            if members_only {
                // 成员态无矩形：基础层实例即完整选中可见集合，叠加选中位即可。
                renderer.upload_velocity_selected_overlay_from_base(layer_base, overlay_key)
            } else {
                renderer.upload_velocity_layer(layer_base + 1, overlay_key, |out| {
                    if let Some(sel) = selection
                        && !sel.rects.is_empty()
                    {
                        if raw_window_active {
                            velocity_bars::build_selected_velocity_bars_in_range(
                                out,
                                midi,
                                track_visible,
                                sel,
                                f64::from(raw_velocity_window.0),
                                f64::from(raw_velocity_window.1),
                            );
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
            }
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

    uniforms.automation_tick_origin = if is_velocity {
        renderer.automation_curve_tick_origin()
    } else {
        automation_tick_origin
    };
    renderer.upload_uniforms(uniforms);
    layer0_rebuilt || extra_rebuilt || selection_changed || exclude_changed
}

/// AR 共享纹理中一条可见的自动化 lane。
#[derive(Clone, Copy)]
pub struct ArrAutomationLane<'a> {
    pub lane: &'a AutomationLane,
    /// 子行顶部 y：`prepare_arr_automation`（世界路径）为未减 scroll_y 的
    /// 布局坐标（shader 统一减 uniforms.scroll_y）；`prepare_folded_automation`
    /// （Flutter 像素路径）为纹理像素坐标。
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
/// 世界路径把 tick/值/行位置编码到世界坐标实例，由 uniforms 做视口变换；
/// 调用方需保证当前 AR uniforms 的 `value_zoom = 1`、`value_scroll = 0`、
/// `scroll_y = view.base.scroll_y`（现有 AR 绘制路径已满足）。
/// cache_key：调用方算稳定身份（数据/布局/revision，不含视口 scroll/ppu）。
/// ghost 覆盖哪条 lane 的身份 hash 在本函数内部混入；lane 集合/位置 hash 也
/// 由本函数内部混入。ghost：(ghost, y_top, height, max_val)，ghost 仍走像素路径
/// （y_top 为纹理像素坐标）。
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
    prepare_arr_automation_with_stats_and_wake(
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
        stats,
        None,
    );
}

/// 与 [`prepare_arr_automation_with_stats`] 相同，并允许后台预取完成后唤醒重绘。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub fn prepare_arr_automation_with_stats_and_wake(
    renderer: &mut InstanceRenderer,
    width: f32,
    _height: f32,
    base: &TimelineViewBase,
    lanes: &[ArrAutomationLane],
    track_visible: &[bool],
    track_colors: &[[f32; 4]],
    show_anchors: bool,
    anchor_scale: f32,
    ghost: Option<(AutomationGhost, f32, f32, f32)>,
    cache_key: u64,
    stats: &mut AutomationPrepStats,
    wake: Option<AutomationCurveWake>,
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
    // 数据层 skip_lane：被 ghost 覆盖的源 lane 由 ghost 层按 patch 重画。
    let skip_lane = ghost.as_ref().and_then(|(g, ..)| {
        lanes
            .iter()
            .find(|l| !l.translucent && g.matches_lane(l.lane))
            .map(|l| l.lane)
    });
    let theme = renderer.theme();
    let (vis_lo_f, vis_hi_f) = base.visible_tick_range(width);
    let vis_lo_u = vis_lo_f.max(0.0).floor().min(f64::from(u32::MAX)) as u32;
    let vis_hi_u =
        (vis_hi_f.max(0.0).ceil().min(f64::from(u32::MAX)) as u32).max(vis_lo_u.saturating_add(1));
    let ppu = base.pixels_per_tick as f32;
    let mut lane_identity = 0xA000_0000_0000_0003u64;
    for l in lanes {
        lane_identity = layer_cache_key(&[
            lane_identity,
            u64::from(l.lane.track),
            target_hash(&l.lane.target),
            u64::from(l.y_top.to_bits()),
            u64::from(l.height.to_bits()),
            u64::from(l.max_val.to_bits()),
            u64::from(l.show_anchors),
            u64::from(l.translucent),
            l.selection.state_hash(),
            l.skip_ticks.len() as u64,
        ]);
        for &tick in l.skip_ticks {
            lane_identity = lane_identity
                .wrapping_mul(0x9e3779b9_7f4a7c15)
                .wrapping_add(u64::from(tick));
        }
    }
    let identity = layer_cache_key(&[
        0xA000_0000_0000_0004u64,
        cache_key,
        ghost_lane_hash,
        tc_hash,
        crate::hash_f32s(&[anchor_scale]),
        lane_identity,
        crate::hash_bools(track_visible),
        u64::from(theme.dark_mode),
    ]);
    let plan = AutomationCurvePlan::new(identity, vis_lo_u, vis_hi_u, ppu);
    let mut input_ms = 0.0f64;
    let mut input_events = 0usize;
    let update = renderer.update_automation_curves(
        plan,
        |window: AutomationCurveWindow| {
            let started = Instant::now();
            let mut inputs = Vec::new();
            for l in lanes {
                if !track_visible
                    .get(l.lane.track as usize)
                    .copied()
                    .unwrap_or(true)
                {
                    continue;
                }
                if !l.translucent
                    && skip_lane
                        .is_some_and(|sl| sl.track == l.lane.track && sl.target == l.lane.target)
                {
                    continue;
                }
                inputs.push(AutomationCurveLaneInput::collect(
                    l.lane,
                    window,
                    l.max_val,
                    l.y_top,
                    l.height,
                    track_colors,
                    l.show_anchors && !l.translucent,
                    l.translucent,
                    if l.translucent { l.skip_ticks } else { &[] },
                    l.selection,
                ));
            }
            input_events = inputs.iter().map(|lane| lane.events.len()).sum();
            let input = AutomationCurveInput {
                window,
                anchor_scale,
                dark_mode: theme.dark_mode,
                lanes: inputs,
            };
            input_ms = started.elapsed().as_secs_f64() * 1000.0;
            input
        },
        wake,
    );
    stats.input_ms = input_ms;
    stats.input_events = input_events;
    stats.sync_build = update.sync_built;
    stats.prefetch_accepted = update.accepted_prefetch;
    if let Some(snapshot) = update.snapshot {
        if update.sync_built {
            stats.build_ms += snapshot.stats.build_ms;
        }
        if update.accepted_prefetch {
            stats.worker_build_ms = snapshot.stats.build_ms;
        }
        stats.lanes = snapshot.stats.lanes;
        stats.events = snapshot.stats.events;
        stats.overlay_lanes = snapshot.stats.overlay_lanes;
        stats.overlay_events = snapshot.stats.overlay_events;

        let data_start = Instant::now();
        let data_rebuilt = renderer.upload_curve_layer(2, snapshot.layer_key(2), |out| {
            out.extend_from_slice(&snapshot.instances)
        });
        if data_rebuilt {
            stats.layers_rebuilt += 1;
            stats.upload_ms += data_start.elapsed().as_secs_f64() * 1000.0;
            if let Some(up) = renderer.curve_layer_upload_stats(2) {
                stats.upload_bytes += up.prepared_bytes;
                stats.upload_write_bytes += up.write_bytes;
            }
        }
        stats.instances = renderer.curve_layer_instance_count(2);

        let overlay_start = Instant::now();
        let overlay_rebuilt =
            renderer.upload_curve_overlay_layer(4, snapshot.layer_key(3), |out| {
                out.extend_from_slice(&snapshot.overlay)
            });
        if overlay_rebuilt {
            stats.layers_rebuilt += 1;
            stats.upload_ms += overlay_start.elapsed().as_secs_f64() * 1000.0;
            if let Some(up) = renderer.curve_layer_upload_stats(4) {
                stats.upload_bytes += up.prepared_bytes;
                stats.upload_write_bytes += up.write_bytes;
            }
        }
        stats.overlay_instances = renderer.curve_layer_instance_count(4);
    } else {
        let _ = renderer.upload_curve_layer(2, 0, |_| {});
        let _ = renderer.upload_curve_overlay_layer(4, 0, |_| {});
    }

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
    use crate::automation::{VelocitySummary, VelocityViewWindow};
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
        let sync_builds = stats.iter().filter(|s| s.sync_build).count();
        let worker_builds = stats.iter().filter(|s| s.prefetch_accepted).count();
        let last = stats.last().copied().unwrap_or_default();
        let build_avg = stats.iter().map(|s| s.build_ms).sum::<f64>() / frames as f64;
        let worker_avg = stats.iter().map(|s| s.worker_build_ms).sum::<f64>() / frames as f64;
        let upload_avg = stats.iter().map(|s| s.upload_ms).sum::<f64>() / frames as f64;
        let input_avg = stats.iter().map(|s| s.input_ms).sum::<f64>() / frames as f64;
        let input_max = stats.iter().map(|s| s.input_ms).fold(0.0, f64::max);
        let input_events_max = stats.iter().map(|s| s.input_events).max().unwrap_or(0);
        let input_bytes_max =
            input_events_max * std::mem::size_of::<crate::automation::AutomationCurveEvent>();
        let write_bytes: u64 = stats.iter().map(|s| s.upload_write_bytes).sum();
        let snapshot_bytes = last.instances * std::mem::size_of::<crate::vertex::CurveInstance>()
            + last.overlay_instances * std::mem::size_of::<crate::vertex::CurveInstance>();
        println!(
            "[am_bench][{name}] frames={frames} upload_frames={rebuilt} sync_builds={sync_builds} worker_builds={worker_builds} total_ms[p50={:.2} p95={:.2} max={:.2}] input_avg={:.2} input_max={:.2} input_events_max={} input_bytes_max={} sync_build_avg={:.2} worker_build_avg={:.2} upload_avg={:.2} | lanes={} events={} instances={} overlay_lanes={} overlay_events={} overlay_instances={} snapshot_bytes={} write_bytes={}",
            pct(0.5),
            pct(0.95),
            total.last().copied().unwrap_or(0.0),
            input_avg,
            input_max,
            input_events_max,
            input_bytes_max,
            build_avg,
            worker_avg,
            upload_avg,
            last.lanes,
            last.events,
            last.instances,
            last.overlay_lanes,
            last.overlay_events,
            last.overlay_instances,
            snapshot_bytes,
            write_bytes,
        );
    }

    fn cc_lane_with_events(track: u16, events: Vec<AutomationEvent>) -> AutomationLane {
        AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track,
            events,
        }
    }

    fn dense_cc_lane(track: u16, count: usize, step: u32) -> AutomationLane {
        cc_lane_with_events(
            track,
            (0..count)
                .map(|i| AutomationEvent {
                    id: i as u32 + 1,
                    tick: i as u32 * step,
                    value: ((i * 37) % 101) as f32 / 100.0,
                    shape: SegmentShape::Step,
                })
                .collect(),
        )
    }

    fn bench_view(ppu: f64, scroll_x: f64, height: f32) -> AutomationPanelView {
        AutomationPanelView {
            base: TimelineViewBase {
                pixels_per_tick: ppu,
                scroll_x,
                scroll_y: 0.0,
                left_panel_width: 60.0,
                dirty: false,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            panel_height: height,
            selected_target: AutomationTarget::CC { controller: 7 },
            show_velocity: false,
            dirty: false,
            value_zoom: 1.0,
            value_scroll: 0.0,
            y_offset: 0.0,
            anchor_sel_rects: Vec::new(),
            anchor_members: None,
            materialized_anchor_rects: 0,
        }
    }

    fn wait_worker_idle() {
        let deadline = Instant::now() + std::time::Duration::from_secs(60);
        loop {
            let s = crate::automation::world::curve_worker_stats();
            if s.executed + s.skipped_cancelled >= s.submitted {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "等待世界曲线 worker 空闲超时: {s:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn bench_pr_frames(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        name: &str,
        lanes: &[&AutomationLane],
        view: &AutomationPanelView,
        scrolls: &[f64],
        show_anchors: bool,
        prefetch: bool,
    ) {
        let mut renderer = InstanceRenderer::new(
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        renderer.set_automation_prefetch_enabled(prefetch);
        let colors: Vec<[f32; 4]> = (0..lanes.len())
            .map(|i| [0.2 + (i % 8) as f32 * 0.08, 0.4, 0.8, 1.0])
            .collect();
        let visible = vec![true; lanes.len()];
        let selected = std::collections::HashSet::new();
        let mut stats = Vec::with_capacity(scrolls.len());
        let mut total_ms = Vec::with_capacity(scrolls.len());
        for &scroll in scrolls {
            let mut frame_view = view.clone();
            frame_view.base.scroll_x = scroll;
            let mut s = AutomationPrepStats::default();
            let frame_started = Instant::now();
            let t = Instant::now();
            prepare_with_stats(
                &mut renderer,
                0,
                1280,
                200,
                &frame_view,
                lanes,
                None,
                &visible,
                &selected,
                &colors,
                1.0,
                3.0,
                show_anchors,
                0.5,
                1.0,
                None,
                1,
                1,
                AnchorSelection::None,
                None,
                &[],
                0,
                &mut s,
            );
            total_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            stats.push(s);
            // 模拟 60Hz UI 帧间隔，让后台 worker 有真实可运行时间。
            let elapsed = frame_started.elapsed();
            if let Some(wait) = std::time::Duration::from_micros(16_666).checked_sub(elapsed) {
                std::thread::sleep(wait);
            }
        }
        bench_line(
            &format!("{name}[{}]", if prefetch { "bg" } else { "sync" }),
            scrolls.len(),
            &stats,
            &total_ms,
        );
        wait_worker_idle();
    }

    #[allow(clippy::too_many_arguments)]
    fn bench_ar_frames(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        name: &str,
        lanes: &[AutomationLane],
        base: &TimelineViewBase,
        scrolls: &[f64],
        prefetch: bool,
    ) {
        let mut renderer = InstanceRenderer::new(
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        renderer.set_automation_prefetch_enabled(prefetch);
        let colors: Vec<[f32; 4]> = (0..lanes.len())
            .map(|i| [0.2 + (i % 8) as f32 * 0.08, 0.4, 0.8, 1.0])
            .collect();
        let visible = vec![true; lanes.len()];
        let mut stats = Vec::with_capacity(scrolls.len());
        let mut total_ms = Vec::with_capacity(scrolls.len());
        for &scroll in scrolls {
            let mut frame_base = base.clone();
            frame_base.scroll_x = scroll;
            let render_lanes: Vec<ArrAutomationLane<'_>> = lanes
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
            let frame_started = Instant::now();
            let t = Instant::now();
            prepare_arr_automation_with_stats(
                &mut renderer,
                1280.0,
                400.0,
                &frame_base,
                &render_lanes,
                &visible,
                &colors,
                false,
                0.5,
                None,
                12345,
                &mut s,
            );
            total_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            stats.push(s);
            let elapsed = frame_started.elapsed();
            if let Some(wait) = std::time::Duration::from_micros(16_666).checked_sub(elapsed) {
                std::thread::sleep(wait);
            }
        }
        bench_line(
            &format!("{name}[{}]", if prefetch { "bg" } else { "sync" }),
            scrolls.len(),
            &stats,
            &total_ms,
        );
        wait_worker_idle();
    }

    fn ab_pair(mut run: impl FnMut(bool)) {
        run(false);
        run(true);
    }

    /// 合成密集 CC 基准（AM-0 基线 e00b29f8 每帧重建；AM-1 后复用世界快照，
    /// 仅跨分页时后台预取并上传）。每组同时跑同步世界分页与后台预取 A/B。
    /// 运行：`cargo test --release -p yinhe-wgpu automation_prepare_bench -- --ignored --nocapture`
    #[test]
    #[ignore = "需要真实/headless GPU（release 运行）"]
    fn automation_prepare_bench() {
        let Some((device, queue)) = crate::cull::tests::headless_device() else {
            eprintln!("[am_bench] no wgpu adapter; skipped");
            return;
        };
        let frames = 120usize;

        // 1) PR AM 面板：8 条 lane × 40k 事件，平移 120 帧（历史基线）。
        let pr_lanes: Vec<AutomationLane> = (0..8).map(|t| dense_lane(t, 40_000, 40)).collect();
        let pr_refs: Vec<&AutomationLane> = pr_lanes.iter().collect();
        let pr_view = bench_view(0.05, 30_000.0, 200.0);
        let pr_scrolls: Vec<f64> = (0..frames).map(|f| 30_000.0 + f as f64 * 24.0).collect();
        ab_pair(|prefetch| {
            bench_pr_frames(
                &device,
                &queue,
                "pr_am_pan",
                &pr_refs,
                &pr_view,
                &pr_scrolls,
                true,
                prefetch,
            )
        });

        // 2) 百万级 CC：单 lane 1,000,000 事件，缩小视图跨页移动，
        //    验证主线程窗口收集/复制与后台构建的代价。
        let million_lane = dense_cc_lane(0, 1_000_000, 10);
        let million_refs = [&million_lane];
        let million_view = bench_view(0.0005, 100.0, 200.0);
        // 64 帧 × 8px 平移：跨分页触发预取，同时不超出初始快照预取覆盖。
        let million_scrolls: Vec<f64> = (0..64).map(|f| 100.0 + f as f64 * 8.0).collect();
        ab_pair(|prefetch| {
            bench_pr_frames(
                &device,
                &queue,
                "million_cc",
                &million_refs,
                &million_view,
                &million_scrolls,
                false,
                prefetch,
            )
        });

        // 3) 单 lane 极密：同 tick 多事件，高像素/ tick 原始路径（无 LOD）。
        let mut dense_events = Vec::with_capacity(200_000);
        for tick in 0..25_000u32 {
            for j in 0..8u32 {
                let i = tick * 8 + j;
                dense_events.push(AutomationEvent {
                    id: i + 1,
                    tick,
                    value: ((i * 37) % 101) as f32 / 100.0,
                    shape: if j == 0 {
                        SegmentShape::linear_curve()
                    } else {
                        SegmentShape::Step
                    },
                });
            }
        }
        let ultra_dense = cc_lane_with_events(0, dense_events);
        let ultra_refs = [&ultra_dense];
        let ultra_view = bench_view(2.0, 64.0, 200.0);
        let ultra_scrolls: Vec<f64> = (0..30).map(|f| 64.0 + f as f64 * 40.0).collect();
        ab_pair(|prefetch| {
            bench_pr_frames(
                &device,
                &queue,
                "single_lane_ultra_dense",
                &ultra_refs,
                &ultra_view,
                &ultra_scrolls,
                true,
                prefetch,
            )
        });

        // 4) 高 PPU + 超大 tick 原点（旧 Q27.5 会截断的区域），平移跨页。
        let base_tick = 3_000_000_000u32;
        let offset_lane = cc_lane_with_events(
            0,
            (0..40_000u32)
                .map(|i| AutomationEvent {
                    id: i + 1,
                    tick: base_tick + i * 2,
                    value: ((i * 37) % 101) as f32 / 100.0,
                    shape: if i % 5 == 0 {
                        SegmentShape::from_css_bezier(0.25, 0.1, 0.25, 1.0)
                    } else {
                        SegmentShape::Step
                    },
                })
                .collect(),
        );
        let offset_refs = [&offset_lane];
        let offset_view = bench_view(16.0, f64::from(base_tick) * 16.0 + 64.0, 200.0);
        let offset_scrolls: Vec<f64> = (0..48)
            .map(|f| f64::from(base_tick) * 16.0 + 64.0 + f as f64 * 40.0)
            .collect();
        ab_pair(|prefetch| {
            bench_pr_frames(
                &device,
                &queue,
                "extreme_ppu_large_tick",
                &offset_refs,
                &offset_view,
                &offset_scrolls,
                true,
                prefetch,
            )
        });

        // 5) 大跨度跳转：每帧跳到完全不同的分页（每帧同步重建的最坏路径）。
        // 40k 事件 × step 40 × ppu 0.05 ≈ 80k px 工程宽；跳到四个相距很远的页。
        let jump_scrolls: Vec<f64> = (0..24)
            .map(|f| match f % 4 {
                0 => 0.0,
                1 => 60_000.0,
                2 => 1_500.0,
                _ => 78_000.0,
            } + f as f64 * 13.0)
            .collect();
        ab_pair(|prefetch| {
            bench_pr_frames(
                &device,
                &queue,
                "large_span_jump",
                &pr_refs,
                &pr_view,
                &jump_scrolls,
                true,
                prefetch,
            )
        });

        // 6) AR 折叠预览：32 条 lane × 40k 事件（全部折叠竖线），平移 120 帧。
        let ar_lanes: Vec<AutomationLane> = (0..32).map(|t| dense_lane(t, 40_000, 40)).collect();
        let mut base = pr_view.base.clone();
        base.pixels_per_tick = 0.05;
        base.left_panel_width = 200.0;
        let ar_scrolls: Vec<f64> = (0..frames).map(|f| 30_000.0 + f as f64 * 24.0).collect();
        ab_pair(|prefetch| {
            bench_ar_frames(
                &device,
                &queue,
                "ar_am_folded_pan",
                &ar_lanes,
                &base,
                &ar_scrolls,
                prefetch,
            )
        });
    }

    #[test]
    fn world_prepare_reuses_snapshot_and_rebuilds_only_on_identity_change() {
        let Some((device, queue)) = crate::cull::tests::headless_device() else {
            return;
        };
        let mut renderer = InstanceRenderer::new(
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        let lane = dense_lane(0, 400, 4);
        let colors = [[0.8f32, 0.4, 0.2, 1.0]];
        let visible = [true];
        let selected_tracks = std::collections::HashSet::new();
        let mut view = AutomationPanelView {
            base: TimelineViewBase {
                pixels_per_tick: 1.0,
                scroll_x: 0.0,
                scroll_y: 0.0,
                left_panel_width: 20.0,
                dirty: false,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            panel_height: 100.0,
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
        let mut revision = 1u64;
        let call = |renderer: &mut InstanceRenderer, view: &AutomationPanelView, revision: u64| {
            let mut stats = AutomationPrepStats::default();
            let rebuilt = prepare_with_stats(
                renderer,
                0,
                240,
                100,
                view,
                &[&lane],
                None,
                &visible,
                &selected_tracks,
                &colors,
                1.0,
                3.0,
                true,
                0.5,
                1.0,
                None,
                revision,
                revision,
                AnchorSelection::None,
                None,
                &[],
                0,
                &mut stats,
            );
            (rebuilt, stats)
        };
        let (rebuilt, stats) = call(&mut renderer, &view, revision);
        assert!(rebuilt, "首次应同步构建并上传");
        assert!(stats.sync_build && stats.layers_rebuilt == 1);
        assert!(stats.instances > 0);

        // 同视口再次准备：命中缓存，不重建也不上传。
        let (rebuilt, stats) = call(&mut renderer, &view, revision);
        assert!(!rebuilt && !stats.sync_build && stats.layers_rebuilt == 0);
        assert!(stats.instances > 0);

        // 页内平移 + 值域缩放/滚动：同一世界快照，只更新 uniforms。
        view.base.scroll_x = 4.0;
        view.value_zoom = 2.0;
        view.value_scroll = 0.2;
        let (rebuilt, stats) = call(&mut renderer, &view, revision);
        assert!(!rebuilt && !stats.sync_build && stats.layers_rebuilt == 0);

        // 数据 revision 变化必须同步重建（编辑响应不能滞后）。
        revision += 1;
        let (rebuilt, stats) = call(&mut renderer, &view, revision);
        assert!(rebuilt && stats.sync_build && stats.layers_rebuilt == 1);
    }

    #[test]
    fn world_arr_prepare_reuses_snapshot_with_stable_cache_key() {
        let Some((device, queue)) = crate::cull::tests::headless_device() else {
            return;
        };
        let mut renderer = InstanceRenderer::new(
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        let expanded_lane = dense_lane(0, 500, 4);
        let folded_lane = dense_lane(1, 500, 4);
        let colors = [[0.8f32, 0.4, 0.2, 1.0], [0.2, 0.6, 0.8, 1.0]];
        let visible = [true, true];
        let base = TimelineViewBase {
            pixels_per_tick: 1.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
            left_panel_width: 20.0,
            dirty: false,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        };
        let lanes = [
            ArrAutomationLane {
                lane: &expanded_lane,
                y_top: 0.0,
                height: 40.0,
                max_val: 1.0,
                selection: AnchorSelection::None,
                skip_ticks: &[],
                show_anchors: true,
                translucent: false,
            },
            ArrAutomationLane {
                lane: &folded_lane,
                y_top: 40.0,
                height: 40.0,
                max_val: 1.0,
                selection: AnchorSelection::None,
                skip_ticks: &[],
                show_anchors: false,
                translucent: true,
            },
        ];
        let call = |renderer: &mut InstanceRenderer, base: &TimelineViewBase, cache_key: u64| {
            let mut stats = AutomationPrepStats::default();
            prepare_arr_automation_with_stats(
                renderer,
                240.0,
                100.0,
                base,
                &lanes,
                &visible,
                &colors,
                true,
                crate::automation::ANCHOR_SCALE_DESKTOP,
                None,
                cache_key,
                &mut stats,
            );
            stats
        };
        let first = call(&mut renderer, &base, 77);
        assert!(first.sync_build && first.layers_rebuilt >= 1);
        assert!(first.instances > 0 && first.overlay_instances > 0);
        let second = call(&mut renderer, &base, 77);
        assert!(!second.sync_build && second.layers_rebuilt == 0);
        assert!(second.instances > 0 && second.overlay_instances > 0);

        // 页内小幅平移不改变分页窗口：不重建、只更新 uniforms。
        let mut moved = base.clone();
        moved.scroll_x = 4.0;
        let third = call(&mut renderer, &moved, 77);
        assert!(!third.sync_build && third.layers_rebuilt == 0);

        // revision 变化（cache key 变化）必须同步重建。
        let fourth = call(&mut renderer, &moved, 78);
        assert!(fourth.sync_build && fourth.layers_rebuilt >= 1);
    }

    fn velocity_test_view(ppu: f64) -> AutomationPanelView {
        AutomationPanelView {
            base: TimelineViewBase {
                pixels_per_tick: ppu,
                scroll_x: 0.0,
                scroll_y: 0.0,
                left_panel_width: 20.0,
                dirty: false,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            panel_height: 100.0,
            selected_target: AutomationTarget::CC { controller: 7 },
            show_velocity: true,
            dirty: false,
            value_zoom: 1.0,
            value_scroll: 0.0,
            y_offset: 0.0,
            anchor_sel_rects: Vec::new(),
            anchor_members: None,
            materialized_anchor_rects: 0,
        }
    }

    fn velocity_test_model() -> yinhe_core::YinModel {
        use std::sync::Arc;
        use yinhe_core::{NoteEvent, TrackData};
        let mut model = yinhe_core::YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        model.load_track_notes(vec![vec![
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 400,
                key: 60,
                velocity: 100,
            },
            NoteEvent {
                id: 0,
                start_tick: 500,
                end_tick: 900,
                key: 64,
                velocity: 40,
            },
        ]]);
        model.rebuild();
        model
    }

    fn velocity_key_for(doc_id: u64, model: &yinhe_core::YinModel, visible: &[bool]) -> u64 {
        let note_sig = yinhe_core::note_geometry_signature(
            &model.note_revisions,
            Some(&model.region_revisions),
        );
        crate::velocity_data_key(doc_id, note_sig, crate::hash_bools(visible))
    }

    fn wait_velocity_summary(
        renderer: &mut InstanceRenderer,
        model: &std::sync::Arc<yinhe_core::YinModel>,
        visible: &[bool],
        key: u64,
        window: VelocityViewWindow,
    ) -> std::sync::Arc<crate::VelocitySnapshot> {
        let deadline = Instant::now() + std::time::Duration::from_secs(30);
        loop {
            renderer.poll_velocity_summary(Some(model), visible, key, window);
            if let Some(snapshot) = renderer.velocity_snapshot()
                && snapshot.matches_request(key, window)
            {
                return snapshot;
            }
            assert!(Instant::now() < deadline, "等待力度摘要超时");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_velocity_frame(
        renderer: &mut InstanceRenderer,
        view: &AutomationPanelView,
        model: &yinhe_core::YinModel,
        visible: &[bool],
        revision: u64,
        key: u64,
    ) -> (bool, AutomationPrepStats) {
        let mut stats = AutomationPrepStats::default();
        let rebuilt = prepare_with_stats(
            renderer,
            0,
            240,
            100,
            view,
            &[],
            Some(model),
            visible,
            &std::collections::HashSet::new(),
            &[[0.8, 0.4, 0.2, 1.0]],
            1.0,
            3.0,
            false,
            crate::automation::ANCHOR_SCALE_DESKTOP,
            127.0,
            None,
            revision,
            key,
            AnchorSelection::None,
            None,
            &[],
            0,
            &mut stats,
        );
        (rebuilt, stats)
    }

    fn read_rgba(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> Vec<[u8; 4]> {
        use wgpu::*;
        let bytes_per_row = width * 4;
        let aligned_row = bytes_per_row.div_ceil(256) * 256;
        let buffer = device.create_buffer(&BufferDescriptor {
            label: Some("am_velocity_readback"),
            size: u64::from(aligned_row) * u64::from(height),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(aligned_row),
                    rows_per_image: Some(height),
                },
            },
            Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([enc.finish()]);
        let slice = buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        device.poll(PollType::wait_indefinitely()).expect("poll");
        rx.recv().expect("map").expect("readback");
        let data = slice.get_mapped_range().expect("mapped range");
        let mut out = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                let i = (y * aligned_row + x * 4) as usize;
                out.push([data[i], data[i + 1], data[i + 2], data[i + 3]]);
            }
        }
        drop(data);
        buffer.unmap();
        out
    }

    /// 24 回归：PR 生产端与 AM 消费端使用同一个数据键构造入口，
    /// 刻意让文档 revision 与音符内容键不同，摘要仍必须被接受并画出。
    #[test]
    fn velocity_summary_key_shared_by_pr_producer_and_am_consumer() {
        use std::sync::Arc;
        let Some((device, queue)) = crate::cull::tests::headless_device() else {
            return;
        };
        let model = Arc::new(velocity_test_model());
        let visible = [true];
        let doc_id = 17u64;
        let revision = 9001u64;
        let key = velocity_key_for(doc_id, &model, &visible);
        let tv_hash = crate::hash_bools(&visible);
        assert_ne!(
            key,
            revision ^ tv_hash.rotate_left(32),
            "测试必须让旧消费端键（revision）与当前预期键不同"
        );
        let window = VelocitySummary::view_window(0.1, 0, 2200).expect("0.1 应走摘要");
        let mut producer = InstanceRenderer::new(
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        let snapshot = wait_velocity_summary(&mut producer, &model, &visible, key, window);
        assert_eq!(snapshot.data_key(), key);
        println!(
            "[velocity24] expected_key={key} snapshot_key={} source=Summary window={:?}",
            snapshot.data_key(),
            snapshot.window()
        );

        let mut am = InstanceRenderer::new(
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        am.set_velocity_summary_shared(Some(snapshot.clone()));
        let mut view = velocity_test_view(0.1);
        // 旧缺陷复现：消费端按 revision 拼键时，正确的摘要被拒收且没有实例。
        let legacy_key = revision ^ tv_hash.rotate_left(32);
        let (_, legacy_stats) =
            prepare_velocity_frame(&mut am, &view, &model, &visible, revision, legacy_key);
        assert_eq!(legacy_stats.instances, 0, "旧键不一致正是力度条消失的复现");
        // 重置后按同一构造函数给出的当前预期键消费。
        am = InstanceRenderer::new(
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        am.set_velocity_summary_shared(Some(snapshot));
        let (rebuilt, stats) =
            prepare_velocity_frame(&mut am, &view, &model, &visible, revision, key);
        assert!(rebuilt && stats.layers_rebuilt >= 1, "摘要必须被 AM 接受");
        assert!(stats.instances > 0, "AM 力度实例不能为空");
        let geometry = am.velocity_layer_geometry().expect("摘要覆盖区间");
        assert_eq!(geometry.data_identity, layer_cache_key(&[key, 0]));
        assert!(geometry.covers(0, 2200));
        println!(
            "[velocity24] source=Summary instances={} cover=({}, {})",
            stats.instances, geometry.tick_start, geometry.tick_end
        );

        // 仅改轨名等非音符编辑：revision 变但数据键不变，复用实例不重建。
        let (rebuilt_same, stats_same) =
            prepare_velocity_frame(&mut am, &view, &model, &visible, revision + 1, key);
        assert!(!rebuilt_same && stats_same.layers_rebuilt == 0);
        assert_eq!(stats_same.instances, stats.instances);

        // 0.125 px/tick 仍走摘要；0.2 px/tick 走 Raw。
        assert!(VelocitySummary::view_window(0.125, 0, 1760).is_some());
        assert!(VelocitySummary::view_window(0.2, 0, 1100).is_none());

        view.base.pixels_per_tick = 0.2;
        let (raw_rebuilt, raw_stats) =
            prepare_velocity_frame(&mut am, &view, &model, &visible, revision + 2, key);
        assert!(raw_rebuilt, "0.2 首帧应构建 Raw 实例");
        assert!(raw_stats.instances > 0);
        let raw_geometry = am.velocity_layer_geometry().expect("Raw 覆盖区间");
        assert_eq!(raw_geometry.data_identity, layer_cache_key(&[key, 0]));
        assert!(raw_geometry.covers(0, 1100));
        println!(
            "[velocity24] source=Raw instances={} cover=({}, {})",
            raw_stats.instances, raw_geometry.tick_start, raw_geometry.tick_end
        );

        // 从 Raw 缩回摘要：旧摘要仍覆盖当前视口，应直接恢复摘要。
        view.base.pixels_per_tick = 0.1;
        let (summary_again, stats_again) =
            prepare_velocity_frame(&mut am, &view, &model, &visible, revision + 3, key);
        assert!(summary_again && stats_again.instances > 0);
        assert!(
            am.velocity_layer_geometry()
                .is_some_and(|g| g.covers(0, 2200))
        );

        // 反复跨摘要/Raw 档位，实例不消失。
        for (i, ppu) in [0.2f64, 0.1, 0.125, 0.2, 0.1].into_iter().enumerate() {
            view.base.pixels_per_tick = ppu;
            let (_, bracket_stats) = prepare_velocity_frame(
                &mut am,
                &view,
                &model,
                &visible,
                revision + 10 + i as u64,
                key,
            );
            assert!(bracket_stats.instances > 0, "ppu={ppu} 跨档后实例丢失");
        }

        // 切轨（选中置顶集合变化）改变几何身份，必须重建实例。
        let mut selected_tracks = std::collections::HashSet::new();
        selected_tracks.insert(0u16);
        let mut track_stats = AutomationPrepStats::default();
        let track_rebuilt = prepare_with_stats(
            &mut am,
            0,
            240,
            100,
            &view,
            &[],
            Some(model.as_ref()),
            &visible,
            &selected_tracks,
            &[[0.8, 0.4, 0.2, 1.0]],
            1.0,
            3.0,
            false,
            crate::automation::ANCHOR_SCALE_DESKTOP,
            127.0,
            None,
            revision + 20,
            key,
            AnchorSelection::None,
            None,
            &[],
            0,
            &mut track_stats,
        );
        assert!(track_rebuilt && track_stats.instances > 0, "切轨后应重建");

        // CC 曲线继续由 revision 决定刷新。
        let cc_lane = AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: vec![
                AutomationEvent {
                    id: 1,
                    tick: 10,
                    value: 0.8,
                    shape: SegmentShape::Step,
                },
                AutomationEvent {
                    id: 2,
                    tick: 100,
                    value: 0.2,
                    shape: SegmentShape::Step,
                },
            ],
        };
        let mut cc_view = velocity_test_view(1.0);
        cc_view.show_velocity = false;
        let prepare_cc = |renderer: &mut InstanceRenderer, revision: u64| {
            let mut stats = AutomationPrepStats::default();
            let rebuilt = prepare_with_stats(
                renderer,
                0,
                240,
                100,
                &cc_view,
                &[&cc_lane],
                Some(model.as_ref()),
                &visible,
                &std::collections::HashSet::new(),
                &[[0.8, 0.4, 0.2, 1.0]],
                1.0,
                3.0,
                false,
                crate::automation::ANCHOR_SCALE_DESKTOP,
                1.0,
                None,
                revision,
                key,
                AnchorSelection::None,
                None,
                &[],
                0,
                &mut stats,
            );
            (rebuilt, stats)
        };
        let (cc_a, cc_stats_a) = prepare_cc(&mut am, 10);
        assert!(cc_a && cc_stats_a.instances > 0);
        let (cc_b, _) = prepare_cc(&mut am, 10);
        assert!(!cc_b, "同 revision 命中缓存");
        let (cc_c, _) = prepare_cc(&mut am, 11);
        assert!(cc_c, "CC revision 变化必须重建");
    }

    /// 24 回归：数据键变化后旧摘要被拒收，等待期间不把清空层当成可复用覆盖，
    /// 也只清空一次；新摘要到达后恢复实例。
    #[test]
    fn velocity_waits_for_matching_key_without_fake_coverage() {
        use std::sync::Arc;
        let Some((device, queue)) = crate::cull::tests::headless_device() else {
            return;
        };
        let mut model = Arc::new(velocity_test_model());
        let visible = [true];
        let doc_id = 17u64;
        let revision = 42u64;
        let key_old = velocity_key_for(doc_id, &model, &visible);
        let window = VelocitySummary::view_window(0.1, 0, 2200).expect("摘要档");
        let mut producer = InstanceRenderer::new(
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        let old_snapshot = wait_velocity_summary(&mut producer, &model, &visible, key_old, window);

        let mut am = InstanceRenderer::new(
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        am.set_velocity_summary_shared(Some(old_snapshot));
        let view = velocity_test_view(0.1);
        let (first, first_stats) =
            prepare_velocity_frame(&mut am, &view, &model, &visible, revision, key_old);
        assert!(first && first_stats.instances > 0);

        let old_identity = am
            .velocity_layer_geometry()
            .expect("旧摘要覆盖区间")
            .data_identity;
        // 编辑力度：内容指纹变化，但 AM 尚未收到新摘要。此时保留上一份
        // 有效显示内容作为过期预览，不上传空实例层；几何身份仍是旧数据键，
        // 不会被当作当前精确覆盖。
        let target = *model.notes[60].range(100, 101).next().expect("音符");
        Arc::make_mut(&mut model).update_note_at(
            60,
            target.start_tick,
            target.track,
            target.id,
            |n| n.velocity = 30,
        );
        let key_new = velocity_key_for(doc_id, &model, &visible);
        assert_ne!(key_new, key_old, "力度编辑必须改变数据键");
        let (pending, pending_stats) =
            prepare_velocity_frame(&mut am, &view, &model, &visible, revision + 1, key_new);
        assert!(pending, "新身份首帧应更新叠加层并继续显示旧内容预览");
        assert_eq!(
            pending_stats.instances, first_stats.instances,
            "等待新摘要时不得清空有效力度实例"
        );
        assert_eq!(
            am.velocity_layer_geometry().map(|g| g.data_identity),
            Some(old_identity),
            "保留预览不得把旧摘要标成新数据身份"
        );
        let (pending_again, _) =
            prepare_velocity_frame(&mut am, &view, &model, &visible, revision + 1, key_new);
        assert!(!pending_again, "等待期间静止不得每帧重复重画");
        assert_eq!(
            am.velocity_layer_geometry().map(|g| g.data_identity),
            Some(old_identity)
        );

        let new_snapshot = wait_velocity_summary(&mut producer, &model, &visible, key_new, window);
        assert_eq!(new_snapshot.data_key(), key_new);
        am.set_velocity_summary_shared(Some(new_snapshot));
        let (restored, restored_stats) =
            prepare_velocity_frame(&mut am, &view, &model, &visible, revision + 1, key_new);
        assert!(restored && restored_stats.instances > 0, "新摘要到达应恢复");
        assert!(
            am.velocity_layer_geometry()
                .is_some_and(|g| g.covers(0, 2200))
        );

        // 删除最后一个音符：暂时没有新摘要也必须按合法空内容立即清空，不保留旧条。
        let empty_model = Arc::new(yinhe_core::YinModel {
            ..Default::default()
        });
        let key_empty = velocity_key_for(doc_id, &empty_model, &visible);
        let (cleared, cleared_stats) = prepare_velocity_frame(
            &mut am,
            &view,
            &empty_model,
            &visible,
            revision + 2,
            key_empty,
        );
        assert!(cleared, "合法空内容应清空旧力度层");
        assert_eq!(cleared_stats.instances, 0);
        assert!(
            am.velocity_layer_geometry().is_none(),
            "清空后不得保留旧覆盖身份"
        );
    }

    /// 24 像素回读：摘要（0.1/0.125）与 Raw（0.2）都要在音符处出像素，
    /// 且空白区域保持透明。
    #[test]
    fn velocity_layers_paint_pixels_for_summary_and_raw() {
        use std::sync::Arc;
        let Some((device, queue)) = crate::cull::tests::headless_device() else {
            return;
        };
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let (width, height) = (240u32, 100u32);
        let model = Arc::new(velocity_test_model());
        let visible = [true];
        let key = velocity_key_for(17, &model, &visible);
        let mut producer = InstanceRenderer::new(device.clone(), queue.clone(), format);
        let snapshot = wait_velocity_summary(
            &mut producer,
            &model,
            &visible,
            key,
            VelocitySummary::view_window(0.1, 0, 2200).expect("摘要档"),
        );
        let mut am = InstanceRenderer::new(device.clone(), queue.clone(), format);
        am.set_velocity_summary_shared(Some(snapshot));
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("am_velocity_target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target_view = target.create_view(&Default::default());

        for ppu in [0.1f64, 0.125, 0.2] {
            let view = velocity_test_view(ppu);
            let (_, stats) = prepare_velocity_frame(&mut am, &view, &model, &visible, 7, key);
            assert!(stats.instances > 0, "ppu={ppu} 实例数应为正");
            let mut enc = device.create_command_encoder(&Default::default());
            am.draw(&mut enc, &target_view, width, height);
            queue.submit([enc.finish()]);
            let px = read_rgba(&device, &queue, &target, width, height);
            // 第一颗音符 tick=100, velocity=100：简化按横坐标聚类判断有像素。
            let x_marker = 20 + (100.0 * ppu) as u32;
            let mut near = 0usize;
            let mut far = 0usize;
            for y in 0..height {
                for x in 0..width {
                    let a = px[(y * width + x) as usize][3];
                    if a == 0 {
                        continue;
                    }
                    if x.abs_diff(x_marker) <= 6 {
                        near += 1;
                    }
                    // 两颗音符的门控横线最右只到 x≈200（0.2 px/tick）。
                    if x >= 215 {
                        far += 1;
                    }
                }
            }
            println!("[velocity24] ppu={ppu} non_zero_near_marker={near} far_background={far}");
            assert!(near > 0, "ppu={ppu} 未画出力度 marker 像素");
            assert_eq!(far, 0, "ppu={ppu} 空白区域不应有像素");
        }
    }

    /// Raw 与 LOD 的力度圆点都必须有完整抗锯齿：在多个 DPI/面板高度之外，
    /// 这里从生产 prepare 路径分别走 Raw 与摘要档，按独立圆形 SDF 参考逐像素
    /// 比较圆点 alpha（避开 gate 横线的水平带）。
    #[test]
    fn velocity_raw_and_summary_dots_match_antialias_reference() {
        use std::sync::Arc;
        use yinhe_core::{NoteEvent, TrackData};
        let Some((device, queue)) = crate::cull::tests::headless_device() else {
            return;
        };
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let (width, height) = (240u32, 100u32);
        let mut model = yinhe_core::YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        model.load_track_notes(vec![vec![NoteEvent {
            id: 0,
            start_tick: 103,
            end_tick: 104,
            key: 60,
            velocity: 63,
        }]]);
        model.rebuild();
        let model = Arc::new(model);
        let visible = [true];
        let key = velocity_key_for(17, &model, &visible);
        let reference = |x: f32, y: f32, cx: f32, cy: f32, r: f32| -> f32 {
            let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
            let t = (d - (r - 0.5)).clamp(0.0, 1.0);
            1.0 - t * t * (3.0 - 2.0 * t)
        };
        for (ppu, summary) in [(1.07f64, false), (0.1f64, true)] {
            let mut am = InstanceRenderer::new(device.clone(), queue.clone(), format);
            if summary {
                let window = VelocitySummary::view_window(ppu as f32, 0, 2200).expect("摘要档");
                let snapshot = wait_velocity_summary(&mut am, &model, &visible, key, window);
                am.set_velocity_summary_shared(Some(snapshot));
            }
            let view = velocity_test_view(ppu);
            let (_, stats) = prepare_velocity_frame(&mut am, &view, &model, &visible, 7, key);
            assert!(stats.instances > 0, "ppu={ppu} 应生成力度实例");
            let target = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("am_velocity_aa_target"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let target_view = target.create_view(&Default::default());
            let mut enc = device.create_command_encoder(&Default::default());
            am.draw(&mut enc, &target_view, width, height);
            queue.submit([enc.finish()]);
            let px = read_rgba(&device, &queue, &target, width, height);
            let cx = 20.0 + 103.0 * ppu as f32;
            let cy = view.velocity_to_y(3.0, 63.0);
            let r = 3.0f32;
            let mut max_diff = 0.0f32;
            let mut worst = None;
            for py in 0..height {
                for pxx in 0..width {
                    let lx = pxx as f32 + 0.5;
                    let ly = py as f32 + 0.5;
                    // gate 横线在圆点右侧 ±1.5px 带内，避免把线覆盖误当圆点。
                    if lx >= cx - r && (ly - cy).abs() < 2.0 {
                        continue;
                    }
                    let expected = reference(lx, ly, cx, cy, r);
                    let actual = px[(py * width + pxx) as usize][3] as f32 / 255.0;
                    let diff = (expected - actual).abs();
                    if diff > max_diff {
                        max_diff = diff;
                        worst = Some((pxx, py, expected, actual));
                    }
                }
            }
            assert!(
                max_diff <= 3.0 / 255.0,
                "ppu={ppu} summary={summary} 圆点抗锯齿与 SDF 参考不符:                  max_diff={max_diff:.4} worst={worst:?}"
            );
        }
    }

    /// 24 旧数据键像素对照：旧消费端按 revision 拼键时，正确的 PR 力度摘要
    /// 会被拒收，整张离屏纹理为 0 像素；改为共享生产数据键后同一离屏目标
    /// 必须恢复可见力度像素，且空白区域保持透明。
    #[test]
    fn stale_revision_key_paints_zero_pixels_and_shared_key_restores_pixels() {
        use std::sync::Arc;
        let Some((device, queue)) = crate::cull::tests::headless_device() else {
            return;
        };
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let (width, height) = (240u32, 100u32);
        let model = Arc::new(velocity_test_model());
        let visible = [true];
        let doc_id = 17u64;
        let revision = 9001u64;
        let key = velocity_key_for(doc_id, &model, &visible);
        let legacy_key = revision ^ crate::hash_bools(&visible).rotate_left(32);
        assert_ne!(key, legacy_key, "旧 revision 键必须与实际数据键不同");
        let window = VelocitySummary::view_window(0.1, 0, 2200).expect("0.1 摘要档");
        let mut producer = InstanceRenderer::new(device.clone(), queue.clone(), format);
        let snapshot = wait_velocity_summary(&mut producer, &model, &visible, key, window);
        let mut am = InstanceRenderer::new(device.clone(), queue.clone(), format);
        am.set_velocity_summary_shared(Some(snapshot));
        let view = velocity_test_view(0.1);
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("velocity24_legacy_target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target_view = target.create_view(&Default::default());

        let (_, stale_stats) =
            prepare_velocity_frame(&mut am, &view, &model, &visible, revision, legacy_key);
        assert_eq!(stale_stats.instances, 0, "旧键必须拒收正确摘要");
        let mut enc = device.create_command_encoder(&Default::default());
        am.draw(&mut enc, &target_view, width, height);
        queue.submit([enc.finish()]);
        let stale_px = read_rgba(&device, &queue, &target, width, height);
        let stale_nonzero = stale_px.iter().filter(|p| p[3] != 0).count();
        println!(
            "[velocity24-legacy] legacy_key={legacy_key} stale_instances={} stale_nonzero_px={stale_nonzero}",
            stale_stats.instances
        );
        assert_eq!(stale_nonzero, 0, "旧键拒收摘要后底图应完全透明");

        let (rebuilt, good_stats) =
            prepare_velocity_frame(&mut am, &view, &model, &visible, revision, key);
        assert!(
            rebuilt && good_stats.instances > 0,
            "共享数据键必须恢复力度实例"
        );
        let mut enc = device.create_command_encoder(&Default::default());
        am.draw(&mut enc, &target_view, width, height);
        queue.submit([enc.finish()]);
        let px = read_rgba(&device, &queue, &target, width, height);
        let non_zero = px.iter().filter(|p| p[3] != 0).count();
        let far = (215..width)
            .flat_map(|x| (0..height).map(move |y| (x, y)))
            .filter(|&(x, y)| px[(y * width + x) as usize][3] != 0)
            .count();
        println!(
            "[velocity24-legacy] shared_key={key} good_instances={} non_zero_px={non_zero} far_px={far}",
            good_stats.instances
        );
        assert!(non_zero > 0, "共享数据键应画出可见力度像素");
        assert_eq!(far, 0, "空白区域不应有力度像素");
    }

    /// 成员态（显式成员、无矩形）力度选中层每帧 prepare 基准（ignored，release）。
    #[test]
    #[ignore]
    fn members_only_overlay_prepare_bench() {
        use std::sync::Arc;
        use std::time::Instant;
        let Some((device, queue)) = crate::cull::tests::headless_device() else {
            return;
        };
        let count = std::env::var("YIN_AM_MEMBERS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(20_000usize);
        let mut events = Vec::with_capacity(count);
        for i in 0..count {
            let tick = (i as u32 * 1100) / count as u32;
            events.push(yinhe_core::NoteEvent {
                id: 0,
                start_tick: tick,
                end_tick: tick + 60,
                key: 60 + (i % 12) as u8,
                velocity: 64,
            });
        }
        let mut model = yinhe_core::YinModel {
            tracks: vec![Arc::new(yinhe_core::TrackData::new(0, 0))],
            ..Default::default()
        };
        model.load_track_notes(vec![events]);
        model.rebuild();
        let mut sel = yinhe_core::Selection::default();
        sel.set_members(1..=count as u32);
        let view = velocity_test_view(0.2);
        let visible = [true];
        let key = velocity_key_for(17, &model, &visible);
        let mut renderer = InstanceRenderer::new(
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        let mut stats = AutomationPrepStats::default();
        let mut frame_ms = Vec::new();
        let mut rebuilt_count = 0usize;
        for frame in 0..8 {
            let started = Instant::now();
            let rebuilt = prepare_with_stats(
                &mut renderer,
                0,
                240,
                100,
                &view,
                &[],
                Some(&model),
                &visible,
                &std::collections::HashSet::new(),
                &[[0.8, 0.4, 0.2, 1.0]],
                1.0,
                3.0,
                false,
                crate::automation::ANCHOR_SCALE_DESKTOP,
                127.0,
                None,
                0,
                key,
                AnchorSelection::None,
                Some(&sel),
                &[],
                0,
                &mut stats,
            );
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            if frame >= 2 {
                frame_ms.push(ms);
            }
            if frame > 0 && rebuilt {
                rebuilt_count += 1;
            }
        }
        frame_ms.sort_by(|a, b| a.total_cmp(b));
        eprintln!(
            "[wgpu_bench][members_only] notes={count} instances={} frame_med_ms={:.3} frame_max_ms={:.3} rebuilt_after_first={rebuilt_count}",
            stats.instances,
            frame_ms.get(frame_ms.len() / 2).copied().unwrap_or(0.0),
            frame_ms.last().copied().unwrap_or(0.0),
        );
    }

    /// Raw 力度底图世界坐标窗口：滚动/缩放在窗口内复用实例不重建，
    /// 超出覆盖范围才重建并更新几何覆盖。
    #[test]
    fn raw_velocity_scroll_and_zoom_reuse_world_window_until_exit() {
        let Some((device, queue)) = crate::cull::tests::headless_device() else {
            return;
        };
        let model = velocity_test_model();
        let visible = [true];
        let mut views = velocity_test_view(0.2);
        let key = velocity_key_for(17, &model, &visible);
        let mut renderer = InstanceRenderer::new(
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        let mut stats = AutomationPrepStats::default();
        let prep = |renderer: &mut InstanceRenderer,
                    view: &AutomationPanelView,
                    stats: &mut AutomationPrepStats| {
            prepare_with_stats(
                renderer,
                0,
                240,
                100,
                view,
                &[],
                Some(&model),
                &visible,
                &std::collections::HashSet::new(),
                &[[0.8, 0.4, 0.2, 1.0]],
                1.0,
                3.0,
                false,
                crate::automation::ANCHOR_SCALE_DESKTOP,
                127.0,
                None,
                0,
                key,
                AnchorSelection::None,
                None,
                &[],
                0,
                stats,
            )
        };
        assert!(prep(&mut renderer, &views, &mut stats), "Raw 首帧构建");
        let first = renderer.velocity_layer_geometry().expect("Raw 窗口几何");
        assert!(first.raw_window && first.covers(0, 1100));
        let first_instances = stats.instances;
        assert!(first_instances > 0);

        // 滚动：可见 [500,1600] 仍在窗口内 → 直接复用已上传实例。
        views.base.scroll_x = 100.0;
        assert!(
            !prep(&mut renderer, &views, &mut stats),
            "窗口内滚动不得重建"
        );
        assert_eq!(stats.instances, first_instances);
        assert!(renderer.velocity_layer_is_current(
            key,
            &std::collections::HashSet::new(),
            (500, 1600)
        ));

        // 缩放：ppu 变化但可见范围仍被窗口覆盖 → 只换 uniforms，不重建。
        views.base.pixels_per_tick = 0.25;
        views.base.scroll_x = 125.0;
        assert!(
            !prep(&mut renderer, &views, &mut stats),
            "窗口内缩放不得重建"
        );
        assert_eq!(
            renderer
                .velocity_layer_geometry()
                .map(|g| (g.tick_start, g.tick_end)),
            Some((first.tick_start, first.tick_end))
        );

        // 滚出窗口 → 重建新窗口，几何覆盖随视口更新。
        views.base.scroll_x = 5000.0;
        assert!(prep(&mut renderer, &views, &mut stats), "滚出窗口应重建");
        let moved = renderer.velocity_layer_geometry().expect("新窗口几何");
        assert!(moved.raw_window);
        assert!(moved.tick_start > first.tick_start || moved.tick_end > first.tick_end);
        assert!(
            renderer.velocity_layer_is_current(
                key,
                &std::collections::HashSet::new(),
                (moved.tick_start, moved.tick_end)
            ),
            "新窗口应覆盖新视口"
        );
    }

    /// 原始力度底图的选中层与基础层共用世界坐标窗口：带矩形选区在窗口内
    /// 滚动不重建两层，滚出窗口后两层一起重建为新区间的选中集合。
    #[test]
    fn raw_velocity_selected_overlay_reuses_world_window_with_selection() {
        use std::sync::Arc;
        use yinhe_core::{NoteEvent, TrackData};
        let Some((device, queue)) = crate::cull::tests::headless_device() else {
            return;
        };
        let mut model = yinhe_core::YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        let events: Vec<NoteEvent> = (0..10u32)
            .map(|i| NoteEvent {
                id: 0,
                start_tick: 100 + i * 500,
                end_tick: 200 + i * 500,
                key: 60,
                velocity: 80,
            })
            .collect();
        model.load_track_notes(vec![events]);
        model.rebuild();
        let mut sel = yinhe_core::Selection::default();
        sel.add_rect_track(0, 6000, 60, 60, 0, 0);
        let visible = [true];
        let mut views = velocity_test_view(0.2);
        let key = velocity_key_for(17, &model, &visible);
        let mut renderer = InstanceRenderer::new(
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        let mut stats = AutomationPrepStats::default();
        let prep = |renderer: &mut InstanceRenderer,
                    view: &AutomationPanelView,
                    stats: &mut AutomationPrepStats| {
            prepare_with_stats(
                renderer,
                0,
                240,
                100,
                view,
                &[],
                Some(&model),
                &visible,
                &std::collections::HashSet::new(),
                &[[0.8, 0.4, 0.2, 1.0]],
                1.0,
                3.0,
                false,
                crate::automation::ANCHOR_SCALE_DESKTOP,
                127.0,
                None,
                0,
                key,
                AnchorSelection::None,
                Some(&sel),
                &[],
                0,
                stats,
            )
        };
        assert!(prep(&mut renderer, &views, &mut stats), "首帧构建底图");
        let geometry = renderer.velocity_layer_geometry().expect("Raw 窗口几何");
        assert_eq!((geometry.tick_start, geometry.tick_end), (0, 2200));
        let selected = renderer.velocity_layer_upload_stats(1).expect("选中层统计");
        let mut expected = Vec::new();
        crate::automation::velocity_bars::build_selected_velocity_bars_in_range(
            &mut expected,
            &model,
            &visible,
            &sel,
            0.0,
            2200.0,
        );
        assert_eq!(
            selected.instances,
            expected.len(),
            "选中层覆盖整个世界窗口而非仅当前可见范围"
        );
        assert!(selected.write_bytes > 0);

        // 窗口内滚动：基础层与选中层都只改 uniforms，不重建、不写入。
        views.base.scroll_x = 40.0;
        assert!(!prep(&mut renderer, &views, &mut stats), "窗口内滚动不重建");
        assert_eq!(
            renderer
                .velocity_layer_upload_stats(1)
                .map(|s| s.write_bytes),
            Some(0),
            "选中层命中缓存不重写"
        );

        // 滚出窗口：基础层换到新区间，选中层同步重建为新窗口内的成员。
        views.base.scroll_x = 600.0;
        assert!(prep(&mut renderer, &views, &mut stats), "滚出窗口应重建");
        let moved = renderer.velocity_layer_geometry().expect("新窗口几何");
        assert_eq!((moved.tick_start, moved.tick_end), (2200, 4400));
        let mut expected_moved = Vec::new();
        crate::automation::velocity_bars::build_selected_velocity_bars_in_range(
            &mut expected_moved,
            &model,
            &visible,
            &sel,
            2200.0,
            4400.0,
        );
        let selected = renderer.velocity_layer_upload_stats(1).expect("选中层统计");
        assert_eq!(selected.instances, expected_moved.len());
        assert!(selected.write_bytes > 0);
        assert!(
            expected_moved.len() < expected.len(),
            "新窗口成员少于首窗口"
        );
    }

    /// 选框范围不变但显式成员变化：选中层缓存键必须失效并上传新成员，
    /// 不发生旧选区残留；成员恢复后再次重建。
    #[test]
    fn raw_velocity_selection_members_change_invalidates_with_same_rect() {
        use std::sync::Arc;
        use yinhe_core::{NoteEvent, TrackData};
        let Some((device, queue)) = crate::cull::tests::headless_device() else {
            return;
        };
        let mut model = yinhe_core::YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        model.load_track_notes(vec![vec![
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 200,
                key: 60,
                velocity: 80,
            },
            NoteEvent {
                id: 0,
                start_tick: 500,
                end_tick: 600,
                key: 64,
                velocity: 90,
            },
        ]]);
        model.rebuild();
        let ids: Vec<u32> = (60..=64u8)
            .flat_map(|k| model.notes[k as usize].iter().map(|n| n.id))
            .collect();
        assert_eq!(ids.len(), 2);
        let mut sel = yinhe_core::Selection::default();
        sel.add_rect_track(0, 2000, 60, 64, 0, 0);
        sel.set_members([ids[0]]);
        let visible = [true];
        let views = velocity_test_view(0.2);
        let key = velocity_key_for(17, &model, &visible);
        let mut renderer = InstanceRenderer::new(
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        let mut stats = AutomationPrepStats::default();
        let prep = |renderer: &mut InstanceRenderer,
                    sel: &yinhe_core::Selection,
                    stats: &mut AutomationPrepStats| {
            prepare_with_stats(
                renderer,
                0,
                240,
                100,
                &views,
                &[],
                Some(&model),
                &visible,
                &std::collections::HashSet::new(),
                &[[0.8, 0.4, 0.2, 1.0]],
                1.0,
                3.0,
                false,
                crate::automation::ANCHOR_SCALE_DESKTOP,
                127.0,
                None,
                0,
                key,
                AnchorSelection::None,
                Some(sel),
                &[],
                0,
                stats,
            )
        };
        assert!(prep(&mut renderer, &sel, &mut stats), "首帧构建两层");
        let first = renderer.velocity_layer_upload_stats(1).expect("选中层统计");
        assert!(first.write_bytes > 0);
        let first_instances = first.instances;
        assert!(first_instances > 0);

        // 同一选框范围，成员换成第二个音符：必须失效重建，数量与状态一致。
        sel.set_members([ids[1]]);
        let rebuilt = prep(&mut renderer, &sel, &mut stats);
        assert!(
            rebuilt
                || renderer
                    .velocity_layer_upload_stats(1)
                    .is_some_and(|s| s.write_bytes > 0),
            "成员变化后选中层应重传"
        );
        let changed = renderer.velocity_layer_upload_stats(1).expect("选中层统计");
        assert_eq!(
            changed.instances, first_instances,
            "单成员替换实例数仍为 1 组"
        );
        // 同一成员再次 prepare：缓存命中不重写。
        let _ = prep(&mut renderer, &sel, &mut stats);
        assert_eq!(
            renderer
                .velocity_layer_upload_stats(1)
                .map(|s| s.write_bytes),
            Some(0),
            "成员未变时缓存命中"
        );
    }
}
