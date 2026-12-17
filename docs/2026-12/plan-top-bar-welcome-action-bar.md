# 顶部栏、欢迎入口与快捷操作栏重构方案

> 日期：2026-12-17
> 基线：`4b3e2a34 docs(ui): 记录槽位行普及与重复实现收敛进度`
> 范围：桌面主窗口顶部栏、欢迎/文档入口、快捷操作栏命名与职责、窗口置顶/设置按钮。移动端不在本次范围。
>
> 状态（2026-12-18）：阶段 1-5 已落地——`df5e30c8`（纯命名）、`9e769d69`（统一入口）、`93a2dfc0`（标题栏菜单）、`416d3a3a`（图钉/设置）、`a65517e3`（多语言补齐）、`a44a4484`（收尾清理）。验收复验记录见 [desktop-ui-acceptance-2026-12.md](desktop-ui-acceptance-2026-12.md) §10；Windows/Linux 与 macOS 全屏/红绿灯实机未测。

## 1. 现状

### 1.1 顶部栏位当前职责

经过近期 UI 重构，窗口相关布局已部分复用 `ui_kit`（`SlotRow`、`tokens`），标题栏几何也已从 `chrome/title_bar.rs` 抽到 `chrome/titlebar_layout.rs`，主标题栏、旧式弹窗标题栏和 UI Kit 弹窗标题栏共用同一套控制区避让规则。但功能归属仍有历史遗留：

| 模块 | 当前实际内容 | 问题 |
|---|---|---|
| `chrome/title_bar.rs` | 左侧当前文档名按钮（打开工程选择 popup，列「当前窗口」「最近文件」「打开文件」）、中央 `Yinhe` 按钮（点击另开欢迎窗口）、标题栏通知、右侧非 macOS 关闭/最大化/最小化 | 歌曲按钮和 `Yinhe` 按钮分别是 popup 和独立窗口，入口重复；中央标题不随文档变化 |
| `chrome/transport_bar.rs` | 文件/编辑/操作/视图/插入/播放菜单 + 各菜单的 pinned 快捷动作 + 选区动作组 + Gate/Scale/Riff 拖动模式选择器 | 名称仍叫「走带栏」，实际是全局菜单与快捷操作栏；菜单和 pinned 按钮把它占据了大半宽度 |
| `chrome/playback_bar.rs` | 底部常驻播放栏：视图/面板开关、播放/暂停/停止/循环/录音、写入自动化、时间码、跟随、键数、信息按钮 | 这才是真正的走带/播放控制，但注释和常量仍称其为「走带栏」或与 `transport_bar` 混用 |
| `chrome/status_bar.rs` | 悬停讲解行 + CPU/MEM/LOD/FPS 指标 | 结构准确，但注释/主题 token 仍残留 `mode_bar` 命名 |
| `chrome/tool_bar.rs` | 钢琴卷帘顶部工具条 + 自动化宽按钮 | 实际是 PR 专属工具栏，名称过于泛化 |

标题栏高度为 `TITLE_BAR_H = 32`（`ui_kit::tokens::density::TITLE_BAR_H`），无须加高。

### 1.2 当前欢迎/文档入口流程

- 启动时无工程：主窗口隐藏，`welcome::show_window` 以独立 viewport 显示欢迎窗口，内容由 `welcome::welcome_content` 渲染：工作区卡片、新建工程、打开文件、设置、最近文件列表。
- 主窗口无文档：`app/layout/content.rs::show_welcome_content` 在主区域渲染同一套 `welcome_content`。
- 主窗口点击中央 `Yinhe`：`TitleBarAction::OpenWelcome` → `FileAction::Welcome` → `show_welcome_page = true`，由 `dialog_dispatch.rs` 打开同一个独立欢迎 viewport。文件菜单的「欢迎页面」也是这条路径。
- 主窗口点击文档名：`title_bar::popup` 打开工程选择 popup，包含当前窗口文档列表、最近文件列表、打开文件按钮，内部有切换文档、拖出到新窗口、关闭文档、移除最近、在新窗口打开最近等动作。
- 两套入口共享了最近文件格式化函数 `chrome::transport_bar_recent`，但列表交互、动作枚举和窗口生命周期各自维护。

### 1.3 现有可复用基础

