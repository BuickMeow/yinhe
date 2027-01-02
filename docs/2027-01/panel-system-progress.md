# 桌面面板系统升级（P0～P7）实施进度

本轮起点：`cfce24e8781feaf11f48afed9e8b52f9b34b7875`（分支 `master`，规格提交后的实际 HEAD）
规格：`docs/2027-01/panel-system-plan.md`；目标：`docs/2027-01/opencode-panel-system-goal.md`

## P0 盘点与基线

- 并行未提交/未跟踪内容（其他会话，禁止覆盖/纳入）：`TODOS.md`、`docs/2026-12/spec-mirinae-vision.md`、`docs/2026-12/spec-mirinae-vision-2.md`、`查AM力度部分ghost的绘制引擎.miora`。
- 本轮仅桌面端与必要共享核心；不改移动端、不推送、不改写历史。
- 起点调用链：`audio_settings.rs::load_audio_settings` → `migrate_side_pools` / `ensure_soundfont_panel`；`audio_settings::LayoutSettings` 持久化左右布局与 `EditHudPreferences`；`app/layout/content.rs` 渲染左右 Dock 与 HUD；`right_panel/dock.rs` 复用标签头/几何/拖动/分裂；`edit_hud.rs` 持有 HUD 字段、类人化与精确任务；`edit_action.rs` / `chrome/menu_actions.rs` / `platform/macos/menu.rs` / `chrome/top_bar_registry.rs` 共用动作身份；`chrome/top_bar_customize.rs` 提供实时预览、取消还原模板；`ui_kit/animation.rs` 提供可打断过渡。
- 起点迁移风险：`ensure_soundfont_panel` 每次加载执行会复活用户主动删除的音色库；`remove_retired_tabs` 对空布局补 Track；`take_tab` 删除活动页只按索引夹取会选错页；`PanelKind` 未知值会让整份设置解析失败回落默认；HUD 仍是单面板无持久化多组标签。
- 改前 release 基线（`target/panel-system/base-hud-bench.log`，Apple M5/macOS，release，`HUD_BENCH_NOTES=50000`，关闭 Tracy）：`hud_followup_bench` 通过，riff apply 24.89ms、warp 21.09ms、quantize 25.93ms、split 27.31ms，窗口 ghost/调参见日志；`anim_max 0.037ms`。沿用上一轮 `target/edit-hud/followup-baseline-*.log` 作为 HUD 旧行为对照；新增搜索、多组、侧栏收起、共享任务在旧版无对应实现，不伪造前后数据。

## 阶段状态

| 阶段 | 状态 | 提交 | 摘要 |
|---|---|---|---|
| P0 | 通过（自动回归/基线）；未测（真实前台） | — | 起点、旧行为对照与基准日志已保存 |
| P1 | 通过（自动回归） | `1c969fb5f` | PanelKind 扩展、三容器布局、幂等迁移、未知/退役/删空不复活 |
| P2 | 通过（自动回归/动画测试） | `de9993f85` | 侧栏分组收起动画/反向/权重恢复、右键菜单、分组重排、空态、跨栏拖动 |
| P3 | 通过（自动回归） | `de9993f85` | HUD 默认单组导航、多组、整体/分组收起、智能跟随与手动页保持、小按钮 |
| P4 | 通过（自动回归/字段级定位）；未测（真实前台） | `de9993f85`、`8f6acf37a` | 首页搜索/分类/最近/快捷键/禁用原因/右键固定/显式执行/临时页/侧栏定位；字段目录项展开分组并滚动到真实控件 |
| P5 | 通过（自动回归）；未测（真实听感/分离窗） | `de9993f85` | 三处共享属性/统计/任务页、侧栏承载五任务、独占正文、任务宿主返回、保护唯一承载页 |
| P6 | 通过（自动回归/菜单同步/15 语言） | `de9993f85`、`025318353`、`a2723028b` | 统一自定义窗口、三容器实时预览、搜索勾选/排序/分组/跨组、重置确认、取消/提交/写失败；15 语言无英文回退、极窄窗换行与可达修复 |
| P7 | 通过（自动/离屏/新页面截图/Raw 交互基准/guard/quality）；未测（真实前台人工验收） | `bcaeed501` 等 | 自动回归、Raw 面板轻量交互、新页面深浅/窄窗/长翻译截图、Tracy、guard、quality；真实前台听感/DPI/人工点击仍未测 |

