//! 统一右键菜单：声明式菜单树 + 按内容测宽 + 视口约束 + 同一套生命周期。
//!
//! 菜单宽度完全由本次打开的菜单内容决定（文本、快捷键、子菜单箭头、内边距），
//! 再夹到当前视口内；不使用 `available_width()` 反向决定弹层宽度。子菜单复用
//! egui 的悬停/键盘/斜向移动意图判断，但宽度同样逐级测量。

use eframe::egui;
use egui_material_icons::icons::{ICON_CHEVRON_LEFT, ICON_CHEVRON_RIGHT};

use super::menu::{menu_item_button, popup_scroll, separator};
use crate::ui_kit::layout::item_pad;
use crate::ui_kit::popup;

/// 一个菜单项：点击后返回 `T` 并关闭菜单。
pub(crate) struct MenuItem<T> {
    label: String,
    action_id: &'static str,
    icon: Option<egui_material_icons::MaterialIcon>,
    icon_rotation: f32,
    enabled: bool,
    selected: bool,
    payload: Option<T>,
}

impl<T> MenuItem<T> {
    pub(crate) fn new(label: impl Into<String>, payload: T) -> Self {
        Self {
            label: label.into(),
            action_id: "",
            icon: None,
            icon_rotation: 0.0,
            enabled: true,
            selected: false,
            payload: Some(payload),
        }
    }

    /// 对应快捷键动作 id：用于显示快捷键文本与无障碍命令标识。
    pub(crate) fn action_id(mut self, id: &'static str) -> Self {
        self.action_id = id;
        self
    }

    pub(crate) fn icon(mut self, icon: egui_material_icons::MaterialIcon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// 前导图标旋转角（弧度）。
    pub(crate) fn icon_rotation(mut self, angle: f32) -> Self {
        self.icon_rotation = angle;
        self
    }

    #[allow(dead_code)]
    pub(crate) fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    #[allow(dead_code)]
    pub(crate) fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    #[cfg(test)]
    pub(crate) fn payload(&self) -> Option<&T> {
        self.payload.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled
    }
}

/// 二级子菜单。`menu` 的宽度在展开时单独测量。
pub(crate) struct Submenu<T> {
    label: String,
    icon: Option<egui_material_icons::MaterialIcon>,
    enabled: bool,
    menu: Menu<T>,
}

impl<T> Submenu<T> {
    pub(crate) fn new(label: impl Into<String>, menu: Menu<T>) -> Self {
        Self {
            label: label.into(),
            icon: None,
            enabled: true,
            menu,
        }
    }

    #[allow(dead_code)]
    pub(crate) fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    #[cfg(test)]
    pub(crate) fn label(&self) -> &str {
        &self.label
    }

    #[cfg(test)]
    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled
    }

    #[cfg(test)]
    pub(crate) fn menu(&self) -> &Menu<T> {
        &self.menu
    }
}

pub(crate) enum MenuEntry<T> {
    Item(MenuItem<T>),
    Separator,
    Submenu(Submenu<T>),
}

/// 声明式菜单内容。每帧打开时从当前上下文重建，关闭时不分配。
pub(crate) struct Menu<T> {
    entries: Vec<MenuEntry<T>>,
}

impl<T> Default for Menu<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<T> Menu<T> {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn item(&mut self, item: MenuItem<T>) -> &mut Self {
        self.entries.push(MenuEntry::Item(item));
        self
    }

    pub(crate) fn separator(&mut self) -> &mut Self {
        self.entries.push(MenuEntry::Separator);
        self
    }

    pub(crate) fn submenu(&mut self, submenu: Submenu<T>) -> &mut Self {
        self.entries.push(MenuEntry::Submenu(submenu));
        self
    }

    #[cfg(test)]
    pub(crate) fn entries(&self) -> &[MenuEntry<T>] {
        &self.entries
    }

    /// 顶层菜单项标签（测试与无障碍检查用）。
    #[cfg(test)]
    pub(crate) fn item_labels(&self) -> Vec<&str> {
        self.entries
            .iter()
            .filter_map(|entry| match entry {
                MenuEntry::Item(item) => Some(item.label.as_str()),
                MenuEntry::Submenu(submenu) => Some(submenu.label.as_str()),
                MenuEntry::Separator => None,
            })
            .collect()
    }

    /// 菜单内容所需宽度（含每行左右内边距、快捷键列、子菜单箭头列）。
    pub(crate) fn content_width(&self, ctx: &egui::Context) -> f32 {
        self.entries
            .iter()
            .filter_map(|entry| match entry {
                MenuEntry::Item(item) => Some(item_row_width(
                    ctx,
                    &item.label,
                    item.icon,
                    item.action_id,
                    false,
                )),
                MenuEntry::Submenu(submenu) => {
                    Some(item_row_width(ctx, &submenu.label, submenu.icon, "", true))
                }
                MenuEntry::Separator => None,
            })
            .fold(0.0, f32::max)
    }
}

