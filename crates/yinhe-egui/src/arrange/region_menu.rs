//! 区域生成子菜单：非破坏性网格与力度渐变预设（AR/PR 共用）。
//!
//! 调用方只提供菜单打开时确定的文档身份与当前量化步长；命中测试、选区与
//! 命令执行仍归各自视图/App，避免两种右键入口各维护一份网格项定义。

use rust_i18n::t;
use yinhe_editor_core::document::mirinae_edit::RegionVelocityPreset;
use yinhe_types::{RegionGrid, RegionGridAlign};

use crate::arrange::context_menu::{TimelineCommand, TimelineMenuAction};
use crate::context_menu_target::MenuDocIdentity;
use crate::widgets::context_menu::{Menu, MenuItem, Submenu};

/// 把区域生成子菜单追加到给定菜单；`grid_step` 至少为 1 tick。
pub(crate) fn push_region_generation_menu(
    menu: &mut Menu<TimelineMenuAction>,
    doc: MenuDocIdentity,
    grid_step: u32,
) {
    let step = grid_step.max(1);
    let mut region = Menu::new();
    region.item(MenuItem::new(
        t!("menu.region.grid_none"),
        TimelineMenuAction::new(doc, TimelineCommand::RegionSetGrid { grid: None }),
    ));
    region.separator();
    for (label, grid) in [
        (
            "menu.region.grid_global",
            RegionGrid::new(step, RegionGridAlign::Grid, 1.0),
        ),
        (
            "menu.region.grid_row",
            RegionGrid::new(step, RegionGridAlign::RowStart, 1.0),
        ),
        (
            "menu.region.grid_global_half",
            RegionGrid::new(step, RegionGridAlign::Grid, 0.5),
        ),
        (
            "menu.region.grid_row_half",
            RegionGrid::new(step, RegionGridAlign::RowStart, 0.5),
        ),
    ] {
        region.item(MenuItem::new(
            t!(label),
            TimelineMenuAction::new(doc, TimelineCommand::RegionSetGrid { grid: Some(grid) }),
        ));
    }
    region.separator();
    for (label, preset) in [
        ("menu.region.velocity_fixed", RegionVelocityPreset::Fixed),
        ("menu.region.velocity_linear", RegionVelocityPreset::Linear),
        ("menu.region.velocity_row", RegionVelocityPreset::Row),
    ] {
        region.item(MenuItem::new(
            t!(label),
            TimelineMenuAction::new(doc, TimelineCommand::RegionSetVelocityPreset { preset }),
        ));
    }
    menu.submenu(Submenu::new(t!("menu.region.group").as_ref(), region));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::context_menu::MenuEntry;

    fn collect_region_actions() -> Vec<TimelineMenuAction> {
        let doc = MenuDocIdentity {
            doc_id: 42,
            revision: 7,
        };
        let mut menu = Menu::new();
        push_region_generation_menu(&mut menu, doc, 120);
        let mut actions = Vec::new();
        for entry in menu.entries() {
            if let MenuEntry::Submenu(submenu) = entry {
                assert_eq!(submenu.label(), t!("menu.region.group").as_ref());
                assert!(submenu.is_enabled());
                for child in submenu.menu().entries() {
                    if let MenuEntry::Item(item) = child {
                        assert!(item.is_enabled());
                        assert_eq!(item.payload().expect("payload").doc, doc);
                        actions.push(item.payload().expect("payload").clone());
                    }
                }
            }
        }
        actions
    }

    #[test]
    fn region_menu_defines_grid_global_local_and_velocity_once() {
        let actions = collect_region_actions();
        assert_eq!(actions.len(), 8, "关闭/4 种网格 + 3 种力度预设");
        assert!(matches!(
            actions[0].command,
            TimelineCommand::RegionSetGrid { grid: None }
        ));
        let grids: Vec<_> = actions[1..5]
            .iter()
            .map(|a| match &a.command {
                TimelineCommand::RegionSetGrid { grid: Some(g) } => (g.step_ticks, g.align, g.gate),
                _ => panic!("期望 RegionSetGrid"),
            })
            .collect();
        assert_eq!(
            grids,
            vec![
                (120, RegionGridAlign::Grid, 1.0),
                (120, RegionGridAlign::RowStart, 1.0),
                (120, RegionGridAlign::Grid, 0.5),
                (120, RegionGridAlign::RowStart, 0.5),
            ]
        );
        let presets: Vec<_> = actions[5..]
            .iter()
            .map(|a| match &a.command {
                TimelineCommand::RegionSetVelocityPreset { preset } => *preset,
                _ => panic!("期望 RegionSetVelocityPreset"),
            })
            .collect();
        assert_eq!(
            presets,
            vec![
                RegionVelocityPreset::Fixed,
                RegionVelocityPreset::Linear,
                RegionVelocityPreset::Row,
            ]
        );
    }

    #[test]
    fn region_menu_clamps_invalid_step_and_binds_open_doc_for_cancel() {
        let doc = MenuDocIdentity {
            doc_id: 9,
            revision: 3,
        };
        let mut menu = Menu::new();
        push_region_generation_menu(&mut menu, doc, 0);
        let submenu = menu
            .entries()
            .iter()
            .find_map(|entry| match entry {
                MenuEntry::Submenu(submenu) => Some(submenu),
                _ => None,
            })
            .expect("区域生成子菜单");
        let mut saw_zero_step_clamped = false;
        for entry in submenu.menu().entries() {
            if let MenuEntry::Item(item) = entry
                && let TimelineCommand::RegionSetGrid { grid: Some(grid) } =
                    &item.payload().expect("payload").command
            {
                assert_eq!(grid.step_ticks, 1, "0 步长必须夹到 1");
                saw_zero_step_clamped = true;
            }
            // 切页/取消由现有菜单身份复核拒绝：每个动作都绑定打开时 doc。
            if let MenuEntry::Item(item) = entry {
                assert_eq!(item.payload().unwrap().doc, doc);
            }
        }
        assert!(saw_zero_step_clamped);
    }
}