## 未测/缺口

- 真实前台人工验收（鼠标/触控板、分离窗、高 DPI、听感、真实前台帧分位）需用户操作，离屏与自动测试不替代。
- 主工作树有并行会话文件，最终 guard 在干净 detached worktree 按完整起点区间运行。

## P1 内容与布局基础

- 提交：`1c969fb5f`（`feat(panel): 建立统一面板标识、三容器布局与幂等迁移`）。
- `PanelKind` 扩展共享属性（Smart/Notes/Mirinae）与五类任务页（Humanize/RiffTask/WarpTask/QuantizeTask/SplitTask），保留退役 Batch/ProjectTree 与 `Unknown` 局部降级；`LEGACY_SIDEBAR` 区分旧九项默认迁移。
- `PanelColumn` 增加 Serde 默认 `collapsed`；`RightPanelLayout` 增加 `sanitize`、`normalize_side_pools`、按身份移除活动页、分组重排、空布局保留、`move_column`、`add_group_with`、全收起状态。
- 迁移：`SIDE_POOL_SCHEMA_VERSION = 2`；v0 只迁移一次补齐旧默认面板并保留左右自定义顺序/活动页/权重，v1→v2 及后续加载仅做非破坏性规范化，不再调用 `ensure_soundfont_panel` 复活用户删除项；主布局及 DAW/黑乐谱工作区快照各自迁移；重复迁移幂等。
- HUD 偏好新增持久化 `groups`（默认单组 `[Smart, Notes, Mirinae]`）与 `recent_items`（上限 6、身份稳定、失效过滤）；`PanelLayoutSnapshot`/`PanelContainer`/`panel_customize_error` 等运行期事务字段不落盘。
- 写盘：`AudioSettings::try_save` / `try_save_to` 返回错误，原 `save` 保持日志兼容；新增失败路径单测确认目标不可写时原配置文件不受损。

## P2 侧栏分组与右键

- `right_panel/dock.rs`：按 `weight * progress` 动画分配高度，收起组只留标签头且不写回零权重；全部收起不除零并保留组头可点；极小高度用滚轮滚动组头列表；展开组间分割线调整相对权重；收起正文不渲染交互内容，裁剪/透明度/命中随动画当前进度。
- 右键：标签菜单支持移至另一侧（唯一性由另一侧 `add_tab`/清理保证）、移至已有组/新组、固定/取消固定 HUD、移除、自定义；组空白菜单支持添加面板/分组、收起/展开本组、收起其他/全部、展开全部、分组上下移、自定义、恢复当前容器默认；分组菜单修改活动页身份与权重。无标签侧栏显示添加入口请求自定义窗口，不自动重置。
- 保护任务承载页：活动任务标签在侧栏与 HUD 拖出/跨栏/移除/重合/取消固定均被阻止。
- 回归：`cargo test -p yinhe-egui --bin yinhe-egui right_panel::dock::tests` 14 passed（含新增收起动画/高度恢复、全收起、极小高度滚动、右键固定/跨栏、空侧栏、分组重排等，原有标签动画/跨栏拖动/独立滚动全部保留）。

## P3 HUD 标签、智能/手动与多组

