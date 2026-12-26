//! PR 横向缩放（仅 ppu 变化、音高纵向布局不变）的单纹理分区替换。
//!
//! 缩放瞬间旧纹理仍按旧比例拉伸显示；随后按音高行/空行带分区，逐个区域
//! 用当前视口重绘（只清该区域内容列），已替换区域显示新画面，未替换区域
//! 继续显示旧画面拉伸，一直到全部音高带完成后再把纹理重新作为新平移锚点。
//! 全程不分配第二张纹理。

use eframe::egui;

use super::horizontal::HorizontalCanvas;
use super::placement::{ViewParams, texture_placement};
use super::*;

const HIDDEN_ROW: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct ZoomSnapshot {
    uniforms: Uniforms,
    view: ViewParams,
    content_sig: u64,
    data_sig: u64,
}

impl ZoomSnapshot {
    fn matches(&self, other: &Self) -> bool {
        self.view.bits_eq(&other.view)
            && self.content_sig == other.content_sig
            && self.data_sig == other.data_sig
    }
}

#[derive(Clone)]
enum ZoomBandState {
    Old,
    Written(Box<ZoomSnapshot>),
}

#[derive(Clone)]
struct ZoomBand {
    y0: u32,
    y1: u32,
    keys: Option<(u8, u8)>,
    state: ZoomBandState,
}

#[derive(Clone)]
struct ZoomPending {
    band_index: usize,
    rect: (u32, u32, u32, u32),
    snapshot: ZoomSnapshot,
    work: yinhe_wgpu::ProgressiveWork,
    cursor: yinhe_wgpu::ProgressiveCursor,
    selected_phase: bool,
    phase: yinhe_wgpu::ProgressivePhase,
    cleared: bool,
}

#[derive(Clone)]
pub(super) struct HorizontalZoom {
    old: HorizontalCanvas,
    bands: Vec<ZoomBand>,
    pending: Option<ZoomPending>,
    kb_phys: i64,
    p_px: i64,
    content_sig: u64,
    data_sig: u64,
    /// 下一轮选择过期音高带的轮转起点，避免连续缩放时首个带永远饥饿。
    next_band: usize,
}

impl HorizontalZoom {
    pub(super) fn new(
        old: HorizontalCanvas,
        uniforms: &Uniforms,
        actual: (u32, u32),
        requested: (u32, u32),
    ) -> Option<Self> {
        if actual != requested || actual.0 == 0 || actual.1 == 0 {
            return None;
        }
        let kb = old.kb_phys as f64;
        if kb <= 0.0 || kb >= f64::from(actual.0) {
            return None;
        }
        let bands = build_zoom_bands(uniforms, actual)?;
        if bands.is_empty() {
            return None;
        }
        Some(Self {
            content_sig: old.content_sig,
            data_sig: old.data_sig,
            kb_phys: old.kb_phys,
            p_px: i64::from(actual.0),
            old,
            bands,
            pending: None,
            next_band: 0,
        })
    }

    fn all_written_same(&self) -> Option<ZoomSnapshot> {
        let mut first = None;
        for band in &self.bands {
            let ZoomBandState::Written(snap) = &band.state else {
                return None;
            };
            let snap = **snap;
            match first {
                None => first = Some(snap),
                Some(prev) if !prev.matches(&snap) => return None,
                Some(_) => {}
            }
        }
        first
    }

    #[cfg(test)]
    fn test_bands(&self) -> Vec<(u32, u32, bool)> {
        self.bands
            .iter()
            .map(|b| (b.y0, b.y1, matches!(&b.state, ZoomBandState::Written(_))))
            .collect()
    }
}

