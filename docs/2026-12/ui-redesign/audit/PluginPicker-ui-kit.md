# PluginPicker UI Kit 重建（阶段 3）

状态：**执行者完成实装与自测，待用户视觉复核**。本阶段用 Yinhe UI Kit 重做生产 PluginPicker，保留业务逻辑。

## 改动

- `mix/strip/picker.rs`：
  - 窗口壳与三列布局按 CSS 实测重建：标题栏 38、右/底无额外留白、列 x `[0,50] [62,460] [472,668]`、间距 12；
  - 左侧分类用 UI Kit IconButton（32×32、y46 step38）；
  - 搜索输入 398×32（无额外边框），保留收藏筛选（叠加在输入右侧 32×32 星标，不改功能）；
  - 列表卡片 surface/圆角 12/padding 6，行高 36、选中 accent_soft；`ScrollArea::show_viewport` 只对可见项创建控件；保留厂家分组与悬停提示，分组头改为轻量 SectionKicker 无分割线；
  - 信息区标题 H2 单行省略截断（新 `typography::layout_truncated`），厂商与路径在 196 宽度内换行并裁剪到按钮上方，修复长名称横向溢出；收藏星 24×24；
  - 底栏按钮 76×32、间距 8、右下对齐；布局与 CSS 实测一致：取消 `[508,428..584,460]`，好 `[592,428..668,460]`；
  - 保留 `PickerKind` 业务、`pick_selected`、收藏持久化、搜索结果、收藏筛选、Tab 焦点/Space 激活、双击加载、底栏取消/禁用、Esc 与窗口关闭语义；删除无调用方的 `default_selection()`；
  - 标题栏拖拽/双击最大化/关闭按钮用 Kit 视觉重做。
- 共享 UI Kit 小幅补齐：`icon_button_sized`、`layout_truncated`、list_row 单行省略。

## 验证

```sh
# 生产实装截图 + 顶部交互语义断言（搜索/收藏/键盘/取消）
cargo test -p yinhe-egui --bin yinhe-egui \
  mix::strip::picker_layout_trial::tests::plugin_picker_production_probe -- --ignored --exact --nocapture
```

- 实装截图：`target/ui-plugin-picker-trial/{production-dark-typical,production-light-typical,production-dark-long}.png`
- 对照页：`target/ui-plugin-picker-trial/rebuild-review.html`
- 语义断言全部通过（同一 ignored GPU 测试中）：
  - 在真实搜索框输入 `vital` 后 `picker_filter == "vital"`；
  - 点击星标筛选后 `picker_fav_only == true`，再点恢复；
  - AccessKit 聚焦 `Dexed` 后 Space 选中 `dexed`；
  - 点击取消后窗口关闭并清理 `instrument_picker_for`。
- 无障碍节点实测与 CSS：
  - 页签 `[9,46..41,78]`、`[9,84..41,116]`、`[9,122..41,154]`、`[9,160..41,192]`；
  - 搜索 AccessKit 文本区 `[73,45..449,63]`（外层 `[62,38..460,70]`）；
  - XSynth 行 `[68,84..454,120]`；
  - 取消/好与 CSS 实测完全一致；
- 长名称截图 `production-dark-long.png`：列表名称省略、信息区标题省略、厂商/路径换行，无跨列溢出（旧版标题右缘曾到 922.5）。
- `clippy` 本文件无新增 warning；旧项目 warning 沿用既有基线。

## 边界 / 未覆盖

- 列表滚动条未做额外隐藏，使用 egui 默认滚动区；可见项虚拟化由 `picker_layout_trial` 的原型对照测试覆盖，本页实装测试未单独统计 400 条时的创建控件数。
- 真实 OS 窗口拖动、原生 IME、读屏实测、ESC/窗口关闭的自动化交互断言未覆盖。
- 收藏筛选星标叠加在搜索框右侧，设计稿静态页无此控件；这是保留既有产品功能的布局取舍，待用户确认视觉。
- 未迁移其他页面、未修改配色主题全局；阶段 4–7 尚待进行。