- 默认单组首行：首页、智能属性、音符属性、MIRINAE、变换、添加、整体收起；标签选中展开/图标/标题裁剪/横向溢出滚动与公共动画；单组只保留整体收起，多组显示顶部工具区 + 每组标签头与收起箭头。
- 手动页点击仅写活动标签并持久化，失去目标保持页面并显示空态（音符/区域）；智能属性始终按当前上下文自动跟随；重新点智能属性恢复自动；任务页固定标签只显示启动按钮，不自动启动；整体收起保持任务、参数、种子与对比释放语义。
- 多组标签支持同组排序、跨组移动、分组拖动排序（无合法落点/Esc/越界不改布局），点击标签/组上下文/标题菜单/自定义窗口都能完成等价操作；多组总高受绘图区限制，正文滚动并保留每组滚动状态；小按钮与原角点吸附/固定位置/标题拖动保留。
- 回归：`edit_hud::nav_tests` 6 passed（默认导航唯一收起、手动页保持、首页量化禁用→可用→启动、立即改谱显式执行/IME/Esc 分层、多组折叠权重、临时页/最近不写布局）；原 `edit_hud::` 58 passed/4 ignored 全部继续通过。

## P4 首页与跳转

- `edit_hud/nav.rs` + `panel_catalog.rs`：目录条目全部来自 PanelKind/EditAction/Tool，搜索匹配本地化名称、稳定身份与别名，扁平去重（“网格切割”仅命中 GridSplit，“参数化切分”仅命中 SplitTask，“量化/量化档位”只指向 QuantizeTask）。
- 分类至少覆盖信息与统计、音符编辑、变换、MIRINAE、浏览与管理，可按分类折叠；最近使用只记录成功打开的稳定身份，失败/禁用/自动跟随/重绘不写入，补齐/去重/上限 6；失效最近项过滤。
- 键盘：上下选择、Enter 打开可用项；输入框聚焦不触发 PR 快捷键；IME Preedit 期间 Enter 不执行，Esc 依次退出组合输入、清空搜索、返回原布局；无结果可清空；长列表滚动。
- 禁用原因统一由原目标规则生成（无文档/无选区/任务冲突/命令阻塞），通过 hover/focus tooltip 与无障碍描述呈现；点击时 App 再次判定。
- 立刻改谱项点击/Enter 只选中，不执行；附带明确动作名的二次执行按钮（`panel.action.execute`），不误栅格化/删除；任务结果打开后保持首页查询/布局，完成后返回原页面（`nav.temp_task_active`）。临时查看共享页面不写布局；侧栏专属结果先定位左右已有标签并展开收起组，未放置时在对应侧栏渲染临时页（固定/关闭入口，不写布局）。
- 右键首页结果：固定当前组、固定新组、定位已有标签、打开适用侧栏、取消固定；支持结果拖到 HUD 页签（固定到目标组/已有标签定位）。
- 回归：`panel_catalog::tests` 6 passed；`edit_hud::nav_tests` 6；`right_panel::panel_system_tests` 1（临时页不写布局与关闭）；全量 egui 测试 1328 passed/36 ignored。
- 字段级定位补全（`8f6acf37a`）：新增 27 个稳定 `FieldId`（稳定身份 `field.<panel>.<field>`，名称/关键词/所属面板均复用目录），覆盖 Notes 四项、MIRINAE 八项、Riff/Warp/Quantize/Split 任务字段；缺省别名用中文组合词（量化强度、网格步长、时间渐变起点等），字段关键词精确匹配避免父级词刷屏，非字段条目保留原包含匹配。
- 可用性与定位：任务字段仅在对应任务面板活动时可用，其它任务/未启动给出 `catalog.reason.task_inactive`；控件绘制时登记当前帧矩形，HUD 单组/任务/临时页与多组内层、侧栏固定/临时页调用 `scroll_to_rect`；`nav::focus_field_in_hud` 退出覆盖页、展开目标组与整体并登记滚动目标，多组再滚外层使整组可见。
- 分离窗：`raise_sidebar_window_from` 仅在非 ROOT 视口拉起主窗；首页侧栏跳转、字段侧栏定位、任务宿主定位、自定义窗口打开均调用，主窗自身不额外抢焦点。
- 回归：`panel_catalog::tests` 7 passed（字段身份/别名/任务专属可用性）；`edit_hud::nav_tests` 9 passed（首页字段结果请求、组展开、HUD/侧栏真实滚动、极窄窗导航）；`edit_hud::tests::detached_pianoroll_viewport_renders_hud_and_locates_field_independently`、`detached_viewport_sidebar_jump_raises_main_window_only_outside_root`；`right_panel::panel_system_tests` 2 passed。

