# 工作区岛屿化与 Mode Bar 重构方案

> 日期：2026-12-05
> 范围：桌面主窗口的布局与主题 token。移动端不在本次范围。
> 结论先行：分两期做。第一期把 Mode Bar 加高到 44px，并做成 SV2 风格的“可展开/收起视图头”；第二期把工作区拆成若干“岛”。两期共用同一套 surface / gap / radius token，不要一次性重排所有面板。

## 0. 需求

1. Mode Bar 高度从 32px 提到 Transport Bar 的 44px；ARRANGE / EDIT 改成 SV2 那样可展开、可收起的视图头。
2. 每个功能区是一个“岛”：像 Ableton Live、IntelliJ IDEA、Synthesizer V Studio 2 那样，用背景色和间距划分工作区，而不是靠大量 1px 分隔线。
3. 岛之间要紧凑，不能因为加间距把工作区撑散。
4. 这两件事共用一套视觉 token，避免 Mode Bar 是圆的、其它面板是方的。

## 1. 现状

### 1.1 关键尺寸

| 常量 | 当前值 | 用途 |
|---|---:|---|
| `TITLE_BAR_H` | 32 | 标题栏 / 当前 Mode Bar 高度 |
| `TRANSPORT_BAR_H` | 44 | 顶部走带栏 |
| `PR_TOOL_BAR_H` | 30 | 钢琴卷帘工具栏 |
| `SCROLLBAR_H` / `W` | 24 | 滚动条 |
| `TOOL_BAR_W` | 44 | 左侧竖排工具栏 |

### 1.1.1 原版基线实测（1400×900 窗口，2x 截图折算为 pt）

| 区域 / 控件 | 实测值 | 依据 |
|---|---:|---|
| 标题栏 | 32 | `TITLE_BAR_H`；截图分隔线在 y=64px |
| 走带栏 | 44 | `TRANSPORT_BAR_H`；含底部 8px inner margin |
| 走带按钮 | 32×32，间距 8，圆角约 4 | `TRANSPORT_BTN_SIZE`；截图 64px 方块 |
| PR 工具栏 | 30 | `PR_TOOL_BAR_H` |
| PR 工具按钮 | 28×28，间距 4 | `PR_TOOL_BTN_SIZE`；截图选中块 56px |
| 标尺 | 20 | `RULER_H` |
| 键盘列 | 60 | `PianoRollView::default().left_panel_width` |
| 右侧属性栏 | 320 | `LayoutSettings::default().right_panel_width` |
| 力度区 | 默认 80 / 最小 40 / 最大 200 | `automation_panel_view` 常量 |
| Mode Bar | 32（当前在底部） | `TITLE_BAR_H`；截图 64px |
| 滚动条 | 24 | `SCROLLBAR_H` / `SCROLLBAR_W` |
| 主编辑区宽度 | 1400 − 320 = 1080 | 右侧属性栏默认 320 |
| 标题字号 | 13 | 截图 |
| 走带读数 | 13 / 12 | 截图 |
| 标尺字号 | 10 | 截图 |
| Mode Bar 字号 | 10.5 | `MODE_LABEL_FONT` |
| 属性栏字号 | 11 | 截图 / `SMALL_FONT` |
| 工具图标 | 16–18 | `ICON_FONT` / `ICON_BTN_FONT` |

原版没有左侧竖排工具岛：工具是 PR 顶部的横向 30px 行。也没有独立的底部状态岛：FPS/内存/CPU 就在 32px Mode Bar 的右侧。旧 HTML 概念稿把这两点做错了，已按本表重建。

采样色（亮色主题）：`app_bg #f0f0f4`、按钮 `#e4e4e7`、标尺 `#d3d3d6`、网格线 `#e0e0e8`、强调蓝 `#1868d8`、黑键 `#484848`、白键 `#e8e8e8`。

Mode Bar 现在在窗口底部，`mode_bar::show` 用 `egui::Panel::bottom`，内部高度固定为 `TITLE_BAR_H`。它同时承担：

- ARRANGE / EDIT / MIX 模式切换；
- 底部面板开关（钢琴卷帘、设备链、混音台、电平表）；
- 一部分工具/量化/状态入口；
- 右侧性能与内存读数。

### 1.2 工作区当前是“平”的

主窗口由这些区域拼成：

```text
标题栏
走带栏
左侧工具栏 | 主编辑区（ARRANGE / PR / MIX） | 右侧信息栏
           | AM 面板 / 底部面板
底部 Mode Bar + 状态
```

大多数区域共用同一层背景色，靠 `Separator`、1px 线、面板 border 和滚动条来区分。结果是：

- 功能区边界不清楚，尤其 AM、PR 工具栏、右侧信息栏之间；
- 线太多，视觉噪音大；
- 想加间距时，容易把“面板内边距”和“面板间距”混在一起；
- Mode Bar 在底部，和顶部走带栏的视觉权重不对称。

