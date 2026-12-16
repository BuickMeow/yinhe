# yinhe 桌面 UI 布局与恢复 Goal 计划

> 配套阅读：`AGENTS.md`、`docs/2026-12/desktop-ui-recovery.md`（问题清单与批次）、`docs/2026-12/desktop-ui-acceptance.md`（验收格式）、`docs/2026-12/desktop-gallery-qa.md`（图册流程）。
> 本文是 goal 连续执行时的唯一任务顺序来源。恢复文档描述「为什么」，本文规定「按什么顺序做、做到什么算完」。

## 0. 一句话目标

不更换 GUI 框架、不自研通用布局引擎，在 `yinhe-egui` 内建立一个**父到子的槽位布局层**，把桌面 UI 的几何决策全部收归容器；在此基础上完成恢复文档剩余批次，使真实编辑行为、紧凑信息密度与精准几何（滑块不位移、三色同基线、滚动可到末尾、无裁切）全部由自动化测试证明。

## 1. 已完成基线

- `f4bff88d` 右栏多栏按栏隔离控件与滚动状态（dock 每栏 `id_salt`）。
- `a0862158` 音轨属性恢复原 `info_panel::show_track`：锚点分发、AP 端口/通道、真实取色器与撤销/重做、改名失焦提交撤销、小高度滚动。
- 回归：`crates/yinhe-egui/src/right_panel/track_recovery_tests.rs`（7 项）、`right_panel/dock.rs::tests`（1 项）。
- 仍未开始：恢复文档第二至第六批，以及新的布局基础层。

## 2. 架构决定（不可在执行中自行推翻）

| 编号 | 决定 |
|---|---|
| D1 | egui 降级为**渲染 + 命中 + 文本测量 + ID/焦点**；容器负责全部几何。子控件只读 `ui.max_rect()` 或接收的 `Rect`，内部最多 `allocate_rect` 一次声明归属。 |
| D2 | 禁止子控件用 `available_width()`/返回值反向决定兄弟位置；禁止行内使用 `horizontal()`、`right_to_left`、`allocate_ui_with_layout` 做排布协商。 |
| D3 | 布局引擎：表单/属性行用自建的小型槽位解析器（`Fixed/Content/Fraction`，纯函数可测）；窗口/分栏/页面级粗粒度矩形也由纯函数槽位计算（`compute_slots`、`flex_slots`、`reference_slots`），不使用通用布局树。Taffy 已移除（`f1918f3e`）。**不新增第三方依赖**；如要评估 `egui_taffy`/`egui_flex`，先问用户。 |
| D4 | 不换 iced，不重写交互层，不扩 UI Kit，不造第四套控件。行为归原 `widgets/`（开关动画、中文数字解析、取色器、数字输入），外观归 `ui_kit`（颜色、字号、圆角、状态），几何归槽位层。 |
| D5 | 密度规格（逻辑像素，恢复文档第五节）：右侧属性栏控件 20 / 行步长 24 / 分组间距 8；紧凑列表 20 / 24 / 4–8；普通弹窗 24 / 28 / 8–12；普通下拉 24 / 28；设置页 24 / 32 / 12–16；macOS 子窗口标题栏 32。大字体时同组控件可按真实文字尺寸放大，但不得裁切。 |
| D6 | 停止默认给设置项加第二行说明文字（与 AGENTS 九.1 冲突，只在确有需要时显式传入）。 |

## 3. 硬约束（每个提交都必须满足）