fn button_font(ctx: &egui::Context) -> egui::FontId {
    egui::TextStyle::Button.resolve(&ctx.global_style())
}

fn label_widget(
    ctx: &egui::Context,
    label: &str,
    icon: Option<egui_material_icons::MaterialIcon>,
) -> egui::WidgetText {
    match icon {
        Some(icon) => super::icon_text::icon_text(
            icon,
            label,
            button_font(ctx).size,
            crate::theme::text_primary(),
        )
        .into(),
        None => label.to_owned().into(),
    }
}

fn label_width(
    ctx: &egui::Context,
    label: &str,
    icon: Option<egui_material_icons::MaterialIcon>,
) -> f32 {
    let font = button_font(ctx);
    match icon {
        Some(icon) => {
            let job =
                super::icon_text::icon_text(icon, label, font.size, crate::theme::text_primary());
            ctx.fonts_mut(|fonts| fonts.layout_job(job).size().x)
        }
        None => ctx.fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(label.to_owned(), font, crate::theme::text_primary())
                .size()
                .x
        }),
    }
}

fn shortcut_text(ctx: &egui::Context, action_id: &str) -> Option<String> {
    crate::shortcuts::shortcut_text_for(ctx, action_id)
}

fn shortcut_width(ctx: &egui::Context, text: &str) -> f32 {
    let font = button_font(ctx);
    ctx.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(text.to_owned(), font, crate::theme::text_primary())
            .size()
            .x
            .min(120.0)
    })
}

fn chevron_font(ctx: &egui::Context) -> egui::FontId {
    egui::FontId::new(
        crate::scaling::scaled_font(ctx, crate::theme::FILE_MENU_FONT),
        ICON_CHEVRON_RIGHT.font_family(),
    )
}

fn chevron_width(ctx: &egui::Context) -> f32 {
    let font = chevron_font(ctx);
    let text = ICON_CHEVRON_RIGHT.codepoint.to_string();
    ctx.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(text, font, crate::theme::text_primary())
            .size()
            .x
    })
}

fn item_row_width(
    ctx: &egui::Context,
    label: &str,
    icon: Option<egui_material_icons::MaterialIcon>,
    action_id: &str,
    submenu: bool,
) -> f32 {
    let row_h = crate::ui_kit::control::h(ctx);
    let mut width = item_pad(ctx, row_h) * 2.0 + label_width(ctx, label, icon);
    let gap = crate::scaling::scaled_font(ctx, 4.0);
    if let Some(shortcut) = shortcut_text(ctx, action_id) {
        width += gap + shortcut_width(ctx, &shortcut);
    }
    if submenu {
        width += gap + chevron_width(ctx);
    }
    width
}

fn render_entries<T>(ui: &mut egui::Ui, entries: &mut [MenuEntry<T>], clicked: &mut Option<T>) {
    for entry in entries {
        match entry {
            MenuEntry::Separator => separator(ui),
            MenuEntry::Item(item) => {
                let mut widget =
                    menu_item_button(ui, item.selected, label_widget(ui.ctx(), &item.label, None));
                if let Some(icon) = item.icon {
                    widget = widget.leading_icon(icon, item.icon_rotation);
                }
                let widget = match shortcut_text(ui.ctx(), item.action_id) {
                    Some(shortcut) => widget.shortcut_text(shortcut),
                    None => widget,
                };
                let resp = ui.add_enabled(item.enabled, widget);
                let label = item.label.clone();
                resp.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::Role::Button,
                        resp.enabled(),
                        item.selected,
                        label.clone(),
                    )
                });
                if !item.action_id.is_empty() {
                    crate::ui_kit::a11y::set_command_id(&resp, item.action_id);
                }
                if item.enabled
                    && resp.clicked()
                    && let Some(payload) = item.payload.take()
                {
                    *clicked = Some(payload);
                    ui.close();
                }
            }
            MenuEntry::Submenu(submenu) => {
                let submenu_w = popup::clamp_width(ui.ctx(), submenu.menu.content_width(ui.ctx()));
                let screen_right =
                    ui.ctx().content_rect().right() - popup::viewport_margin(ui.ctx());
                let chevron_icon = if ui.max_rect().right() + submenu_w > screen_right {
                    ICON_CHEVRON_LEFT
                } else {
                    ICON_CHEVRON_RIGHT
                };
                let chevron = chevron_icon.rich_text().size(crate::scaling::scaled_font(
                    ui.ctx(),
                    crate::theme::FILE_MENU_FONT,
                ));
                let mut widget =
                    menu_item_button(ui, false, label_widget(ui.ctx(), &submenu.label, None));
                if let Some(icon) = submenu.icon {
                    widget = widget.leading_icon(icon, 0.0);
                }
                let widget = widget.shortcut_text(chevron);
                let resp = ui.add_enabled(submenu.enabled, widget);
                let label = submenu.label.clone();
                resp.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, resp.enabled(), label.clone())
                });
                if submenu.enabled {
                    let width = popup::clamp_width(ui.ctx(), submenu.menu.content_width(ui.ctx()));
                    let _ = egui::containers::menu::SubMenu::default().show(ui, &resp, |ui| {
                        popup::fit_width(ui, width);
                        popup_scroll(ui, ("context_submenu_scroll", resp.id), |ui| {
                            render_entries(ui, &mut submenu.menu.entries, clicked);
                        });
                    });
                }
            }
        }
    }
}