### 1.3 代码入口

- `crates/yinhe-egui/src/chrome/mode_bar.rs`：Mode Bar、模式按钮、底部面板开关、浮动气泡。
- `crates/yinhe-egui/src/chrome/transport_bar.rs`：顶部走带栏，44px。
- `crates/yinhe-egui/src/app/layout.rs` / `app/layout/content.rs`：主布局、面板高度、PR/AR 分割。
- `crates/yinhe-egui/src/theme/layout.rs`：尺寸 token。
- `crates/yinhe-theme/src/base.rs` / `gpu_theme.rs`：颜色 token。
- `crates/yinhe-egui/src/chrome/tool_bar.rs`：左侧工具栏与 AM 开关。

## 2. 目标布局

推荐先做“顶部工作区头”，不要继续把 Mode Bar 留在底部：

```text
┌─ workspace_bg ──────────────────────────────────────────────┐
│ [ transport island ]                         [ mode island ] │
│                                                              │
│ ┌─ ARRANGE header 44 ───────────────────────┬─ inspector ─┐ │
│ │  ▾ ARRANGE   ...                          │             │ │
│ │  arrange content                          │             │ │
│ ├─ EDIT header 44 ──────────────────────────┤             │ │
│ │  ▾ EDIT      ...                          │             │ │
│ │  PR + AM                                  │             │ │
│ └───────────────────────────────────────────┴─────────────┘ │
│ [ status island ]                                            │
└──────────────────────────────────────────────────────────────┘
```

- `transport island`：现有走带栏，44px。
- `mode island`：新建的 44px 工作区头，放 ARRANGE / EDIT（/ MIX）模式切换、当前模式的状态和全局动作。
- `ARRANGE header` / `EDIT header`：SV2 风格的折叠头，44px；左侧 chevron + 名称，中间是该视图的常用工具，右侧是折叠/展开和面板开关。
- 折叠头属于对应岛屿，不再单独占一条 Mode Bar。
- 底部只留状态岛；原来的 Mode Bar 内容按职责拆到顶部模式头、视图头和状态岛。

### 2.1 两种落地方式

**方案 A（推荐，循序渐进）**

保留一个顶部 `mode island`，ARRANGE / EDIT 用分段按钮；每个分段右侧有 chevron。chevron 控制对应视图折叠；ARRANGE+EDIT 同时展开时就是现在的上下分屏。

- 改动集中在 `mode_bar.rs`、`layout.rs`、`content.rs`；
- 可以先只加高、换位置、加折叠，不动每个视图内部；
- 后续做岛屿化时，这个头部本身就是一个岛。

**方案 B（终态，更像 SV2）**

取消独立 Mode Bar，把 ARRANGE / EDIT 直接做成两个 44px 折叠头，叠在工作区顶部；点名称切换“当前编辑目标”，点 chevron 折叠内容。

- 视觉最接近 SV2；
- 但模式切换、面板互斥、浮动面板、MIX 都要重新定义；
- 建议在方案 A 稳定后再评估。

## 3. Mode Bar 规格

### 3.1 尺寸与位置

- 高度：`TRANSPORT_BAR_H = 44`，与走带栏同高。
- 位置：走带栏下方、工作区上方；底部不再保留同款 Mode Bar。
- 水平 padding：`PAD_X = 8`；垂直 padding：`PAD_Y = 4`。
- 模式分段高度：36px（44 - 上下 4px），圆角 6px。
- 折叠头高度：44px；内容区从下一行开始。
- 岛与岛之间：4px gap；岛内 padding：6px；不要双重边距。

### 3.2 ARRANGE / EDIT 分段

```text
┌──────────────────────────────────────────────┐
│ [▾ ARRANGE] [▸ EDIT]        [ grid 1/16 ] ...│
└──────────────────────────────────────────────┘
```

- 每个分段由“展开箭头 + 名称 + 可选图标”组成。
- 当前模式：`island_active` 背景 + 主文字色；非当前模式：`island_bg_raised` + 次文字色。
- 折叠状态用 chevron 方向表示：向右 = 收起，向下 = 展开。
- 点击名称：切换当前编辑目标，但不改变折叠状态。
- 点击 chevron：只折叠/展开该视图，不切换编辑目标。
- 双击分段：切换并展开（可选，需确认）。
- 键盘：保留现有 `ViewMode` 切换快捷键；折叠/展开暂不加全局快捷键，避免和编辑器冲突。

### 3.3 折叠规则

