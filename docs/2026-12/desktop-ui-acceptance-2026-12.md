# 桌面 UI 验收记录（2026-12，WP4 全量回归）

本记录按 `desktop-ui-acceptance.md` 的「一页怎样通过」和「每页提交记录」格式交付，执行者为 DeepSeek 会话，**尚未经过独立复核**。执行者自查结论只记「待复核 / 未测」，不计入通过数。

## 1. 记录元数据

- 恢复方案基线：`bb20cef8`（`docs/2026-12/desktop-ui-recovery.md` 与 goal 计划）；更早的审查基线 `7d071f27`。
- 实装提交（WP0–WP4，均为 `bb20cef8` 之后）：
  - `f4bff88d` 右栏多栏按栏隔离控件与滚动状态
  - `a0862158` 音轨属性恢复原编辑入口与真实取色改名撤销
  - `e97dd127` 新增父到子槽位布局原语 SlotRow（WP0）
  - `4d5759b0` 外观设置合并为单一路径并修复滚动与 DPI 滑块（WP1）
  - `9e55fd8c` 恢复原控件交互：Popup 单层、数字框可输入、开关动画（WP2）
  - `7febc433`、`b939292c`、`020ca004`、`0b8132f7`、`d8a5c77b` WP3 紧凑密度与几何细节
  - `08c5c232` 覆盖全部设置分类矮窗滚动到底；`8e8fb388` 图册支持右栏三分栏验收模式
  - `81751025`、`53886f8c`、`c13b33f6`、`18bbd789`、`0c2fcc9c` WP4 图册/探针矩阵中复现并修复的缺陷
- 实装 HEAD（本轮图册与测试所用提交）：`0c2fcc9c`（完整哈希 `0c2fcc9c2550404f145c5818ac1c1efc3ae91b0b`）。
- 数据：图册自建临时工程（4 个音符、编辑历史、选中音轨 1）；筛选端点状态 `gate_hi=100000`、四行启用；设置页由 `App` 默认设置进入；弹窗走已有演示请求与显示回调。无真实工程文件参与本轮图册。
- 环境：macOS 27.2.1（Build 26B131），arm64，Apple M5（10 核 GPU，Metal 4），内建 Liquid Retina 2560×1664；egui 0.38，离屏 wgpu 图册。
- 字体：仓库内 `assets/MiSans-Medium.otf`（中文）、`assets/Pretendard-Medium.otf`（英文）、Material Icons（`egui_material_icons`）；图册启用 `allow_missing_glyphs`，无缺字模式差异不参与验收。
- 缩放：100% / 125% / 150%（`YINHE_GALLERY_UI_SCALE`）；语言：`zh-CN` / `en-US`；右栏：单栏 / 三分栏（`YINHE_GALLERY_PANELS=three`）。
- 图册产物根目录：`/Users/jieneng/Documents/GitHub/yinhe/target/ui-gallery-matrix-v2/<locale>-<scale>-<layout>/`，每组含 88 张 PNG 与 `index.html`，日志 `<tag>.log` 同目录；共 12 组、1056 张。早期探测产物：`target/ui-gallery-scalecheck/zh-125/`。
- 设计参考（**非同状态基准**）：`docs/2026-12/ui-redesign/redesign/screens/` 为上一轮 Calm Studio 重设计稿（42 页 × 深/浅 84 张，控件 32/28）。恢复文档 D5 已改为右栏 20/24/8、普通弹窗 24/28、设置 24/32、标题栏 32，因此该设计稿只能作结构与风格参考，不能作为像素级同状态对照，本轮未产出叠图。`Dialog-NewTrack`、`Settings-0`、`Panel-Track` 在重设计稿中为 hero 命名（`Dark-hero-new-track.png`、`Dark-hero-settings.png`、`Dark-hero-track-panel.png`）。

## 2. 验收矩阵运行结果

命令：`cargo test -p yinhe-egui --bin yinhe-egui --no-run` 预编译后，用 `timeout 130` 逐组运行 `app::gallery::desktop_gallery -- --ignored --exact --nocapture`，环境变量见 §3。所有组均显示 `test result: ok. 1 passed; 0 failed` 且图片数为 88，无 widget/ScrollArea 重复 ID 诊断失败。

| 组 tag | 结果 | 用时 | 图片数 | 弹窗样例像素尺寸（Filter） | 产物目录 |
| --- | --- | ---: | ---: | --- | --- |
| zh-CN-1.0-single | ok | 52.34s | 88 | 480×366 | `target/ui-gallery-matrix-v2/zh-CN-1.0-single/` |
| zh-CN-1.0-three | ok | 40.07s | 88 | 480×366 | `target/ui-gallery-matrix-v2/zh-CN-1.0-three/` |
| zh-CN-1.25-single | ok | 41.61s | 88 | 600×455 | `target/ui-gallery-matrix-v2/zh-CN-1.25-single/` |
| zh-CN-1.25-three | ok | 33.97s | 88 | 600×455 | `target/ui-gallery-matrix-v2/zh-CN-1.25-three/` |
| zh-CN-1.5-single | ok | 33.63s | 88 | 720×548 | `target/ui-gallery-matrix-v2/zh-CN-1.5-single/` |
| zh-CN-1.5-three | ok | 36.84s | 88 | 720×548 | `target/ui-gallery-matrix-v2/zh-CN-1.5-three/` |
| en-US-1.0-single | ok | 33.78s | 88 | 480×366 | `target/ui-gallery-matrix-v2/en-US-1.0-single/` |
| en-US-1.0-three | ok | 36.16s | 88 | 480×366 | `target/ui-gallery-matrix-v2/en-US-1.0-three/` |
| en-US-1.25-single | ok | 38.77s | 88 | 600×455 | `target/ui-gallery-matrix-v2/en-US-1.25-single/` |
| en-US-1.25-three | ok | 39.94s | 88 | 600×455 | `target/ui-gallery-matrix-v2/en-US-1.25-three/` |
| en-US-1.5-single | ok | 37.90s | 88 | 720×548 | `target/ui-gallery-matrix-v2/en-US-1.5-single/` |
| en-US-1.5-three | ok | 34.12s | 88 | 720×548 | `target/ui-gallery-matrix-v2/en-US-1.5-three/` |

