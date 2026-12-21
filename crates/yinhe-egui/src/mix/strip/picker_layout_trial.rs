//! PluginPicker 完整布局对照实验（独立槽位参考计算与现有 Strip/egui 流式布局）。
//!
//! 仅测试模块：不接入生产窗口，不改变 `picker.rs` 的任何默认行为。
//! 两份原型共用同一套控件绘制、过滤/排序、可见项虚拟化与交互状态机，
//! 唯一差异是三列容器、内部搜索行与右栏脚手架的几何分配方式。

use eframe::egui;
use egui::Rect;
use rust_i18n::t;

mod paint;
mod slots;
mod tests;
use super::PickerTab;
use crate::mix::plugin_instance::PluginEntry;

const BUILTIN_ID: &str = "__builtin__";

fn scaled(ctx: &egui::Context, base: f32) -> f32 {
    crate::scaling::scaled_font(ctx, base)
}

/// 从当前 context 取出的布局度量，全部对齐生产 PluginPicker 现有取值。
#[derive(Clone, Copy, Debug)]
struct Metrics {
    titlebar_h: f32,
    edge: f32,
    tabbar_w: f32,
    tab_btn: f32,
    tab_pad_top: f32,
    tab_gap: f32,
    col_gap: f32,
    star_w: f32,
    search_gap: f32,
    search_h: f32,
    list_gap: f32,
    info_w: f32,
    card_pad: f32,
    row_h: f32,
    row_gap: f32,
    vendor_h: f32,
    footer_h: f32,
    info_title_gap: f32,
    row_pad: f32,
    row_fmt_gap: f32,
}

