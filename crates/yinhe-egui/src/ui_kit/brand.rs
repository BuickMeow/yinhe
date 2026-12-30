//! 品牌资产：欢迎/关于/启动页共用徽标。

use eframe::egui;

/// 「銀」徽标 SVG（欢迎页水印 / 关于窗口 / 启动页三处共用，避免重复 include）。
pub(crate) const YINHE_LOGO_SVG: &[u8] = include_bytes!("../../../../assets/YINHE.svg");

/// 「銀」徽标图片（URI 带 `.svg` 以命中 SVG 加载器；颜色/透明度由调用方 `tint`）。
pub(crate) fn logo_image() -> egui::Image<'static> {
    egui::Image::from_bytes("bytes://yinhe-logo.svg", YINHE_LOGO_SVG)
}
