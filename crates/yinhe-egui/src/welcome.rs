//! 欢迎页：启动时无工程可打开的独立欢迎窗口，与主界面无工程占位共用同一内容。
//!
//! - 操作：新建工程 / 打开文件（文件选择器，.yin 与 .mid 均可）/ 最近修改的文件列表 / 设置；
//! - 装饰：左下角「銀」字徽标水印（随主题前景色淡化）、右下角版本号。
//! - 两个入口（独立窗口 / 主界面占位）渲染相同内容，动作由调用方统一执行
//!   （`App::handle_welcome_action`），行为完全一致。

use std::collections::HashMap;

use eframe::egui;
use egui_material_icons::icons::*;
use rust_i18n::t;

use crate::chrome::recent_files::{format_opened_at, recent_display_name, recent_file_icon};
use crate::ui_kit::layout::{Padding, SlotRow};
use yinhe_editor_core::document::Document;
use yinhe_editor_core::profile::Profile;

/// 欢迎页动作（独立窗口 / 主界面占位共用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WelcomeAction {
    NewProject,
    OpenProject,
    OpenRecent(String),
    OpenSettings,
    /// 在欢迎页直接切换工作区。
    SetProfile(Profile),
    /// 统一面板：切换到已打开的文档。
    SwitchDocument(usize),
    /// 统一面板：关闭已打开的文档。
    CloseDocument(usize),
    /// 统一面板：把文档拖出到新窗口。
    DetachDocument(usize),
    /// 统一面板：从最近文件列表移除记录。
    RemoveRecent(String),
    /// 统一面板：在新窗口打开最近文件。
    OpenRecentInNewWindow(String),
}

/// 主按钮高度（逻辑像素，随字体缩放）。
const BTN_H: f32 = 38.0;
/// 顶部工作区卡片高度。
const WORKSPACE_CARD_H: f32 = 76.0;
/// 最近列表行高估算（用于垂直居中；实际行高由 MenuItemButton 决定）。
const ROW_H: f32 = 26.0;
/// 最近列表最大高度（超出滚动）。
const RECENT_MAX_H: f32 = 280.0;
/// 左栏（按钮列）宽度。
const LEFT_COL_W: f32 = 190.0;
/// 左右两栏间距。
const COL_GAP: f32 = 28.0;
/// 两栏总宽上限。
const TOTAL_COL_MAX_W: f32 = 560.0;
/// 徽标水印不透明度（前景色淡化，淡淡地贴左下角）。
/// 档位参考：24 ≈ 9.4%、18 ≈ 7%、14 ≈ 5.5%、10 ≈ 3.9%（255 基准）。
const WATERMARK_ALPHA: u8 = 18;
/// 水印边长量化步长（逻辑像素）：拖动窗口时避免每帧重新光栅化 SVG。
const WATERMARK_SIZE_STEP: f32 = 64.0;

/// 欢迎窗口 viewport 标识。
pub(crate) fn viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("yinhe_welcome_dialog")
}

/// 「銀」徽标 SVG（欢迎页水印 / 关于窗口 / 启动页三处共用，避免重复 include）。
pub(crate) const YINHE_LOGO_SVG: &[u8] = include_bytes!("../../../assets/YINHE.svg");

/// 「銀」徽标图片（URI 带 `.svg` 以命中 SVG 加载器；颜色/透明度由调用方 `tint`）。
pub(crate) fn logo_image() -> egui::Image<'static> {
    egui::Image::from_bytes("bytes://yinhe-logo.svg", YINHE_LOGO_SVG)
}

