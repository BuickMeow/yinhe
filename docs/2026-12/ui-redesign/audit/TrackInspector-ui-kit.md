# Track Inspector UI Kit 样板（阶段 5）

状态：**执行者完成样板与生产接线初版，待视觉复核**。生产 `right_panel.rs` 的 Track 选项卡已接入 UI Kit 面板体，绑定 Document 名称/路由/颜色；conductor 与无选择回退旧路径。

## 实现

- 新模块 `crates/yinhe-egui/src/ui_kit/inspector_page.rs`：
  - 340×620 面板：42 高页签栏（音轨属性/通道属性/事件/图层/历史记录）、16 内边距、track head 34 高、18 组间距；
  - 三个语义分组（基本 / 路由 / 外观），section kicker 16 高 + 7 距 + 卡片（surface、圆角 12）；
  - 行高 48、标签 74 宽（复用 `components::inspector_row`）；
  - 控件复用 UI Kit：`text_field` 绑定名称、`combo_box` 绑定输出路由、`color_swatch` + HEX `Micro` + `Small` ghost 重置按钮；
  - 交互已迁移到 view model：名称输入、路由下拉、色块点击切换、重置恢复默认色、页签点击；`changed` 回报给调用方；保留了字段/交互语义并等待阶段 6 映射到 Document 业务动作（如 link_track_to_ap / own_lc、undo）。
- 与设计稿核对：
  - `docs/2026-12/ui-redesign/redesign/track-panel.html` 是 340×620 的 `track-panel` 设计；
  - 实装标题、副标题、分组、卡片与行控件位置与 CSS 视觉一致；reset 按钮文字/无图标、下拉箭头样式与设计稿略异（复用共享控件）。

## 验证

```sh
cargo test -p yinhe-egui --bin yinhe-egui ui_kit::inspector_page -- --nocapture
cargo test -p yinhe-egui --bin yinhe-egui \
  ui_kit::inspector_page::tests::render_track_inspector_showcase -- --ignored --exact --nocapture
```

- `inspector_controls_update_model`：**passed**（真实 TextEdit 输入追加名称；颜色样本点击切换颜色）；
- `render_track_inspector_showcase --ignored`：**passed**，生成 2 张截图（dark/light）；
- 截图：`target/ui-kit-gallery/egui-track-inspector-{dark,light}.png`；
- 对照页：`target/ui-kit-gallery/track-inspector-review.html`；
- clippy 本模块无新增 warning。

## 边界

- 样板使用独立 `TrackInspectorModel`（title/subtitle/name/route/color），还没有读取/写入 `yinhe_editor_core::Document`，也未替换生产 `show_track_info`；阶段 6 迁移时把 model 的 `changed` 映射到现有 track actions/undo/routing 业务。
- 路由下拉、颜色详细取色器（现有 `color_picker`）、页签切换后的其他面板内容、键盘导航与读屏在样板阶段只覆盖基础点击/输入。
- 设计稿右侧页签被窗口裁切的效果未做渐隐遮罩；修改颜色点击目前为两色切换演示，不是完整色盘。