说明：面板用例（`Panel-*`）始终按主窗口物理尺寸模拟高 DPI（图像 340×620），右栏逻辑空间随缩放收窄；弹窗与设置窗按内容逻辑点申请视口，高 DPI 下像素尺寸随缩放增大（Filter 480×366 → 600×455 → 720×548）。150% 三分栏下每块面板逻辑高度约 207，仅容标题与首行，需块内滚动，滚动隔离由 `identical_panel_kinds_keep_independent_scroll_state` 与轨道多栏测试覆盖。

## 3. 复现命令

```sh
# 预编译
cargo test -p yinhe-egui --bin yinhe-egui --no-run

# 单组图册（示例：中文 125% 单栏）
YINHE_GALLERY_LOCALE=zh-CN YINHE_GALLERY_UI_SCALE=1.25 \
  YINHE_GALLERY_OUT=/Users/jieneng/Documents/GitHub/yinhe/target/ui-gallery-matrix-v2/zh-CN-1.25-single \
  timeout 130 cargo test -p yinhe-egui --bin yinhe-egui app::gallery::desktop_gallery -- --ignored --exact --nocapture

# 三分栏：额外加 YINHE_GALLERY_PANELS=three；英文：YINHE_GALLERY_LOCALE=en-US；150%：YINHE_GALLERY_UI_SCALE=1.5
# 矩阵 12 组：/tmp/run_gallery_matrix_v3.sh（本地脚本，逐组写入 target/ui-gallery-matrix-v2/<tag>/ 与 <tag>.log）

# 门禁：探针测试与全量单测
cargo test -p yinhe-egui --bin yinhe-egui

# 定向交互回归
cargo test -p yinhe-egui --bin yinhe-egui right_panel::track_recovery_tests
cargo test -p yinhe-egui --bin yinhe-egui dialogs::settings::appearance::tests
cargo test -p yinhe-egui --bin yinhe-egui dialogs::settings::tests
cargo test -p yinhe-egui --bin yinhe-egui dialogs::filter::tests
cargo test -p yinhe-egui --bin yinhe-egui ui_kit::compat::tests
cargo test -p yinhe-egui --bin yinhe-egui ui_kit::controls::tests
cargo test -p yinhe-egui --bin yinhe-egui widgets::switch::tests

# 静态检查与打包
cargo clippy -p yinhe-egui --all-targets
cargo xtask app
```

本轮实测结果：`cargo test -p yinhe-egui --bin yinhe-egui` 为 594 passed、0 failed、7 ignored（含 `filter_layout_trial`、`plugin_picker_layout_trial`、`plugin_picker_interactions_trial`、`plugin_picker_layout_performance_probe` 均通过；ignored 为既有 GPU 截图/性能标定与已登记缺项）。`cargo clippy -p yinhe-egui --all-targets` 无 yinhe-egui 代码新增警告，仅既有 manifest 警告 `unused dependency embed-resource` 及下游 crate 既有警告。`cargo xtask app` 产出 `target/release/bundle/osx/Yinhe.app`。

## 4. 关键交互真实入口回归

