use std::sync::{Arc, atomic::AtomicBool};
use std::time::{Duration, Instant};

use eframe::egui;
use egui_material_icons::icons::{
    ICON_CHECK_CIRCLE, ICON_ERROR, ICON_FOLDER_OPEN, ICON_INFO, ICON_PAUSE, ICON_PLAY_ARROW,
    ICON_STOP, ICON_WARNING,
};

use super::super::kind::ToastKind;
use super::super::model::{Notification, TitleBarLiveStatus, ToastAction, ToastActionKind};
use super::{Notifications, result_fade};
use crate::ui_kit::animation::{animate_f32, duration, lerp_color};

/// 通知条高度（标题栏 32px，上下各留 3px）。
const BAR_H: f32 = 28.0;
/// 左侧全高进度条的宽度（要放得下 100%）。
const PROGRESS_W: f32 = 64.0;
/// 标题栏百分比进度条可见高度：比通知交互区（28）更轻巧，不撑满标题栏。
const PROGRESS_H: f32 = 18.0;
const PROGRESS_RADIUS: f32 = 4.0;
/// 结果通知左侧紧凑状态图标的槽宽与和标题的间距。
const RESULT_ICON_W: f32 = 14.0;
const RESULT_ICON_GAP: f32 = 4.0;
const MIN_W: f32 = 132.0;
const MAX_W: f32 = 360.0;
const PAD_X: f32 = 8.0;
const BTN_W: f32 = 22.0;
const TASKS_W: f32 = 300.0;
const TASKS_ROW_H: f32 = 24.0;

struct RowProgressFade {
    title: String,
    fraction: f32,
    kind: ToastKind,
}

/// 一帧的渲染快照：避免在绘制闭包里与 `&mut self` 打架。
struct Row {
    id: u64,
    anim_id: u64,
    kind: ToastKind,
    title: String,
    /// 结果通知的补充文案（如失败原因 / 文件名），悬停时进状态栏讲解行。
    message: String,
    progress: Option<f32>,
    progress_fade: Option<RowProgressFade>,
    expires_at: Option<Instant>,
    running: bool,
    cancelling: bool,
    cancel: Option<Arc<AtomicBool>>,
    pause: Option<Arc<AtomicBool>>,
    action: Option<ToastAction>,
    /// true = 生成自实时状态（播放/音频异常），不来自通知队列。
    live: bool,
}

impl Row {
    fn new(n: &Notification) -> Self {
        let paused = n
            .pause_flag()
            .is_some_and(|p| p.load(std::sync::atomic::Ordering::Relaxed));
        let title = if n.cancelling {
            rust_i18n::t!("toast.cancelling").to_string()
        } else if let Some(s) = &n.source {
            if paused {
                rust_i18n::t!("toast.paused").to_string()
            } else {
                s.title()
            }
        } else {
            n.title.resolve()
        };
        let progress_fade = n.progress_fade.as_ref().map(|fade| RowProgressFade {
            title: fade.title.resolve(),
            fraction: fade.fraction,
            kind: fade.kind,
        });
        Self {
            id: n.id,
            anim_id: n.anim_id,
            kind: n.kind,
            title,
            message: n.message.resolve(),
            progress: n.snapshot_fraction(),
            progress_fade,
            expires_at: n.expires_at,
            running: n.source.is_some(),
            cancelling: n.cancelling,
            cancel: n.cancel_flag(),
            pause: n.pause_flag(),
            action: n.action.clone(),
            live: false,
        }
    }

    fn from_live(status: &TitleBarLiveStatus) -> Self {
        Self {
            id: 0,
            anim_id: 0,
            kind: status.kind,
            title: status.text.clone(),
            message: status.hint.clone(),
            progress: None,
            progress_fade: None,
            expires_at: None,
            running: false,
            cancelling: false,
            cancel: None,
            pause: None,
            action: None,
            live: true,
        }
    }
}

