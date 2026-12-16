# PluginPicker 布局对照试验（第二阶段）

状态：**执行者完成测量，待独立复核**。本记录只证明两版布局原型在同一约束下的几何/交互/性能结果，不等同于页面验收通过。生产默认布局未改，Taffy 仍只在测试中使用。

## 基线与改动边界

- 基线提交：`806f7c2f`（包含第一阶段 Filter 的 `filter_layout_trial`）。
- 本轮只新增测试原型，不改 `picker.rs`（该文件当时有其他会话的未提交改动，未覆盖、未混入）。
- 未改设计稿、验收容差、其他页面、生产默认提交路径。
- 新增文件：
  - `crates/yinhe-egui/src/mix/strip/picker_layout_trial.rs`（模型、度量、状态）
  - `crates/yinhe-egui/src/mix/strip/picker_layout_trial/taffy.rs`（Taffy 布局树，16 节点）
  - `crates/yinhe-egui/src/mix/strip/picker_layout_trial/paint.rs`（两版共用控件绘制）
  - `crates/yinhe-egui/src/mix/strip/picker_layout_trial/tests.rs`（几何、交互、性能、生产探针、截图）
  - `docs/2026-12/ui-redesign/tools/measure_plugin_picker_css.py`（浏览器实测脚本）
- 只为测试探针把 `App::with_settings` 的可见性从私有放宽到 `pub(crate)`（行为不变）。

## 测试环境

macOS 27.2.1 arm64（Apple M5），rustc 1.100.0，Chromium headless shell 1255，zh-CN，深/浅两套主题；原型几何测试四档缩放 1.0/1.25/1.5/2.0。

## 一、当前行为 vs 真实 CSS 实测

### 测量方法与证据

- 设计稿：`docs/2026-12/ui-redesign/redesign/pages/Dialog-PluginPicker.html`，固定 `680×460`，DPR 1，等待 `document.fonts.ready`，在 Chromium 读取 `getBoundingClientRect` 和 computed style。
- 实测 JSON：`target/ui-plugin-picker-trial/css-plugin-picker.json`（不入库，可用下方命令重建）。
- 生产现状：通过图册相同的 immediate viewport 渲染真实 `App`，读取 AccessKit 控件矩形；截图与文本测量在 `target/ui-plugin-picker-trial/production-*`（不入库，可用下方命令重建）。

```sh
python3 docs/2026-12/ui-redesign/tools/measure_plugin_picker_css.py \
  > target/ui-plugin-picker-trial/css-plugin-picker.json
```

### 结构映射与实测差异