| 能力 | 真实入口 | 回归测试（全部通过） | 结果 |
| --- | --- | --- | --- |
| Track 面板全部能力 | `right_panel::show` → `info_panel::show_track`（图册 `Case::Panel(Track)`） | `track_panel_routes_automation_anchor_to_anchor_editor`、`track_panel_ap_track_edits_port_and_channel`、`track_panel_rename_commits_single_undo_and_redo`、`track_panel_color_picker_edits_arbitrary_color_with_undo`、`track_panel_color_picker_cancel_leaves_document_untouched`、`track_panel_scrolls_at_small_height_to_last_row`、`three_track_columns_scroll_independently`、`track_panel_uses_d5_compact_density`、`identical_panel_kinds_keep_independent_scroll_state` | 8 passed（`right_panel::track_recovery_tests`）+ 1 passed（dock） |
| 外观设置全分类 | `dialogs::settings::show_viewport` → `ui_kit::settings_page::show_category_page` | `appearance_page_scrolls_at_small_height`、`appearance_page_reachable_from_search_and_nav_identically`、`settings_all_categories_scroll_to_end_at_small_height`、`reset_slot_fits_long_localized_labels`、`search_matches_original_names_of_all_languages`、`search_matches_pinyin_and_initials`、`search_is_case_insensitive`、`search_matches_heteronym_readings`、`settings_tabs_have_accessible_inputs`、`appearance_tab_has_accessible_inputs`、`category_groups_cover_all_categories` | 6 passed（appearance）+ 8 passed（settings） |
| DPI / 字号拖动 | `dialogs/settings/appearance.rs::scale_row` + `SlotRow` 三槽 | `dpi_slider_geometry_stable_across_value_digits`、`dpi_slider_commits_once_on_release`、`appearance_page_scrolls_at_small_height` | 6 passed |
| 主题三色同基线 | `dialogs/settings/theme.rs` 三列槽位 | `theme_color_swatches_share_center_and_baselines` | 1 passed |
| Popup 单层背景无边框 / 下拉文字 | `ui_kit::compat::combo_box` / `combo_item`、`widgets/combo.rs` | `combo_popup_has_single_background_and_no_extra_border`、`combo_text_not_clipped`、`popup_rows_have_no_half_clipped_row`、`selected_label_found`、`selected_label_missing_returns_none`、`selected_label_empty_options`、`default_width_is_200` | compat 3 passed + settings `combo_text_not_clipped` 1 passed + combo 单元测试通过 |
| 数字输入（含中文解析、游标、范围） | `ui_kit::controls::number_field_impl`、`ui_kit::compat::stepper`、`dialogs/filter.rs` 范围框 | `number_field_accepts_typed_text_including_chinese_period`、`integer_field_accepts_typed_text`、`numeric_field_keeps_row_cursor_after_itself`、`stepper_keeps_row_cursor_after_itself`、`filter_number_text_stays_inside_spin_button`、`filter_note_rows_fit_above_buttons`、`filter_window_height_tracks_visible_rows`、`filter_window_fits_note_section_and_next_heading`、`filter_bounds_use_checkbox_semantics`、`filter_layout_trial` | controls 5 passed + compat 1 passed + filter 8 passed + 布局探针 passed |
| 开关动画与状态 | `widgets/switch.rs::switch_impl`（经 `ui_kit::compat::switch` 绘制） | `switch_animates_on_user_click_and_skips_on_programmatic_change`、`non_interactive_value_change_skips_animation`、`space_toggles_exactly_once` | controls 1 passed + switch 2 passed |
| 搜索占位与输入同槽 | `ui_kit::controls::search_field` | `search_placeholder_centered_with_input_text`、`settings_tabs_have_accessible_inputs` | passed |

未验证的真实交互：用真实鼠标/键盘在 release `.app` 中逐项点击（本轮只做离屏 egui_kittest 真实控件事件与截图，未实机点击）。

## 5. 逐页验收记录

以下 44 个页面场景共享 §1 的基线/实装提交、数据、环境与复现命令（每行以「实装提交」`bb20cef8`→`0c2fcc9c` 表示；数据为图册临时工程；命令见 §3）。状态口径：**待复核**=执行者已自查并有测试/图册证据，等待独立复核；**未测**=缺少验收要求的对照物；**未验收**=五项中存在未测或尚未独立复核。每页对照文件为实装图册 `target/ui-gallery-matrix-v2/<tag>/<Theme>-<Case>.png`（深浅两套，`<tag>` 覆盖 §2 的 12 组）与设计参考 `docs/2026-12/ui-redesign/redesign/screens/<Theme>-<Case>.png`（3 个 hero 例外见 §1）。

### 5.1 弹窗（23 页）

| 页面 | 结构 | 几何 | 视觉 | 交互 | 适配 | 整页结论 | 页面特定证据与备注 | 失败项与下一步 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Dialog-About | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 关于内容完整，125%/150% 底部许可证行完整 | 视觉未测；补设计稿对照后复核 |
| Dialog-Memory | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 内存条目与数字对齐，英文 150% 未溢出 | 同上 |
| Dialog-ErrorModal | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 阻塞错误正文与按钮区不重叠；既有 error_modal 测试通过 | 同上 |
| Dialog-Unsaved | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 三按钮区底部留白正常（标题栏偏移已随 18bbd789 修正） | 同上 |
| Dialog-NewTrack | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 英文长标签按省略号截断（Default Instru...、Channel Assi...），不压控件；卡片选中态清晰 | 省略号截断是否接受待复核；视觉未测 |
| Dialog-AutomationPicker | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 列表空态/搜索框居中，底部按钮完整 | 同上 |
| Dialog-TapTempo | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 节拍区与按钮在 150% 内完整 | 同上 |
| Dialog-Filter | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 范围框数值 100000 不压加减按钮；反选行与自动化标题在 100%/125%/150% 首屏可见（`filter_number_text_stays_inside_spin_button`、`filter_window_fits_note_section_and_next_heading`） | 同上 |
| Dialog-Scale | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 三按钮与预设行完整 | 同上 |
| Dialog-InsertBpm | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 数值框 + 单位行完整 | 同上 |
| Dialog-InsertTimeSig | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 150% 中文/英文：位置行、`− 4 + / 2 ⌄` 完整不重叠（`numeric_field_keeps_row_cursor_after_itself`） | 同上 |
| Dialog-InsertPc | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 150% 中文/英文：位置、Program、Demo 行完整（窗口 200 高） | 同上 |
| Dialog-AudioSwitch | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 设备行与按钮区完整 | 同上 |
| Dialog-AutosaveRecovery | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 恢复卡片完整、demo.yin 副行不压按钮（rows +1 修正） | 同上 |
| Dialog-ArchivePicker | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 列表与底栏完整，正文起点随标题栏 32 修正 | 同上 |
| Dialog-ArchivePassword | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 标题、说明、输入框与按钮完整 | 同上 |
| Dialog-ExportSettings | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 150% 英文下拉 `Follow Global (48000 Hz)` 不截断；底部按钮完整 | 同上 |
| Dialog-Midi7z | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 列表与按钮区完整 | 同上 |
| Dialog-ProjectSettings | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 多字段滚动区与底栏不重叠 | 同上 |
| Dialog-SynthConfig | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 参数行与底部按钮完整 | 同上 |
| Dialog-InstrumentParams | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 正文起点 +12 偏移已统一为标题栏 32，底栏不被裁 | 同上 |
| Dialog-PluginPicker | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 150% 英文标题栏、搜索、列表与正文完整；布局探针 `plugin_picker_layout_trial` 通过 | 同上 |
| Dialog-Batch | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 150% 中文：7 字段 + 变速组 + 翻转按钮 + 确定完整 | 同上 |