/// 在自定义弹层内渲染菜单内容（例如锚点编辑 popup 的右键菜单部分）。
pub(crate) fn render_menu<T>(ui: &mut egui::Ui, menu: &mut Menu<T>) -> Option<T> {
    let mut clicked = None;
    render_entries(ui, &mut menu.entries, &mut clicked);
    clicked
}

#[derive(Clone, Copy)]
enum PopupTrigger {
    Context,
    Container,
}

fn open_command(response: &egui::Response, trigger: PopupTrigger) -> Option<egui::SetOpenCommand> {
    match trigger {
        PopupTrigger::Context => {
            if response.secondary_clicked() {
                Some(egui::SetOpenCommand::Bool(true))
            } else if response.clicked() {
                Some(egui::SetOpenCommand::Bool(false))
            } else {
                None
            }
        }
        PopupTrigger::Container => {
            if response.container_secondary_clicked() {
                Some(egui::SetOpenCommand::Bool(true))
            } else if response.container_clicked() {
                Some(egui::SetOpenCommand::Bool(false))
            } else {
                None
            }
        }
    }
}

fn show_menu<T>(
    response: &egui::Response,
    trigger: PopupTrigger,
    build: impl FnOnce() -> Menu<T>,
) -> Option<T> {
    let ctx = &response.ctx;
    let popup_id = egui::Popup::default_response_id(response);
    let open = open_command(response, trigger);
    let already_open = egui::Popup::is_id_open(ctx, popup_id);
    let opening = match open {
        Some(egui::SetOpenCommand::Bool(true) | egui::SetOpenCommand::Toggle) => true,
        Some(egui::SetOpenCommand::Bool(false)) => false,
        None => already_open,
    };
    if !opening {
        if matches!(open, Some(egui::SetOpenCommand::Bool(false))) {
            egui::Popup::close_id(ctx, popup_id);
        }
        return None;
    }

    let mut menu = build();
    let width = popup::clamp_width(ctx, menu.content_width(ctx));
    let mut clicked = None;
    let _ = egui::Popup::menu(response)
        .open_memory(open)
        .at_pointer_fixed()
        .width(width)
        .show(|ui| {
            popup::fit_width(ui, width);
            popup_scroll(ui, ("context_menu_scroll", popup_id), |ui| {
                render_entries(ui, &mut menu.entries, &mut clicked);
            });
        });
    clicked
}

/// 普通控件（按钮/行/卡片）的右键菜单，返回本帧点击的菜单项。
pub(crate) fn show_for_response<T>(
    response: &egui::Response,
    build: impl FnOnce() -> Menu<T>,
) -> Option<T> {
    show_menu(response, PopupTrigger::Context, build)
}