- `chrome::titlebar_layout` 已集中平台控制区宽度和居中标题最大宽度计算，并覆盖主标题栏/弹窗标题栏测试。
- `chrome::dialog::viewport_builder` / `centered_viewport_builder` / `raise_viewport` 是子窗口创建与抬升的统一入口。
- `widgets::action_menu` 已提供菜单 popup、行级图钉、pinned 按钮渲染；`transport_bar_actions` 中的 `FILE_GROUPS` / `EDIT_GROUPS` / `OPERATION_GROUPS` / `InsertAction` / `PlayMenuAction` 同时服务自定义 popup 与 macOS 原生菜单（`platform/macos/menu.rs`）。
- `welcome.rs` 的 `welcome_content` 已能同时渲染在独立窗口和主界面占位中，动作统一由 `App::handle_welcome_action` 处理。
- 标题栏交互目前全部使用手动指针追踪（`TitlePress` / `TitleDrag`），不注册会抢拖拽的 `ui.interact`。

## 2. 已确认的目标与取舍

1. **标题栏中央只保留一个入口**：显示 `歌名 - Yinhe`（无文档时为 `Yinhe`），点击打开统一面板；不再单独提供中央 `Yinhe` 按钮和独立欢迎窗口入口（启动阶段仍保留独立欢迎窗口）。
2. **统一面板以欢迎页为底，增加「已打开的歌曲」**：主窗口内打开时显示已打开文档列表；启动独立欢迎窗口没有打开文档，不显示该区。
3. **标题栏高度保持 32px**：菜单按钮用约 28×28 紧凑图标按钮，不增加顶栏高度。
4. **旧 `transport_bar` 保留并更名/重定位为快捷操作栏 `action_bar`**：不能删除，它后续还要承载大量 PR/AR 共用快捷操作；菜单按钮迁到标题栏左侧，pinned 动作和选区动作/拖动模式继续留在快捷操作栏。
5. **菜单按钮移到标题栏左侧，且在 macOS 上也常驻显示**：因为自定义菜单 popup 里有菜单行图钉等专有交互，macOS 原生菜单无法替代；macOS 原生菜单继续保留，负责系统菜单与快捷键，两边共用同一份动作定义。
6. **Windows/Linux 右侧五个按钮，从右往左为**：关闭、最大化、最小化、图钉、设置。**macOS** 保留左侧系统红绿灯，右侧只显示图钉、设置两个图标（不是五个）。
7. **图钉语义是应用级窗口置顶**：只有主窗口有图钉开关；yinhe 自己的子窗口/浮窗继承置顶层级，可以聚焦盖在主窗之上，但子窗口不单独显示图钉按钮。置顶状态默认仅本次窗口会话有效，不写入工程文件。
8. **加载进度/通知移到标题右侧**：位于居中标题与右侧按钮区之间，不再夹在歌曲按钮和 `Yinhe` 之间。

## 3. 目标布局与交互

### 3.1 顶部结构

```text
title bar (32px):
[macOS 红绿灯 / 左侧菜单] [菜单图标 ×6] ... [歌名 - Yinhe] ... [通知/加载进度] [图钉][设置] [非 macOS: - 口 X]

action bar (44px，原 transport_bar):
[pinned 菜单快捷动作] | [PR/AR 共用快捷操作 / 选区动作] | [拖动模式] | 后续 PR/AR 共用快捷操作 ...

playback bar:
[视图/面板开关] | [播放控制 / 时间码 / 跟随等] | [键数] | [信息]

status bar:
[悬停讲解] ... [CPU MEM LOD FPS]
```

### 3.2 `title_bar` 具体规则

- **左侧应用菜单**：把当前 `transport_bar` 上的菜单按钮（文件、编辑、操作、视图、插入、播放）移入标题栏左侧，保持图标 + 右下角下拉三角视觉（或按 `ui_kit` 统一按钮样式）；不显示说明小标题，不加边框。macOS 上左侧先让出红绿灯宽度（全屏时收回），再排菜单按钮。
- **中央标题按钮**：
  - 有文档：`歌名 - Yinhe`，歌名为主文字色，` - Yinhe` 为次文字色；未保存圆点位于歌名前。
  - 无文档：`Yinhe`。
  - 整块标题区域可点击，hover 显示轻底色，不加边框；点击开合统一面板 popup（锚点按标题居中或标题左缘，外部点击/Esc 关闭）。
  - 宽度按左右控制区动态计算；窄窗口先隐藏 ` - Yinhe` 后缀，再截断歌名；超长名称悬停跑马灯或完整提示沿用现有 tab 行为。
