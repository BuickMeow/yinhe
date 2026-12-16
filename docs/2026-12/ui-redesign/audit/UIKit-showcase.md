# Yinhe UI Kit 基础与真实 egui 展示厅（阶段 0–2）

状态：**执行者完成，待用户视觉确认**。本阶段只建立新组件层与展示厅，不改生产页面；阶段 3 以后再做页面迁移。

## 阶段 0：并行改动快照

- 位置：`target/parallel-session-snapshot/2026-12-16-pre-uikit/`
  - `tracked.diff`：`git diff HEAD --binary`（含所有并行会话的已跟踪改动）
  - `untracked.tar.gz`：未跟踪文件归档
  - `status.txt`、`base-head.txt`、`sha256.txt`
- 未删除、回滚、暂存或提交任何并行会话改动。

## 阶段 1：CSS 设计变量映射到 Rust

- 新模块：`crates/yinhe-egui/src/ui_kit/`
  - `tokens.rs`：`Palette::dark()/light()` 与 `redesign.css` 的颜色一一对应（bg / surface / border / text / accent / danger / warning 等）；`Tokens` 统一字体缩放。
  - `typography.rs`：`TypeStyle` 覆盖 H1、H2、DialogTitle、InspectorTitle、TypeBar、Body、Label、Caption、Micro、SectionKicker、Button、SmallButton、NavItem；字号/行高/字重按 CSS。
- 字重：`fonts.rs` 在不改变旧 `Proportional`（Medium）的前提下新增 name family `ui-regular`(400)、`ui-medium`(500)、`ui-semibold`(600)；CJK 同样按对应字重注入，解决“全界面偏粗/层级不清”的根源。
- 布局容器：`ui_kit/layout.rs` 提供 `Column::new().gap(8).padding(...)`、`Row::new().height(36).align_center().gap(8)`、`Grid::new().columns([Fixed, Fraction]).column_gap().row_gap()`；每个容器显式拥有 gap/padding，不继承外层 `item_spacing`。

## 阶段 2：真实 egui 展示厅

### 控件与组件

- `controls.rs`：Button（Primary/Secondary/Ghost/Danger、Small、禁用）、IconButton、TextField、SearchField、ComboBox、Slider、SegmentedControl、NumberField、Checkbox（含混合态）/Switch；一律复用 egui 焦点/键盘/读屏语义（`Sense::click`、Role::Button/CheckBox/ComboBox/Slider、鼠标悬停、禁用态）。
- `components.rs`：card、settings_row、inspector_row、list_card/list_row、nav_item、dialog_titlebar、dialog_footer、color_swatch。
- 所有尺寸先取 CSS 逻辑像素，再由 `Tokens.factor` 跟随现有字体缩放。
- 字体颜色/主次由 `ColorRole` 统一，禁用统一衰减一次。

### 展示厅

- CSS 展示页（8 个）：`docs/2026-12/ui-redesign/redesign/kit/{typography,buttons,inputs,selection,lists,forms,navigation,dialog}.html`，共用 `kit.css` + `redesign.css`，支持 `?theme=dark|light`。
- 真实 egui 渲染：`crates/yinhe-egui/src/ui_kit/showcase.rs` 的 `render_ui_kit_showcase` 逐 story、深浅主题用 egui_kittest + wgpu 渲染 PNG。
- 对照页：`target/ui-kit-gallery/index.html`（深/浅切换，CSS 设计稿左、真实 egui 右）。
- 8 个 story 与尺寸：Typography 760×560、Buttons 760×380、Inputs 760×440、Selection 760×380、Lists 760×440、Forms 760×460、Navigation 760×480、Dialog 760×460。

### 已修正的展示厅问题

- Typography 元信息列宽 178 + 紧凑格式，消除 DSL 文本与示例重叠。
- Inputs 聚焦态请求焦点显示 3px 柔色外环 + 1px 强调色内边；搜索框 placeholder 与禁用态对齐 CSS。
- Selection 展示页移除 CSS 有而 egui 无的独立 radio 行，复选框/混合态/开关/分段一致。
- Navigation 补 42 高页签条（音轨/通道/事件/图层/历史）、侧栏 188 宽；说明文字改为绝对定位，不再叠在侧栏上；右侧 Inspector 卡改为名称/颜色两行以对齐设计页。
- Buttons 展示页状态行改为与 egui 同款静态按钮（交互态由控件代码与测试承担），避免文本与颜色不对应。

## 复现与验证

```sh
# 渲染 egui 展示厅
cargo test -p yinhe-egui --bin yinhe-egui \
  ui_kit::showcase::render_ui_kit_showcase -- --ignored --exact --nocapture
# 渲染 CSS 设计页并生成对照 index.html
python3 docs/2026-12/ui-redesign/tools/render_ui_kit.py
# 令牌与控件交互测试
cargo test -p yinhe-egui --bin yinhe-egui ui_kit::tests -- --nocapture
```

实测结果：

- `render_ui_kit_showcase`：1 passed；输出 16 张 egui 截图。
- `render_ui_kit.py`：rendered 8 design pages；`target/ui-kit-gallery/index.html` 含 8 组配对、32 张 PNG 均存在。
- `ui_kit::tests`：2 passed（CSS 令牌一致；Button/Checkbox/Switch/Segmented 鼠标交互语义）。
- 字体旧测试 7 passed（加入命名字体家族后不回归）。
- clippy 本模块无新增 warning；旧项目 warning 仍在（见提交/会话报告）。
- 未做：与阶段 4 的 Taffy 外观页、阶段 5 Track、阶段 6/7 迁移；展示厅目前是测试渲染入口，未挂到运行期菜单。

## 下一步

等待用户通过 `target/ui-kit-gallery/index.html` 反馈字体/颜色/控件外观；确认后进入阶段 3：用本 UI Kit 重做 PluginPicker 并验收，再尝试阶段 4 设置页。
