use serde::{Deserialize, Serialize};

/// 快速删除音符的方式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum QuickDeleteMode {
    #[default]
    Off,
    DoubleClick,
    RightClick,
    Both,
}

impl QuickDeleteMode {
    pub fn allows_double_click(self) -> bool {
        matches!(self, Self::DoubleClick | Self::Both)
    }
    pub fn allows_right_click(self) -> bool {
        matches!(self, Self::RightClick | Self::Both)
    }

    /// 右键手势是否执行快速擦除（与右键上下文菜单互斥）。
    ///
    /// 快速擦除模式下直接右键擦除、Shift+右键打开菜单；
    /// 其他模式下右键打开菜单、Shift+右键快速擦除。
    pub fn right_click_erases(self, shift: bool) -> bool {
        self.allows_right_click() != shift
    }

    /// 右键手势是否应打开上下文菜单。
    pub fn right_click_opens_menu(self, shift: bool) -> bool {
        !self.right_click_erases(shift)
    }
}

#[cfg(test)]
mod tests {
    use super::QuickDeleteMode;

    #[test]
    fn right_click_role_flips_with_shift() {
        for (mode, plain_erases) in [
            (QuickDeleteMode::Off, false),
            (QuickDeleteMode::DoubleClick, false),
            (QuickDeleteMode::RightClick, true),
            (QuickDeleteMode::Both, true),
        ] {
            assert_eq!(mode.right_click_erases(false), plain_erases);
            assert_eq!(mode.right_click_opens_menu(false), !plain_erases);
            assert_eq!(mode.right_click_erases(true), !plain_erases);
            assert_eq!(mode.right_click_opens_menu(true), plain_erases);
        }
    }
}

/// 重叠关闭时的处理策略
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum OverlapBlockedBehavior {
    #[default]
    ReplaceTarget,
    DeleteOriginal,
    KeepOriginal,
}

impl OverlapBlockedBehavior {
    pub fn label(&self) -> &'static str {
        match self {
            Self::ReplaceTarget => "替换目标",
            Self::DeleteOriginal => "仅删除原",
            Self::KeepOriginal => "退回原位",
        }
    }
}