## P5 共享内容与任务承载

- `edit_hud.rs::show_sidebar_panel` 与 HUD 共用 `show_page_body`/`show_context_body`/区域面板/任务面板/字段解析写入：Smart、Notes、Mirinae、Summary/Song/Selection/Track（HUD 精简、侧栏完整）及五类任务均可在三处配置；字段 ID 使用各自 Ui 作用域区分，目标过期按原规则拒绝，应用一次撤销。
- 任务宿主：`EditHudHost.task_host` 记录实际交互宿主；从 HUD/菜单/快捷键默认 HUD，从侧栏启动页在对应侧栏；只有宿主渲染可交互正文与底栏，其他容器显示“返回当前任务”并聚焦实际承载标签/临时页；启动/应用/取消不重建预览；侧栏任务结果由 App 统一 `handle_*_task_result`/撤销/音频处理，避免双重提交/发声。
- 侧栏启动页固定标签不启动；无选区/任务冲突原因禁用；`StartTaskOn { host }` 明确携带宿主；宿主切换/失败恢复原页面；活动任务承载页被拖动/移除操作阻止。
- 回归：`edit_hud::task_host_tests` 5 passed（侧栏音符字段写入/撤销与旁观者、MIRINAE 浏览不切工具、侧栏启动不自动执行、唯一交互正文+返回入口、固定任务标签不启动）；原有类人化/精确任务/区域测试全过；全量核心 702 passed/2 ignored。

## P6 统一自定义面板窗口

- `panel_customize.rs`：岛式居中标题、可滚动正文、固定底栏、全窗遮罩（35%/25%）；左栏/右栏/HUD 分段切换；可用内容搜索、分类、复选框与目标限制（HUD 不允许项显示仅侧栏、另一侧栏项标明位置并显式移动、新组按钮先选首个内容）；当前布局显示组、活动页、收起、上下移组/标签、跨组移动、拖动排序、右键菜单、收起切换、活动页选择、移除。
- 实时预览直接写 `settings.layout`，App 每帧从设置同步真实宿主并在自定义期间跳过自动写盘；取消/Esc/遮罩只恢复三容器布局快照，不覆盖顶部栏/快捷键/音频；完成调用 `try_save` 一次提交，失败保留窗口/快照/错误提示供重试或取消。
- 恢复默认分当前容器/全部；单侧重置先展示将移动的冲突项并确认；全局重置只重置三容器面板布局，不动最近使用/音频/顶部栏/工程/快捷键；活动任务时禁用冲突移除/移动/重置。
- 菜单：视图菜单与 macOS 原生菜单新增“自定义面板…”并走同一 `MenuAction::CustomizePanels`；15 份桌面语言同步新增 key（含占位符一致）。
- 回归：`panel_customize::tests` 6 passed（三容器取消快照、单侧冲突、全局重置不动最近、活动任务保护、失败保留、UI 复选框预览/取消）；`i18n_tests` 6 passed。
- 语言补齐（`025318353`）：15 份桌面语言全部同步 P1～P6 新增 82 个 key（含任务未启动禁用原因），把 it/pt/ru/pl/cs/tr 等残留英文替换为本地化文案；新增 `i18n_tests::panel_system_new_keys_are_translated` 禁止英文回退（仅允许 MIRINAE/PPQ 专名及中文 HUD 同值）。
- 极窄窗修复（`a2723028b`）：按屏幕可用宽高计算边距/面板尺寸/位置，避免夹紧上下界反转；正文剩余高度按实际消耗与底栏行数倒推；三容器分段放不下时改为可换行小按钮；底栏所有操作统一右对齐并自动换行；极窄高度正文改单列滚动，固定标题区与底栏始终可达。
- 回归：`panel_customize::tests` 8 passed（新增极窄双主题可达、长翻译底栏换行布局）；`i18n_tests` 7 passed。

