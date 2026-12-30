//! 菜单树数据模型：声明式菜单节点与构建方法，不含渲染与测量。

/// 一个菜单项：点击后返回 `T` 并关闭菜单。
pub(crate) struct MenuItem<T> {
    pub(crate) label: String,
    pub(crate) action_id: &'static str,
    pub(crate) icon: Option<egui_material_icons::MaterialIcon>,
    pub(crate) icon_rotation: f32,
    pub(crate) enabled: bool,
    pub(crate) selected: bool,
    pub(crate) payload: Option<T>,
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
    pub(crate) label: String,
    pub(crate) icon: Option<egui_material_icons::MaterialIcon>,
    pub(crate) enabled: bool,
    pub(crate) menu: Menu<T>,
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
    pub(crate) entries: Vec<MenuEntry<T>>,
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
}