/// 按可见物理像素行的音高所属行分组；空行连续合并，减少无意义提交。
fn build_zoom_bands(uniforms: &Uniforms, actual: (u32, u32)) -> Option<Vec<ZoomBand>> {
    if uniforms.mode != 1
        || uniforms.orientation != 0
        || uniforms.height <= 0.0
        || uniforms.key_height <= 0.0
        || !uniforms.key_height.is_finite()
        || !uniforms.scroll_y.is_finite()
        || actual.1 == 0
    {
        return None;
    }
    let sy = f64::from(actual.1) / f64::from(uniforms.height);
    if !sy.is_finite() || sy <= 0.0 {
        return None;
    }
    let kh = f64::from(uniforms.key_height);
    let scroll_y = f64::from(uniforms.scroll_y);
    let total = f64::from(uniforms.row_count) * kh;
    let row_of_y = |py: u32| -> f64 {
        let logical_y = (f64::from(py) + 0.5) / sy;
        ((total - scroll_y - logical_y) / kh).floor()
    };
    let mut bands: Vec<ZoomBand> = Vec::new();
    let mut py = 0u32;
    while py < actual.1 {
        let start = py;
        let row = row_of_y(py);
        py += 1;
        while py < actual.1 && row_of_y(py) == row {
            py += 1;
        }
        let band_y0 = f64::from(start) / sy;
        let band_y1 = f64::from(py) / sy;
        let mut lo: Option<u8> = None;
        let mut hi: Option<u8> = None;
        for key in 0..256u32 {
            let key_row = uniforms.row_map[(key >> 2) as usize][(key & 3) as usize];
            if key_row == HIDDEN_ROW {
                continue;
            }
            let top = total - scroll_y - f64::from(key_row + 1) * kh;
            let bottom = top + kh;
            // 片元外缘覆盖度可外扩 0.5 逻辑像素；相邻行共享边界像素必须纳入。
            if top - 0.5 < band_y1 && bottom + 0.5 > band_y0 {
                let k = key as u8;
                lo = Some(lo.map_or(k, |v| v.min(k)));
                hi = Some(hi.map_or(k, |v| v.max(k)));
            }
        }
        let keys = lo.zip(hi);
        if let Some(last) = bands.last_mut()
            && last.keys.is_none()
            && keys.is_none()
        {
            last.y1 = py;
            continue;
        }
        bands.push(ZoomBand {
            y0: start,
            y1: py,
            keys,
            state: ZoomBandState::Old,
        });
    }
    // 合并为约 8 个音高带（连续音高行区域）：降低每带清屏/Present 提交次数，
    // 同时保持音高分区替换；单个过密行仍在该带内按 chunk 跨帧推进。
    const TARGET_BANDS: usize = 8;
    if bands.len() > TARGET_BANDS {
        let per = bands.len().div_ceil(TARGET_BANDS);
        let mut merged = Vec::with_capacity(TARGET_BANDS);
        for chunk in bands.chunks(per) {
            let Some(first) = chunk.first() else { continue };
            let Some(last) = chunk.last() else { continue };
            let mut lo: Option<u8> = None;
            let mut hi: Option<u8> = None;
            for b in chunk {
                if let Some((l, h)) = b.keys {
                    lo = Some(lo.map_or(l, |v| v.min(l)));
                    hi = Some(hi.map_or(h, |v| v.max(h)));
                }
            }
            merged.push(ZoomBand {
                y0: first.y0,
                y1: last.y1,
                keys: lo.zip(hi),
                state: ZoomBandState::Old,
            });
        }
        return Some(merged);
    }
    Some(bands)
}

fn unit_rect() -> egui::Rect {
    egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1.0, 1.0))
}

fn clip_pieces_y(
    pieces: Vec<(egui::Rect, egui::Rect)>,
    fy0: f32,
    fy1: f32,
) -> Vec<(egui::Rect, egui::Rect)> {
    let mut out = Vec::new();
    for (dest, uv) in pieces {
        if dest.height() <= 0.0 {
            continue;
        }
        let y0 = dest.min.y.max(fy0);
        let y1 = dest.max.y.min(fy1);
        if y1 <= y0 + 1e-6 {
            continue;
        }
        let r0 = (y0 - dest.min.y) / dest.height();
        let r1 = (y1 - dest.min.y) / dest.height();
        let new_dest =
            egui::Rect::from_min_max(egui::pos2(dest.min.x, y0), egui::pos2(dest.max.x, y1));
        let new_uv = egui::Rect::from_min_max(
            egui::pos2(uv.min.x, uv.min.y + r0 * uv.height()),
            egui::pos2(uv.max.x, uv.min.y + r1 * uv.height()),
        );
        out.push((new_dest, new_uv));
    }
    out
}