/// 独立欢迎窗口（启动时无工程可打开 → 先让用户选择）。
///
/// 返回 `(closed, action)`：`closed` = 用户关闭窗口（无工程则退出应用）；
/// `action` = 本帧用户触发的动作。
pub(crate) fn show_window(
    ctx: &egui::Context,
    recent: &[String],
    recent_times: &HashMap<String, i64>,
    profile: Profile,
) -> (bool, Option<WelcomeAction>) {
    let mut closed = false;
    let action = ctx.show_viewport_immediate(
        viewport_id(),
        crate::chrome::dialog::viewport_builder(ctx, "Yinhe", [620.0, 560.0], false),
        |ui, _class| {
            // 子窗口深浅与主窗口同步（与设置窗口一致）。
            crate::theme::apply_to_ctx(ui.ctx());
            if ui.input(|i| i.viewport().close_requested()) {
                closed = true;
            }
            let mut action = None;
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(crate::theme::app_bg()))
                .show(ui, |ui| {
                    // 先内容（含水印），后标题栏：标题栏的标题/关闭按钮始终在最上层，
                    // 不被水印或背景覆盖。背景由 CentralPanel frame 铺满。
                    action = welcome_content(ui, recent, recent_times, profile);
                    crate::chrome::dialog::title_bar(ui, "Yinhe", &mut closed, false);
                });
            action
        },
    );
    (closed, action)
}

/// 欢迎页内容（独立窗口 / 主界面占位共用）。返回本帧用户触发的动作。
pub(crate) fn welcome_content(
    ui: &mut egui::Ui,
    recent: &[String],
    recent_times: &HashMap<String, i64>,
    profile: Profile,
) -> Option<WelcomeAction> {
    let rect = ui.max_rect();
    // 装饰（水印/版本号）直接绘制，不参与布局；背景由调用方铺垫
    // （独立窗口 = CentralPanel frame，主界面占位 = 占位面板自行铺底）。
    paint_watermark(ui, rect);
    paint_version(ui, rect);
    welcome_body(ui, rect, recent, recent_times, profile)
}

/// 欢迎页主体（工作区卡片 + 左侧操作按钮 + 右侧最近列表），
/// 供独立欢迎窗口、主界面无文档占位和标题栏统一面板共用。
pub(crate) fn welcome_body(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    recent: &[String],
    recent_times: &HashMap<String, i64>,
    profile: Profile,
) -> Option<WelcomeAction> {
    welcome_body_impl(ui, rect, recent, recent_times, profile, None)
}

/// 统一面板主体：在右侧栏「最近修改的文件」上方插入当前窗口已打开文档区。
///
/// 已打开文档与最近文件同属右栏列表，层级上位于工作区/操作按钮之下，
/// 而不是独立占据面板最顶部。
pub(crate) fn welcome_body_with_documents(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    recent: &[String],
    recent_times: &HashMap<String, i64>,
    profile: Profile,
    documents: &[Document],
    active_doc: Option<usize>,
) -> Option<WelcomeAction> {
    welcome_body_impl(
        ui,
        rect,
        recent,
        recent_times,
        profile,
        Some((documents, active_doc)),
    )
}