- 先复现后修复：每个缺陷先写会在修复前失败的生产入口测试，再改实现；测试名写进 commit 正文。
- 一个 commit 只做一件事，独立通过相关测试；不把多个页面迁移塞进一个 commit。
- 不删除、不 `ignore`、不削弱既有回归测试；不为通过验收改设计基准或容差。
- 生产路径不得出现展示样板数据/逻辑（固定颜色、`Track 1` 之类）。
- 不写 `unwrap()`；新增 `mod.rs` 仅在确无更优写法且说明原因。
- 未覆盖平台在 commit 正文写「未覆盖：Android/iOS」；涉及保存/加载、undo/redo 的写清验证方式或「未验证」。
- 单项测试超 120 秒视为失败，改用轻量 MIDI 或拆分。
- 每批结束运行 `cargo fmt -p yinhe-egui`、`cargo clippy -p yinhe-egui --all-targets`（只清本次新增警告，既有警告如实报告）、涉及测试；最后一批跑图册与 `cargo xtask app`。
- 进度、完成百分比不写进 commit；进度只更新本文 §8。

## 4. 工作包（严格按顺序，不跳阶段）

### WP0 布局基础层与几何测试工具

目的：给后面所有页面迁移一个唯一几何来源。

- 在 `crates/yinhe-egui/src/ui_kit/layout.rs` 增加槽位原语：
  - `enum SlotTrack { Fixed(f32), Content, Fraction(f32) }`
  - `RowLayout::resolve(rect, tracks, gap, padding, measure) -> RowLayout`，一次算出每个槽位的 `Rect` 与总高度；
  - 文本测量统一走 `ctx.fonts`/`typography::layout_no_wrap`，内容列必须由调用方显式传入测量样本（如 DPI 百分比用 `"999%"` 而不是当前值）；
  - `RowLayout::show` 用 `scope_builder(UiBuilder::new().max_rect(slot))` 交付子 UI，结束在父级 `allocate_rect` 精确高度；
  - debug 断言：子 UI 实际占用不得超出所分配矩形（超出时输出矩形与标题便于定位）。
- 收紧现有 `Grid`：它目前“先画再补 `allocate_rect`”，缺测量列与矩形归属规则，合并进同一套解析器或明确删除未用能力。
- 新槽位层在此阶段不接入生产页面，只配套单元测试：固定+内容+弹性列宽、gap/padding、内容列样本变化不改其它槽位、总高度精确、超宽截断。
- 门禁：`cargo test -p yinhe-egui ui_kit::layout`。

### WP1 外观设置页回收（恢复文档第二批）

- `dialogs/settings.rs` 删除 `kit_appearance` 分流，外观页与其它分类走同一条 `show_category_page` 路径；外观页补 `ScrollArea`，内容高度由槽位层登记。
- 删除固定的 129/384 分组高度与手动 64px 累加，改用槽位层与 D5 设置页密度 token（24 / 32 / 12–16）。
- DPI 滑块：滑道区、数值列、重置按钮三段槽位；数值列按最大样本预留宽度并右对齐；拖动只预览、松手提交一次，全局缩放不得在拖动期间变化。
- 所有设置分类首屏与滚动到底均可滚动，搜索进入与左侧导航进入结果一致（同一条路径）。
- 测试（生产入口、修复前先红）：
  - `appearance_page_scrolls_at_small_height`
  - `dpi_slider_geometry_stable_across_value_digits`（依次设 99/100/111/120，断言滑道 `x_range`、重置按钮 `rect` 逐像素不变，百分比右对齐）
  - `dpi_slider_commits_once_on_release`
  - `settings_page_reachable_from_search_and_nav_identically`
- 门禁：`cargo test -p yinhe-egui dialogs::settings ui_kit::settings_page`。

### WP2 原 Widget 行为与 Popup（恢复文档第三批）

目的：消除 `ui_kit` 与 `widgets/` 的双实现，把行为交还给经验证的旧控件。