/// 一帧内按预算编排的横向缩放替换任务集合。
struct ZoomBatchPlan {
    zoom: HorizontalZoom,
    tasks: Vec<yinhe_wgpu::ProgressiveRectBatch>,
    total_chunks: u64,
    any_segments: bool,
    complete: bool,
    snapshot: ZoomSnapshot,
}

/// 选择下一个需要替换的音高带：优先从未替换带中按轮转顺序选择；
/// 都替换过后再按轮转顺序选择快照已过期的带，避免连续缩放饥饿。
fn choose_zoom_band(zoom: &mut HorizontalZoom, current: &ZoomSnapshot) -> Option<usize> {
    let n = zoom.bands.len();
    if n == 0 {
        return None;
    }
    let start = zoom.next_band % n;
    let mut chosen = None;
    for off in 0..n {
        let i = (start + off) % n;
        if matches!(&zoom.bands[i].state, ZoomBandState::Old) {
            chosen = Some(i);
            break;
        }
    }
    if chosen.is_none() {
        for off in 0..n {
            let i = (start + off) % n;
            if let ZoomBandState::Written(snap) = &zoom.bands[i].state
                && !snap.matches(current)
            {
                chosen = Some(i);
                break;
            }
        }
    }
    if let Some(i) = chosen {
        zoom.next_band = (i + 1) % n;
    }
    chosen
}

/// 在预算内连续推进多个音高带（以及每带内选中/未选中两阶段），不再强制每个
/// 音高带/阶段独占一帧。返回的 plan 已把本次提交覆盖的带标记为同一快照。
fn plan_zoom_batch(
    zoom: &HorizontalZoom,
    req: &FrameRequest<'_>,
    actual: (u32, u32),
    budget_chunks: u64,
) -> Option<ZoomBatchPlan> {
    let mut zoom = zoom.clone();
    let current_snapshot = ZoomSnapshot {
        uniforms: *req.uniforms,
        view: ViewParams::from_uniforms(req.uniforms),
        content_sig: req.content_sig,
        data_sig: req.data_sig,
    };
    let mut budget_left = budget_chunks.max(1);
    let mut tasks = Vec::new();
    let mut total_chunks = 0u64;
    let mut any_segments = false;
    let has_ghost_layer = req.renderer.progressive_has_ghost_layer();
    // 已开始的音高带批次按锚定快照继续完成，不因视口连续变化中途取消；
    // 完成后由轮转选择继续推进其他过期带，最终收敛到最新快照。
    while budget_left > 0 {
        if zoom.pending.is_none() {
            let Some(band_index) = choose_zoom_band(&mut zoom, &current_snapshot) else {
                break;
            };
            let (band_y0, band_y1, band_keys, kb_phys, p_px) = {
                let band = &zoom.bands[band_index];
                (band.y0, band.y1, band.keys, zoom.kb_phys, zoom.p_px)
            };
            let width = p_px - kb_phys;
            let height = band_y1.saturating_sub(band_y0);
            if width <= 0 || height == 0 || kb_phys < 0 || width > i64::from(actual.0) {
                return None;
            }
            let work = match band_keys {
                Some((lo, hi)) => req.renderer.progressive_visible_work_in_keys(
                    yinhe_wgpu::ProgressiveLayer::Raw,
                    &current_snapshot.uniforms,
                    lo,
                    hi,
                ),
                None => yinhe_wgpu::ProgressiveWork::default(),
            };
            let has_work = work.total_chunks > 0;
            let selected_phase = has_work
                && req.selected_has_notes
                && req.renderer.progressive_has_selected_tracks();
            let phase = if selected_phase {
                yinhe_wgpu::ProgressivePhase::UnselectedOnly
            } else {
                yinhe_wgpu::ProgressivePhase::Both
            };
            zoom.pending = Some(ZoomPending {
                band_index,
                rect: (kb_phys as u32, band_y0, width as u32, height),
                snapshot: current_snapshot,
                work,
                cursor: yinhe_wgpu::ProgressiveCursor::default(),
                selected_phase,
                phase,
                cleared: false,
            });
        }
        let mut pending = zoom.pending.take()?;
        let mut stalled = false;
        loop {
            if budget_left == 0 {
                zoom.pending = Some(pending);
                stalled = true;
                break;
            }
            let segments = pending.work.next_batch(&mut pending.cursor, budget_left);
            let cursor_done = pending.cursor.is_finished(&pending.work);
            let switch_selected = cursor_done
                && pending.selected_phase
                && pending.phase == yinhe_wgpu::ProgressivePhase::UnselectedOnly;
            let finish_band = cursor_done && !switch_selected;
            let segments_empty = segments.is_empty();
            let chunks: u64 = segments.iter().map(|s| u64::from(s.chunks)).sum();
            let clear_rect = !pending.cleared;
            let has_ghost = finish_band && has_ghost_layer;
            let submitted = clear_rect || !segments.is_empty() || has_ghost;
            if submitted {
                let cost = chunks.max(1);
                if cost > budget_left {
                    zoom.pending = Some(pending);
                    stalled = true;
                    break;
                }
                budget_left -= cost;
                total_chunks += chunks;
                any_segments |= !segments_empty;
                tasks.push(yinhe_wgpu::ProgressiveRectBatch {
                    rect: pending.rect,
                    clear_rect,
                    uniforms: pending.snapshot.uniforms,
                    layer: yinhe_wgpu::ProgressiveLayer::Raw,
                    segments,
                    phase: pending.phase,
                    finish: finish_band,
                });
                pending.cleared = true;
                zoom.bands[pending.band_index].state =
                    ZoomBandState::Written(Box::new(pending.snapshot));
            }
            if finish_band {
                break;
            }
            if switch_selected {
                pending.phase = yinhe_wgpu::ProgressivePhase::SelectedOnly;
                pending.cursor = yinhe_wgpu::ProgressiveCursor::default();
                continue;
            }
            if budget_left == 0 {
                zoom.pending = Some(pending);
                stalled = true;
                break;
            }
            if !submitted && segments_empty {
                zoom.pending = Some(pending);
                stalled = true;
                break;
            }
        }
        if stalled {
            break;
        }
    }
    let complete = zoom.pending.is_none()
        && zoom
            .all_written_same()
            .is_some_and(|snap| snap.matches(&current_snapshot));
    Some(ZoomBatchPlan {
        zoom,
        tasks,
        total_chunks,
        any_segments,
        complete,
        snapshot: current_snapshot,
    })
}

