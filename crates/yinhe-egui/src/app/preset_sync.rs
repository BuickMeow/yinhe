//! 同步各通道的可枚举音源预设目录（后台线程扫描，不在绘制回调读文件）。

use eframe::egui;

use crate::app::App;

impl App {
    /// 每帧根据当前文档/设置的音源配置刷新预设目录快照并发布给 UI。
    ///
    /// 配置签名不变时不重扫；切换音源/工程覆盖后后台重新枚举，期间显示
    /// loading 占位，不改写工程里的任何音色编号。
    pub(crate) fn sync_preset_catalogs(&mut self, ctx: &egui::Context) {
        let configs = if let Some(idx) = self.docs.workspace().active_doc {
            let Some(doc) = self.docs.workspace().documents.get(idx) else {
                return;
            };
            self.resolve_sf_config(doc)
        } else {
            Vec::new()
        };
        let map = self.audio.preset_catalogs.update_and_map(&configs);
        crate::soundfont_presets::publish_catalogs(ctx, map);
    }
}