## 性能与配置证据（首轮）

- 列表面板系统 release 专项基准（关闭 Tracy，Apple M5/macOS，50,000 notes/16 tracks，`target/panel-system/panel-system-bench-notracy-5x.log`，5 轮）：共享选区摘要同一版本只扫描 1 次（`summary_misses=1`），摘要缓存命中 0.000ms；HUD 首页“量化”搜索渲染 60 帧中位 1.445~1.879ms、p95 1.495~1.960ms、最差 1.948~4.185ms；多组收起/反向动画 60 帧中位 1.420~1.748ms、p95 1.476~1.796ms、最差 1.574~1.943ms，RSS 36.3~36.8MB，权重 2:1 保持不变。
- `cargo xtask bench quick --no-history --rounds 3`（`target/panel-system/bench-quick.log`）：16 用例全部 `ok=true`/`workload_ok=true`，`stats_rescan_notes=0`；中位/最差 `undo_single 0.019/0.028ms`、`redo_single 0.019/0.021ms`、`undo_100 1.381/2.570ms`、`redo_100 1.281/1.481ms`、`undo_3000 0.116/0.120ms`、`redo_3000 0.391/0.404ms`、`move_single_commit 0.013/0.043ms`、`selection_materialize 2.526/2.596ms`、`midi_export_1m 11.488/11.497ms`、`midi_parse_1m 8.300/8.630ms`。
- 改前起点 release 基线：`target/panel-system/base-hud-bench.log`（50000 notes；Riff/Warp/Quantize/Split 应用 24.89/21.09/25.93/27.31ms）。当前最终代码关闭 Tracy 5 轮 `target/panel-system/hud-followup-bench-notracy-5x.log`：Riff/Warp/Quantize/Split 启动中位 1.05/0.74/0.81/1.83ms、调参中位 1.00/0.00/0.00/1.02ms、窗口 ghost 中位 0.03/0.02/0.19/0.08ms、应用中位 25.47/19.43/24.46/27.70ms（最差 30.90/25.60/33.56/36.70ms）、Undo 中位 6.83/6.04/6.17/10.69ms、Redo 中位 1.28/6.74/6.16/7.54ms，峰值 RSS 22.8~39.7MB；与改前基线同量级，未因面板/任务宿主改造引入明显退化；收起动画 5 轮每帧最大 0.005~0.046ms、总 0.14~0.51ms、反向中间帧 8。
- 核心测试：`cargo test -p yinhe-editor-core --lib` 702 passed / 2 ignored（`target/panel-system/core-tests.log`）；`cargo test -p yinhe-egui --bin yinhe-egui` 全量 1328 passed / 36 ignored（`target/panel-system/egui-tests.log`），随后新增/修复测试在聚焦回归中通过（见各阶段）。
- Raw 关闭 LOD 实测（`cargo test --release -p yinhe-egui --bin yinhe-egui single_track_ab_bench -- --ignored --nocapture`，`target/panel-system/raw-single.log`，44,444,444 notes/193 tracks，Apple M5，默认 `lod_enabled=false`）：解析 606ms；单轨加载 31.57ms（upload 25.11ms、首帧 3.52ms、1 帧精确）、单音符编辑 12.55ms、Undo 1.28ms、Redo 0.71ms、隐藏/恢复 0.84/5.95ms；全轨加载 186.27ms，全轨编辑 10.37ms，RSS 798.5MB / GPU 资源 531.6MB。
- Tracy 自动阶段样本（headless release `--features tracy`，非真实前台）：`target/panel-system/tracy-panel/`（capture.tracy 7.8KB / capture.csv / capture.frames.csv，3 帧 / 101 zones，`Panel::HomeQuery` 41 次 mean 1.45ms、`Panel::GroupAnimation` 60 次 mean 1.45ms max 1.69ms）；`target/panel-system/tracy-hud/`（12.5KB，3 帧 / 85 zones，`HUD::TaskStart` 4、`TaskTune` 24、`TaskWindowGhost` 28、`TaskApply` 4、`TaskUndo` 4、`TaskRedo` 4、`CollapseAnimation` 1，`Edit::PushUndo/Undo/Redo` 各 4；无逐音符埋点）。仅为任务/动画/首页阶段归因，不替代真实前台点击或帧分位。
- 离屏截图夹具重跑通过（`target/panel-system/hud-screenshots.log`）：`target/edit-hud/followup-*.png`（收起开始/中段/反向、深浅任务面板、窄窗长德语；纯 HUD 渲染夹具，未覆盖新版首页/多组/自定义窗口的真实前台同状态对照）。
- guard（干净 detached worktree，HEAD `bcaeed501`，`--base cfce24e87`，先 `--plan` 后执行；日志 `target/panel-system/guard-plan.log` / `guard-final.log`，报告 `target/guard/run-1798901690-72687`）：总体通过；架构/架构审计/文档/fmt/clippy/编辑/菜单/桌面/核心/移动核心/保存重开/bench quick 等全部通过，`bench-quick` 16 用例 correctness/workload 全过且 Undo/Redo 重扫为 0；`synth-sfz-samples` 缺 `YINHE_TEST_SFZ` 标未测，未计入通过。构建 161.2s、测试 84.1s，远低于单项 120s 限制。
- quality（`cargo xtask quality --base cfce24e87`，日志 `target/panel-system/quality-final.log`）：通过；报告记录核心 App/Document/InstanceRenderer/ProgressiveState 字段数均 +0，源码行数（含测试）479915 → 489226（+9311），注释/列表仅作指标不设门槛。
- 最终应用：在最终提交 HEAD 执行 `cargo xtask app` 产出 `target/release/bundle/osx/Yinhe.app`（具体版本名见交付说明，因版本由 HEAD 动态计算）。