impl ProgressiveState {
    fn clear_zoom_state(&mut self) {
        self.horizontal_zoom = None;
        self.horizontal = None;
        self.front = None;
    }

    fn zoom_pieces_output(
        &mut self,
        req: &FrameRequest<'_>,
        pieces: Vec<(egui::Rect, egui::Rect)>,
        repaint: bool,
    ) -> FrameOutput {
        self.front = Some(FrontInfo {
            content_sig: req.content_sig,
            data_sig: req.data_sig,
            scene: SceneKey::new(req.uniforms),
            quality: RenderedQuality::Partial,
            uv_max: (1.0, 1.0),
        });
        self.output(PaintPlan::HorizontalPieces(pieces), repaint)
    }

    fn compose_zoom_pieces(
        &self,
        req: &FrameRequest<'_>,
        actual: (u32, u32),
    ) -> Option<Vec<(egui::Rect, egui::Rect)>> {
        let zoom = self.horizontal_zoom.as_ref()?;
        let current_view = ViewParams::from_uniforms(req.uniforms);
        let old_display = zoom.old.display(req.uniforms, actual)?;
        let old_pieces = old_display.pieces(unit_rect());
        let mut pieces = Vec::new();
        let h = actual.1 as f32;
        for band in &zoom.bands {
            let fy0 = band.y0 as f32 / h;
            let fy1 = band.y1 as f32 / h;
            match &band.state {
                ZoomBandState::Old => {
                    pieces.extend(clip_pieces_y(old_pieces.clone(), fy0, fy1));
                }
                ZoomBandState::Written(snap) => {
                    let placement = texture_placement(&snap.view, &current_view, (1.0, 1.0))?;
                    let band_pieces = placement.pieces(unit_rect());
                    pieces.extend(clip_pieces_y(band_pieces, fy0, fy1));
                }
            }
        }
        (!pieces.is_empty()).then_some(pieces)
    }