fn welcome_body_impl(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    recent: &[String],
    recent_times: &HashMap<String, i64>,
    profile: Profile,
    documents: Option<(&[Document], Option<usize>)>,
) -> Option<WelcomeAction> {
    // 两栏内容：左 = 操作按钮（垂直叠放），右 = 已打开文档 + 最近使用列表；整体垂直居中。
    let ctx = ui.ctx().clone();
    let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
    let btn_h = scale(BTN_H);
    let left_w = scale(LEFT_COL_W);
    let col_gap = scale(COL_GAP);
    let total_w = (rect.width() - 48.0).clamp(left_w + col_gap + 200.0, TOTAL_COL_MAX_W);

    let list_h = recent_list_height(ui.ctx(), recent.len());
    let doc_count = documents.map_or(0, |(docs, _)| docs.len());
    let right_h = documents_block_height(&ctx, doc_count) + scale(18.0) + scale(6.0) + list_h;
    let left_h = btn_h * 3.0 + scale(20.0);
    // 顶部工作区卡片占满一整行，下面才是操作/最近两栏。
    let card_h = scale(WORKSPACE_CARD_H);
    let card_gap = scale(26.0);
    let content_h = left_h.max(right_h);
    let total_h = card_h + card_gap + content_h;
    let top = ((rect.height() - total_h) * 0.5).max(14.0);
    let cards_rect = egui::Rect::from_min_size(
        egui::pos2(rect.center().x - total_w * 0.5, rect.min.y + top),
        egui::vec2(total_w, card_h),
    );
    let col_rect = egui::Rect::from_min_size(
        egui::pos2(
            rect.center().x - total_w * 0.5,
            rect.min.y + top + card_h + card_gap,
        ),
        egui::vec2(total_w, content_h),
    );

    let mut action = None;
    ui.scope_builder(egui::UiBuilder::new().max_rect(cards_rect), |ui| {
        if let Some(chosen) = workspace_cards(ui, total_w, profile) {
            action = Some(WelcomeAction::SetProfile(chosen));
        }
    });
    ui.scope_builder(egui::UiBuilder::new().max_rect(col_rect), |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
        let col_h = ui.available_height();
        crate::ui_kit::layout::SlotRow::new()
            .fixed(left_w)
            .fraction(1.0)
            .gap(col_gap)
            .height(col_h)
            .show(ui, &[], |cells| {
                cells.child(0, egui::Layout::top_down(egui::Align::Min), |ui| {
                    // ── 左栏：三个垂直叠放的按钮 ──
                    if welcome_button(
                        ui,
                        t!("file.new_project").as_ref(),
                        ICON_NOTE_ADD,
                        true,
                        left_w,
                        BTN_H,
                    )
                    .clicked()
                    {
                        action = Some(WelcomeAction::NewProject);
                    }
                    ui.add_space(scale(10.0));
                    if welcome_button(
                        ui,
                        t!("welcome.open_project").as_ref(),
                        ICON_FOLDER_OPEN,
                        false,
                        left_w,
                        BTN_H,
                    )
                    .clicked()
                    {
                        action = Some(WelcomeAction::OpenProject);
                    }
                    ui.add_space(scale(10.0));
                    if welcome_button(
                        ui,
                        t!("file.settings").as_ref(),
                        ICON_SETTINGS,
                        false,
                        left_w,
                        BTN_H,
                    )
                    .clicked()
                    {
                        action = Some(WelcomeAction::OpenSettings);
                    }
                });
                cells.child(1, egui::Layout::top_down(egui::Align::Min), |ui| {
                    // ── 右栏上方：当前窗口已打开文档（统一面板专属）──
                    if let Some((docs, active_doc)) = documents
                        && !docs.is_empty()
                    {
                        let row_h = crate::widgets::control::h(&ctx);
                        section_header(ui, row_h, &t!("title_bar.this_window"));
                        for (idx, doc) in docs.iter().enumerate() {
                            let hint = doc
                                .file_path
                                .clone()
                                .unwrap_or_else(|| doc.file_name.clone());
                            let out = list_row(
                                ui,
                                row_h,
                                ("doc", idx),
                                ListRowSpec {
                                    icon: recent_file_icon(&doc.file_name),
                                    label: &doc.file_name,
                                    hint: &hint,
                                    remove_hint: &t!("hint.title_bar.close"),
                                    check_mark: active_doc == Some(idx),
                                },
                            );
                            if out.clicked {
                                action = Some(WelcomeAction::SwitchDocument(idx));
                            } else if out.open_new {
                                action = Some(WelcomeAction::DetachDocument(idx));
                            } else if out.remove {
                                action = Some(WelcomeAction::CloseDocument(idx));
                            }
                        }
                        ui.add_space(scale(8.0));
                    }
                    // ── 右栏：最近使用列表 ──
                    ui.label(
                        egui::RichText::new(t!("menu.recent_files").to_string())
                            .size(scale(crate::theme::SMALL_FONT))
                            .color(crate::theme::text_label()),
                    );
                    ui.add_space(scale(6.0));
                    if recent.is_empty() {
                        ui.label(
                            egui::RichText::new(t!("welcome.no_recent").to_string())
                                .size(scale(crate::theme::BODY_FONT))
                                .color(crate::theme::text_disabled()),
                        );
                    } else {
                        let row_h = crate::widgets::control::h(&ctx);
                        let scroll_h = recent_list_height(&ctx, recent.len());
                        egui::ScrollArea::vertical()
                            .id_salt("welcome_recent_scroll")
                            .max_height(RECENT_MAX_H.min(scroll_h))
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                for (idx, path) in recent.iter().enumerate() {
                                    let name = recent_display_name(path);
                                    // 讲解：完整路径 +（若记录了）上次打开时间
                                    let hint = match recent_times.get(path) {
                                        Some(&secs) => format!(
                                            "{} · {}",
                                            path,
                                            t!(
                                                "hint.recent_opened_at",
                                                time = format_opened_at(secs)
                                            )
                                        ),
                                        None => path.clone(),
                                    };
                                    let out = list_row(
                                        ui,
                                        row_h,
                                        ("welcome_recent", idx),
                                        ListRowSpec {
                                            icon: recent_file_icon(path),
                                            label: name,
                                            hint: &hint,
                                            remove_hint: &t!("hint.title_bar.remove_recent"),
                                            check_mark: false,
                                        },
                                    );
                                    if out.clicked {
                                        action = Some(WelcomeAction::OpenRecent(path.clone()));
                                    } else if out.open_new {
                                        action = Some(WelcomeAction::OpenRecentInNewWindow(
                                            path.clone(),
                                        ));
                                    } else if out.remove {
                                        action = Some(WelcomeAction::RemoveRecent(path.clone()));
                                    }
                                }
                            });
                    }
                });
            });
    });
    action
}