| 区域 | 浏览器 CSS 计算值（实测） | 生产实际（实测） | 原型（显式 gap 归一后） | 结论 |
|---|---|---|---|---|
| 窗口 | 680×460 | 680×460 | 680×460 | 一致 |
| 标题栏 | `[0,0..680,38]` | 自绘标题栏高 32；内容起点 y=36（32 + 默认 `item_spacing.y` 4） | `[0,32]` 后内容 y=32，显式 0 间距 | 缺项：标题栏 32≠38；生产有 4px 间距泄漏 |
| 三列横向 | 列 x `[0,50] [62,460] [472,668]`，间距 12，右留白 12 | 实测星标筛选 `[434..460]`、列表行 `[68..454]`，列 x 一致 | 相同 | 通过 |
| 内容纵向 | grid 到 y=460（CSS 未留底边 12） | 内容区到 y=448（底留白 12） | 到 y=448 | 文档写“右下各 12”，设计 CSS 按钮贴窗口底 460；冲突待裁决 |
| 左侧页签 | 4×(32×32)，x=9，y=46/84/122/160，步长 38 | y=44/82/120/158，x/宽一致 | y=40/78/116/154（因标题栏 32） | 尺寸、x、步长一致；y 差来自标题栏与泄漏 |
| 搜索行 | `[62,38..460,70]`，高 32，整列宽，设计无星标按钮 | 搜索外框 `[62,36..428,60]` 高 24 + 星标 `[434,36..460,60]` 26×24（gap 6） | 归一 y=32..56，相同结构 | 生产保留星标筛选（设计稿无此控件）；搜索高 24 ≠ CSS 32 |
| 列表卡片 | `[62,78..460,460]`，padding 6，圆角 12 | 外框约 `[62,72..460,448]`（行 top78 − padding6），高 376 | `[62,64..460,448]`，高 384 | 生产搜索行到卡片实际间距 12（8 + 默认 4 泄漏）；宽一致；底 y 差 12 |
| 列表行 | 386×36，x68..454，y84/120/156/192，步长 36（无行间距） | x68..454 386×36；首行 y78（XSynth）；行间距 2，且插入厂家组 24+间距 | x/宽高一致；首行 y70 | 宽度、高度一致；步长生产 38 vs CSS 36；y 差来自标题栏/泄漏；组头是产品功能，设计静态页没有 |
| 列表虚拟化 | 静态设计未体现 | `picker_list` 遍历全部过滤结果，每帧创建全部行 | `ScrollArea::show_viewport` 自 400 条 + 17 组头 + XSynth 共 418 项中只建 9 项 | 现有生产缺虚拟化；两版原型共用虚拟化，仍 O(N) 过滤/排序 |
| 右侧信息 | 顶部 4、列 gap 6；标题块 h2 `y42..62` 高 20；micro `y68..84` 高 16；caption `y94..112`，13/20、11/16、12/18 | 标题文字盒 `[472,42..500,58]`（宽随文字、高 16）；meta `[472,68..538,82]`；额外 vendor 行 `[472,82..534,96]`；路径 `[472,100..660,142]`；收藏星 `[644,40..668,64]` | 归一后相同控件栈 y 整体 −4（标题 `y38`、meta `y64`、vendor `y78`、路径 `y96`）；宽度/换行随 egui 流式 | 结构与内容不同（真实厂商行、路径、收藏钮）；垂直节奏与字体行高待组件层重做；不等于设计 caption 静态页 |
| 底栏按钮 | 取消 `[508,428..584,460]`，好 `[592,428..668,460]`，76×32，gap 8 | 取消 `[508,416..584,448]`，好 `[592,416..668,448]` | 相同 | x/宽高/间距精确一致；y −12 因生产保留底 12 |

### 原型隔离出的两个间距泄漏

- 生产标题栏后 y=36 而非 32：`title_bar` 的 `allocate_space` 后继承默认 `item_spacing.y=4`，内容 Frame 多吃 4px。
- 生产搜索行到列表卡片实际为 12px（期望 8）：搜索行 `fixed_columns` 后又继承 4px，再 `add_space(8)`。
- 两版原型都显式清零容器 `item_spacing` 并由父级给 gap 后，这些泄漏消失、几何完全一致。这是共享容器封装应统一解决的问题，不是 Taffy 独有的收益。

## 二、同约束两版布局对照（Strip/egui 现状 vs Taffy 0.15.1）

矩阵：4 档缩放（100/125/150/200%）× 3 种宽（680/578/900；高 460）× 4 场景（Typical / Empty / LongName / Many 418 项）= 48 组，每组独立构建两版实现。

| 项目 | 结果 |
|---|---|
| 容器/控件矩形对比字段 | 窗口、标题栏、body、三列、4 页签、搜索行/搜索框/星标、卡片内外、滚动视口、信息列/信息体/底栏、文字盒、取消/确定 |
| 最大几何偏差 | 物理像素 **0.5078px**（1.25x 时逻辑 0.406；阈值 1.01px 内） |
| 可见列表项 | 名称、矩形、选中态全部一致；跨滚动视口裁剪正确 |
| Taffy 实际控件矩形 vs 分配槽位 | 逻辑偏差 **0**；额外手工测量 **0**；逐元素位置修正 **0** |
| 每帧 Taffy 节点数 | **16**（固定结构，与列表 418 项无关；仅建可见 9 项） |
| 现有 Strip 原型 | 0 个 Taffy 节点；共用同一虚拟化共享列表；无 Taffy 依赖 |
| 列表边界 | 两版都只对可见项创建控件；过滤/排序仍全量（未缓存、未跳过 O(N) 准备） |
| 自动截图 | 两版在深浅主题 Typical / LongName 下的 PNG 像素级完全一致 |
| 未覆盖 | Taffy 不参与文字测量/换行；信息区文字仍走 egui 流式/现有 Label；PR/AR/音频路径未触碰 |