- Popup：删除兼容层在默认 Popup Frame 外再包 Frame 和显式描边的代码，只保留一份背景。
- 数字输入框：消除双背景；加减控件中间区域必须可文字输入；恢复中文小数（如 `１２.５`、中文逗号）解析；保留失焦提交/回车提交/拖动语义。
- Switch：恢复旧 `widgets/switch.rs` 的“用户点击才播动画、页面切换改值不误播、延迟处理”，新开关只作为同一控件的绘制样式，不重写逻辑。
- Search 输入框等控件若在本批被 `ui_kit` 版本接管，必须复用旧 `widgets/text_input.rs` 的编辑行为或删除重复实现。
- 每项都加对应回归（开关动画状态、数字输入文本输入、中文解析、Popup 单层背景/无边框）。
- 门禁：`cargo test -p yinhe-egui widgets ui_kit::compat`。

### WP3 紧凑密度与几何细节（恢复文档第四批）

- 统一尺寸体系：删除 `control.rs` 的 28 紧凑高度与 32 弹窗高度等多套并行标准，按 D5 落成一组 token；`ui_kit/tokens.rs`、`widgets/rows.rs`、`theme` 不再各持一套。
- 右侧属性栏：恢复 24 行步长、20 控件、8 分组间距；删除 18px 默认间距与额外 7px 留白并存。
- 弹窗/下拉：24/28；设置：24/32；macOS 子窗口标题栏统一 32；Apple 红绿灯对齐按实测结果处理。
- 搜索框占位提示与输入文字共用同一文字区域矩形，中心线一致。
- 主题三色：一个父行矩形一次算出三列子矩形，三色块同一纵向中心、名称同一基线、HEX 同一基线；禁止给第二/三项加减像素修补。
- ComboBox：合并宽度计算为一份，按入口测量验证文字不被截断。
- 测试：行距/控件高度断言（DTOKENS）、`search_placeholder_centered_with_input_text`、`theme_color_swatches_share_center_and_baselines`、`combo_text_not_clipped`、右侧属性栏分组间距断言。
- 门禁：`cargo test -p yinhe-egui`（crate 内相关模块）+ 中英文/深浅色图册抽查。

### WP4 全量回归（恢复文档第五批）

- 用 `desktop-gallery-qa.md` 流程跑图册（中文/英文、浅色/深色、缩放 100/125/150、单栏/三分栏），记录提交号、系统、字体、显卡、产物路径。
- 按 `desktop-ui-acceptance.md` 逐页记录，禁止用截图数量或百分比代替通过页数；缺少同状态对照或存在失败项的标为未验收。
- 关键交互做真实入口回归：Track 面板全部能力、外观设置全分类、DPI 拖动、Popup、数字输入、开关。
- `cargo xtask app` 产出 release `.app`。
- 门禁：`cargo test -p yinhe-egui --bin yinhe-egui` 探针测试、图册用例（`timeout 119`）、`cargo xtask app`。

### WP5 清理（恢复文档第六批）

- 仅删除已被迁移且无生产调用点的 `ui_kit` 重复控件/布局实现与展示样板生产残留；`showcase.rs` 若保留，只能被图册调用。
- 删除前先列出「文件 / 调用点 / 为什么安全」清单；涉及删旧 `widgets/`、公共 API 或跨 crate 接口时必须问用户。
- 清理后 `cargo clippy -p yinhe-egui --all-targets` 不得有本次新增警告；更新恢复文档中已解决条目的状态。
- 门禁：crate 内测试全部通过、图册复跑无 ID 冲突、`cargo xtask app`。

## 5. 顺序纪律

1. WP0 → WP1 → WP2 → WP3 → WP4 → WP5，后一个工作包开始前前一个门禁必须通过。
2. 同一时间只允许一个执行者修改共享文件（`ui_kit/*`、`widgets/*`、`theme*`、`dialogs/settings.rs`、`right_panel/*`）。子 Agent 只能做只读调查、独立测试或互不重叠的页面改动。
3. 每修一个问题立即提交；不攒大批改动。
4. 每批结束在回复里列出：提交号、测试命令与结果、截图路径、未解决问题、未验证场景。

## 6. 需要停下来问用户的情况