/// 欢迎主体的建议高度（不含外留白）：供弹出统一面板时先分配紧凑矩形，
/// 使 `welcome_body` 能在其中垂直居中且不产生额外空白。
/// `doc_count` 为右侧栏上方已打开文档行数（0 = 无该区）。
pub(crate) fn welcome_body_height(ctx: &egui::Context, recent_len: usize, doc_count: usize) -> f32 {
    let scale = |v: f32| crate::scaling::scaled_font(ctx, v);
    let btn_h = scale(BTN_H);
    let left_h = btn_h * 3.0 + scale(20.0);
    let right_h = documents_block_height(ctx, doc_count)
        + scale(18.0)
        + scale(6.0)
        + recent_list_height(ctx, recent_len);
    let card_h = scale(WORKSPACE_CARD_H);
    let card_gap = scale(26.0);
    card_h + card_gap + left_h.max(right_h) + scale(28.0)
}

/// 统一面板右侧栏「当前窗口」区高度：小节标题行 + 文档行 + 与最近列表的间距。
fn documents_block_height(ctx: &egui::Context, doc_count: usize) -> f32 {
    if doc_count == 0 {
        return 0.0;
    }
    let row_h = crate::widgets::control::h(ctx);
    (doc_count as f32 + 1.0) * row_h + crate::scaling::scaled_font(ctx, 8.0)
}

/// 小节标题行（固定行高，与列表行同拍；统一面板右栏用）。
fn section_header(ui: &mut egui::Ui, row_h: f32, text: &str) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_h),
        egui::Sense::hover(),
    );
    let h_pad = crate::widgets::menu::item_pad(ui.ctx(), row_h);
    let row = SlotRow::new().fraction(1.0).height(row_h).padding(Padding {
        left: h_pad,
        right: h_pad,
        ..Padding::default()
    });
    row.show_in_rect(ui, rect, &[], |cells| {
        let Some(text_rect) = cells.slot_rect(0) else {
            return;
        };
        cells.painter().text(
            egui::pos2(text_rect.min.x, text_rect.center().y),
            egui::Align2::LEFT_CENTER,
            text,
            egui::FontId::proportional(crate::scaling::scaled_font(
                cells.ui_ref().ctx(),
                crate::theme::SMALL_FONT,
            )),
            crate::theme::text_label(),
        );
    });
}

/// 最近列表区高度估算（垂直居中用；实际行高由控件决定，近似即可）。
fn recent_list_height(ctx: &egui::Context, count: usize) -> f32 {
    if count == 0 {
        crate::theme::BODY_FONT + 4.0
    } else {
        let row_h = crate::scaling::scaled_font(ctx, ROW_H);
        (count as f32 * (row_h + 2.0)).min(RECENT_MAX_H)
    }
}

