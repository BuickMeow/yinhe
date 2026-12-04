use eframe::egui;

use crate::app::{App, ViewFocus};
use yinhe_editor_core::profile::Cap;

pub mod chord;
pub mod content;
pub mod sel_hint;

pub(crate) use sel_hint::SelHintInfo;

/// `Panel::right` 占位：扣出右栏区域并返回其矩形（含岛间 gap 与右缘留白）。
/// 必须在 dock 之前调用，保证右栏占整条、dock 只在左区（见回归测试）。
pub(in crate::app) fn show_right_panel_placeholder(ui: &mut egui::Ui, total_w: f32) -> egui::Rect {
    egui::Panel::right("right_panel_area")
        .exact_size(total_w)
        .resizable(false)
        .show_separator_line(false)
        .frame(egui::Frame::NONE)
        .show(ui, |_| {})
        .response
        .rect
}

/// Layout geometry computed once per frame, shared by arrangement and pianoroll.
pub(in crate::app) struct LayoutInfo {
    /// 中央内容区减去岛间距后的可绘制矩形（AR/PR 岛的内缘）。
    pub remaining: egui::Rect,
    /// 岛间距外的完整工作区（含 AR/PR 与右栏之间的 gap）。
    pub workspace_rect: egui::Rect,
    pub arr_h: f32,
    pub bottom_y: f32,
    /// 右栏完整矩形（含岛间 gap；从走带栏下沿到底栏上沿，dock 不截断它）。
    /// 右栏未打开时为 [`egui::Rect::NOTHING`]。
    pub right_panel_rect: egui::Rect,
}

impl App {
    /// 右栏总宽（= 属性栏岛宽 + 岛间 gap）；未打开时返回 0。
    ///
    /// 宽度 clamp 的唯一来源：布局（`right_panel_placeholder`）与右栏拖拽共用，
    /// 避免两处 clamp 基准不一致（Dock/主内容依赖这里扣出的宽度）。
    pub(in crate::app) fn right_panel_total_width(&mut self, avail_w: f32) -> f32 {
        if self.right_tab.is_none() {
            return 0.0;
        }
        let gap = crate::theme::ISLAND_GAP;
        let max_w = (avail_w - 60.0).max(crate::theme::RIGHT_PANEL_MIN_WIDTH + gap);
        let pw =
            (self.right_panel_width + gap).clamp(crate::theme::RIGHT_PANEL_MIN_WIDTH + gap, max_w);
        self.right_panel_width = (pw - gap).max(crate::theme::RIGHT_PANEL_MIN_WIDTH);
        pw
    }

    /// 右栏布局占位：只做可用区扣减（不绘制内容），必须在 dock 之前调用。
    /// `Panel::right` 占满右侧整条，之后 show 的底栏只能占左区，主内容也在左区；
    /// 内容仍由 `right_panel::show` 按返回的同一 rect 手绘（拖拽/持久化不变）。
    pub(in crate::app) fn right_panel_placeholder(&mut self, ui: &mut egui::Ui) -> egui::Rect {
        if self.right_tab.is_none() {
            return egui::Rect::NOTHING;
        }
        let total_w = self.right_panel_total_width(ui.available_width());
        show_right_panel_placeholder(ui, total_w)
    }

    /// 主内容区几何。`right_panel_rect` 由 `right_panel_placeholder`（Panel::right
    /// 占位）返回，`ui` 的可用区已扣除右栏与 dock，因此这里不再重复扣减。
    pub(in crate::app) fn compute_layout(
        &mut self,
        ui: &mut egui::Ui,
        right_panel_rect: egui::Rect,
    ) -> LayoutInfo {
        let workspace_rect = ui.available_rect_before_wrap();
        // 岛的内缘：四周留 4px 工作区底色，间隙本身就是拖拽区域。
        let gap = crate::theme::ISLAND_GAP;
        // 顶部/底部与 Transport Bar / Mode Bar 贴齐，不再留 gap；只保留左右分界。
        let remaining = egui::Rect::from_min_max(
            egui::pos2(workspace_rect.min.x + gap, workspace_rect.min.y),
            egui::pos2(workspace_rect.max.x - gap, workspace_rect.max.y),
        );

        let has_doc = self.workspace.active_doc.is_some();
        // 上方主视图：轨道 AR（Arrange）。MIX 的通道 AR 已删除。
        let has_arr = has_doc && self.view_mode.show_transport();
        // 底部混音台面板（ARRANGE/MIX 都可；与 PR/dock 三选一）。
        let has_mixer = has_doc
            && self.cap(Cap::MixerView)
            && self.show_mixer_panel
            && matches!(
                self.view_mode,
                crate::chrome::mode_bar::ViewMode::Arrange | crate::chrome::mode_bar::ViewMode::Mix
            );
        // MIX 下混音台优先：ARRANGE 遗留的 PR 开关不应与混音台同时占同一块底部区域。
        let has_piano = self
            .view_mode
            .show_pianoroll(self.show_pianoroll_in_arrange)
            && has_doc
            && !has_mixer;
        let has_bottom = has_piano || has_mixer;

        let total = remaining.size();
        let arr_h = if has_arr {
            if has_bottom {
                if has_mixer {
                    // 混音台：高度默认随通道数自动扩展（可拖拽转为手动）。
                    if self.mix_height_auto {
                        self.mix_height = crate::mix::auto_panel_height();
                    }
                    let max_h = (total.y - crate::theme::MIN_ARR_HEIGHT - crate::theme::ISLAND_GAP)
                        .max(crate::theme::MIN_ARR_HEIGHT);
                    self.mix_height = self.mix_height.clamp(crate::theme::MIN_ARR_HEIGHT, max_h);
                    (total.y - self.mix_height - crate::theme::ISLAND_GAP)
                        .max(crate::theme::MIN_ARR_HEIGHT)
                } else {
                    // 其余底部面板（钢琴卷帘等）：与 ARRANGE 视图一致，用分割比例。
                    (total.y * self.arr_split).max(crate::theme::MIN_ARR_HEIGHT)
                }
            } else {
                total.y
            }
        } else {
            0.0
        };
        let bottom_y = remaining.min.y
            + arr_h
            + if has_arr && has_bottom {
                crate::theme::ISLAND_GAP
            } else {
                0.0
            };

        LayoutInfo {
            remaining,
            workspace_rect,
            arr_h,
            bottom_y,
            right_panel_rect,
        }
    }

