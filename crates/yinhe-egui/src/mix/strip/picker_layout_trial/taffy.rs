//! Taffy 布局树：仅计算 PluginPicker 外层与内部容器的几何槽位。

use super::Metrics;
use eframe::egui;
use egui::Rect;
use taffy::prelude::*;

#[derive(Clone)]
pub(super) struct TaffySlots {
    pub(super) titlebar: Rect,
    pub(super) body: Rect,
    pub(super) tabbar: Rect,
    pub(super) tabs: [Rect; 4],
    pub(super) middle: Rect,
    pub(super) search_row: Rect,
    pub(super) search: Rect,
    pub(super) star: Rect,
    pub(super) card: Rect,
    pub(super) card_inner: Rect,
    pub(super) info_col: Rect,
    pub(super) info: Rect,
    pub(super) footer: Rect,
}

fn taffy_abs_rect(tree: &TaffyTree<()>, id: NodeId) -> Result<Rect, taffy::TaffyError> {
    let layout = tree.layout(id)?;
    let mut x = layout.location.x;
    let mut y = layout.location.y;
    let mut cur = tree.parent(id);
    while let Some(parent) = cur {
        let l = tree.layout(parent)?;
        x += l.location.x;
        y += l.location.y;
        cur = tree.parent(parent);
    }
    Ok(Rect::from_min_size(
        egui::pos2(x, y),
        egui::vec2(layout.size.width, layout.size.height),
    ))
}

pub(super) fn taffy_slots(
    width: f32,
    height: f32,
    m: &Metrics,
) -> Result<(TaffySlots, usize), taffy::TaffyError> {
    let mut tree = TaffyTree::<()>::new();
    tree.disable_rounding();
    let style = |s: Style| s;
    let leaf_style = |w: Option<f32>, h: Option<f32>| Style {
        size: Size {
            width: w.map(length).unwrap_or_else(auto),
            height: h.map(length).unwrap_or_else(auto),
        },
        ..Default::default()
    };

    let titlebar = tree.new_leaf(style(Style {
        size: Size {
            width: auto(),
            height: length(m.titlebar_h),
        },
        ..Default::default()
    }))?;

    let tab_children: Vec<NodeId> = (0..4)
        .map(|_| tree.new_leaf(leaf_style(Some(m.tab_btn), Some(m.tab_btn))))
        .collect::<Result<_, _>>()?;
    let tabbar = tree.new_with_children(
        Style {
            size: Size {
                width: length(m.tabbar_w),
                height: auto(),
            },
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::CENTER,
            padding: taffy::Rect {
                left: zero(),
                right: zero(),
                top: length(m.tab_pad_top),
                bottom: zero(),
            },
            gap: Size {
                width: zero(),
                height: length(m.tab_gap),
            },
            ..Default::default()
        },
        &tab_children,
    )?;

    let search = tree.new_leaf(Style {
        size: Size {
            width: auto(),
            height: auto(),
        },
        flex_grow: 1.0,
        flex_basis: zero(),
        min_size: Size {
            width: zero(),
            height: zero(),
        },
        ..Default::default()
    })?;
    let star = tree.new_leaf(leaf_style(Some(m.star_w), Some(m.search_h)))?;
    let search_row = tree.new_with_children(
        Style {
            size: Size {
                width: auto(),
                height: length(m.search_h),
            },
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::STRETCH,
            gap: Size {
                width: length(m.search_gap),
                height: zero(),
            },
            ..Default::default()
        },
        &[search, star],
    )?;

    let card = tree.new_leaf(Style {
        size: Size {
            width: auto(),
            height: auto(),
        },
        flex_grow: 1.0,
        flex_basis: zero(),
        min_size: Size {
            width: zero(),
            height: zero(),
        },
        padding: taffy::Rect {
            left: length(m.card_pad),
            right: length(m.card_pad),
            top: length(m.card_pad),
            bottom: length(m.card_pad),
        },
        ..Default::default()
    })?;
    let middle = tree.new_with_children(
        Style {
            size: Size {
                width: auto(),
                height: auto(),
            },
            flex_grow: 1.0,
            flex_basis: zero(),
            min_size: Size {
                width: zero(),
                height: zero(),
            },
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::STRETCH,
            gap: Size {
                width: zero(),
                height: length(m.list_gap),
            },
            ..Default::default()
        },
        &[search_row, card],
    )?;

    let info = tree.new_leaf(Style {
        size: Size {
            width: auto(),
            height: auto(),
        },
        flex_grow: 1.0,
        flex_basis: zero(),
        min_size: Size {
            width: zero(),
            height: zero(),
        },
        ..Default::default()
    })?;
    let footer = tree.new_leaf(leaf_style(None, Some(m.footer_h)))?;
    let info_col = tree.new_with_children(
        Style {
            size: Size {
                width: length(m.info_w),
                height: auto(),
            },
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::STRETCH,
            gap: Size {
                width: zero(),
                height: zero(),
            },
            ..Default::default()
        },
        &[info, footer],
    )?;

    let body = tree.new_with_children(
        Style {
            size: Size {
                width: auto(),
                height: auto(),
            },
            flex_grow: 1.0,
            flex_basis: zero(),
            min_size: Size {
                width: zero(),
                height: zero(),
            },
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::STRETCH,
            margin: taffy::Rect {
                left: zero(),
                right: length(m.edge),
                top: zero(),
                bottom: length(m.edge),
            },
            gap: Size {
                width: length(m.col_gap),
                height: zero(),
            },
            ..Default::default()
        },
        &[tabbar, middle, info_col],
    )?;

    let root = tree.new_with_children(
        Style {
            size: Size {
                width: length(width),
                height: length(height),
            },
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::STRETCH,
            ..Default::default()
        },
        &[titlebar, body],
    )?;

    tree.compute_layout(root, Size::MAX_CONTENT)?;
    let node_count = tree.total_node_count();
    let card_rect = taffy_abs_rect(&tree, card)?;
    let slots = TaffySlots {
        titlebar: taffy_abs_rect(&tree, titlebar)?,
        body: taffy_abs_rect(&tree, body)?,
        tabbar: taffy_abs_rect(&tree, tabbar)?,
        tabs: [
            taffy_abs_rect(&tree, tab_children[0])?,
            taffy_abs_rect(&tree, tab_children[1])?,
            taffy_abs_rect(&tree, tab_children[2])?,
            taffy_abs_rect(&tree, tab_children[3])?,
        ],
        middle: taffy_abs_rect(&tree, middle)?,
        search_row: taffy_abs_rect(&tree, search_row)?,
        search: taffy_abs_rect(&tree, search)?,
        star: taffy_abs_rect(&tree, star)?,
        card: card_rect,
        card_inner: card_rect.shrink(m.card_pad),
        info_col: taffy_abs_rect(&tree, info_col)?,
        info: taffy_abs_rect(&tree, info)?,
        footer: taffy_abs_rect(&tree, footer)?,
    };
    Ok((slots, node_count))
}