/// 顶部两个工作区大卡片：占满一整行，点击切换（当前工作区高亮）。
fn workspace_cards(ui: &mut egui::Ui, width: f32, profile: Profile) -> Option<Profile> {
    let ctx = ui.ctx().clone();
    let gap = crate::scaling::scaled_font(&ctx, 12.0);
    let card_h = crate::scaling::scaled_font(&ctx, WORKSPACE_CARD_H);
    let card_w = (width - gap) / 2.0;
    let radius = crate::scaling::scaled_font(&ctx, 10.0);
    let icon_gap = crate::scaling::scaled_font(&ctx, 10.0);
    let mut chosen = None;

    crate::ui_kit::layout::SlotRow::new()
        .fraction(1.0)
        .fraction(1.0)
        .gap(gap)
        .height(card_h)
        .show(ui, &[], |cells| {
            for (idx, p) in Profile::ALL.into_iter().enumerate() {
                cells.child(idx, egui::Layout::top_down(egui::Align::Min), |ui| {
                    let (label, icon) = match p {
                        Profile::Daw => (t!("menu.workspace.daw"), ICON_TUNE),
                        Profile::BlackMidi => (t!("menu.workspace.black_midi"), ICON_PIANO),
                    };
                    let (rect, resp) =
                        ui.allocate_exact_size(egui::vec2(card_w, card_h), egui::Sense::click());
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                    resp.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, label.as_ref())
                    });
                    let selected = p == profile;
                    if ui.is_rect_visible(rect) {
                        let base = if selected {
                            crate::theme::selected_bg()
                        } else {
                            crate::theme::btn_bg()
                        };
                        let fill = if resp.is_pointer_button_down_on() {
                            crate::theme::pressed_color(base)
                        } else if resp.hovered() {
                            crate::theme::hover_color(base)
                        } else {
                            base
                        };
                        ui.painter().rect_filled(rect, radius, fill);

                        let fg = if selected {
                            crate::theme::accent_active()
                        } else {
                            crate::theme::text_primary()
                        };
                        let icon_font = egui::FontId::new(
                            crate::scaling::scaled_font(&ctx, 26.0),
                            icon.font_family(),
                        );
                        let text_font = egui::FontId::proportional(crate::scaling::scaled_font(
                            &ctx,
                            crate::theme::SUB_TITLE_FONT,
                        ));
                        let icon_galley =
                            ui.painter()
                                .layout_no_wrap(icon.codepoint.to_string(), icon_font, fg);
                        let text_galley =
                            ui.painter()
                                .layout_no_wrap(label.to_string(), text_font, fg);
                        let icon_w = icon_galley.size().x;
                        let content_w = icon_w + icon_gap + text_galley.size().x;
                        let start = rect.center().x - content_w / 2.0;
                        let cy = rect.center().y;
                        ui.painter().galley(
                            egui::pos2(start, cy - icon_galley.size().y / 2.0),
                            icon_galley,
                            fg,
                        );
                        ui.painter().galley(
                            egui::pos2(start + icon_w + icon_gap, cy - text_galley.size().y / 2.0),
                            text_galley,
                            fg,
                        );
                    }
                    if resp.clicked() && !selected {
                        chosen = Some(p);
                    }
                });
            }
        });
    chosen
}

/// 欢迎页主按钮：全宽/定宽自绘，视觉与对话框底部按钮一致
/// （主按钮 = 强调底 + 强调字，次按钮 = 普通底 + 主文字）。
fn welcome_button(
    ui: &mut egui::Ui,
    text: &str,
    icon: egui_material_icons::MaterialIcon,
    primary: bool,
    width: f32,
    height: f32,
) -> egui::Response {
    let ctx = ui.ctx().clone();
    let fg = if primary {
        crate::theme::accent_active()
    } else {
        crate::theme::text_primary()
    };
    let job = crate::widgets::icon_text::icon_text(icon, text, crate::theme::SUB_TITLE_FONT, fg);
    let galley = ctx.fonts_mut(|f| f.layout_job(job));
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(width, crate::scaling::scaled_font(&ctx, height)),
        egui::Sense::click(),
    );
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));

    if ui.is_rect_visible(rect) {
        let base = if primary {
            crate::theme::selected_bg()
        } else {
            crate::theme::btn_bg()
        };
        let fill = if resp.is_pointer_button_down_on() {
            crate::theme::pressed_color(base)
        } else if resp.hovered() {
            crate::theme::hover_color(base)
        } else {
            base
        };
        let radius = crate::scaling::scaled_font(&ctx, 6.0);
        let painter = ui.painter();
        painter.rect_filled(rect, radius, fill);
        painter.rect_stroke(
            rect,
            radius,
            crate::widgets::control::control_stroke(ui.ctx(), true, false),
            egui::StrokeKind::Inside,
        );
        painter.galley(rect.center() - galley.size() / 2.0, galley, fg);
    }
    resp
}

