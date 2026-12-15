# Yinhe 桌面 UI 校准与重设计（2026-12）

## 结论：有必要系统级重塑
不建议继续逐窗口打补丁。保留 egui、业务逻辑与交互模型，重做视觉底座：新表面色与语义色、统一 32px 控件、4/8pt 节奏、18/13/12/11 字阶、无边框控件 + 柔色选中态、单一强调色职责。详细的「为什么」与设计原则见 `redesign/system.html` 与 `redesign/gallery.html`。

## 1. 校准：全部 88 张 egui 界面的 HTML 1:1 复刻

已覆盖 ui-gallery 的全部入口：

- 23 个演示弹窗
- 8 个右栏面板
- 11 个设置分类
- 演示列表首屏/底部（Gallery / GalleryEnd）
- 深色 + 浅色两套主题，共 **88 个 HTML 校准页**，每页都有对应渲染截图。

实现方式：

1. `crates/yinhe-egui/src/app/gallery.rs` 的图册测试支持 `YINHE_GALLERY_EXPORT_JSON=<dir>`，导出 egui 实际绘制原语（Rect / Text / Line / Circle / Path / Clip / 字体 / 颜色）。
2. `tools/shape_json_to_html.py` 把原语转成绝对定位的 HTML/SVG 页面（保留裁剪与 DOM 顺序），字体使用与 egui 相同的 SF Pro Text / PingFang SC / Material Symbols。
3. `tools/render_calibration.py` 用无头 Chromium 逐页 1:1 渲染截图，并与归档在 `calibration/original/` 的原始截图计算 MAE / 差异像素。原始 JSON 原语归档在 `calibration/data/`。

结果（`calibration/summary.txt`, `calibration/metrics.json`）：

- 88 页平均 MAE **2.18**，最小 0.11，最大 7.08。
- 绝大多数差异来自字形抗锯齿与不同渲染器字体 hinting；布局、颜色、控件几何一致。
- 页面入口：`calibration/html/index.html`；截图：`calibration/screens/`。

复现：

```sh
# 校准基线取自移植前代码；原始原语与截图已归档在 calibration/ 下
python3 docs/2026-12/ui-redesign/tools/shape_json_to_html.py docs/2026-12/ui-redesign/calibration/data
python3 docs/2026-12/ui-redesign/tools/render_calibration.py docs/2026-12/ui-redesign/calibration/data
```

如需重新从当前 egui 导出原语：`YINHE_GALLERY_EXPORT_JSON=$PWD/target/ui-gallery-json cargo test -p yinhe-egui --bin yinhe-egui app::gallery::desktop_gallery -- --ignored --exact --nocapture`。

盲测抽检（子代理只看两张中性命名图片、不运行像素分析、不告知来源）：

- New Track 手工精修复刻：结论「基本一致，没有明显差异」，逐项确认文字、图标、控件、边框、间距、颜色一致（`compare/blind/result.md`）。
- Filter 自动校准页：另一轮独立盲测结论「基本一致，没有明显差异」（`compare/blind2/`）。
- `baseline/new-track.html` 与 `baseline/track-panel.html` 为手工精修基线：NewTrack MAE 1.39，TrackPanel MAE 0.82。

## 2. 新设计：Yinhe Studio 应用到全部 42 个页面

入口：

- `redesign/gallery-all.html`：全部 42 个页面（23 弹窗 + 8 右栏 + 11 设置分类）的 HTML 页面索引与截图入口。
- `redesign/pages/*.html` + `redesign/pages_manifest.json`：39 个生成页面。
- 3 个主设计稿 hero 页面：`redesign/settings.html`、`redesign/new-track.html`、`redesign/track-panel.html`。
- `redesign/screens/`：42 页面 × 深/浅色共 **84 张新设计截图**。
- `redesign/system.html`：设计系统规范页（色板、字阶、控件、间距、跨窗口原则）。
- `compare/redesign-all-dark-contact.png`：全量深色联系表。

设计方向（Calm Studio）：

- **表面层级替代线框**：canvas/sidebar/surface/control/raised 五级底色；控件与卡片默认无边框，描边仅用于焦点/选中指示。
- **统一控件**：标准高 32、圆角 6/8/12；按钮主操作为实底强调、次要为弱填充、取消为无边框幽灵。
- **单一强调色职责**：主操作、当前项、选中标记、焦点。
- **清晰字阶**：18/26 页面标题、13/20 分组与正文、12/18 辅助字段、11/16 标注。
- **全量页面统一**：设置 10 个分类使用同一设置行/分组线/侧栏导航；8 个右栏统一标签条 + 属性卡片；22 个弹窗统一标题栏、内容分区与右对齐底栏。