### 交互（两版各自独立整套通过）

| 场景 | 结果 |
|---|---|
| 搜索真实 `TextInput` 输入 `vital` | 只剩 `[Vital Audio]` + `Vital`，选中态保留 |
| 收藏筛选星标 | 开启后无 XSynth，仅收藏项；关闭恢复 |
| 行单击 / 双击 | 单击选中；双击 `picked=surge` 且关闭 |
| 键盘 | Tab 可依次聚焦页签、筛选、行；聚焦后 Space 激活选中；焦点矩形由 egui 控件自身提供 |
| 信息区收藏 | 切换写回 favorites 列表 |
| 取消 / 好 | 取消关闭且不加载；无选中时「好」禁用；有选中时「好」加载并关闭 |
| 切分类 | 切 `All` 清空选中 |
| 滚轮 | Many 数据滚动后首项变化，仍只建 ≤24 个可见项，可见行不出裁剪视口 |
| 取消语义边界 | Esc 取消生产本来未实现，本轮未新增；只验证底栏取消与窗口关闭路径 |
| 未测 | 原生 OS 窗口拖动/缩放（仅用 3 个宽度模拟）、原生 IME、真实平滑滚动条拖动、辅助功能读屏 |

## 三、同一构建性能与节点

环境：同一 debug 测试构建（workspace `profile.dev`，`debug=1`），680×460，缩放 1.0；`Instant` 包裹单帧 `state.paint`（含 egui 控件布局与绘制原语，不含 GPU/截图/辅助功能树更新）。同一进程同一构建顺序测量；不是 release 数值。

| 场景 | 实现 | n | p50 | p95 | 可见列表项 | Taffy 节点 |
|---|---|---:|---:|---:|---:|---:|
| Taffy 仅建树+compute（微基准） | Taffy | 2000 | 42.25µs | 44.62µs | — | 16 |
| Typical（6 插件 + XSynth） | Strip | 300 | 387.38µs | 402.25µs | 9 | 0 |
| Typical | Taffy | 300 | 405.33µs | 421.21µs | 9 | 16 |
| Many（418 项） | Strip | 100 | 581.29µs | 671.58µs | 9 | 0 |
| Many | Taffy | 100 | 597.62µs | 666.71µs | 9 | 16 |

解读：Taffy 树本身约 42µs/帧；完整帧在 Typical +4.6%（p50），Many +2.8%（p50），p95 两者接近且在噪声范围。没有观察到 Taffy 带来性能收益；现有 Strip 方案更简单且该页更快。AGENTS 要求“若两版一致且现有代码更简单，保留现有方案”，因此**本页不足以推广 Taffy**。性能数值会随机器与构建类型变化，复测用下方命令；release 性能未测。

## 四、失败、缺项、待复核