- 需要新增第三方依赖（含 `egui_taffy`/`egui_flex`）、升级 egui 版本。
- 需要删除旧 `widgets/`、公共 API、改动工程格式或跨 crate 公共类型。
- 原生 macOS 标题栏/红绿灯、多屏、真实 DPI、系统输入法等必须实机才能确认，而本地无法验证。
- 发现恢复文档中的判断与源码不符、需要改变验收标准或设计密度表。
- 任何会削弱既有测试或让已有功能退化的改动。

## 7. 完成定义（DoD）

- 本文 §4 六个工作包全部通过各自门禁，且 WP4 图册/验收记录已按格式落盘（在 `docs/2026-12/` 下新增或更新验收记录）。
- 生产路径不再引用展示样板；`right_panel.rs` 的 Track 面板、外观设置、设置搜索、Popup、数字输入均只有一条实现路径。
- 目标规格的几何断言全部存在并通过：滑块稳定、三色同基线、搜索居中、行距/分组间距、滚动到底可达。
- `cargo xtask app` 成功产出 release `.app`。
- 最终报告逐项列出：工作包完成情况、commit 列表、测试/图册结果、仍未验证的实机场景。

## 8. 进度

- [x] 恢复文档第一批：Track 面板真实编辑 + 多栏滚动隔离
- [x] WP0 布局基础层与几何测试工具（e97dd127）
- [x] WP1 外观设置页回收（4d5759b0）
- [x] WP2 原 Widget 行为与 Popup（9e55fd8c）
- [x] WP3 紧凑密度与几何细节（7febc433、b939292c、020ca004、0b8132f7）
- [x] WP4 全量回归（图册 + 验收记录）（`0c2fcc9c`、`docs/2026-12/desktop-ui-acceptance-2026-12.md`）
- [x] WP5 清理（77651796）
- [x] 标题栏按平台分配控制区并统一居中（`c6855a67`）
- [x] 移除 Taffy 依赖，槽位改纯函数（`f1918f3e`）
- [x] 槽位行普及与重复实现收敛（基础设施：`0830cf45`–`e7dfa825`；本轮行级迁移：`9baff82b`、`e2488c6e`、`35bc32e2`、`d98b0c27`、`91c43baf`、`41c580f3`）
  - 生产横向行全部走 `ui_kit::layout::SlotRow`；取色器数值行、状态栏指标、音色库工具栏、设备链旋钮行、键盘筛选条、MIDI 导入确认行已迁移
  - 删除旧 combo / slider / text_input / inline_row 双实现；`widgets/grid` 横向辅助仅测试对照编译，生产只留纵向 `content_footer`
  - 修复槽位在 RTL 容器占满、弹窗按外层裁剪区展开、按钮宽度公式复用导致的字体锁死锁
  - 全量 `cargo test --bin yinhe-egui` 623 通过 / 5 既有 ignored；`cargo clippy --all-targets` 零警告；`cargo xtask app` 产出 `target/release/bundle/osx/Yinhe.app`
  - 未做逐页截图对照（本轮为组件层收敛）；未覆盖：Android / iOS

## 9. 启动提示词

```text
阅读并严格遵守：
1. AGENTS.md
2. docs/2026-12/desktop-ui-layout-goal.md
3. docs/2026-12/desktop-ui-recovery.md
4. docs/2026-12/desktop-ui-acceptance.md

按 desktop-ui-layout-goal.md 第 4 节从 WP0 开始连续执行，直到 §7 完成定义全部满足。
遵守 §2 架构决定、§3 硬约束与 §5 顺序纪律；每项先复现再修，按独立问题提交。
遇到 §6 列出的情况停下询问，不要自行扩权。
不要批量迁移未轮到的工作包，不要并行修改共享控件，不要用百分比汇报进度。
每完成一个工作包，更新本文 §8 进度并报告提交号、测试结果、截图路径、未解决问题与未验证场景。
```