- ARRANGE + EDIT 可以同时展开（当前 ARRANGE 分屏）；也可以只展开一个。
- 至少保留一个展开区域；最后一个展开区域不允许折叠，或折叠后显示空状态提示。
- EDIT 全屏时，ARRANGE 头可以保留为 44px 收起条；点击展开回到分屏。
- MIX 模式：MIX 是否作为第三个分段，或继续由 ARRANGE 内的底部面板控制，需要拍板；默认先不把 MIX 放进折叠头。
- 底部面板（设备链/混音台/电平表）与 ARRANGE/EDIT 的互斥关系保持现有 `set_*_visible` 规则，不因折叠改变。
- 折叠状态写入 `audio_settings.layout`，按用户持久化；工程切换不重置。

### 3.4 视图头内容

ARRANGE 头：

- 左：chevron + “ARRANGE” + 当前工程/片段信息（可选）。
- 中：走带/网格/吸附等与 ARRANGE 强相关的按钮。
- 右：面板开关、跟随、性能读数（或移到状态岛）。

EDIT 头：

- 左：chevron + “EDIT” + 当前轨道/片段信息。
- 中：PR 工具栏（工具、吸附、调式、键数）。
- 右：AM 显示开关、面板高度预设、折叠。

原则：一个头只放“和这个视图强相关”的动作；全局动作放 `mode island` 或状态岛。

## 4. 岛屿化设计

### 4.1 Token

新增一组语义 token，不直接写颜色：

| Token | 用途 | 暗色建议 | 亮色建议 |
|---|---|---|---|
| `workspace_bg` | 岛屿之间的底色 | 比 `app_bg` 再深 4-6% | 比 `app_bg` 再深 2-3% |
| `island_bg` | 岛屿基础面 | 接近当前 `app_bg` | 接近当前 `panel_bg` |
| `island_bg_raised` | 头/工具条 | 比 `island_bg` 亮 3% | 比 `island_bg` 亮 1-2% |
| `island_bg_sunken` | 网格/编辑区 | 比 `island_bg` 深 2-3% | 比 `island_bg` 深 1-2% |
| `island_hover` | hover 面 | 亮 5% | 深 3% |
| `island_active` | 当前模式/选中 | 主题 accent 的低饱和版本 | 同左 |
| `island_text` | 主文字 | 现有 `text_primary` | 现有 `text_primary` |
| `island_text_dim` | 次文字 | 现有 `text_secondary` | 现有 `text_secondary` |

- 半径：6px；小控件 4px；大面板 8px。
- 间距：岛间 4px；岛内段落 6px；不要在每个控件外加 1px border。
- 阴影：默认不用；浮窗可以沿用现有 shadow。
- 边框：默认不用。确实需要时只用 `island_bg_raised` 的色差，不加 1px 线。遵守“控件严禁私自加边框”。
- 轨道色、音符色、AM 曲线色不变；岛屿化只改容器背景。

### 4.2 一个岛是什么

一个岛 = 一个功能职责 + 一个连续背景 + 一套自己的 header/滚动条。

- 岛内允许有 header、内容、滚动条；
- 不允许在岛内再套“带边框的小岛”（最多两层：岛 → 内容卡片）；
- 岛与岛之间的 4px gap 就是唯一边界；
- 滚动条贴在岛的内缘，不放到 gap 里；
- 浮动窗口本身是岛，但不要在主工作区里再投影一个岛。

### 4.3 区域映射

| 区域 | 岛？ | 背景 | 说明 |
|---|---|---|---|
| 标题栏 | 是（窄条） | `island_bg_raised` | 或与 transport 合并 |
| 走带栏 | 是 | `island_bg_raised` | 44px |
| Mode 头 | 是 | `island_bg_raised` | 44px |
| 左侧工具栏 | 是 | `island_bg` | 44px 宽 |
| ARRANGE 时间轴 | 是 | `island_bg_sunken` | 标尺+轨道区同岛 |
| PR | 是 | `island_bg_sunken` | 工具栏在岛内顶部 |
| AM | 是（PR 的子岛） | `island_bg` 略深 | 与 PR 用 4px gap 分开，滚动条在岛内 |
| 右侧信息栏 | 是 | `island_bg` | 内部表格不再画外框 |
| 状态栏 | 是（窄条） | `island_bg_raised` | 放性能/内存/提示 |
| 浮动 PR/混音台 | 是 | `island_bg_raised` | 沿用窗口阴影 |

### 4.4 配色策略

不要给每个岛一个高饱和主题色，否则工作区会变成调色盘。推荐“同色系 + 轻微冷暖”：

- 顶部（transport/mode/status）：中性灰。
- ARRANGE：中性偏暖 2-3%。
- PR：中性偏冷 2-3%。
- 右侧信息栏：中性，和 ARRANGE 接近。
- AM：比 PR 深一档，强调它是“附着在 PR 下方”的次级区域。
- 强调色只用于当前模式、选中、播放头、焦点，不用于大面积岛背景。

暗色主题优先验证；亮色主题只需要保证岛间对比度，不要靠加深阴影。