    /// 维护聚焦视图：记录最近一次鼠标按下（"最近点过哪里"）所在的视图；
    /// 焦点视图不可见时切到可见的那个。Ctrl+A 等快捷键按 `view_focus` 路由。
    pub(in crate::app) fn update_view_focus(&mut self, ui: &egui::Ui, layout: &LayoutInfo) {
        let has_doc = self.workspace.active_doc.is_some();
        let has_arr = has_doc && self.view_mode.show_transport();
        let has_piano = has_doc
            && self
                .view_mode
                .show_pianoroll(self.show_pianoroll_in_arrange);
        let arr_rect = egui::Rect::from_min_max(
            layout.remaining.min,
            egui::pos2(
                layout.remaining.max.x,
                layout.remaining.min.y + layout.arr_h,
            ),
        );
        let pr_rect = egui::Rect::from_min_max(
            egui::pos2(layout.remaining.min.x, layout.bottom_y),
            layout.remaining.max,
        );
        // 仅在按下的那一帧读取按下位置：指针移动/拖拽不会漂移焦点。
        let press_pos = ui.input(|i| {
            if i.pointer.any_pressed() {
                i.pointer.press_origin()
            } else {
                None
            }
        });
        // 按下落在弹窗/浮层（Foreground/Tooltip）上时不算"点击了落点视图"：
        // 该点击由浮层消费。若仍按坐标切换焦点，下拉菜单（通常覆盖在 AR 上方）
        // 里的选择会误把焦点切到 AR（如量化档位写进错误视图）。
        let press_pos =
            press_pos.filter(|&pos| !crate::view_interaction::overlay_at(ui.ctx(), pos));
        self.view_focus = resolve_view_focus(
            self.view_focus,
            press_pos,
            arr_rect,
            pr_rect,
            has_arr,
            has_piano,
        );
    }
}

/// 岛的四个角是否切圆。相邻岛/栏之间的角落必须保持直角，否则两个
/// 圆角夹着 gap 会在接缝处向外张开，形成「喇叭口」式的厚暗边。
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::app) struct IslandCorners {
    pub tl: bool,
    pub tr: bool,
    pub br: bool,
    pub bl: bool,
}

/// 把岛的四角切成圆角：子控件会铺满矩形背景，纯 `rect_filled(radius)`
/// 会被子控件盖掉，所以内容画完后用工作区底色补四个「角外」三角形。
/// 只有外轮廓角才传 true；共享接缝的角传 false，保持缝隙等宽。
pub(in crate::app) fn paint_island_corners(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: f32,
    corners: IslandCorners,
) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 || radius <= 0.0 {
        return;
    }
    let r = radius.min(rect.width() * 0.5).min(rect.height() * 0.5);
    // “往外放”：角落外侧补岛色而不是 gap 色，岛不会在圆角处缩进去，
    // gap 也就不会在角落扩成楔形。
    let bg = crate::theme::island_bg();
    let corner = |corner: egui::Pos2, center: egui::Pos2, start: f32, end: f32| {
        let n = 8;
        let mut prev = center + egui::vec2(start.cos(), start.sin()) * r;
        for i in 1..=n {
            let a = start + (end - start) * i as f32 / n as f32;
            let p = center + egui::vec2(a.cos(), a.sin()) * r;
            painter.add(egui::Shape::convex_polygon(
                vec![corner, prev, p],
                bg,
                egui::Stroke::NONE,
            ));
            prev = p;
        }
    };
    let pi = std::f32::consts::PI;
    let (lo, hi) = (rect.min, rect.max);
    if corners.tl {
        corner(lo, egui::pos2(lo.x + r, lo.y + r), pi, pi * 1.5);
    }
    if corners.tr {
        corner(
            egui::pos2(hi.x, lo.y),
            egui::pos2(hi.x - r, lo.y + r),
            pi * 1.5,
            pi * 2.0,
        );
    }
    if corners.br {
        corner(hi, egui::pos2(hi.x - r, hi.y - r), 0.0, pi * 0.5);
    }
    if corners.bl {
        corner(
            egui::pos2(lo.x, hi.y),
            egui::pos2(lo.x + r, hi.y - r),
            pi * 0.5,
            pi,
        );
    }
}