- **统一面板（标题按钮点击）**：以 `welcome_content` 为基础，增加「已打开的歌曲」区，包含：
  1. 已打开的歌曲（当前窗口文档列表、活跃标记、悬停切换/关闭/新窗口打开；复用原 `title_bar/popup.rs` 的文档行交互）
  2. 最近文件（打开、在新窗口打开、移除）
  3. 工作区卡片 + 新建工程 / 打开文件 / 设置
  动作统一收敛到一个动作枚举（扩展 `WelcomeAction` 或新建 `LauncherAction`），由 `App` 统一分发到现有打开/新建/保存/设置/关闭文档/拖出等路径，不再维护两套 popup 与 welcome 动作逻辑。
- **文件 → 欢迎页面**：主窗口存在时打开/唤起同一个统一面板（或主区域无文档占位），不再通过 `show_welcome_page` 另开独立欢迎窗口。启动阶段无主窗口时仍由 `startup.rs` 使用独立欢迎窗口显示同一 `welcome_content`（不显示已打开歌曲区）。
- **通知/加载进度**：改为放在标题按钮右侧、图钉/设置/窗口按钮左侧的通知区域；标题、通知、右侧按钮三者互不遮挡。通知区域为空时该段可作为窗口拖动/双击最大化空白区。
- **右侧按钮**：
  - 非 macOS：五个自绘按钮同宽命中区（沿用 `MAIN_BUTTON_W = 46`、高度 32），从右往左依次关闭、最大化、最小化、图钉、设置。
  - macOS：红绿灯在左；右侧只显示图钉、设置两个图标按钮，尺寸与 hover 规则跟随 `ui_kit`/标题栏既有风格，不显示自绘关闭/最大化/最小化。
  - 图钉激活态用强调色，未激活为次文字色；悬停提示「置顶窗口/取消置顶」；设置图标复用 Material `ICON_SETTINGS`，行为走现有 `FileAction::Settings` 打开设置对话框并抬升。
  - 补读屏节点、悬停提示、多语言文案（15 个 locale）。

### 3.3 `action_bar`（原 `transport_bar`）具体规则

- 保留 44px 高度和顶部 `Panel::top` 位置，不删除。
- 移出菜单按钮后，内容从左到右为：
  - 用户 pinned 的菜单快捷动作（文件/编辑/操作/插入/播放各组的 `pinned_action_buttons`），仍从 settings 的 pin 数组读取，图钉索引与持久化数据不变；
  - PR/AR 共用快捷操作与选区动作组 `selection_actions::show_transport_buttons`；
  - PR 拖动模式选择器 `show_drag_mode_selector`；
  - 后续新增的 PR/AR 共用快捷操作。
- 内容增多后的约束：按现有 island/分组方式排布；宽度不足时末尾收进「更多」popup 或分组溢出，不压缩按钮尺寸，不挤压播放栏；不要靠增加栏高解决。
- 空区仍支持拖动窗口/双击最大化，避免和按钮命中冲突。

### 3.4 `playback_bar` / `status_bar`

- `playback_bar` 保持现状职责，不改布局结构；只更新文档注释/常量名中「与走带栏同高」等旧说法，明确它才是播放/走带控制。
- `status_bar` 保持讲解 + 指标，不改职责。

## 4. 命名与模块整理

与布局迁移分开处理纯重命名，避免和功能改动混在一个提交：

| 旧名称 | 新名称/去向 | 说明 |
|---|---|---|
| `chrome/transport_bar.rs` | `chrome/action_bar.rs` | 快捷操作栏渲染；`TransportContext/Response` → `ActionBarContext/Response` |
| `chrome/transport_bar_actions.rs` | `chrome/menu_actions.rs`（或拆分） | `FileAction/EditAction/Operation/View/Play` 动作定义与分组，与栏位无关；同时服务标题栏菜单与 macOS 原生菜单 |
| `chrome/transport_bar_menus.rs` | `chrome/menu_popups.rs` | 菜单 popup 渲染函数（标题栏菜单使用） |
| `chrome/transport_bar_recent.rs` | `chrome/recent_files.rs` | 最近文件行/格式化（欢迎页、统一面板、菜单共用） |
| `chrome/tool_bar.rs` | `chrome/pr_toolbar.rs` | PR 专属顶部工具栏 |
| `theme::TRANSPORT_BAR_H` / `TRANSPORT_BTN_SIZE` / `mode_bar_text` 等 | `ACTION_BAR_H` / 通用按钮尺寸 / `status_bar_text` 等实际语义命名 | `ui_kit::tokens` 已有 token 体系，尽量复用并清理旧别名 |
| i18n `hint.panel.transport_bar` / `hint.transport_blank` 等 | 快捷操作栏/标题栏对应键 | 更新所有 locale，旧键不残留 |