### 4.5 紧凑性

- 全局 `gap = 4`，不要 8/12 混用。
- 岛内 padding：6px；工具栏按钮 28/32px，和现有尺寸对齐。
- 取消“面板外 margin + 面板内 padding + separator”三重占位。
- 滚动条宽度保持 24px；岛的可用内容宽度 = 岛宽 - 滚动条 - 2×padding。
- 现有面板高度（PR/AM/底部面板）不变，只改背景和 gap；需要重新算 `compute_layout` 的可用高度。
- 右侧信息栏和 PR 之间的 4px gap 从现有分隔线宽度里扣，不要额外增加窗口最小宽度。

## 5. 实施顺序

### P0：Mode Bar 加高与折叠头

1. 新增 `workspace_bg` / `island_*` token（先只加，不改使用点）。
2. `mode_bar.rs` 高度 32 → 44；内部布局改为分段 + 右侧动作。
3. 位置从底部移到 transport 下方；底部状态栏保留。
4. 新增 `arrange_collapsed` / `edit_collapsed` 状态，接入 `compute_layout`。
5. 折叠/展开不改变滚动位置、不重建 GPU 层。
6. 保留旧 Mode Bar 一帧兼容期？不做 fallback，直接切换；出问题回滚 commit。

### P1：顶部与状态岛

7. 标题栏/走带栏/Mode 头/状态栏换成 `island_bg_raised`，加 4px gap。
8. 左侧工具栏换成独立岛。
9. 验证所有顶栏按钮的 hit-test 和 popup 位置（Mode Bar 从底部移到顶部会影响 popup 锚点）。

### P2：ARRANGE / PR / AM 岛

10. ARRANGE 时间轴和 PR 网格换 `island_bg_sunken`；工具栏并进岛头。
11. AM 从“PR 纹理下方的一条”改成 PR 岛内的子岛，4px gap，滚动条内缘。
12. 处理 PR/AM 共享 `left_panel_width`、AM 蒙版、滚动同步的坐标。
13. GPU 纹理尺寸不变，只改 egui 容器，避免动 wgpu。

### P3：右侧信息栏与浮窗

14. 右侧信息栏换岛，去掉内部表格外框。
15. 浮窗沿用岛 token + 阴影；确认浮动 PR/混音台与主窗口不重复描边。
16. 亮色主题、HiDPI、窄窗口、最小尺寸回归。

## 6. 风险与约束

- **坐标/hit-test**：Mode Bar 从底部移到顶部，所有基于屏幕 y 的 popup、拖拽、提示会受影响；必须逐个检查。
- **AM GPU 坐标**：AM 的 `left_panel_width`、纹理尺寸、滚动条位置都和布局耦合；岛屿化只改 egui 容器，不改纹理尺寸。
- **滚动条**：滚动条属于岛，不属于 gap；拖动 hit-test 要按岛内 rect 重算。
- **面板最小高度**：44px 的头部会压缩工作区；窄窗口下要允许折叠，不能出现负高度。
- **1MB 主线程栈**：布局函数保持迭代，不新增递归；岛屿计算不要嵌套分配大数组。
- **移动端**：本次不改；移动端有自己的面板高度和触摸目标，不要直接复用桌面 4px gap。
- **主题**：所有岛色走 token；不要在每个面板里写 `Color32::from_rgb`。
- **AGENTS 约束**：控件不加边框、不用 emoji、图标用 Material Icons、不加操作说明小字。

## 7. 验收

- Mode Bar 高 44px，与 Transport Bar 顶底对齐；视觉上是一个岛。
- ARRANGE / EDIT 都可以折叠/展开；至少一个保持展开；折叠后滚动位置不跳。
- 岛屿之间只有 4px 背景 gap，没有新增 1px 分隔线。
- 暗色/亮色主题下，岛边界可辨但不过度对比；轨道色、AM 曲线、音符选中色不变。
- PR/AM 滚动、缩放、框选、AM marker 命中在岛屿化后坐标正确。
- 窄窗口 1024×700 下不出现重叠、负高度、滚动条跑出岛。
- 帧率不低于当前基线；不新增 GPU layer。

## 8. 待拍板

1. Mode Bar 放顶部还是保留底部？推荐顶部，和 Transport Bar 同层。
2. ARRANGE 和 EDIT 同时展开（分屏）是否是常用工作流？如果只用一个，折叠头可以简化为单视图切换。
3. MIX 是否作为第三个折叠头，还是继续作为 ARRANGE 的底部面板？
4. 岛屿配色要“同色系轻微冷暖”还是“每个岛明确色相”？推荐前者，避免调色盘。
5. 折叠状态按用户持久化，还是按工程保存？推荐用户级持久化。
6. 是否保留底部性能/内存读数？推荐移到状态岛右侧，不占 Mode Bar。