impl Metrics {
    fn new(ctx: &egui::Context) -> Self {
        Self {
            titlebar_h: crate::theme::TITLE_BAR_H,
            edge: 12.0,
            tabbar_w: scaled(ctx, 50.0),
            tab_btn: scaled(ctx, 32.0),
            tab_pad_top: scaled(ctx, 8.0),
            tab_gap: scaled(ctx, 6.0),
            col_gap: scaled(ctx, 12.0),
            star_w: scaled(ctx, 26.0),
            search_gap: scaled(ctx, 6.0),
            search_h: crate::widgets::control::h(ctx),
            list_gap: scaled(ctx, 8.0),
            info_w: scaled(ctx, 196.0),
            card_pad: scaled(ctx, 6.0).round(),
            row_h: scaled(ctx, 36.0),
            row_gap: scaled(ctx, 2.0),
            vendor_h: 24.0,
            footer_h: crate::chrome::dialog_buttons::btn_zone_h(ctx),
            info_title_gap: scaled(ctx, 6.0),
            row_pad: scaled(ctx, 10.0),
            row_fmt_gap: scaled(ctx, 8.0),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Engine {
    Strip,
    Reference,
}

#[derive(Clone, Debug)]
struct Geometry {
    window: Rect,
    titlebar: Rect,
    body: Rect,
    tabbar: Rect,
    tabs: Vec<Rect>,
    middle: Rect,
    search_row: Rect,
    search: Rect,
    star: Rect,
    card: Rect,
    card_inner: Rect,
    list_viewport: Rect,
    visible_items: Vec<(String, Rect, bool)>,
    info_col: Rect,
    info: Rect,
    info_title: Option<Rect>,
    info_meta: Option<Rect>,
    info_vendor: Option<Rect>,
    info_path: Option<Rect>,
    footer: Rect,
    cancel: Option<Rect>,
    ok: Option<Rect>,
}

impl Default for Geometry {
    fn default() -> Self {
        let z = Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::ZERO);
        Self {
            window: z,
            titlebar: z,
            body: z,
            tabbar: z,
            tabs: Vec::new(),
            middle: z,
            search_row: z,
            search: z,
            star: z,
            card: z,
            card_inner: z,
            list_viewport: z,
            visible_items: Vec::new(),
            info_col: z,
            info: z,
            info_title: None,
            info_meta: None,
            info_vendor: None,
            info_path: None,
            footer: z,
            cancel: None,
            ok: None,
        }
    }
}

struct PickerItem {
    id: String,
    label: String,
    format: yinhe_mixer::PluginFormat,
    enabled: bool,
    selected: bool,
    header: bool,
    height: f32,
    hover: Option<String>,
}

fn plugin(
    id: &str,
    name: &str,
    vendor: &str,
    format: yinhe_mixer::PluginFormat,
    is_instrument: bool,
    is_effect: bool,
) -> PluginEntry {
    let ext = match format {
        yinhe_mixer::PluginFormat::Clap => "clap",
        yinhe_mixer::PluginFormat::Vst3 => "vst3",
        yinhe_mixer::PluginFormat::Builtin => "builtin",
    };
    PluginEntry {
        format,
        path: std::path::PathBuf::from(format!(
            "/Library/Audio/Plug-Ins/{}/{}/{} — {}.{}",
            ext.to_uppercase(),
            vendor,
            vendor,
            name,
            ext
        )),
        id: id.to_owned(),
        name: name.to_owned(),
        vendor: vendor.to_owned(),
        is_instrument,
        is_effect,
        error: None,
    }
}

fn typical_plugins() -> Vec<PluginEntry> {
    use yinhe_mixer::PluginFormat::{Clap, Vst3};
    vec![
        plugin("surge", "Surge XT", "Surge Synth Team", Clap, true, false),
        plugin("vital", "Vital", "Vital Audio", Vst3, true, false),
        plugin("dexed", "Dexed", "Digital Suburban", Vst3, true, false),
        plugin(
            "valhalla",
            "Valhalla Supermassive",
            "Valhalla DSP",
            Vst3,
            false,
            true,
        ),
        plugin("proq", "FabFilter Pro-Q 4", "FabFilter", Vst3, false, true),
        plugin(
            "fav_instrument",
            "Favorite Instrument 这是一条非常长的插件名称用于检查列表截断与详情宽度",
            "Long Vendor Name Studio 这是一个很长的厂商名称用于验证信息区换行",
            Vst3,
            true,
            false,
        ),
    ]
}

fn long_list_plugins() -> Vec<PluginEntry> {
    use yinhe_mixer::PluginFormat::Vst3;
    let mut list = Vec::new();
    for i in 0..400 {
        list.push(plugin(
            &format!("p{i}"),
            &format!("Plugin {i:03} — Long Plugin Name For Virtualization Check"),
            &format!("Vendor {:02}", i % 17),
            Vst3,
            i % 2 == 0,
            true,
        ));
    }
    list
}

#[derive(Clone)]
struct TrialState {
    engine: Engine,
    plugins: Vec<PluginEntry>,
    favorites: Vec<String>,
    tab: PickerTab,
    filter: String,
    fav_only: bool,
    selected: Option<String>,
    picked: Option<String>,
    closed: bool,
    favorite_toggled: bool,
    created_items: usize,
    slot_nodes: usize,
    geometry: Geometry,
    metrics: Metrics,
}

impl TrialState {
    fn new(engine: Engine, plugins: Vec<PluginEntry>, ctx: &egui::Context) -> Self {
        Self {
            engine,
            plugins,
            favorites: vec!["vital".into(), "fav_instrument".into()],
            tab: PickerTab::Instrument,
            filter: String::new(),
            fav_only: false,
            selected: Some("vital".into()),
            picked: None,
            closed: false,
            favorite_toggled: false,
            created_items: 0,
            slot_nodes: 0,
            geometry: Geometry::default(),
            metrics: Metrics::new(ctx),
        }
    }

    fn build_items(&self) -> Vec<PickerItem> {
        let metrics = self.metrics;
        let query = self.filter.to_lowercase();
        let tab = self.tab;
        let builtin_label = t!("dock.builtin_synth").to_string();
        let builtin_matches = query.is_empty()
            || builtin_label.to_lowercase().contains(&query)
            || "builtin".contains(&query)
            || "built-in".contains(&query)
            || "built in".contains(&query)
            || "synth".contains(&query);
        let mut items = Vec::new();
        if matches!(tab, PickerTab::All | PickerTab::Instrument)
            && !self.fav_only
            && builtin_matches
        {
            items.push(PickerItem {
                id: BUILTIN_ID.into(),
                label: builtin_label,
                format: yinhe_mixer::PluginFormat::Builtin,
                enabled: true,
                selected: self.selected.as_deref() == Some(BUILTIN_ID),
                header: false,
                height: metrics.row_h,
                hover: Some(t!("hint.mix.picker_builtin").to_string()),
            });
        }
        let mut list: Vec<&PluginEntry> = self
            .plugins
            .iter()
            .filter(|p| match tab {
                PickerTab::All | PickerTab::Extension => true,
                PickerTab::Instrument => p.is_instrument,
                PickerTab::Effect => p.is_effect,
            })
            .filter(|p| !self.fav_only || self.favorites.iter().any(|f| f == &p.id))
            .filter(|p| query.is_empty() || p.name.to_lowercase().contains(&query))
            .collect();
        list.sort_by(|a, b| a.vendor.cmp(&b.vendor).then_with(|| a.name.cmp(&b.name)));
        let mut last_vendor: Option<&str> = None;
        for p in list {
            if !p.vendor.is_empty() && last_vendor != Some(p.vendor.as_str()) {
                items.push(PickerItem {
                    id: String::new(),
                    label: p.vendor.clone(),
                    format: yinhe_mixer::PluginFormat::Builtin,
                    enabled: false,
                    selected: false,
                    header: true,
                    height: metrics.vendor_h,
                    hover: None,
                });
                last_vendor = Some(p.vendor.as_str());
            }
            let enabled = p.error.is_none();
            items.push(PickerItem {
                id: p.id.clone(),
                label: p.display_name(),
                format: p.format,
                enabled,
                selected: self.selected.as_deref() == Some(p.id.as_str()),
                header: false,
                height: metrics.row_h,
                hover: p
                    .error
                    .clone()
                    .or_else(|| (!enabled).then(|| t!("mix.picker_not_applicable").to_string())),
            });
        }
        items
    }
}

fn list_tops(items: &[PickerItem], metrics: &Metrics) -> (Vec<f32>, f32) {
    let mut tops = Vec::with_capacity(items.len());
    let mut y = 0.0;
    for item in items {
        tops.push(y);
        y += item.height + metrics.row_gap;
    }
    let total = if let Some(last) = items.last() {
        let top = tops[tops.len() - 1];
        top + last.height
    } else {
        0.0
    };
    (tops, total)
}
