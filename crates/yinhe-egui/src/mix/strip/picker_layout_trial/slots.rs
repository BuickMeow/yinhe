//! 独立槽位参考计算：用纯函数解析 PluginPicker 外层与内部容器的几何槽位，
//! 作为试验中与现有 Strip/egui 流式布局对照的基准，不引入任何布局库。

use super::Metrics;
use egui::Rect;

#[derive(Clone)]
pub(super) struct ReferenceSlots {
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

pub(super) fn reference_slots(width: f32, height: f32, m: &Metrics) -> (ReferenceSlots, usize) {
    let width = width.max(0.0);
    let height = height.max(0.0);
    let titlebar_h = m.titlebar_h.min(height);
    let body_w = (width - m.edge).max(0.0);
    let body_h = (height - titlebar_h - m.edge).max(0.0);

    let titlebar = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(width, titlebar_h));
    let body = Rect::from_min_size(egui::pos2(0.0, titlebar_h), egui::vec2(body_w, body_h));

    // body 横排三列：固定 tabbar 宽、弹性 middle、固定 info_col 宽，列间距 col_gap。
    let col_gap = m.col_gap.max(0.0);
    let tabbar_w = m.tabbar_w.min(body_w);
    let info_w = m.info_w.min((body_w - tabbar_w - col_gap * 2.0).max(0.0));
    let middle_x = tabbar_w + col_gap;
    let middle_w = (body_w - tabbar_w - info_w - col_gap * 2.0).max(0.0);
    let tabbar = Rect::from_min_size(egui::pos2(0.0, titlebar_h), egui::vec2(tabbar_w, body_h));
    let middle = Rect::from_min_size(
        egui::pos2(middle_x, titlebar_h),
        egui::vec2(middle_w, body_h),
    );
    let info_x = middle_x + middle_w + col_gap;
    let info_col = Rect::from_min_size(egui::pos2(info_x, titlebar_h), egui::vec2(info_w, body_h));

    // tabbar 纵排四个按钮：顶部内边距 tab_pad_top，按钮固定 tab_btn 见方，按钮间距 tab_gap，水平居中。
    let tab_x = (tabbar_w - m.tab_btn) * 0.5;
    let tabs_top = titlebar_h + m.tab_pad_top;
    let tabs = std::array::from_fn(|i| {
        let y = tabs_top + i as f32 * (m.tab_btn + m.tab_gap);
        Rect::from_min_size(egui::pos2(tab_x, y), egui::vec2(m.tab_btn, m.tab_btn))
    });

    // middle 纵排：顶部搜索行（搜索框吃剩余宽度 + 右侧星标按钮），下方卡片吃剩余高度。
    let search_row = Rect::from_min_size(
        egui::pos2(middle.min.x, titlebar_h),
        egui::vec2(middle_w, m.search_h),
    );
    let star = Rect::from_min_size(
        egui::pos2(search_row.max.x - m.star_w, search_row.min.y),
        egui::vec2(m.star_w, m.search_h),
    );
    let search_w = (star.min.x - m.search_gap - search_row.min.x).max(0.0);
    let search = Rect::from_min_size(
        egui::pos2(search_row.min.x, search_row.min.y),
        egui::vec2(search_w, m.search_h),
    );

    let card_y = search_row.max.y + m.list_gap;
    let card = Rect::from_min_size(
        egui::pos2(middle.min.x, card_y),
        egui::vec2(middle_w, (titlebar_h + body_h - card_y).max(0.0)),
    );
    let card_inner = card.shrink(m.card_pad);

    // info_col 纵排：上方 info 吃剩余高度，底部 footer 固定 footer_h。
    let footer_h = m.footer_h.min(body_h);
    let footer = Rect::from_min_size(
        egui::pos2(info_col.min.x, info_col.max.y - footer_h),
        egui::vec2(info_w, footer_h),
    );
    let info = Rect::from_min_size(
        info_col.min,
        egui::vec2(info_w, (body_h - footer_h).max(0.0)),
    );

    let slots = ReferenceSlots {
        titlebar,
        body,
        tabbar,
        tabs,
        middle,
        search_row,
        search,
        star,
        card,
        card_inner,
        info_col,
        info,
        footer,
    };
    // 与原对照树等价的 16 个几何节点：window + titlebar + body + tabbar + 4 tab + middle
    // + search_row + search + star + card + info_col + info + footer。
    (slots, 16)
}