## 三条用户故事回放（自动状态 + 未测边界）

| 故事 | 自动回放入口与证据 | 未测/边界 |
|---|---|---|
| 1. 新用户首页搜索量化 | `edit_hud::nav_tests::home_search_keeps_disabled_quantize_entry_and_opens_task_when_selection_appears`（未选音符结果保留/禁用原因，选区变化刷新，点击发出 StartTask，返回首页保留查询）；`edit_hud::task_host_tests::sidebar_task_launch_page_does_not_start_until_explicit_button_and_keeps_host`、`fixed_hud_task_tab_does_not_auto_start_task`、`active_task_has_single_interactive_body_and_other_surface_offers_return`；`panel_catalog::tests` 检索/最近/去重；原 `precision` 任务应用/取消/撤销测试；`edit_hud::tests::followup_input_tests` 输入穿透 | 真实前台鼠标点击、预览听感、焦点/输入法真实候选窗、前台帧分位未测；字段级定位已由自动测试覆盖展开/滚到控件，但未做真实前台同状态视觉对照 |
| 2. 作者固定统计 + 第二组智能/MIRINAE | `edit_hud::tests::manual_notes_page_stays_after_selection_changes_and_smart_tab_restores_follow`；`edit_hud::nav_tests::multi_group_collapse_keeps_weight_and_other_group_remains_operable`；`edit_hud::task_host_tests::sidebar_notes_page...`；`panel_system_bench` 共享摘要 `summary_misses=1`、多组折叠权重不变 | 真实捏线手势下多组同显的前台视觉/重绘帧分位未测；截图仅旧任务/静态 HUD 夹具可生成 |
| 3. 首页打开事件表→左栏展开→移右栏→取消自定义→重启 | `right_panel::dock::tests::tab_context_menu_pins_to_hud_and_moves_to_other_side`、`collapsing_group_animates_releases_height_and_restores_weight`、`group_context_menu_reorders_groups`、`all_groups_collapsed_keep_operable_headers_without_zero_division`；`right_panel::panel_system_tests::sidebar_temp_page_renders_without_writing_layout_and_offers_pin_close`；`panel_customize::tests::*`（取消恢复三容器快照、单侧冲突移动、全局重置不动最近/其它设置、活动任务保护、写失败保留、UI 复选框取消） | 真实跨窗口激活/重启进程与磁盘写失败注入未在前台执行；配置往返与核心 `try_save_to` 失败路径已单测，真实用户配置未用于测试 |