/// 列表行右侧单个图标按钮宽度（逻辑像素，随字体缩放）。
const ICON_BTN_W: f32 = 22.0;

/// 列表行交互结果（点击主体 / ↗ 在新窗口打开 / × 删除或关闭）。
#[derive(Default)]
pub(crate) struct ListRowOutcome {
    pub clicked: bool,
    pub open_new: bool,
    pub remove: bool,
}

/// 列表行内容参数（统一面板的文档/最近行与欢迎页最近行共用）。
pub(crate) struct ListRowSpec<'a> {
    pub icon: egui_material_icons::MaterialIcon,
    pub label: &'a str,
    /// 行讲解（完整路径 / 路径 + 上次打开时间）。
    pub hint: &'a str,
    /// × 按钮讲解（关闭文档 / 移除记录）。
    pub remove_hint: &'a str,
    /// 未悬停时右端是否显示活跃勾选。
    pub check_mark: bool,
}

/// 菜单行：图标 + 名称；悬停时右侧显示「在新窗口打开 / 删除」两个图标按钮，
/// 未悬停时可按 `check_mark` 显示活跃勾选。
pub(crate) fn list_row(
    ui: &mut egui::Ui,
    row_h: f32,
    id_salt: (&'static str, usize),
    spec: ListRowSpec<'_>,
) -> ListRowOutcome {
    let ListRowSpec {
        icon,
        label,
        hint,
        remove_hint,
        check_mark,
    } = spec;
    let ctx = ui.ctx().clone();
    let scale = |v: f32| crate::scaling::scaled_font(&ctx, v);
    let row_w = ui.available_width();
    let (row_rect, resp) = ui.allocate_exact_size(egui::vec2(row_w, row_h), egui::Sense::click());
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), check_mark, label)
    });
    // 行悬停用指针位置手动判定：指针移到右侧图标上时 egui 的前景交互目标变成图标，
    // `resp.hovered()` 会翻假 → 图标随行 hover 一起消失（自循环闪烁）。手动判定
    // 保证指针在整行范围内时图标常驻。
    let row_hovered = ui.rect_contains_pointer(row_rect);
    let pressed = resp.is_pointer_button_down_on();
    let (bg_fill, text_color) = {
        let style = ui.style();
        let widgets = &style.visuals.widgets;
        let v = if pressed {
            &widgets.active
        } else if row_hovered {
            &widgets.hovered
        } else {
            &widgets.inactive
        };
        (v.bg_fill, v.text_color())
    };
    let radius = egui::CornerRadius::same(scale(4.0).round() as u8);
    if row_hovered || pressed {
        ui.painter().rect_filled(row_rect, radius, bg_fill);
    }

    let icon_btn_w = scale(ICON_BTN_W);
    // 左边距取与上下边距一致（与 MenuItemButton 共用同一公式）；右侧两列各占一个图标按钮宽。
    let h_pad = crate::widgets::menu::item_pad(&ctx, row_h);
    let row = SlotRow::new()
        .fraction(1.0)
        .fixed(icon_btn_w)
        .fixed(icon_btn_w)
        .height(row_h)
        .padding(Padding {
            left: h_pad,
            right: 0.0,
            top: 0.0,
            bottom: 0.0,
        });
    let mut out = ListRowOutcome::default();
    let center_y = row_rect.center().y;
    row.show_in_rect(ui, row_rect, &[], |cells| {
        let painter = cells.painter();
        let ui_ref = cells.ui_ref();
        let text_rect = cells.slot_rect(0).unwrap_or(row_rect);
        let job = crate::widgets::icon_text::icon_text(
            icon,
            label,
            crate::theme::FILE_MENU_FONT,
            text_color,
        );
        let galley = egui::WidgetText::from(job).into_galley(
            ui_ref,
            Some(egui::TextWrapMode::Truncate),
            text_rect.width(),
            egui::TextStyle::Button,
        );
        painter.galley(
            egui::pos2(text_rect.min.x, center_y - galley.size().y * 0.5),
            galley,
            text_color,
        );
        if row_hovered {
            // 右侧两个图标按钮：左 = 在新窗口打开，右 = 删除（最右）
            if let Some(new_rect) = cells.slot_rect(1) {
                out.open_new = icon_button(
                    ui_ref,
                    new_rect,
                    ICON_OPEN_IN_NEW,
                    (id_salt.0, id_salt.1, "new"),
                    false,
                    &t!("hint.title_bar.open_new"),
                )
                .clicked();
            }
            if let Some(del_rect) = cells.slot_rect(2) {
                out.remove = icon_button(
                    ui_ref,
                    del_rect,
                    ICON_CLOSE,
                    (id_salt.0, id_salt.1, "del"),
                    true,
                    remove_hint,
                )
                .clicked();
            }
        } else if check_mark {
            // 活跃文档：右端勾选（与 Zed 的当前项标记一致）
            if let Some(rect) = cells.slot_rect(2) {
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    ICON_CHECK.codepoint.to_string(),
                    egui::FontId::new(crate::theme::ICON_FONT_SM, ICON_CHECK.font_family()),
                    crate::theme::text_primary(),
                );
            }
        }
    });
    crate::widgets::hint::hover_popup(&ctx, &resp, hint);
    out.clicked = resp.clicked();
    out
}