/// 聚焦视图决策（纯函数，便于测试）：
/// 最近一次按下在可见视图内 → 该视图；否则保持当前焦点；焦点视图不可见 → 切到可见视图。
pub(in crate::app) fn resolve_view_focus(
    current: ViewFocus,
    press_pos: Option<egui::Pos2>,
    arr_rect: egui::Rect,
    pr_rect: egui::Rect,
    has_arr: bool,
    has_piano: bool,
) -> ViewFocus {
    if let Some(pos) = press_pos {
        if has_piano && pr_rect.contains(pos) {
            return ViewFocus::Pianoroll;
        }
        if has_arr && arr_rect.contains(pos) {
            return ViewFocus::Arrange;
        }
    }
    match current {
        ViewFocus::Arrange if !has_arr && has_piano => ViewFocus::Pianoroll,
        ViewFocus::Pianoroll if !has_piano && has_arr => ViewFocus::Arrange,
        _ => current,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 聚焦视图决策：最近按下所在视图优先；焦点不可见时自动切换；MIX 下保持。
    #[test]
    fn view_focus_resolution() {
        let arr = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 300.0));
        let pr = egui::Rect::from_min_max(egui::pos2(0.0, 300.0), egui::pos2(800.0, 600.0));
        let in_arr = Some(egui::pos2(400.0, 150.0));
        let in_pr = Some(egui::pos2(400.0, 450.0));
        let outside = Some(egui::pos2(900.0, 100.0));

        // 指针在 PR / AR 内 → 对应视图
        assert_eq!(
            resolve_view_focus(ViewFocus::Arrange, in_pr, arr, pr, true, true),
            ViewFocus::Pianoroll
        );
        assert_eq!(
            resolve_view_focus(ViewFocus::Pianoroll, in_arr, arr, pr, true, true),
            ViewFocus::Arrange
        );
        // 指针在外 / 无指针 → 保持
        assert_eq!(
            resolve_view_focus(ViewFocus::Arrange, outside, arr, pr, true, true),
            ViewFocus::Arrange
        );
        assert_eq!(
            resolve_view_focus(ViewFocus::Pianoroll, None, arr, pr, true, true),
            ViewFocus::Pianoroll
        );
        // 焦点视图不可见 → 切到可见视图
        assert_eq!(
            resolve_view_focus(ViewFocus::Arrange, None, arr, pr, false, true),
            ViewFocus::Pianoroll
        );
        assert_eq!(
            resolve_view_focus(ViewFocus::Pianoroll, None, arr, pr, true, false),
            ViewFocus::Arrange
        );
        // 都不可见（MIX）→ 保持
        assert_eq!(
            resolve_view_focus(ViewFocus::Pianoroll, in_pr, arr, pr, false, false),
            ViewFocus::Pianoroll
        );
        // 指针落在不可见视图区域内 → 忽略
        assert_eq!(
            resolve_view_focus(ViewFocus::Arrange, in_pr, arr, pr, true, false),
            ViewFocus::Arrange
        );
    }

    /// 回归：右栏占位（Panel::right）先于 dock（Panel::bottom）时，
    /// 右栏占整条高度、dock 只占右栏左侧（与 PR 同规则）。
    #[test]
    fn right_panel_priority_over_bottom_dock() {
        let ctx = egui::Context::default();
        let mut right_rect = egui::Rect::NOTHING;
        let mut dock_rect = egui::Rect::NOTHING;
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 700.0),
                )),
                ..Default::default()
            },
            |ui| {
                right_rect = show_right_panel_placeholder(ui, 300.0);
                dock_rect = egui::Panel::bottom("bottom_dock")
                    .exact_size(150.0)
                    .show(ui, |_| {})
                    .response
                    .rect;
            },
        );
        output.drop_without_applying_deltas();
        assert!(
            dock_rect.max.x <= right_rect.min.x + 0.5,
            "dock 应止于右栏左缘: dock={dock_rect:?} right={right_rect:?}"
        );
        assert!(
            right_rect.height() >= 690.0,
            "右栏应占整条高度（dock 不截断）: right={right_rect:?}"
        );
    }
}