## 自动回归补充

- 最终代码聚焦回归：`edit_hud::` 69 passed / 5 ignored（`target/panel-system/edit-hud-guard-tests.log`）；`right_panel::dock::tests` 14 passed；`panel_` 全部 56 passed / 1 ignored（`target/panel-system/panel-focused-tests.log`）；`i18n_tests` 6 passed。
- 全量先前运行：egui 1328 passed/36 ignored（之后新增约 20 个回归与小幅修复后聚焦重跑通过）；core 702 passed/2 ignored。
- 已知未覆盖：真实前台鼠标/触控板、真实分离 PR 窗口、高 DPI、听感、真实 Tracy 前台帧分位；`interaction_ab_bench` 未在 120s 单项预算内完成，未计入通过。

## P7 后续补强证据（字段级定位/全语言/窄窗/Raw 轻量交互）

- 极窄窗与长翻译：`edit_hud::nav_tests::extreme_narrow_hud_keeps_nav_controls_reachable`（200x120 首页/添加/收起全部可点且不越界）；`panel_customize::tests::custom_window_extreme_narrow_and_dual_theme_keep_actions_reachable`（320x230 深浅双主题取消/完成可达并取消关闭）；`custom_footer_wraps_long_translations_and_keeps_rows_within_width`（德语长底栏自动换行、每行不超宽、四操作不丢）。
- 分离窗：`edit_hud::tests::detached_pianoroll_viewport_renders_hud_and_locates_field_independently` 在独立 `ViewportId` 的 RawInput 下实际渲染 HUD、登记字段矩形并记录 owner；`detached_viewport_sidebar_jump_raises_main_window_only_outside_root` 验证分离视口跳侧栏发送主窗 Visible/Focus、主窗自身不抢焦点。真实 OS 多窗口前台激活仍需人工目检。
- 新页面离屏截图（`cargo test -p yinhe-egui --bin yinhe-egui edit_hud::tests::render_panel_system_screenshots -- --ignored --nocapture`，`target/panel-system/panel-screenshots.log`）：`target/panel-system/screenshots/` 生成 7 张真实 wgpu 离屏图：`panel-home-query-dark-zh.png`、`panel-home-narrow-light-de.png`、`panel-multi-groups-dark-zh.png`、`panel-customize-dark-zh.png`、`panel-customize-narrow-light-de.png`、`panel-sidebar-groups-dark-zh.png`、`panel-sidebar-groups-light-de-narrow.png`。已目检首页查询/窄窗德语/多组折叠/自定义深浅与德语窄窗/侧栏两组折叠；窄窗自定义窗口三容器按钮换行、正文可滚动、恢复当前/全部/取消/完成完整可见。
- Raw 关闭 LOD 轻量交互（`9f2925b81` 的 `panel_raw_bench`，44,444,444 notes/193 tracks/689,865 可见候选，Apple M5/macOS，release，默认 `lod_enabled=false`，单轮 2.03s，5 轮日志 `target/panel-system/panel-raw-bench-5x.log`，单轮日志 `target/panel-system/panel-raw-bench.log`）：同帧驱动真实 Raw `BenchDriver` 与 egui HUD/侧栏 `Selection`（UI 1280x720 根上下文，Raw 1280x720）。
  - 多处同显：HUD + 右侧栏 Selection 同显 30 帧，5 轮摘要扫描均 `summary_misses=1`、Raw `raw_exact=true`；组合帧 P50 中位 9.403ms / 最差 10.966ms，P95 中位 10.296ms / 最差 12.292ms，最长帧中位 12.637ms / 最差 15.363ms；纯面板 UI P50 中位 9.400ms / 最差 10.963ms。
  - 多组动画：两组合计权重 2:1，60 帧连续折叠/反向同时 Raw 每帧滚动 1px，所有轮次 `weights=2:1 settle_ok=true`；组合帧 P50 中位 9.743ms / 最差 10.556ms，P95 中位 10.832ms / 最差 10.979ms，最长帧中位 11.426ms / 最差 14.053ms。
  - 任务调参：Selection 3000 音符启动 QuantizeTask，20 轮切换强度/长度并计算窗口 ghost（峰值 `peak_ghost_v=3000`）；调参+ghost P50 中位 0.298ms / 最差 0.316ms（最长 0.335ms），任务面板组合帧 P50 中位 8.000ms / 最差 8.352ms、P95 中位 8.127ms / 最差 8.586ms、最长帧中位 8.901ms / 最差 9.209ms。
  - 编辑/Undo/Redo 后滚动：3000 音符改力度 command 中位 0.180ms（最差 0.234ms）；编辑后滚动组合帧 P50 中位 8.702ms / 最差 8.928ms、P95 中位 8.996ms / 最差 10.216ms、首帧精确、1 帧收敛；Undo command 中位 0.396ms（最差 0.461ms），立即滚动组合帧 P50 中位 8.748ms / 最差 8.868ms、P95 中位 9.704ms / 最差 9.766ms、上传 1 次、1~2 帧收敛；Redo command 中位 0.354ms（最差 0.393ms），立即滚动组合帧 P50 中位 8.762ms / 最差 8.855ms、P95 中位 9.602ms / 最差 9.676ms、上传 1 次、1~2 帧收敛；所有轮次 `settle_ok=true`。峰值 RSS 785.8~831.3MB。
  - 口径：headless 真实 GPU 调度 + egui 面板同帧，不等同真实前台操作/触控板/呈现帧分位；Raw 帧为 CPU 提交与调度耗时（单次 GPU wait 在首帧/收敛处）。