/// 行内图标按钮：`close_style` = 统一 ×（悬停红底），否则四态前景色。
fn icon_button(
    ui: &egui::Ui,
    rect: egui::Rect,
    icon: egui_material_icons::MaterialIcon,
    id_salt: (&'static str, usize, &'static str),
    close_style: bool,
    hint: &str,
) -> egui::Response {
    let resp = ui.interact(rect, ui.scope_id().with(id_salt), egui::Sense::click());
    if close_style {
        crate::chrome::dialog::paint_close_button(
            ui.painter(),
            rect,
            resp.hovered(),
            resp.is_pointer_button_down_on(),
        );
    } else {
        let color =
            crate::widgets::hover::hover_button_color(&resp, crate::theme::text_muted(), false);
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            icon.codepoint.to_string(),
            egui::FontId::new(crate::theme::ICON_FONT_SM, icon.font_family()),
            color,
        );
    }
    crate::widgets::hint::hover_popup(ui.ctx(), &resp, hint);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, hint));
    resp
}

/// 左下角「銀」字徽标水印：贴左/下边，随主题前景色淡化。
fn paint_watermark(ui: &egui::Ui, rect: egui::Rect) {
    let margin = 12.0;
    let max_side = (rect.height() - 2.0 * margin).max(0.0);
    let side = (rect.height() * 0.9).min(rect.width() * 0.5).min(max_side);
    if side < 32.0 {
        return;
    }
    // 量化边长：拖动窗口时避免每帧重新光栅化 SVG（SvgLoader 按尺寸缓存）。
    let side = ((side / WATERMARK_SIZE_STEP).ceil() * WATERMARK_SIZE_STEP).min(max_side);
    let wm_rect = egui::Rect::from_min_max(
        egui::pos2(rect.min.x + margin, rect.max.y - margin - side),
        egui::pos2(rect.min.x + margin + side, rect.max.y - margin),
    );
    let c = crate::theme::text_primary();
    let tint = egui::Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), WATERMARK_ALPHA);
    logo_image()
        .tint(tint)
        .fit_to_exact_size(wm_rect.size())
        .paint_at(ui, wm_rect);
}