### 5.2 右栏面板（8 页）

| 页面 | 结构 | 几何 | 视觉 | 交互 | 适配 | 整页结论 | 页面特定证据与备注 | 失败项与下一步 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Panel-Track | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 真实 `right_panel::show` 渲染；20/24/8 密度断言 `track_panel_uses_d5_compact_density`；150% 三分栏需块内滚动 | 三分栏 150% 首屏仅见首行，滚动可达性待实机确认；视觉未测 |
| Panel-Channel | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 通道条、音量/声像数值与开关对齐；浅色深色一致 | 视觉未测 |
| Panel-Layers | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 列表行与滚动区正常 | 同上 |
| Panel-EventBrowser | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 事件表三列对齐，150% 三分栏表头与首行完整 | 同上 |
| Panel-History | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 历史行完整，中文/英文与 150% 无溢出 | 同上 |
| Panel-Summary | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 统计卡片数字对齐 | 同上 |
| Panel-Song | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 歌曲统计字段对齐 | 同上 |
| Panel-Selection | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 选框统计行完整 | 同上 |

### 5.3 设置与设置列表（13 页）

| 页面 | 结构 | 几何 | 视觉 | 交互 | 适配 | 整页结论 | 页面特定证据与备注 | 失败项与下一步 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Settings-0（主题） | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 三色卡同中心/同基线（`theme_color_swatches_share_center_and_baselines`）；预设卡片 150% 英文完整 | 同上 |
| Settings-1（外观） | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | DPI/字号滑道与百分比右对齐，Reset 按钮按语言实测宽度不越槽（`reset_slot_fits_long_localized_labels`、`dpi_slider_*`） | 同上 |
| Settings-2（语言） | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 语言行与下拉框完整 | 同上 |
| Settings-3（音频） | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 下拉/步进/开关 150% 不重叠 | 同上 |
| Settings-4（MIDI 导出） | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 开关、步进、下拉完整 | 同上 |
| Settings-5（编辑） | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 编辑项行距 32 一致 | 同上 |
| Settings-6（快捷键） | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 键帽与行文本对齐，无重复 ID | 同上 |
| Settings-7（保存） | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 保存项与路径行完整 | 同上 |
| Settings-8（音色库） | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 列表与按钮完整 | 同上 |
| Settings-9（文件） | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 文件路径行完整 | 同上 |
| Settings-10（恢复） | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 工厂重置卡片与按钮 150% 英文完整 | 同上 |
| Gallery（设置搜索） | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 搜索 `dialogs` 结果首屏与侧栏导航高亮一致 | 同上 |
| GalleryEnd（搜索列表底部） | 待复核 | 待复核 | 未测 | 待复核 | 待复核 | 未验收 | 滚动到底后末项「批处理」完整可见，行距 28 断言通过（基准组） | 同上 |

## 6. 计数

- 页面场景：44（23 弹窗 + 8 右栏 + 11 设置 + 2 设置列表）；每场景深/浅两套，每矩阵组 88 张图，共 12 组 1056 张。
- 整页结论：**通过 0；失败 0；未测 44（视觉项均缺同状态设计稿与叠图，按规则整页未验收）；待复核 44（结构/几何/交互/适配执行者已自查，等待独立复核；独立复核后可计入通过数）。**
- 检查项计数：结构待复核 44；几何待复核 44；视觉未测 44；交互待复核 44；适配待复核 44（其中三分栏 150% 滚动可达性另需实机确认）。
- 未执行的手工交互：release `.app` 实机点击 44 页、原生标题栏/红绿灯、多屏、真实 DPI、系统输入法、Android/iOS 均为未测。

## 7. 本轮发现并修复的失败项（均已单独提交并有回归测试）

1. 数字步进框把后一个控件压回框内（`81751025`）：`numeric_field_impl` 与 `compat::Stepper` 改用 `ui.new_child`；回归 `numeric_field_keeps_row_cursor_after_itself`、`stepper_keeps_row_cursor_after_itself`。修复前 Filter/拍号窗出现 `− 4 +` 与 `/` 重叠。
2. Filter 范围数字压住加减按钮（`53886f8c`）：范围区 272、标签 92、数字框 124；回归 `filter_number_text_stays_inside_spin_button`（修复前红：`数值区侵入加减按钮：spin=[[374 36]-[414 60]] field=[[356 36]-[432 60]]`）。
3. 外观 Reset 按钮超出槽位导致 `SlotCells` debug_assert 失败（`c13b33f6`）：`reset_slot_width` 按文案实测宽度；回归 `reset_slot_fits_long_localized_labels`。
4. 弹窗正文区仍按 38 高标题栏计算，底部内容被裁（`18bbd789`）：17 个文件正文起点统一为 `theme::TITLE_BAR_H`；Filter 窗口高度 +56，插入拍号/插入音色窗口 +10，自动保存恢复 rows +1；回归 `filter_window_fits_note_section_and_next_heading` 及既有过滤窗测试。
5. 图册 125%/150% 缩放把弹窗底部裁掉（`0c2fcc9c`）：立即视口渲染尺寸不再除以 `ui_scale`；回归 `scaled_viewport_keeps_requested_logical_size`。