- 既有未补强：`interaction_ab_bench` 仍不作为通过项；真实前台人工验收、高 DPI、听感、真实前台 Tracy 帧分位未测。

## P7 自动验收记录

- 全量自动：`cargo test -p yinhe-egui --bin yinhe-egui` 1339 passed / 0 failed / 38 ignored（`target/panel-system/egui-tests-final.log`，34.40s）；既有无 warning 编译保持。`cargo test -p yinhe-editor-core --lib` 702 passed / 2 ignored（首轮记录，本轮未改 core）。
- 本轮新增聚焦：`edit_hud::` 75 passed / 6 ignored；`right_panel::` 71 passed / 1 ignored；`panel_c*` 21 passed；`i18n_tests` 7 passed；`edit_hud::tests::render_panel_system_screenshots` ignored 单跑通过；`panel_raw_bench` release ignored 单轮 2.03s、5 轮通过。
- 组合证据：全部新增页面截图（首页搜索/多组/侧栏分组/自定义窗口，深浅主题、极窄窗、德语长翻译）、分离视口渲染与主窗拉起测试、极窄窗与底栏换行测试、Raw 关闭 LOD 多处同显/动画/调参/编辑撤销重做后滚动基准，均已记录在上文与 `target/panel-system/`。
- 仍需人工/外部：真实前台鼠标/触控板、真实 OS 分离窗前台激活与重并、高 DPI、真实听感、真实前台 Tracy 帧 P50/P95/P99；`interaction_ab_bench` 仍不作为通过项；`synth-sfz-samples` 缺样本未测。