/// 右下角版本号。
fn paint_version(ui: &egui::Ui, rect: egui::Rect) {
    let text = crate::version::version().to_owned();
    let font = egui::FontId::proportional(crate::scaling::scaled_font(
        ui.ctx(),
        crate::theme::SMALL_FONT,
    ));
    let color = crate::theme::text_muted();
    let galley = ui.painter().layout_no_wrap(text, font, color);
    let pos = egui::pos2(
        rect.max.x - 12.0 - galley.size().x,
        rect.max.y - 10.0 - galley.size().y,
    );
    ui.painter().galley(pos, galley, color);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    #[derive(Default)]
    struct St {
        action: Option<WelcomeAction>,
    }

    fn harness(recent: Vec<&str>) -> Harness<'static, St> {
        let recent: Vec<String> = recent.into_iter().map(str::to_string).collect();
        let mut first_frame = true;
        Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(620.0, 560.0))
            .build_ui_state(
                move |ui, st| {
                    // 第一帧只注册 material-icons 字体（add_font 下一 pass 才生效，
                    // 若同帧渲染图标按钮会 panic），后续帧才渲染欢迎页。
                    if std::mem::take(&mut first_frame) {
                        ui.ctx().add_font(egui_material_icons::font_insert());
                        return;
                    }
                    let times = HashMap::new();
                    // 多帧 run 时后续帧返回 None，需累积记录。
                    if let Some(a) = welcome_content(ui, &recent, &times, Profile::Daw) {
                        st.action = Some(a);
                    }
                    // 与 show_window 一致：内容之后绘制标题栏；标题栏只能占顶部
                    // 32 高条带，不能吞掉欢迎页按钮的点击。
                    let mut closed = false;
                    crate::chrome::dialog::title_bar(ui, "Yinhe", &mut closed, false);
                },
                St::default(),
            )
    }

    /// harness 为 `'static`，查询 label 需 `&'static str`；测试内泄漏转换。
    fn leak_label(key: &str) -> &'static str {
        Box::leak(key.to_string().into_boxed_str())
    }

    /// 真实指针坐标点击：验证标题栏绘制在内容之后时不会吞掉欢迎页按钮点击。
    #[test]
    fn pointer_click_on_new_project_button_returns_action() {
        let mut h = harness(vec![]);
        h.run();
        let button = h
            .get_by_label(leak_label(t!("file.new_project").as_ref()))
            .rect();
        crate::test_support::click_at(&mut h, button.center());
        assert_eq!(h.state().action, Some(WelcomeAction::NewProject));
    }

    #[test]
    fn new_project_button_returns_action() {
        let mut h = harness(vec![]);
        h.run();
        h.get_by_label(leak_label(t!("file.new_project").as_ref()))
            .click();
        h.run();
        assert_eq!(h.state().action, Some(WelcomeAction::NewProject));
    }

    #[test]
    fn open_project_button_returns_action() {
        let mut h = harness(vec![]);
        h.run();
        h.get_by_label(leak_label(t!("welcome.open_project").as_ref()))
            .click();
        h.run();
        assert_eq!(h.state().action, Some(WelcomeAction::OpenProject));
    }

    #[test]
    fn settings_button_returns_action() {
        let mut h = harness(vec![]);
        h.run();
        h.get_by_label(leak_label(t!("file.settings").as_ref()))
            .click();
        h.run();
        assert_eq!(h.state().action, Some(WelcomeAction::OpenSettings));
    }

    #[test]
    fn workspace_card_returns_profile() {
        let mut h = harness(vec![]);
        h.run();
        h.get_by_label(leak_label(t!("menu.workspace.black_midi").as_ref()))
            .click();
        h.run();
        assert_eq!(
            h.state().action,
            Some(WelcomeAction::SetProfile(Profile::BlackMidi))
        );
    }

    #[test]
    fn recent_row_returns_path() {
        let mut h = harness(vec!["/tmp/demo.yin"]);
        h.run();
        // 行节点 label 含前缀图标码点（LayoutJob 混排），用包含匹配。
        h.get_by_label_contains("demo.yin").click();
        h.run();
        assert_eq!(
            h.state().action,
            Some(WelcomeAction::OpenRecent("/tmp/demo.yin".to_string()))
        );
    }

    #[test]
    fn empty_recent_shows_hint() {
        let mut h = harness(vec![]);
        h.run();
        let hint = leak_label(t!("welcome.no_recent").as_ref());
        assert!(h.query_by_label(hint).is_some());
    }
}