/// 执行通知上的操作按钮。就地能做的（打开文件夹）立刻做并返回 None；
/// 需要改 App 状态的（重连音频）只返回意图，由调用方存进
/// `Notifications::pending_action`，App 下一帧消费。
fn perform_action(action: &ToastAction) -> Option<ToastActionKind> {
    match &action.kind {
        ToastActionKind::RevealInFolder(path) => {
            crate::platform::open_containing_folder(path);
            None
        }
        ToastActionKind::ResetAudio => Some(ToastActionKind::ResetAudio),
    }
}

/// 单行截断文本：`max_rows = 1` + 省略号，绝不产生第二行。
fn one_line(
    ui: &egui::Ui,
    text: &str,
    font: egui::FontId,
    color: egui::Color32,
    max_w: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat {
            font_id: font,
            color,
            ..Default::default()
        },
    );
    job.wrap = egui::text::TextWrapping {
        max_width: max_w.max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.painter().layout_job(job)
}

/// 通知条右侧图标按钮：自绘 + `ui.interact`，不参与布局。
#[allow(clippy::too_many_arguments)]
fn draw_button(
    ui: &mut egui::Ui,
    cursor_x: &mut f32,
    center_y: f32,
    icon: &str,
    font: egui::FontId,
    color: egui::Color32,
    opacity: f32,
    hint: &str,
    id_salt: &str,
) -> egui::Response {
    let rect = egui::Rect::from_min_size(
        egui::pos2(*cursor_x - BTN_W, center_y - BTN_W / 2.0),
        egui::vec2(BTN_W, BTN_W),
    );
    *cursor_x -= BTN_W + 4.0;
    let resp = ui.interact(
        rect,
        ui.scope_id().with((id_salt, rect.min.x as i32)),
        egui::Sense::click(),
    );
    if resp.is_pointer_button_down_on() {
        ui.painter().rect_filled(
            rect,
            3.0,
            lerp_color(
                egui::Color32::TRANSPARENT,
                crate::theme::pressed_color(crate::theme::app_bg()),
                opacity,
            ),
        );
    } else if resp.hovered() {
        ui.painter().rect_filled(
            rect,
            3.0,
            lerp_color(
                egui::Color32::TRANSPARENT,
                crate::theme::hover_color(crate::theme::app_bg()),
                opacity,
            ),
        );
    }
    let base = if resp.hovered() || resp.is_pointer_button_down_on() {
        crate::theme::text_primary()
    } else {
        color
    };
    let c = lerp_color(egui::Color32::TRANSPARENT, base, opacity);
    ui.painter()
        .text(rect.center(), egui::Align2::CENTER_CENTER, icon, font, c);
    crate::widgets::hint::hover(ui.ctx(), &resp, hint);
    crate::widgets::a11y::name_button(&resp, hint);
    resp
}

fn progress_accent(kind: ToastKind) -> egui::Color32 {
    match kind {
        ToastKind::Warning => crate::theme::warning(),
        ToastKind::Error => crate::theme::danger(),
        ToastKind::Success => crate::theme::success(),
        ToastKind::Info => crate::theme::accent(),
    }
}

fn result_icon(kind: ToastKind) -> (egui_material_icons::MaterialIcon, egui::Color32) {
    match kind {
        ToastKind::Success => (ICON_CHECK_CIRCLE, crate::theme::success()),
        ToastKind::Warning => (ICON_WARNING, crate::theme::warning()),
        ToastKind::Error => (ICON_ERROR, crate::theme::danger()),
        ToastKind::Info => (ICON_INFO, crate::theme::accent()),
    }
}