| 项 | 证据与测量值 | 状态 |
|---|---|---|
| 信息区长文本溢出 | 生产：标题 `[472,42..922.53,58]` 右缘超信息列右缘 668 **254.53px**；厂商 `[472,82..865.94,96]` 超 **197.94px**；路径 `[472,100..930,156]` 超 **262.00px**；收藏星按钮 `[910.53,40..934.53,64]` 整体跑出信息列/窗口（超列右 **266.53px**，超窗右 **254.53px**）。原型两版同值（y 因归一 −4）：标题超 254.5px、路径超 261px，两版相同。 | **失败**（布局引擎不修文本约束，需组件封装/截断/换行；`plugin_picker_long_content_containment` 标为已知缺项 ignored，当前跑会失败） |
| 标题栏高 / 底部留白 | CSS 38 vs 生产 32；CSS 按钮底 460 vs 生产底 448（文档要求底 12，与设计 CSS 冲突）。 | 待裁决 / 页面还原阶段处理 |
| 控件高度/行距 | 搜索 24 vs CSS 32；列表行步长 38 vs CSS 36；组头不在设计静态页。 | 待组件层统一 |
| 布局间距泄漏 | 生产标题栏后 +4px、搜索行到卡片 +4px；原型已用显式 gap 消除。 | 缺项，需共享容器修复 |
| 生产虚拟化 | 现有生产不按可见项创建；原型演示 `show_viewport` 可见项 9/418；未改生产。 | 缺项 |
| Esc 取消 | 生产未绑定 Esc；原型未新增。 | 未测/缺项 |
| 页面视觉验收 | 截图只有布局原型与生产现状；没有同状态设计/实装/叠图全量核对（设计稿静态页无厂家分组、收藏星、真实路径等）。 | 未测，不能计入页面通过 |
| 原生窗口拖动/缩放、IME、读屏 | 无头环境无法验证。 | 未测 |
| 独立复核 | 本报告为执行者自测。 | 待复核 |

## 五、交付的截图与复现命令

产物（均在 `target/ui-plugin-picker-trial/`，不入库，重新生成）：

- 浏览器 CSS 实测：`css-plugin-picker.json`
- 生产现状：`production-dark-typical.png/.txt`、`production-light-typical.png`、`production-dark-long.png/.txt`
- 原型两版：`trial-{strip,taffy}-{dark,light}-{typical,long-name}.png`
- 设计稿参照：`docs/2026-12/ui-redesign/redesign/screens/{Dark,Light}-Dialog-PluginPicker.png`

```sh
# 设计与 CSS 实测
python3 docs/2026-12/ui-redesign/tools/measure_plugin_picker_css.py \
  > target/ui-plugin-picker-trial/css-plugin-picker.json

# 布局矩阵、交互、性能（普通测试；单项 < 120s）
cargo test -p yinhe-egui --bin yinhe-egui \
  mix::strip::picker_layout_trial::tests::taffy_tree_matches_existing_columns_at_design_width -- --exact
cargo test -p yinhe-egui --bin yinhe-egui \
  mix::strip::picker_layout_trial::tests::plugin_picker_layout_trial -- --exact --nocapture
cargo test -p yinhe-egui --bin yinhe-egui \
  mix::strip::picker_layout_trial::tests::plugin_picker_interactions_trial -- --exact
cargo test -p yinhe-egui --bin yinhe-egui \
  mix::strip::picker_layout_trial::tests::plugin_picker_layout_performance_probe -- --exact --nocapture

# 需要 GPU 的测量与截图（单独跑）
cargo test -p yinhe-egui --bin yinhe-egui \
  mix::strip::picker_layout_trial::tests::plugin_picker_production_probe -- --ignored --exact --nocapture
cargo test -p yinhe-egui --bin yinhe-egui \
  mix::strip::picker_layout_trial::tests::plugin_picker_trial_screenshots -- --ignored --exact --nocapture

# 已知失败记录（当前应失败，修复后删除 ignore）
cargo test -p yinhe-egui --bin yinhe-egui \
  mix::strip::picker_layout_trial::tests::plugin_picker_long_content_containment -- --ignored --exact --nocapture
```

## 六、对下一步的建议

1. 本页（PluginPicker）按验收规则保留现有 Strip/egui 布局，不把 Taffy 升为生产依赖；本页没有复现必须用 Taffy 才能解决的布局问题。
2. 先把“容器显式拥有 gap、列表虚拟化、信息区文字截断/换行”抽成共享能力：它们与 Taffy 无关，能同时修生产泄漏与长名称溢出。
3. 再进入第三阶段（外观设置整页）验证跨组对齐与长文本测量；是否采用 Taffy 等到三个样板页（含 Track 高频编辑）实测后再定。
4. 本轮试验的限制：本轮原型复制了生产 `plugin_row`/信息区的绘制；若后续共享组件落地，应删除这份试验内重复绘制，只保留几何对照测试。