## 5. 实现设计要点

### 5.1 几何与平台控制区

- 扩展 `chrome/titlebar_layout.rs`：
  - 主标题栏右侧预留随平台变化：非 macOS 五个按钮（5 × `MAIN_BUTTON_W`），macOS 两个按钮（图钉 + 设置）；左侧 macOS 红绿灯 + 菜单占位。
  - 提供标题可点击区域、通知区域、菜单区域、右侧按钮区域的统一矩形计算；标题居中约束要同时避让左右两侧，不使用硬编码 `138` 之类数字。
  - 现有 `TitleBarInsets::main` 与 `centered_title_max_width` 的测试同步扩展：覆盖 macOS/非 macOS、全屏、五按钮、二按钮、窄窗口和缩放。
- 标题栏高度继续使用 `TITLE_BAR_H = 32`，不修改 `ui_kit::tokens::density::TITLE_BAR_H`。
- 新控件布局尽量走 `ui_kit::layout` / `SlotRow` / tokens，不散落魔法数字与手写坐标。

### 5.2 标题栏交互与命中

- 标题栏目前是手动 press/drag 状态机。新增菜单按钮、标题按钮、图钉/设置按钮后：
  - 所有可交互按钮矩形必须从空白拖动区排除；窗口按钮和菜单按钮点击不能触发 `StartDrag`。
  - 拖动/双击最大化仅在真正空白区生效，不能覆盖统一面板 popup、通知和右侧按钮。
  - 保留现有 popup 外部点击/Esc 关闭、拖拽文档名不误触窗口拖动等行为。
  - 增加 `egui_kittest` 回归：菜单按钮点击/图钉切换/设置打开/标题 popup 开合/空白拖动/双击最大化/窄窗标题截断。
- `title_bar::show` 返回由 `Option<TitleBarAction>` 扩展为结构化响应（文档、菜单动作、置顶切换、设置打开、通知动作等），由 `main_loop` 与 `action_bar`/快捷键/原生菜单响应统一合并落地；避免新增第二个动作分发路径。

### 5.3 菜单与快捷动作

- 标题栏左侧菜单 popup 直接复用 `menu_actions` 的分组/标签/快捷键/图钉逻辑；macOS 原生菜单（`platform/macos/menu.rs`）继续从同一份 `FILE_GROUPS/EDIT_GROUPS/OPERATION_GROUPS/INSERT_GROUPS/PlayMenuAction` 构建，保持 Cmd 快捷键与系统菜单行为一致。
- `action_bar` 只渲染 pinned 按钮和快捷操作，不再持有菜单按钮；`action_bar` 的 `ActionBarContext` 可移除仅菜单使用的 `follow_mode` / `orientation_vertical` 等字段（转到标题栏/菜单上下文）。
- 行为落地仍走 `App::handle_file_action` / `handle_edit_action` / `handle_insert_action` / 播放动作等现有路径，避免在 UI 组件内直接改业务状态。

### 5.4 图钉与子窗口置顶

- App 增加会话级 `window_pinned: bool` 状态；切换时向主窗口发送 `ViewportCommand::WindowLevel(WindowLevel::AlwaysOnTop | Normal)`。
- 子窗口共享同一应用置顶层级：
  - 所有 yinhe 子 viewport（设置、关于、导出、未保存确认、各种对话框、浮动面板、合成器参数窗等）在主窗置顶时同样应用 `AlwaysOnTop`；新建 viewport 时继承当前状态。实现上收敛到 `chrome::dialog` 的 builder/包装层及 `App` 的统一 viewport 创建路径，避免漏掉某些 immediate viewport。
  - 子窗口聚焦后可按同层级排在主窗之上；其他应用保持主窗下方（系统允许的其他 AlwaysOnTop 应用除外）。
  - 取消置顶时所有已打开的子 viewport 恢复 Normal。
- 启动页/欢迎独立窗口不显示图钉；主窗口进入后的置顶状态不需传递给新 detach 的独立进程（各窗口会话独立）。
- macOS 全屏/新桌面下 `WindowLevel` 行为需在实机验证；Windows/Linux 自绘按钮与 winit `WindowLevel` 需在各自平台验证。

### 5.5 国际化与可访问性