/// 容器区域（PR/AR 音乐区等）的右键菜单：响应覆盖整个区域，子控件右键也命中。
pub(crate) fn show_for_container<T>(
    response: &egui::Response,
    build: impl FnOnce() -> Menu<T>,
) -> Option<T> {
    show_menu(response, PopupTrigger::Container, build)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    /// 菜单宽度按实际内容测量，并夹在视口内；窄窗口不会超宽。
    #[test]
    fn menu_width_is_content_driven_and_clamped_to_viewport() {
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(200.0, 180.0))
            .build_ui(|ui| {
                let resp = ui.interact(
                    ui.max_rect(),
                    egui::Id::unique("popup_width_test_area"),
                    egui::Sense::click(),
                );
                let _ = show_for_response(&resp, || {
                    let mut menu = Menu::new();
                    menu.item(MenuItem::new("A", 1));
                    menu.item(MenuItem::new(
                        "A very very very long context menu label that must be clamped",
                        2,
                    ));
                    menu
                });
            });
        h.run();
        crate::test_support::right_click_at(&mut h, egui::pos2(40.0, 40.0));
        let long = h
            .query_by_label("A very very very long context menu label that must be clamped")
            .expect("菜单应打开");
        let rect = long.rect();
        assert!(
            rect.right() <= 200.0 && rect.left() >= 0.0,
            "菜单不得超出视口: {rect:?}"
        );
        assert!(
            rect.width() > 40.0 && rect.width() <= 200.0,
            "菜单宽度应由内容与视口共同决定: {rect:?}"
        );
    }

    /// 右键菜单项点击返回载荷并关闭；子菜单逐级测宽、靠右时向左展开并可选。
    #[test]
    fn menu_item_and_submenu_accept_pointer_and_clamp_inside_viewport() {
        #[derive(Default)]
        struct St {
            clicked: Option<i32>,
        }
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(260.0, 180.0))
            .build_ui_state(
                |ui, st: &mut St| {
                    let resp = ui.interact(
                        ui.max_rect(),
                        egui::Id::unique("popup_submenu_test_area"),
                        egui::Sense::click(),
                    );
                    if let Some(value) = show_for_response(&resp, || {
                        let mut child = Menu::new();
                        child.item(MenuItem::new("Child Action", 7));
                        let mut menu = Menu::new();
                        menu.item(MenuItem::new("Top Action", 1));
                        menu.submenu(Submenu::new("More", child));
                        menu
                    }) {
                        st.clicked = Some(value);
                    }
                },
                St::default(),
            );
        h.run();
        crate::test_support::right_click_at(&mut h, egui::pos2(20.0, 20.0));
        let more = h
            .query_by_label("More")
            .expect("右键菜单应打开子菜单项")
            .rect();
        crate::test_support::hover_at(&mut h, more.center());
        let child = h
            .query_by_label("Child Action")
            .expect("悬停子菜单项应展开")
            .rect();
        assert!(
            child.left() >= 0.0 && child.right() <= 260.0,
            "子菜单应在视口内展开: {child:?}"
        );
        crate::test_support::click_at(&mut h, child.center());
        assert_eq!(h.state().clicked, Some(7));
        assert!(
            h.query_by_label("Child Action").is_none(),
            "点击子菜单项后应关闭菜单"
        );
    }

    /// 回归：内容放得下时不得因 Area 上帧高度回灌而每帧少一行、出现滚动截断。
    #[test]
    fn tall_context_menu_keeps_last_item_visible_and_clickable_across_frames() {
        #[derive(Default)]
        struct St {
            clicked: Option<i32>,
        }
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(600.0, 480.0))
            .build_ui_state(
                |ui, st: &mut St| {
                    let resp = ui.interact(
                        ui.max_rect(),
                        egui::Id::unique("tall_context_menu_test_area"),
                        egui::Sense::click(),
                    );
                    if let Some(value) = show_for_response(&resp, || {
                        let mut menu = Menu::new();
                        for i in 0..12 {
                            menu.item(MenuItem::new(format!("Item {i}"), i));
                        }
                        menu
                    }) {
                        st.clicked = Some(value);
                    }
                },
                St::default(),
            );
        h.run();
        crate::test_support::right_click_at(&mut h, egui::pos2(20.0, 20.0));
        // 多跑几帧让 Area 尺寸/位置稳定，旧实现会在这里逐帧缩掉一行。
        for _ in 0..4 {
            h.run();
        }
        let last = h.get_by_label("Item 11").rect();
        assert!(last.bottom() <= 480.0, "最后一项应在视口内，实际 {last:?}");
        crate::test_support::click_at(&mut h, last.center());
        assert_eq!(
            h.state().clicked,
            Some(11),
            "最后一项未被滚动裁剪，应可直接点击"
        );
    }

    /// 键盘可用性：右键打开后方向键选中首项，Enter 执行，Esc 关闭。
    #[test]
    fn menu_supports_keyboard_navigation_and_escape() {
        #[derive(Default)]
        struct St {
            clicked: Option<i32>,
        }
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(260.0, 180.0))
            .build_ui_state(
                |ui, st: &mut St| {
                    let resp = ui.interact(
                        ui.max_rect(),
                        egui::Id::unique("popup_keyboard_test_area"),
                        egui::Sense::click(),
                    );
                    if let Some(value) = show_for_response(&resp, || {
                        let mut menu = Menu::new();
                        menu.item(MenuItem::new("First", 1));
                        menu.item(MenuItem::new("Second", 2));
                        menu
                    }) {
                        st.clicked = Some(value);
                    }
                },
                St::default(),
            );
        h.run();
        crate::test_support::right_click_at(&mut h, egui::pos2(20.0, 20.0));
        assert!(h.query_by_label("First").is_some(), "右键应先打开菜单");
        h.key_press(egui::Key::ArrowDown);
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(h.state().clicked, Some(1), "方向键 + Enter 应执行首项");

        crate::test_support::right_click_at(&mut h, egui::pos2(20.0, 20.0));
        assert!(h.query_by_label("First").is_some());
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(
            h.query_by_label("First").is_none(),
            "Esc 应关闭菜单且不执行"
        );
        assert_eq!(h.state().clicked, Some(1));
    }
}