## 8. 未测与未验证场景

- 同状态设计稿对照与叠图：未产出（现有设计稿为上一轮重设计，密度基准不同），故 44 页「视觉」全部记未测。
- 原生 macOS 标题栏/红绿灯位置、文字拖动区、关闭命中区：离屏图册不能替代实机截图，未测。
- 多屏定位、真实系统 DPI 变化、系统输入法、辅助功能：未测。
- release `.app` 实机逐页点击与滚动：未测（本轮为离屏 egui_kittest 真实控件事件与 594 项单测）。
- 三分栏 150% 下右栏末行完整可达：仅由自动化测试覆盖单栏小高度与三栏滚动隔离，图册三分栏 150% 首屏只显示首行，实机滚动未测。
- Android / iOS：未覆盖。

## 9. 后续变更复验（标题栏按平台分配、移除 Taffy）

- 变更提交：`c6855a67` 标题栏按平台分配控制区并统一居中；`f1918f3e` 移除 Taffy 依赖，槽位改纯函数。HEAD 已从 §1 的 `0c2fcc9c` 前进到 `f1918f3e`，§5 的 44 页待复核记录不因这两项提交自动变为已验收。
- 命令与结果：
  - `cargo test -p yinhe-egui --bin yinhe-egui`：`599 passed; 0 failed; 5 ignored`（22.97s）。
  - `cargo clippy -p yinhe-egui --all-targets`：仅既有 manifest 警告（`embed-resource` 未用等），`yinhe-egui` 代码无新增警告；`cargo fmt -p yinhe-egui -- --check` 通过。
  - 默认图册组 `zh-CN / 100% / 单栏`：`YINHE_GALLERY_OUT=target/ui-gallery-verify-c6855a67`，`test result: ok. 1 passed; 0 failed`（24.73s），88 张 PNG + `index.html`，无重复 ID 诊断。
  - `cargo xtask app`：成功产出 `target/release/bundle/osx/Yinhe.app`。
- 抽查：`Dark-Dialog-Filter.png`、`Dark-Settings-0.png` 标题居中；离屏环境按 macOS 视为左侧控制区，弹窗不绘右侧关闭按钮，标题避让左侧 80 逻辑点。其余 11 组矩阵未在本次重跑。
- 仍未测：原生 macOS 红绿灯位置与点击、真实标题栏拖动/双击、多屏、真实 DPI、系统输入法、release `.app` 实机点击、Android/iOS。

## 10. 后续变更复验（顶部栏/欢迎合并/标题栏菜单/图钉与设置/多语言补齐）

- 变更提交：`df5e30c8` 顶部栏模块中性命名；`9e769d69` 统一欢迎与文档入口；`93a2dfc0` 标题栏左侧常驻菜单条与快捷操作栏合并；`416d3a3a` 标题栏图钉与设置按钮并让子窗口继承置顶；`a65517e3` 设置页与繁简未翻译文案；`a44a4484` 快捷操作栏命名与提示文案清理。HEAD 已前进到 `a44a4484`，§5 的 44 页待复核记录不因这些提交自动变为已验收。
- 命令与结果：
  - `cargo fmt -p yinhe-egui -p yinhe-theme`、`cargo clippy -p yinhe-egui -p yinhe-theme --tests`：零警告。
  - `cargo test -p yinhe-egui`：`634 passed; 0 failed; 6 ignored`（27.27s）；`cargo test -p yinhe-theme` 通过（0 个单元测试/仅文档测试）。
  - 默认图册组 `zh-CN / 100% / 单栏`：`YINHE_GALLERY_OUT=... cargo test -p yinhe-egui --bin yinhe-egui app::gallery::desktop_gallery -- --ignored --exact --nocapture`，`test result: ok. 1 passed; 0 failed`（25.88s），88 张 PNG + `index.html`。其余 11 组矩阵未在本次重跑。
- 抽查/自动化覆盖：
  - 标题栏 kittest：`click_pin_button_emits_toggle_pin`、`pinned_state_uses_unpin_label_and_toggles`、`click_settings_button_emits_open_settings`、`drag_on_pin_does_not_start_window_drag`、`title_menu_buttons_are_compact_squares_and_openable`、`launcher_welcome_buttons_emit_actions`、`drag_blank_area_starts_window_drag`；几何测试覆盖 macOS 右侧 64、非 macOS 右侧 230、窄窗标题避让菜单条与右侧按钮。
  - `viewport_builder_inherits_window_pin_level` 覆盖子窗口继承应用级置顶层级。
  - i18n：15 个 locale 键集合一致、源码引用键存在、hint 键无孤立；`track_panel_uses_d5_compact_density` 改用 `t!` 读取分组标题，避免非英语言下失败。
  - 设置页补齐 24 个全语言英文键、渲染力度 11 键，以及 zh-CN/zh-TW/zh-HK 的面板/机架/冻结提示文案。
- 仍未测（按验收规则不自动计入通过）：
  - §5 的 44 页视觉与同状态设计稿对照结论不变（仍为待复核/未验收），本轮只重跑默认组图册确认无回归，未重跑 125%/150%/英文/窄窗矩阵。
  - release `.app` 实机：macOS 红绿灯与标题栏菜单点击、图钉置顶后子窗口在主窗之上的层级、全屏/切换桌面、拖动/双击最大化、多屏、真实 DPI、系统输入法未测。
  - Windows/Linux 五按钮顺序与命中、置顶层级、拖动/双击行为未测（当前环境仅 macOS）。
  - Android / iOS 未覆盖。