/// 绘制左侧百分比进度条（底、填充与文案）；`alpha` 用于完成/中止时的淡出。
fn paint_progress(ui: &egui::Ui, bar_rect: egui::Rect, fraction: f32, kind: ToastKind, alpha: f32) {
    let accent = progress_accent(kind);
    let fraction = fraction.clamp(0.0, 1.0);
    let bg = lerp_color(
        egui::Color32::TRANSPARENT,
        accent.gamma_multiply(0.12),
        alpha,
    );
    ui.painter().rect_filled(bar_rect, PROGRESS_RADIUS, bg);
    let fg = egui::Rect::from_min_size(
        bar_rect.min,
        egui::vec2(bar_rect.width() * fraction, bar_rect.height()),
    );
    if fg.width() > 0.0 {
        let fill = lerp_color(
            egui::Color32::TRANSPARENT,
            accent.gamma_multiply(0.35),
            alpha,
        );
        ui.painter().rect_filled(fg, PROGRESS_RADIUS, fill);
    }
    let text_color = lerp_color(
        egui::Color32::TRANSPARENT,
        crate::theme::text_muted(),
        alpha,
    );
    ui.painter().text(
        bar_rect.center(),
        egui::Align2::CENTER_CENTER,
        format!("{:.0}%", fraction * 100.0),
        egui::FontId::proportional(crate::theme::SMALL_LABEL_FONT),
        text_color,
    );
}

impl Notifications {
    fn primary_row(&self) -> Option<Row> {
        self.primary
            .and_then(|id| self.items.iter().find(|n| n.id == id && !n.dismissed))
            .map(Row::new)
    }

    fn task_rows(&self) -> Vec<Row> {
        self.items
            .iter()
            .filter(|n| n.source.is_some() && !n.dismissed)
            .map(Row::new)
            .collect()
    }

    /// 结果通知临近到期或处于淡出窗口时安排重绘：到期帧启动淡出，
    /// 淡出结束帧再触发 `tick` 清理，避免无输入时停在半透明或已过期状态。
    fn schedule_expiry_repaint(&self, ctx: &egui::Context) {
        let now = Instant::now();
        let fade = result_fade();
        let mut next: Option<Duration> = None;
        for n in &self.items {
            if n.sticky || n.source.is_some() {
                continue;
            }
            let Some(expires_at) = n.expires_at else {
                continue;
            };
            let wait = if expires_at <= now {
                (expires_at + fade).saturating_duration_since(now)
            } else {
                expires_at - now
            };
            next = Some(next.map_or(wait, |cur| cur.min(wait)));
        }
        if let Some(wait) = next {
            ctx.request_repaint_after(wait + Duration::from_millis(1));
        }
    }