- 新增/修改文案覆盖全部 locale（`crates/yinhe-egui/locales/*.yml`），至少中文简体/繁体、英文、日文、韩文、西班牙、葡萄牙、法语、德语、捷克、意大利、波兰、俄语、土耳其等现有语言同步。
- 新按钮补 `a11y` 节点与命令 ID（菜单按钮沿用现有 `menu.file` 等 command id；图钉/设置新增可读名称与提示）。
- 遵守界面红线：不加说明小标题、不加边框、不使用 emoji、使用 Material Icons，非必要不使用等宽字体。

## 6. 分阶段实施与提交

按独立可回滚的步骤提交（每次修改后跑相关 crate 的 fmt/clippy/test）：

1. **纯重命名整理**（无行为变更）
   - `transport_bar` → `action_bar`，动作定义/菜单渲染/最近文件模块拆成中性命名，`tool_bar` → `pr_toolbar`，清理旧常量注释；先保证现有 UI 行为完全不变。
2. **统一欢迎/文档入口**
   - 抽共享首页内容与统一动作枚举；主窗口标题改为 `歌名 - Yinhe` 单按钮；点击打开统一 popup（含已打开歌曲）；`FileAction::Welcome` 不再另开独立窗口；启动独立欢迎窗保留同源内容。
3. **标题栏左侧菜单**
   - 将菜单按钮迁到标题栏左侧（macOS 也显示），pinned 动作与选区/拖动模式留在 `action_bar`；接通标题栏响应与现有动作分发；调整通知/加载进度到标题右侧。
4. **图钉与设置按钮**
   - 扩展右侧按钮与 `titlebar_layout` 五按钮/二按钮几何；接入 `WindowLevel` 应用级置顶与子窗口继承；新增设置按钮入口；补全 a11y/i18n。
5. **收尾**
   - 清理旧 `transport_bar`/`mode_bar` 注释、测试、文档；验证窄窗、缩放、全屏、深浅色、中英文；必要时更新 `TODOS.md`（条目「顶部栏的欢迎页面二合一」「窗口图钉按钮、标题栏设置按钮」）。

## 7. 验证

自动化：

- `cargo fmt -p yinhe-egui`、`cargo clippy -p yinhe-egui --tests`（无新增 warning）。
- `cargo test -p yinhe-egui`：重点覆盖
  - `titlebar_layout` 几何测试（平台左右控制区、五/二按钮、居中标题避让、窄窗）
  - 标题栏 kittest：菜单按钮、统一 popup 开合、通知区域、空白拖动/双击、图钉/设置按钮
  - `action_bar` 测试：pinned 动作、选区动作、拖动模式仍可用，且栏位不因菜单迁出而变空
  - 欢迎/文档动作测试：打开、新建、切换文档、关闭、移除最近、新窗口打开、设置、工作区切换
  - macOS 原生菜单构建测试与动作映射保持一致
- 涉及桌面弹窗/欢迎窗口布局迁移时，按 `docs/2026-12/desktop-ui-acceptance.md` 以单页记录交付；不以组件调用数、截图数量或主观百分比代替验收结果。

手工/平台验收：

- macOS：红绿灯左置、标题栏左侧菜单、右侧图钉/设置两个图标、原生菜单仍可用、置顶后子窗口可盖主窗、全屏/切换桌面。
- Windows/Linux：右侧五按钮顺序正确、空白拖动/双击最大化不误触、置顶置底状态切换、其他应用在主窗下方、子窗口置顶继承。
- 窄窗口（标题截断/隐藏 `- Yinhe` 后缀）、125%/150%/200% 缩放、深/浅色主题、中英文及长文本语言。
- 实际工作流：启动无工程欢迎窗 → 新建/打开 → 标题统一 popup 切换文档/最近文件 → 关闭最后一个文档 → 文件菜单「欢迎页面」 → 设置/关于/导出等子窗口置顶行为。

未覆盖时在提交正文明确写「未验证」，尤其是 Windows/Linux 实机与 macOS 全屏空间行为。

## 8. 边界与非目标

- 不修改移动端（Android/iOS）。
- 不删除 `action_bar`，不改动其后续 PR/AR 共用快捷操作容量规划；本次只迁移菜单并整理现有 pinned/选区/拖动模式。
- 不改变 `playback_bar` 的播放/时间码/视图开关功能归属。
- 不把图钉做成子窗口独立开关；不强制改变系统级其他应用的 AlwaysOnTop 窗口层级。
- 不改变工程格式、`.yin` 文件、主题视觉语言与现有编辑快捷键；快捷键/原生菜单动作行为保持兼容。