## 11. 后续变更复验（曲目会话/显式合并/MIDI 分卷）

- 变更提交：`a71d246a` 曲目会话管理窗口；`b203e3a8` 会话合并与 MIDI 分卷确认；`967822bc` 合成导出确认；`fd6ca7ec` 合成导出后台读取与合并；`1a537a87` 三个新弹窗加入演示图册。实装 HEAD：`1a537a87c749820db9d94dccb33caecd59f16605e`。§5 原有 44 页结论不因此自动变化。
- 新增演示弹窗（3 页）：`DemoDialog::SongSession`、`DemoDialog::MidiSplitConfirm`、`DemoDialog::ComposeExportConfirm`，位于「设置搜索 dialogs/演示列表底部」的 `Batch` 之前，既有末项滚动断言保持。
- 数据与环境：本机 macOS arm64 / Metal 离屏图册；`zh-CN`、100% 缩放、单栏。会话演示准备 4 个来源（2 个已加载、1 个当前活动、2 个可加载）；分卷演示准备 2 卷（内容轨 1–65,534 / 65,535）；合成确认演示准备 3 个来源。
- 命令与结果：
  - `YINHE_GALLERY_OUT=target/ui-gallery-partition-session cargo test -p yinhe-egui --bin yinhe-egui app::gallery::desktop_gallery -- --ignored --exact --nocapture`：`test result: ok. 1 passed; 0 failed`，26.54s，输出 94 张 PNG + `index.html`（产物已移至根 `target/ui-gallery-partition-session/`），无 widget / ScrollArea 重复 ID 诊断失败。
  - 新弹窗图片尺寸（深/浅两套一致）：`Dark/Light-Dialog-SongSession.png` 580×480；`Dark/Light-Dialog-MidiSplitConfirm.png` 580×400；`Dark/Light-Dialog-ComposeExportConfirm.png` 560×380。
  - `cargo test -p yinhe-egui --bin yinhe-egui`：665 passed、0 failed、7 ignored（27.04s）。
  - `cargo clippy -p yinhe-egui --all-targets`：无警告；`cargo test -p yinhe-egui --bin yinhe-egui dialogs::demo::tests::` 与 `dialogs::settings::search::tests::` 通过。
- 页面自查（均无同状态设计稿对照，按规则整页为未验收、待复核）：

| 页面 | 结构 | 几何 | 视觉 | 交互 | 适配 | 整页结论 | 备注 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Dialog-SongSession | 待复核 | 待复核 | 未测 | 未测 | 未测 | 未验收 | 深浅图抽查：名称输入、添加来源、4 来源状态行与底部四个操作按钮均在窗内，无裁切；未做真实点击/缩放手势与 125%/150%/窄窗 |
| Dialog-MidiSplitConfirm | 待复核 | 待复核 | 未测 | 未测 | 未测 | 未验收 | 两卷文件名/内容轨范围与底部取消/导出完整；Esc/取消/确认交互未实测 |
| Dialog-ComposeExportConfirm | 待复核 | 待复核 | 未测 | 未测 | 未测 | 未验收 | 三来源名称与路径、临时读取说明、底部取消/读取并导出完整；交互未实测 |