    fn complete_zoom_with_snapshot(
        &mut self,
        req: &FrameRequest<'_>,
        actual: (u32, u32),
        snap: ZoomSnapshot,
    ) -> Option<FrameOutput> {
        let Some(canvas) = HorizontalCanvas::seed(
            &snap.uniforms,
            actual,
            actual,
            (1.0, 1.0),
            req.content_sig,
            req.data_sig,
            RenderedQuality::Raw,
        ) else {
            self.clear_zoom_state();
            return None;
        };
        self.horizontal_zoom = None;
        self.horizontal = Some(canvas);
        let current_view = ViewParams::from_uniforms(req.uniforms);
        if snap.view.bits_eq(&current_view) {
            let Some(display) = self
                .horizontal
                .as_ref()
                .and_then(|c| c.display(req.uniforms, actual))
            else {
                self.clear_zoom_state();
                return None;
            };
            return Some(self.horizontal_output(req, display, false));
        }
        let Some(placement) = texture_placement(&snap.view, &current_view, (1.0, 1.0)) else {
            self.clear_zoom_state();
            return None;
        };
        let pieces = placement.pieces(unit_rect());
        Some(self.zoom_pieces_output(req, pieces, true))
    }

    /// 横向缩放过渡帧；低负载一次提交/整帧立即完成，超预算才跨帧分带替换。
    /// 返回 None 时调用方回退常规路径。
    pub(super) fn try_horizontal_zoom_frame(
        &mut self,
        req: &mut FrameRequest<'_>,
        actual: (u32, u32),
        uv_max: (f32, f32),
    ) -> Option<FrameOutput> {
        let zoom = self.horizontal_zoom.as_ref()?;
        if zoom.content_sig != req.content_sig
            || zoom.data_sig != req.data_sig
            || !zoom.old.layout_compatible(req.uniforms, actual)
            || actual != req.requested_physical
        {
            self.clear_zoom_state();
            return None;
        }
        if self.in_flight.is_some() {
            let pieces = self.compose_zoom_pieces(req, actual)?;
            return Some(self.zoom_pieces_output(req, pieces, true));
        }
        // 低负载缩放恢复直接整帧绘制：只要整帧预测在预算内，不进入分区替换。
        if self.raw_full_frame_fits(req) {
            self.clear_zoom_state();
            let scene = SceneKey::new(req.uniforms);
            let full_req = req.reborrow();
            return Some(self.draw_full_to_front(full_req, scene, uv_max, false, 0));
        }
        let budget = self.budget_chunks();
        let Some(plan) = plan_zoom_batch(zoom, req, actual, budget) else {
            self.clear_zoom_state();
            return None;
        };
        let tasks = plan.tasks;
        let total_chunks = plan.total_chunks;
        let any_segments = plan.any_segments;
        let complete = plan.complete;
        let snapshot = plan.snapshot;
        self.horizontal_zoom = Some(plan.zoom);
        if !tasks.is_empty() {
            let ok =
                self.execute_horizontal_rect_tasks(req, actual, &tasks, total_chunks, any_segments);
            if !ok {
                self.clear_zoom_state();
                return None;
            }
        }
        if complete {
            return self.complete_zoom_with_snapshot(req, actual, snapshot);
        }
        let pieces = self.compose_zoom_pieces(req, actual)?;
        Some(self.zoom_pieces_output(req, pieces, true))
    }

    #[cfg(test)]
    pub(super) fn horizontal_zoom_test_bands(&self) -> Option<Vec<(u32, u32, bool)>> {
        self.horizontal_zoom.as_ref().map(|z| z.test_bands())
    }

    /// 测试观察：未完成音高带批次的锚定快照 ppu 与剩余 chunks。
    #[cfg(test)]
    pub(super) fn horizontal_zoom_test_pending_ppu(&self) -> Option<(usize, f32, u64)> {
        let zoom = self.horizontal_zoom.as_ref()?;
        let pending = zoom.pending.as_ref()?;
        Some((
            pending.band_index,
            pending.snapshot.uniforms.pixels_per_tick,
            pending.work.remaining_chunks(&pending.cursor),
        ))
    }
}