子代理对初稿的 8 项严格评审已逐条修正（浅色状态联动、去边框、小字对比度、右栏提示卡噪音、控件宽度、下拉宽度、主题勾选标记、system 示例歧义），修正后的截图已覆盖到对应页面。

复现渲染：

```sh
python3 docs/2026-12/ui-redesign/tools/build_redesign_pages.py
python3 docs/2026-12/ui-redesign/tools/render_redesign.py
```

## 3. 移植到 egui 状态

**批次 1 已完成（已按反馈修正）**：主题关键色号（dark bg #19191c / text #dcdcdc / accent #64b4ff，light bg #f0f0f4 / text #1e1e22 / accent #1e6edc）保持不动，仅调整深浅派生比例与布局；macOS 标题栏高度保持 32px。共享控件 32px / 紧凑 28px、8px 圆角 / 12px 内边距、无边框控件基线、32px 弹窗按钮、18px 设置页标题、设置左栏 176px 与紧凑导航；`cargo test -p yinhe-egui --bin yinhe-egui` 564 通过，`cargo test -p yinhe-theme --features egui` 13 通过，图册重新生成通过。

**批次 2 已完成**：共享输入/数字/下拉/开关统一使用控件表面色，分段控件改为柔色容器 + 活跃段浅强调底与 6px 内段圆角，主操作按钮改为实底强调色 + 对比色文字、取消/危险按钮无底色；新建音轨卡片改为无边框柔色底 + 强调图标块；设置主题页改为「标题 + 亮暗分段」页头、「背景/主文字/强调色」三格摘要卡（40px 色块 + hex）、预设区标题与计数、无边框主题卡片（内嵌迷你界面、勾选标记与星标位于标题行）。

**批次 3（进行中）**：8 个右栏共用的顶部标签条改为 36px 高、12 号字、选中柔色强调底 + 强调色文字、底部细线；右栏面板底色改为控件表面色，与主画布分层。其余 8 右栏的字段卡片分组与弹窗左对齐标题骨架仍待下一批。

**主页面保护**：AR/PR/MIX 布局绘制代码不改；默认控件高度恢复 24px（菜单 24+4）、原生描边/输入底色/旧分段控件样式全部恢复，不再影响主工具栏与顶部/底部走带栏。新设计通过 `control::roomy_scope` 只作用于弹窗正文/底部按钮、设置页内容，以及 `compact_scope` 的右栏（28px 控件）；右栏标签条与面板底色属于主动重设计的侧栏范围。主题关键色号固定不改，仅允许派生深浅比例变化；标题栏固定 32px。

**批次 3 右栏卡片**：新增 `panel_ui::row_card`（无边框、控件表面色、10px 圆角），8 个右栏的字段/列表内容按语义分组进卡片（音轨：名称/路由/颜色；通道：通道条/输出/Rack 输出/默认乐器/发送/插入；事件表、图层、历史、选框统计、歌曲统计、音轨统计）；右栏底面恢复主画布色，卡片与 28px 控件形成分层。

**批次 4 弹窗标题**：新增 `chrome::dialog::title_bar_left`，弹窗改左对齐 14 号主文字标题，保持 32px 高度、居中设置的标题栏不在此列；保留关闭、拖拽、最大化与焦点语义。

**批次 5 收尾**：锚点编辑器按「目标/Tick/Value」「Shape」「曲线参数」分成字段卡片；其余设置分类（外观/音频/语言/MIDI 导出/编辑/保存/文件/恢复/快捷键/音色库）改为无边框设置卡片与卡片内连续行；工程设置长页改为多组卡片（项目名称/艺术家/格式/专辑/封面/压缩与描述），移除逐行分割线。

后续批次：
  1. ~~主题 tokens 与主页面隔离（关键色号不动、标题栏 32）~~（完成）
  2. ~~共享控件细节与主题页头部/卡片~~（完成）
  3. ~~8 右栏字段卡片分组与标签条/底色~~（完成）
  4. ~~弹窗左对齐标题~~（完成）
  5. ~~锚点编辑器卡片与剩余设置分类/工程设置长页卡片化~~（完成）

## 4. 已知边界
- 42 个重设计页面中 3 个主设计稿为手工精细排版，其余 39 个由共享设计系统生成，用于验证同一套规则覆盖所有页面类型；落地前仍需逐页核对真实数据与状态。
- 校准 HTML 由 egui 绘制原语自动导出，未逐一人工校正所有字体抗锯齿；深浅主题均覆盖，英文/长文本/150% 缩放仍需落地后截图核验。
- 未动 `TODOS.md`、移动端与业务逻辑。