- 计数补充：演示弹窗由 23 增至 26 页，默认组每主题由 44 增至 47 场景（94 张 PNG）；新增 3 页均记未验收，不计入通过数。
- 仍未测：三页的生成图册仅覆盖默认组，125%/150%/英文/窄窗未重跑；真实鼠标/键盘点击、焦点循环、Esc/关闭按钮、release `.app` 实机未测；同状态设计稿与叠图未产出；Android/iOS 未覆盖。
- 后续变更：`ce385ed1` 增加离线会话整曲渲染；`715a30f9` 预检阻止离线路径不支持的插件/冻结；`f7223963` 将「合成音频」确认接入后台读取、预检与 WAV 渲染，并把 15 语言确认按钮改为「读取并导出」。2026-12-18 重跑默认图册：`YINHE_GALLERY_OUT="$PWD/target/ui-gallery-partition-session" cargo test -p yinhe-egui --bin yinhe-egui app::gallery::desktop_gallery -- --ignored --exact --nocapture` 为 `1 passed`、25.71s，输出 94 张 PNG + `index.html`；`Dark/Light-Dialog-ComposeExportConfirm.png` 仍为 560×380。页面结论仍为未验收：只有默认 `zh-CN`/100%/单栏图册，缺同状态对照与 125%/150%/英文/窄窗、实机点击与听感；新增 `app::song_session::tests::extracted_sources_roundtrip_and_render_combined_wav` 验证提取来源保存重开、预检通过和合成 WAV 非静音，不替代 UI 验收。
- MIDI 导入预检：`e75233f3` 增加轨目录扫描与选中轨转换；`8dda6fd0` 将「导入 MIDI」确认框改为先扫描原始轨目录（展示每轨 NoteOn 总数与力度>1 数量）、勾选后只转换选中轨并合并，15 语言补扫描阶段文案。验证：`cargo test -p yinhe-midi` 为 8 unit + 4 `preflight_scan` + 39 `roundtrip` 全过；`cargo test -p yinhe-egui --bin yinhe-egui` 666 passed / 7 ignored；`cargo clippy -p yinhe-midi -p yinhe-editor-core -p yinhe-egui -p yinhe-cli --all-targets` 无警告。该确认框不在演示图册中，整页记未验收：缺同状态对照，未实测真实点击、长列表虚拟化、大文件扫描进度与实机听感；Android/iOS 未覆盖。
- MIDI 文件打开预检：`4403ca43` 让 File->Open 与压缩包内 `.mid` 先扫描 `MidiTrackCatalog` 再按选中轨转换，归档保留句柄重新读取且加载错误显式回传；`de32caac` 接入选轨确认框、取消/失败收尾与 15 语言指挥事件文案。验证：`cargo test -p yinhe-editor-core file_loading` 2 passed（文件与压缩包回归），`cargo test -p yinhe-editor-core` 544 passed / 1 ignored，`cargo test -p yinhe-egui --bin yinhe-egui` 666 passed / 7 ignored，`cargo clippy -p yinhe-editor-core -p yinhe-egui --all-targets` 无警告。该确认框不在演示图册中，整页记未验收：缺同状态对照、125%/150%/英文/窄窗未测，归档加密/大文件扫描进度/实机点击与听感未实测；Android/iOS 未覆盖。
- MIDI 扫描取消与轨道分析：`85b17a7b` 增加可取消轨目录扫描（轨道边界/每 1024 事件检查，导入扫描框取消按钮与文件/归档扫描复用 toast 取消）；`43b14275` 增加当前分区单次遍历深度分析（gate/力度/起音密度/音域/控制事件与五类建议、取消/进度，只读）；`45e28c0a` 增加文件菜单与 macOS 菜单的「轨道分析…」命令、可取消后台任务、虚拟化结果窗口及类别人工更正（当时仅当前窗口状态；后续已持久化，见下条）。验证：`cargo test -p yinhe-midi` 8 unit + 5 `preflight_scan` + 39 `roundtrip` 全过；`cargo test -p yinhe-editor-core` 547 passed / 1 ignored；`cargo test -p yinhe-egui --bin yinhe-egui` 666 passed / 7 ignored；`cargo clippy -p yinhe-editor-core -p yinhe-egui -p yinhe-midi -p yinhe-cli --all-targets` 无警告。轨道分析窗口与导入扫描取消交互未进入演示图册，记未验收：缺同状态对照、125%/150%/英文/窄窗未测，实机点击、大文件取消响应与听感未实测；当时人工更正不持久化（后续见下条）；Android/iOS 未覆盖。
- 图册矩阵与新弹窗复验：`98c8c4e1` 修正 MIDI 选轨确认行槽位越界（勾选列与按钮槽位按缩放内距留宽）；`a0842246` 将导入扫描中、打开 MIDI 选轨、轨道分析进行中/结果 4 个新 Modal 加入 `DemoDialog::ALL`（26→30），Gallery Preview 接入对应 overlay 渲染入口，演示列表滚动距离同步增大。2026-12-18 运行五套矩阵，目录为 `target/ui-gallery-full-matrix/{default,scale125,scale150,en-US,narrow}`：
  - `default`（zh-CN/100%）：`1 passed`，29.81s，102 PNG；`scale125`（`YINHE_GALLERY_UI_SCALE=1.25`）：`1 passed`，41.89s，102 PNG；`scale150`（1.5）：`1 passed`，52.51s，102 PNG；`en-US`：`1 passed`，41.64s，102 PNG；`narrow`（`YINHE_GALLERY_NARROW=1`）：`1 passed`，47.54s，102 PNG。五套均无 widget/ScrollArea 重复 ID 失败与空白图。
  - 四个新 Modal 为根窗口内 `egui::Modal`：默认/125%/150%/en-US 下 `Dark/Light-Dialog-{MidiImportScan,MidiOpenSelect,TrackAnalysisRunning,TrackAnalysisResult}.png` 均 960×720 逻辑画布（缩放只改像素密度）；窄窗为 760×600。旧三弹窗尺寸：`SongSession` 580×480、`MidiSplitConfirm` 580×400、`ComposeExportConfirm` 560×380；125% 分别 725×600/725×500/700×475，150% 870×720/870×600/840×570，窄窗 493×422/493×352/476×334。
  - 状态：五套矩阵的自动渲染/非空白/重复 ID 检查通过；四页及旧三页仍按「未验收」记录，原因是没有同状态设计稿对照、未逐页叠加图人工复核，且未做真实鼠标/键盘点击、焦点循环、Esc/关闭按钮、release `.app` 实机与听感验收；导入扫描/轨道分析取消有后端 `preflight_scan`/`track_analysis` 测试，但取消按钮真实点击与大文件响应未实测；轨道分析类别人工更正当时仅当前窗口状态、未持久化（后续见下条）；Android/iOS 未覆盖。