    /// 在歌曲标题右侧的可用区 `area` 内绘制一行状态。
    /// 只用 painter 自绘，不注册布局控件，不会撑高标题栏。
    ///
    /// 显示优先级：常驻故障 > 实时音频异常 > 进行中任务 > 结果通知 > 实时播放状态。
    pub fn show_title_bar(
        &mut self,
        ui: &mut egui::Ui,
        area: egui::Rect,
        progress_h: f32,
        live: Option<&TitleBarLiveStatus>,
    ) -> egui::Rect {
        self.tick();
        self.schedule_expiry_repaint(ui.ctx());
        // 进行中的任务需要持续刷新百分比。
        if self.items.iter().any(|n| n.source.is_some()) {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
        }

        let tasks = self.task_rows();
        let task_count = tasks.len();
        if task_count == 0 {
            self.tasks_open = false;
        }
        let event_row = self.primary_row();
        let prefer_live_alert = live.is_some_and(|s| s.alert) && !self.primary_is_sticky();
        let row = if prefer_live_alert {
            live.map(Row::from_live)
        } else if let Some(row) = event_row {
            Some(row)
        } else {
            live.map(Row::from_live)
        };
        let Some(row) = row else {
            return egui::Rect::NOTHING;
        };

        let font = egui::FontId::proportional(crate::theme::BODY_FONT);
        let text_color = if row.running {
            crate::theme::text_muted()
        } else if row.live {
            match row.kind {
                ToastKind::Warning => crate::theme::warning_text(),
                ToastKind::Error => crate::theme::danger_text_bright(),
                _ => crate::theme::text_secondary(),
            }
        } else {
            match row.kind {
                ToastKind::Warning => crate::theme::warning_text(),
                ToastKind::Error => crate::theme::danger_text_bright(),
                _ => crate::theme::text_muted(),
            }
        };
        let text_w = ui
            .painter()
            .layout_no_wrap(row.title.clone(), font.clone(), text_color)
            .size()
            .x;
        // 进度条只属于进行中的任务；完成/中止后的残余快照在淡出期单独绘制。
        let progress = if row.running { row.progress } else { None };
        let progress_w = if progress.is_some() {
            PROGRESS_W + 8.0
        } else {
            0.0
        };
        let show_result_icon = !row.running && !row.live;
        let icon_w = if show_result_icon {
            RESULT_ICON_W + RESULT_ICON_GAP
        } else {
            0.0
        };
        // 实时状态覆盖主槽时，进行中的任务仍以 +N 按钮保留可达性。
        let extra = if row.running {
            task_count.saturating_sub(1)
        } else {
            task_count
        };
        let btn_count = usize::from(row.running && row.cancel.is_some())
            + usize::from(row.running && row.pause.is_some())
            + usize::from(row.action.is_some())
            + usize::from(extra > 0);
        let btn_w = if btn_count > 0 {
            btn_count as f32 * (BTN_W + 4.0)
        } else {
            0.0
        };
        if area.width() < MIN_W {
            return egui::Rect::NOTHING;
        }
        let w = (PAD_X * 2.0 + progress_w + icon_w + text_w + btn_w)
            .clamp(MIN_W, MAX_W)
            .min(area.width());
        let rect = egui::Rect::from_min_size(
            egui::pos2(area.min.x, area.center().y - BAR_H / 2.0),
            egui::vec2(w, BAR_H),
        );

        // 0 = 仅显示进度内容，1 = 结果内容完全显示。
        // 进度任务原地转结果时目标 0→1 并行走 150ms；结果到期后目标 1→0 淡出。
        let expired = row.expires_at.is_some_and(|at| at <= Instant::now());
        let result_alpha = animate_f32(
            ui.ctx(),
            egui::Id::unique(("yinhe_toast_visibility", row.anim_id)),
            if row.running || expired { 0.0 } else { 1.0 },
            duration::TOAST,
            true,
        );

        if ui.rect_contains_pointer(rect) {
            // 结果/实时状态的补充文案（失败原因、异常处理建议等）悬停时进讲解行。
            let hint = if row.message.is_empty() {
                rust_i18n::t!("hint.title_bar.notification").to_string()
            } else {
                row.message.clone()
            };
            crate::widgets::hint::set(ui.ctx(), hint);
        }

        let text_right = rect.max.x - PAD_X - btn_w;
        let bar_h = progress_h.clamp(12.0, PROGRESS_H);
        let bar_pad = (BAR_H - bar_h) / 2.0;
        let mut text_left = rect.min.x + PAD_X;
        if let Some(p) = progress {
            let bar_rect = egui::Rect::from_min_size(
                egui::pos2(rect.min.x + bar_pad, rect.center().y - bar_h / 2.0),
                egui::vec2(PROGRESS_W, bar_h),
            );
            // 进度必须作为独立的 ProgressIndicator 节点暴露数值；只画百分比
            // 文本读屏拿不到「现在是 42%」。不要给它设 live：50ms 刷新一次
            // 会持续打断读屏，用户主动浏览即可。
            let progress_resp = ui.interact(
                bar_rect,
                ui.scope_id().with(("notify_progress", row.id)),
                egui::Sense::hover(),
            );
            let fraction = p.clamp(0.0, 1.0);
            progress_resp.widget_info(|| {
                let mut info = egui::WidgetInfo::new(egui::Role::ProgressIndicator);
                info.label = Some(row.title.clone());
                info.value = Some(fraction as f64);
                info
            });
            paint_progress(ui, bar_rect, fraction, row.kind, 1.0);
            text_left = bar_rect.max.x + 8.0;
        }

        // 进度任务转结果：旧进度条/旧进度文案随 result_alpha 淡出。
        if !expired
            && result_alpha < 1.0
            && let Some(fade) = &row.progress_fade
        {
            let fade_alpha = 1.0 - result_alpha;
            if fade_alpha > 0.0 {
                let old_bar = egui::Rect::from_min_size(
                    egui::pos2(rect.min.x + bar_pad, rect.center().y - bar_h / 2.0),
                    egui::vec2(PROGRESS_W, bar_h),
                );
                paint_progress(ui, old_bar, fade.fraction, fade.kind, fade_alpha);
                let old_text_left = old_bar.max.x + 8.0;
                let old_color = lerp_color(
                    egui::Color32::TRANSPARENT,
                    crate::theme::text_muted(),
                    fade_alpha,
                );
                let galley = one_line(
                    ui,
                    &fade.title,
                    font.clone(),
                    old_color,
                    (text_right - old_text_left).max(0.0),
                );
                let old_y = rect.min.y + (BAR_H - galley.size().y) / 2.0;
                ui.painter()
                    .galley(egui::pos2(old_text_left, old_y), galley, old_color);
            }
        }

        // 结果通知左侧紧凑状态图标（成功/警告/错误/提示），随结果内容淡入淡出。
        if show_result_icon {
            let (icon, icon_color) = result_icon(row.kind);
            if result_alpha > 0.0 {
                let color = lerp_color(egui::Color32::TRANSPARENT, icon_color, result_alpha);
                ui.painter().text(
                    egui::pos2(rect.min.x + PAD_X + RESULT_ICON_W / 2.0, rect.center().y),
                    egui::Align2::CENTER_CENTER,
                    icon.codepoint,
                    egui::FontId::new(crate::theme::ICON_FONT, icon.font_family()),
                    color,
                );
            }
            text_left = rect.min.x + PAD_X + RESULT_ICON_W + RESULT_ICON_GAP;
        }

        let main_alpha = if row.running { 1.0 } else { result_alpha };
        if main_alpha > 0.0 {
            let main_color = lerp_color(egui::Color32::TRANSPARENT, text_color, main_alpha);
            let galley = one_line(
                ui,
                &row.title,
                font,
                main_color,
                (text_right - text_left).max(0.0),
            );
            let text_y = rect.min.y + (BAR_H - galley.size().y) / 2.0;
            ui.painter()
                .galley(egui::pos2(text_left, text_y), galley, main_color);
        }
        // 自绘文本不在 AccessKit 树里：给文本区注册一个 Label 名称（供测试/读屏）。
        let label_rect = egui::Rect::from_min_max(
            egui::pos2(text_left, rect.min.y),
            egui::pos2(text_right.max(text_left + 1.0), rect.max.y),
        );
        let label_resp = ui.interact(
            label_rect,
            ui.scope_id().with(("notify_label", row.id)),
            egui::Sense::hover(),
        );
        label_resp
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, row.title.clone()));
        // 标题变化（正在导出 → 导出完成 / 失败）应主动播报；进度本身不设 live，
        // 避免 50ms 一次的百分比打断读屏。
        ui.ctx().accesskit_node_builder(label_resp.id, |node| {
            node.set_live(egui::accesskit::Live::Polite);
        });

        // 右侧按钮：从右到左依次是中止、暂停、操作、+N。
        let mut cursor_x = rect.max.x - PAD_X;
        let mut dismiss = false;
        let mut run_action = false;
        let mut toggle_tasks = false;
        let buttons_alpha = if row.running { 1.0 } else { result_alpha };

        if let Some(cancel) = &row.cancel.filter(|_| row.running) {
            let resp = draw_button(
                ui,
                &mut cursor_x,
                rect.center().y,
                ICON_STOP.codepoint,
                egui::FontId::new(crate::theme::ICON_FONT, ICON_STOP.font_family()),
                crate::theme::text_muted(),
                buttons_alpha,
                rust_i18n::t!("hint.toast.cancel").as_ref(),
                "stop",
            );
            if resp.clicked() && !row.cancelling {
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                dismiss = true;
            }
        }
        if let Some(pause) = &row.pause.filter(|_| row.running) {
            let paused = pause.load(std::sync::atomic::Ordering::Relaxed);
            let icon = if paused { ICON_PLAY_ARROW } else { ICON_PAUSE };
            let resp = draw_button(
                ui,
                &mut cursor_x,
                rect.center().y,
                icon.codepoint,
                egui::FontId::new(crate::theme::ICON_FONT, icon.font_family()),
                crate::theme::text_muted(),
                buttons_alpha,
                rust_i18n::t!("hint.toast.pause").as_ref(),
                "pause",
            );
            if resp.clicked() {
                pause.store(!paused, std::sync::atomic::Ordering::Relaxed);
            }
        }
        if let Some(action) = &row.action {
            let icon = action.icon.unwrap_or(ICON_FOLDER_OPEN);
            let action_label = action.label.resolve();
            let resp = draw_button(
                ui,
                &mut cursor_x,
                rect.center().y,
                icon.codepoint,
                egui::FontId::new(crate::theme::ICON_FONT, icon.font_family()),
                crate::theme::text_muted(),
                buttons_alpha,
                &action_label,
                "action",
            );
            if resp.clicked() {
                run_action = true;
            }
        }
        if extra > 0 {
            let text = format!("+{extra}");
            let font = egui::FontId::proportional(crate::theme::SMALL_FONT);
            let rect = egui::Rect::from_min_size(
                egui::pos2(cursor_x - BTN_W, rect.center().y - BTN_W / 2.0),
                egui::vec2(BTN_W, BTN_W),
            );
            let resp = ui.interact(
                rect,
                ui.scope_id().with(("notify_tasks", rect.min.x as i32)),
                egui::Sense::click(),
            );
            if resp.is_pointer_button_down_on() {
                ui.painter().rect_filled(
                    rect,
                    3.0,
                    lerp_color(
                        egui::Color32::TRANSPARENT,
                        crate::theme::pressed_color(crate::theme::app_bg()),
                        buttons_alpha,
                    ),
                );
            } else if resp.hovered() {
                ui.painter().rect_filled(
                    rect,
                    3.0,
                    lerp_color(
                        egui::Color32::TRANSPARENT,
                        crate::theme::hover_color(crate::theme::app_bg()),
                        buttons_alpha,
                    ),
                );
            }
            let base = if resp.hovered() || resp.is_pointer_button_down_on() {
                crate::theme::text_primary()
            } else {
                crate::theme::text_muted()
            };
            let c = lerp_color(egui::Color32::TRANSPARENT, base, buttons_alpha);
            let galley = ui.painter().layout_no_wrap(text, font, c);
            ui.painter().galley(
                egui::pos2(
                    rect.center().x - galley.size().x / 2.0,
                    rect.center().y - galley.size().y / 2.0,
                ),
                galley,
                c,
            );
            crate::widgets::hint::hover(
                ui.ctx(),
                &resp,
                rust_i18n::t!("hint.title_bar.notification_tasks"),
            );
            crate::widgets::a11y::name_button(
                &resp,
                format!(
                    "{} (+{extra})",
                    rust_i18n::t!("hint.title_bar.notification_tasks")
                ),
            );
            if resp.clicked() {
                toggle_tasks = true;
            }
        }

        if toggle_tasks {
            self.tasks_open = !self.tasks_open;
        }
        if dismiss {
            self.dismiss(row.id);
        }
        if run_action
            && let Some(action) = &row.action
            && let Some(kind) = perform_action(action)
        {
            self.pending_action = Some(kind);
        }

        if self.tasks_open && task_count > 0 {
            self.show_tasks_popover(ui, rect);
        }

        rect
    }

    fn show_tasks_popover(&mut self, ui: &egui::Ui, anchor: egui::Rect) {
        let rows = self.task_rows();
        if rows.is_empty() {
            self.tasks_open = false;
            return;
        }
        let mut cancel_id = None;
        let area = egui::Area::new(egui::Id::unique("yinhe_notify_tasks"))
            .fixed_pos(egui::pos2(anchor.min.x, anchor.max.y + 4.0))
            .order(egui::Order::Foreground)
            .fade_in(false)
            .show(ui.ctx(), |ui| {
                let h = 8.0 + rows.len() as f32 * TASKS_ROW_H;
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(TASKS_W, h), egui::Sense::hover());
                ui.painter()
                    .rect_filled(rect, 8.0, crate::theme::control_bg());
                for (i, row) in rows.iter().enumerate() {
                    let top = rect.min.y + 4.0 + i as f32 * TASKS_ROW_H;
                    let row_rect = egui::Rect::from_min_size(
                        egui::pos2(rect.min.x + 8.0, top),
                        egui::vec2(TASKS_W - 16.0, TASKS_ROW_H),
                    );
                    let text_color = if row.running {
                        crate::theme::text_primary()
                    } else {
                        crate::theme::text_secondary()
                    };
                    let galley = one_line(
                        ui,
                        &row.title,
                        egui::FontId::proportional(crate::theme::BODY_FONT),
                        text_color,
                        row_rect.width() - 88.0,
                    );
                    ui.painter().galley(
                        egui::pos2(row_rect.min.x, row_rect.center().y - galley.size().y / 2.0),
                        galley,
                        text_color,
                    );
                    let mut cx = row_rect.max.x;
                    if let Some(p) = row.progress {
                        let pct = format!("{:.0}%", p * 100.0);
                        let g = ui.painter().layout_no_wrap(
                            pct,
                            egui::FontId::proportional(crate::theme::SMALL_LABEL_FONT),
                            crate::theme::text_muted(),
                        );
                        ui.painter().galley(
                            egui::pos2(cx - g.size().x, row_rect.center().y - g.size().y / 2.0),
                            g,
                            crate::theme::text_muted(),
                        );
                        cx -= 38.0;
                    }
                    let mut icon_at = |icon: egui_material_icons::MaterialIcon,
                                       color: egui::Color32,
                                       hint: &str|
                     -> egui::Response {
                        let r = egui::Rect::from_min_size(
                            egui::pos2(cx - 16.0, row_rect.center().y - 8.0),
                            egui::vec2(16.0, 16.0),
                        );
                        cx -= 18.0;
                        let resp = ui.interact(
                            r,
                            ui.scope_id().with(("task_btn", row.id, r.min.x as i32)),
                            egui::Sense::click(),
                        );
                        let c = if resp.hovered() {
                            crate::theme::text_primary()
                        } else {
                            color
                        };
                        ui.painter().text(
                            r.center(),
                            egui::Align2::CENTER_CENTER,
                            icon.codepoint,
                            egui::FontId::new(crate::theme::ICON_FONT, icon.font_family()),
                            c,
                        );
                        crate::widgets::hint::hover(ui.ctx(), &resp, hint);
                        resp
                    };
                    if let Some(cancel) = &row.cancel {
                        let resp = icon_at(
                            ICON_STOP,
                            crate::theme::text_muted(),
                            rust_i18n::t!("hint.toast.cancel").as_ref(),
                        );
                        if resp.clicked() && !row.cancelling {
                            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                            cancel_id = Some(row.id);
                        }
                    }
                    if let Some(pause) = &row.pause {
                        let paused = pause.load(std::sync::atomic::Ordering::Relaxed);
                        let icon = if paused { ICON_PLAY_ARROW } else { ICON_PAUSE };
                        let resp = icon_at(
                            icon,
                            crate::theme::text_muted(),
                            rust_i18n::t!("hint.toast.pause").as_ref(),
                        );
                        if resp.clicked() {
                            pause.store(!paused, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                }
            });

        if let Some(id) = cancel_id {
            self.dismiss(id);
        }
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let clicked_outside = ui.input(|i| i.pointer.any_pressed())
            && pointer.is_some_and(|p| !area.response.rect.contains(p) && !anchor.contains(p));
        if clicked_outside || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.tasks_open = false;
        }
        if self.tasks_open {
            crate::app::escape::mark_overlay_visible(ui.ctx());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::super::model::{ProgressOutcome, ProgressSource};
    use super::super::SAVE_PROGRESS_ID;
    use super::*;

    struct TaskSource;

    impl ProgressSource for TaskSource {
        fn title(&self) -> String {
            "Task".to_string()
        }
        fn fraction(&self) -> f32 {
            0.4
        }
        fn cancel(&self) -> Option<Arc<AtomicBool>> {
            None
        }
    }

    fn frame(
        ctx: &egui::Context,
        n: &mut Notifications,
        time: f64,
    ) -> Vec<egui::epaint::ClippedShape> {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 100.0),
            )),
            time: Some(time),
            predicted_dt: 1.0 / 60.0,
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            let area = egui::Rect::from_min_size(egui::pos2(100.0, 2.0), egui::vec2(700.0, 32.0));
            n.show_title_bar(ui, area, 18.0, None);
        });
        out.textures_delta.clear();
        out.shapes
    }

    fn text_color(shape: &egui::Shape, needle: &str) -> Option<egui::Color32> {
        match shape {
            egui::Shape::Text(t) if t.galley.text() == needle => Some(t.fallback_color),
            egui::Shape::Vec(v) => v.iter().find_map(|s| text_color(s, needle)),
            _ => None,
        }
    }

    fn find_text(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<egui::Color32> {
        shapes.iter().find_map(|cs| text_color(&cs.shape, needle))
    }

    fn has_progress_bar(shapes: &[egui::epaint::ClippedShape]) -> bool {
        fn walk(shape: &egui::Shape) -> bool {
            match shape {
                egui::Shape::Rect(r) => {
                    (r.rect.width() - PROGRESS_W).abs() < 0.5 && r.rect.height() >= 12.0
                }
                egui::Shape::Vec(v) => v.iter().any(walk),
                _ => false,
            }
        }
        shapes.iter().any(|cs| walk(&cs.shape))
    }

    /// 进度任务原地转结果：150ms 内旧进度条/旧文案淡出，结果图标与文案淡入。
    #[test]
    fn progress_finish_crossfades_to_result() {
        let ctx = egui::Context::default();
        ctx.add_font(egui_material_icons::font_insert());
        for _ in 0..2 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
            out.textures_delta.clear();
        }

        let mut n = Notifications::new();
        n.ensure_progress(SAVE_PROGRESS_ID, ToastKind::Info, Arc::new(TaskSource));
        let shapes = frame(&ctx, &mut n, 1.0);
        assert!(has_progress_bar(&shapes), "进度任务应绘制进度条");
        let task_alpha = find_text(&shapes, "Task").expect("进度文案").a();
        assert!(task_alpha > 0);

        n.finish_progress(
            SAVE_PROGRESS_ID,
            ProgressOutcome::Completed,
            "Done",
            "a.yin",
            None,
        );
        // 过渡首帧从 0 开始，仍是旧进度内容。
        let shapes = frame(&ctx, &mut n, 1.0);
        assert!(find_text(&shapes, "Done").is_none(), "结果文案首帧尚未淡入");
        assert!(find_text(&shapes, "Task").is_some());

        let shapes = frame(&ctx, &mut n, 1.075);
        let done = find_text(&shapes, "Done").expect("过渡中应绘制结果文案");
        let task = find_text(&shapes, "Task").expect("过渡中仍应绘制旧进度文案");
        assert!(
            done.a() > 0 && done.a() < 255,
            "结果文案应处于淡入中间态：{done:?}"
        );
        assert!(
            task.a() > 0 && task.a() < task_alpha,
            "旧进度文案应处于淡出中间态：{task:?}"
        );
        assert!(
            find_text(&shapes, ICON_CHECK_CIRCLE.codepoint).is_some(),
            "结果成功图标应随结果淡入"
        );

        let shapes = frame(&ctx, &mut n, 1.2);
        assert!(!has_progress_bar(&shapes), "过渡结束后进度条消失");
        assert!(find_text(&shapes, "Task").is_none(), "旧进度文案淡出后移除");
        let done = find_text(&shapes, "Done").expect("结果文案");
        assert_eq!(done.a(), 255);
        assert!(
            find_text(&shapes, ICON_CHECK_CIRCLE.codepoint).is_some(),
            "结果图标保留"
        );
    }
}