- 按来源分轨音频导出：`ae2454a8` 增加受控按来源分轨渲染（等长补齐、无最终限幅 32-bit float、临时 PCM/WAV 全量成功后发布、冲突拒绝与失败清理）；`2ab8185f` 将预检改为显式 `SessionAudioStemBoundary::SourceMix` 并在「合成音频」确认框加入整曲总混/按来源分轨选择、派生 `<stem>.stem001.wav` 命名及 15 语言文案，整曲总混与分轨均按预检结果阻止未验证模式。验证：`cargo test -p yinhe-audio` 189 passed / 23 ignored（含分轨按对齐起点等长补齐、原始分轨相加与整曲总混限幅关系、取消/重复路径/已存在目标/临时文件清理）；`cargo test -p yinhe-editor-core audio_export_preflight` 6 passed；`cargo test -p yinhe-egui --bin yinhe-egui` 667 passed / 7 ignored（含分轨路径派生测试）；`cargo clippy -p yinhe-editor-core -p yinhe-audio -p yinhe-egui --all-targets` 无警告。当次未重跑图册矩阵（当时音频目标模式选择未进入演示图册，`ComposeExportConfirm` 演示仍为 MIDI 目标；后续 `9bb3110f`/`0aee30c0` 已补音频模式图册与交互回归，见下条），该模式界面当时记未验收：缺少同状态对照、125%/150%/英文/窄窗截图与真实点击/文件对话框/听感验证；Android/iOS 未覆盖。
- 共享混音/总线处理预检与合成音频图册回归：`22d37d9c` 将 Master insert 与其余节点 insert 拆分阻止原因并补覆盖（整曲与分轨均阻止有效总线/侧链处理，显式允许共享路由不可绕过，旁通后受控隔离路径放行；未声明 `shared_mixer_verified` 时路由隔离仍返回 `SharedMixerUnverified`）。`9bb3110f` 抽出确认窗口 `contents_ui` 供独立视口与 kittest 共用，模式单选改用主题化 `radio_row` 并直接写回 `pending.audio_stems`；`0aee30c0` 新增 `DemoDialog::ComposeAudioConfirm`（ALL 30→31），音频目标默认整曲总混并展示两个来源模式选项。验证：`cargo test -p yinhe-editor-core audio_export_preflight` 7 passed；`cargo test -p yinhe-egui --bin yinhe-egui` 669 passed / 7 ignored（含合成确认 2 项 kittest：点击分轨切换、确认保留分轨、切回总混、取消、MIDI 目标无音频单选）；`cargo clippy -p yinhe-editor-core -p yinhe-audio -p yinhe-egui --all-targets` 无警告。2026-12-18 运行五套矩阵 `target/ui-gallery-compose-matrix/{default,scale125,scale150,en-US,narrow}`：各 `1 passed`（44.77s / 49.85s / 51.67s / 39.06s / 37.33s）、各 104 张 PNG；新页尺寸 560×430 / 700×538 / 840×645 / 560×430 / 476×378（深/浅一致），无重复 ID 与空白图。`Dialog-ComposeAudioConfirm` 仍记未验收：缺同状态设计稿对照与叠图人工复核；未实测实机点击、原生文件对话框、后台合成听感、release `.app` 与 Android/iOS；分轨选中态由 kittest 点击覆盖，图册为默认整曲总混选中。
- 选中轨转换取消：`eefcadc4` 新增 `parse_file_with_track_selection_cancel` / `parse_bytes_with_track_selection_cancel` 与 `NoteLoader::finish_with_progress_checked`，在转换前、轨目录迭代、指挥/跨轨 RPN 扫描、并行选轨解析（每 1024 事件）、载入音符（每 4096 个）与桶边界检查取消；命中返回 `MidiError::Cancelled` 并丢弃局部半成品。`FileLoader::start_midi_selection` 文件/归档分支接入取消，`poll_loading` 对 `Cancelled` 静默隐藏进度并清理 loader；`bbbd7bd3` 给导入 MIDI 应用模态增加取消按钮并改走取消解析入口，取消后不写回克隆/合并结果。验证：`cargo test -p yinhe-midi` 8 unit + 8 `preflight_scan`（新增启动前取消、70,000 音符轨中取消、模型汇总取消后重解析一致、文件入口取消）+ 39 `roundtrip`；`cargo test -p yinhe-core` 102 passed；`cargo test -p yinhe-editor-core` 549 passed / 1 ignored（含 120,000 音符选轨转换取消清理 FileLoader 回归）；`cargo test -p yinhe-egui --bin yinhe-egui` 669 passed / 7 ignored；`cargo clippy -p yinhe-core -p yinhe-midi -p yinhe-editor-core -p yinhe-egui --all-targets` 无警告。仍未覆盖：单个 key 桶排序、导入模型克隆/合并不可中途打断（取消在边界生效或丢弃结果）；导入应用取消按钮与加载 toast 取消的真实点击、大文件取消响应延迟、release `.app` 实机与 Android/iOS 未测。
- 轨道分析人工更正持久化：`a713148e` 新增本地设置 `track_analysis_overrides`（不改 `.yin`、不保存分析指标）：工程身份取规范路径 + 源文件修改时间/大小指纹，轨道身份取持久化 Track UUID；未保存工程只写会话内存表。关闭再开结果窗口恢复人工类别，选回分析建议清除覆盖；失效类别/空 UUID/缺指纹/重复记录及损坏字段宽松清理，不拖垮其他设置；删轨、源变更/缺失、另存路径变化清理对应覆盖并回退建议；应用自身保存成功刷新指纹并迁移 Save As 记录，避免误清。验证：`cargo test -p yinhe-editor-core track_analysis` 11 passed（真实 `.yin` 字节与元数据不变、重开恢复、删轨/源变更/缺失回退、无效记录清理、保存重刷、加载清理）；`cargo test -p yinhe-editor-core` 557 passed / 1 ignored；`cargo test -p yinhe-egui --bin yinhe-egui` 671 passed / 7 ignored（含 UI 恢复/清理与未保存工程仅内存回归）；`cargo clippy -p yinhe-editor-core -p yinhe-egui --all-targets` 无警告；`cargo fmt --check -p yinhe-editor-core -p yinhe-egui` 通过。仍未覆盖：真实鼠标选择下拉、关闭重开与设置文件落盘/重启恢复的实机交互、release `.app` 与 Android/iOS；仅保存人工覆盖，不保存分析结果本身。
