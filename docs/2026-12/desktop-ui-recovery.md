# yinhe 桌面 UI 恢复方案与 DeepSeek 任务书

审查基线为 7d071f27。依据为 Git、仓库源码、已有图册、用户实机反馈和本机 egui 0.38 源码。本文没有执行交互复测。下文「确认」指存在可指认的代码路径，「待测」需要输入事件或原生窗口测量。所有尺寸均为 100% 时的逻辑点。

## 先明确取舍

桌面权威顺序为用户最新要求、工程已有编辑行为与平台约束、已验收的控件行为、设计参考图。CSS 提供配色、层级和对齐参考。停止照搬 48/64 的行高、38 的标题栏及说明小字。若旧手册或试验测试与本次要求冲突，在任务记录中列明并同步纠正。冻结页面推广。不要重写 PR、AR、音频、移动端或全局主题。

旧版 8434072a 的 widgets/control.rs 使用紧凑 20、普通 24。现版是紧凑 28、普通 24、宽松 32，right_panel.rs 的注释仍写 20。UI Kit 又分别定义 32 高控件、48 高属性行和 64 高设置行。三处同时决定密度，改一个常量不会统一。建议先恢复旧控件基准，以下是需用真实三分栏验证的首版目标，禁止全局替换数字。

|区域|控件与排版目标|验收重点|
|---|---|---|
|右栏三分屏|20 高控件，普通行步长 24，组间 8，标题到首行 4|每块独立滚动，记录可见完整行数和到达末项所需滚动量|
|普通弹窗和列表|24 高控件，步长 28，连续项不逐行加线|输入命中与背景一致，末行完整可达|
|设置|24 高控件，单行步长先试 32，组间留白与分割线只计一次|仅独立语义组之间用线，不为解释文字预留空行|
|原生子窗|沿用 chrome/dialog.rs 和 theme::TITLE_BAR_H 的 32 基线|分别测系统按钮、标题、关闭命中区、拖动区，不改窗口总高掩盖溢出|

标签、当前值、可操作文本使用正常正文。次要色只给单位、元数据和非必要状态，禁用色只给确实不可操作项。小字仅用于辅助元数据。去掉新加的控件下操作提示，必要说明走已有 hover。开关用于立即生效的二态设置，复选框用于纳入条件和独立勾选，互斥值用选择器，动作用按钮。标签居左，数值列右对齐，按钮文案、图标和单行输入垂直居中。高字体缩放下按实际字形测量并让同组同步扩高，不裁字。对窄栏先保证编辑区域可操作。

## 最高风险是编辑语义被样板覆盖

以下路径相对 crates/yinhe-egui/src。

1. right_panel.rs:164–191 根据是否选中非指挥轨直接选择 UI Kit。它跳过 right_panel/info_panel.rs 的 Anchor 分发和 automation_drag_ghost。原 track.rs 根据轨道类型展示不同字段，包含 AP 端口和通道。新 ui_kit/inspector_page.rs 只有名称、LC/AP 和颜色。不要把展示用的 LC/AP 二选一当作完整路由。
2. inspector_page.rs:320–335 点击色块只在固定 RGB(242,193,78) 和默认色之间切换。第 441–465 行把结果写回模型及撤销栈。第 422–430 行改名直接写入模型并增加 revision，此路径看不到旧名称行失焦提交撤销的逻辑。另有与示例字符串 Track 1 比较的变更判断。先恢复原业务入口，验证改名一次撤销、重做、任意颜色、取消不改工程、路由和自动化锚点，再把纯展示组件接回。不得保留两套生产编辑器。
3. dialogs/settings.rs:131–142 在外观且搜索为空时走 show_appearance_page，其他情况走 show_category_page。搜索分发另见 dialogs/settings/search.rs 和 appearance.rs。同一设置可能因进入方式不同而换控件、提交时机和布局。收回到单一字段实现、单一滚动壳，逐项核对配置读写和取值范围。不得用演示默认值覆盖用户设置。

## 布局问题及验证

|症状|代码发现|修复方向及必须验证的结果|
|---|---|---|
|外观页无法滚动|确认 settings_page.rs:289 起的独立外观页用固定 129、384 高分组和手算 64 步长，只有通用路径第 683 行有 ScrollArea。裁切不能产生滚动范围|固定标题和导航，正文用通用滚动壳，按实际内容回报总高。小窗、放大字体、搜索进入和返回均能滚到 LOD 再回到首项|
|音轨属性不可滚动|外侧已有 ScrollArea。inspector_page.rs:186 使用 new_child，子控件消费的高度未向父 UI 登记。egui 0.38 的 Ui::new_child 文档明确此 API 不分配父级空间|恢复原字段路径后验证父内容高度。确需子 UI 时用自动登记空间的 scope 或显式登记一次实际内容矩形。不得再嵌一层滚动区。三栏分别滚动，邻栏偏移不变|
|右栏组距越排越大|inspector_page.rs:191 设置纵向间距 18，draw_section 另加 7。既有 Track 图中三卡片相对旧设计稿顶部偏差约 18、34、50。待测具体贡献|仅父容器决定相邻项间距，子组不追加尾部空白。测相邻边界和末行累计误差，不以旧图的大行高为目标|
|DPI、字号拖动时滑条移动|settings_page.rs:395、456 的百分比用 typography::text_colored，按 galley 实际宽度占位。右向左排版时先排重置和百分比再排滑条，预算 34 不代表实际保留 34。另一条 appearance.rs 已有定宽 value_text。controls.rs:867、883 指针按全宽映射，圆心却在两端限位|一次确定滑道、百分比、重置三个矩形。用当前字体测所有可能百分比最大宽度。指针和值共用同一有效滑道并保留抓取偏移。拖动只预览，释放提交一次。跨 99/100、109/110、199/200，正反慢拖、停住、端点、重置和字体缩放均测。提交前滑道两端及重置位置不变|
|主题三色块阶梯错位|dialogs/settings/theme.rs:82–160 在 horizontal 中连续 allocate_ui_with_layout，再嵌 horizontal 和 vertical。请求 40 高不保证实际内容不增高。具体偏移来源待测|记录三次分配前后的 cursor、min_rect、色块中心、两行基线。一次分配整行，以同一 y 生成三列；色块共用中心线，两行文字分别共用基线。长翻译和非整数缩放复测，禁止每列手调 y|
|macOS 红绿灯错位|settings_page.rs:51 写死 38，706 行测试锁定 38；chrome/dialog.rs 使用 32。其他子窗和原生按钮实际位置待测|让平台壳单独负责标题、拖动、系统按钮保留区与内容起点。用 macOS 真窗口截图核对，离屏图不可替代。保留其他窗口原有尺寸（`c6855a67` 已按平台分配左右控制区、标题居中并统一 32；`titlebar_layout`、`dialog_titlebar_*` 离屏测试通过，真窗口红绿灯核对未测）|
|搜索提示偏下|controls.rs:480–504 编辑器使用 inner，提示却从 inner.min 延伸到外框底边。typography::paint_line 按传入矩形中心绘制，提示中心下移了底部留白的一半|提示、编辑态和光标共用文字槽，图标与快捷键预留独立宽度。测空值、输入、清空后位置|
|Popup 双底双框和下拉文字截断|compat.rs:264 在 Popup 内再画带描边的 Frame；本地 egui containers/popup.rs:654 默认已绘 Frame::popup。另有 controls.rs 的 combo_box。固定宽度和图标预算需逐入口测|一个 Popup 只有一层视觉外壳，遵守无新增边框规则。优先复用 widgets/combo.rs。先扣内边距和箭头，常用选项必须可读，长值提供完整文本访问。菜单宽度独立测量并限制在屏幕内，长列表可滚动|

## 原控件保留清单

原 widgets 下 switch、checkbox、combo、slider、stepper、numeric_input 仍在，部分辅助方法已删。按 Git 历史恢复必要行为，不整目录回退。评判复用的依据是实际输入行为、可访问性和一致的尺寸契约。先比较下列三套入口，再保留每种控件的一套实现。

- widgets/switch.rs 的 animate_switch 区分用户操作和页面切换，另有测试。ui_kit/controls.rs:655 的开关直接按布尔值绘制。复用旧动画和稳定 ID，测点击中间帧、结束帧和切页无误动画。
- widgets/stepper.rs:184、numeric_input.rs:35、96 有无框编辑与中文句号解析。ui_kit/compat.rs:382、529 重新包 DragValue，未继承解析器，背景叠加有浅色可读性风险。controls.rs:1080、1179 的数字中部只绘文字，外观页最小边框宽度用后一条路径。统一复用真正可编辑的数字控件，覆盖点击输入、拖动、加减、中文 0。75、负数、后缀、步长、精度、最大最小值、Enter、Esc、失焦、禁用与键盘焦点。到边界再点不得误报 changed。
- compat.rs 只做参数翻译。禁止在适配器内再造一套绘制、输入、弹窗及尺寸。原控件可逐步接入共享字体、颜色和矩形。完成调用点迁移与行为测试后删除重复路径。中文浅色 Channel 的数字背景、Mute / Solo 的开关辨识、音频页英文副标题、Selection 的英文组名和 Track 硬编码中文都要复核。

## 布局契约与防回归

1. 先测量文字和不可压缩控件，再一次计算所有兄弟的矩形，最后绘制与交互。读数变化不得改变相邻拖动目标。逻辑尺寸只缩放一次，边界由共同原点换算到物理像素。滚动、裁切、命中、选中背景必须使用同一份几何。
2. 每层明确谁占位、谁负责间距、谁画背景、谁拥有滚动。不要把外层 item_spacing 传到内部输入组。外框、文字槽、可点击区、行步长分别测。局部布局可用 egui；复杂多列用纯函数槽位计算（`compute_slots`、`filter::layout_trial::flex_slots`、`picker_layout_trial::slots`）。Taffy 已在 `f1918f3e` 移除，不保留通用布局树；槽位不能代替 egui 的内容高度、焦点和滚动登记。无需新生态。
3. app/gallery.rs:283–291 在 7d071f27 中删除间距断言，仅打印结果。先恢复邻行等距、依据批准规格的绝对步长、首末累计偏差、悬停命中及末项完整可达。用稳定 ID 和行矩形，另测真实文字中心。100/125/150/200% 下逐边与共同原点预期相差至多 1 个物理像素，允许分数缩放造成相邻行相差 1 个像素。不得通过放宽、忽略或改参考图消除失败。
4. 先用真实生产入口制造失败，再修后复跑。记录事件、状态、控件矩形、内容高、视口高和滚动偏移；仅检查图片存在、控件调用数或测试总数不算验收。按 desktop-gallery-qa.md 和 desktop-ui-acceptance.md 留同状态深浅色、中文英文、窄窗、三分栏证据。旧图仅作参考，批准新的紧凑样板后再换基准。原生窗口未测必须写明。
5. 只有一位执行者写共享控件和分发路径。每批独立提交、复核后再推广。记录原行为、红绿测试、实测偏差、未覆盖项和提交号。无需预先开发完整调试器或设计变量生成器。

## 可直接复制给 OpenCode / DeepSeek 的提示词

> 请先读 AGENTS.md、docs/2026-12/desktop-ui-recovery.md 和 desktop-ui-acceptance.md。执行桌面 UI 恢复，基线 7d071f27，先查当前 HEAD 和并行修改，保留无关工作。最新用户明确拒绝大行高、双层控件、擅改标题栏和损失原交互。不要再批量换皮，不要全量回退，不要另造控件库。不派并行写入共享文件的子任务。
>
> 第一批只恢复 Track 生产编辑与独立滚动。先在真实右栏入口复现普通轨选中时的自动化锚点、端口通道、取色器、改名撤销和小高度滚动问题。复用原分发与原编辑逻辑，移除生产演示分支。验证编辑、撤销、重做及取消，三栏滚动互不影响。分独立问题提交。交付第一批后暂停供主对话复核，未批准不批量迁移。不得把参考配色或演示值写入工程。
>
> 后续按主对话逐批授权执行。第二批合并外观与搜索入口、恢复滚动、固定 DPI 和字号滑道、恢复 Popup 行距断言。第三批恢复原开关动画、数字编辑与中文解析，清理双重背景和 Popup，测组合框长文本。第四批做三分栏紧凑密度、主题三列同基线、搜索提示居中和原生标题栏。第五批核对中英、深浅色、缩放及剩余页面，删除已验证可替代的重复代码。每批以本方案相应章节为验收项，发现新回归立即记入失败清单。
>
> 每项先写能暴露原问题的生产入口回归测试，再改实现。遵守项目 fmt、定向 clippy、测试时限及中文提交规范。禁止降低断言、跳过失败、改基准自证通过。报告只给提交号、前后实测数据、截图路径、测试命令与结果、遗留风险。主对话负责独立复核和最终打包。若机器无法验证原生交互，明确标未测。

## 恢复状态（2026-12-17，标题栏与 Taffy 移除后）

以下状态以实装提交与自动化测试为准；离屏结果不等于实机验收，实机项单列未测。

| 条目 | 状态 | 提交 / 证据 |
| --- | --- | --- |
| 编辑语义被样板覆盖（右栏 UI Kit 分流、inspector_page 样板、设置外观分流） | 已解决 | `a0862158`、`4d5759b0`；`inspector_page.rs` 已随 `77651796` 删除；`right_panel::track_recovery_tests` 8 项、`appearance_page_reachable_from_search_and_nav_identically` |
| 外观页无法滚动 | 已解决 | `4d5759b0`；`appearance_page_scrolls_at_small_height`、`settings_all_categories_scroll_to_end_at_small_height` |
| 音轨属性不可滚动 | 已解决 | `a0862158`；`track_panel_scrolls_at_small_height_to_last_row`、`three_track_columns_scroll_independently`、`identical_panel_kinds_keep_independent_scroll_state` |
| 右栏组距越排越大 | 已解决 | `a0862158`、`0b8132f7`；`track_panel_uses_d5_compact_density`；18px 间距与 7px 补白随样板删除 |
| DPI、字号拖动时滑条移动 | 已解决 | `4d5759b0`、`c13b33f6`；`dpi_slider_geometry_stable_across_value_digits`、`dpi_slider_commits_once_on_release`、`reset_slot_fits_long_localized_labels` |
| 主题三色块阶梯错位 | 已解决 | `b939292c`；`theme_color_swatches_share_center_and_baselines` |
| macOS 红绿灯错位 | 部分解决（离屏） | 标题栏统一 32（`0b8132f7`），弹窗正文起点与标题栏一致（`18bbd789`），按平台分配控制区与标题居中（`c6855a67`）；`chrome/titlebar_layout.rs`、`ui_kit::components::tests::dialog_titlebar_*`、`tabs_reserve_right_window_buttons_only_on_other_platforms`；原生红绿灯位置与点击需实机截图核对，未测 |
| 搜索提示偏下 | 已解决 | `7febc433`；`search_placeholder_centered_with_input_text` |
| Popup 双底双框和下拉文字截断 | 已解决（离屏） | `9e55fd8c`、`020ca004`；`combo_popup_has_single_background_and_no_extra_border`、`combo_text_not_clipped` |
| 原控件保留清单（switch 动画、数字输入与中文解析、stepper） | 已解决 | `9e55fd8c`、`81751025`、`53886f8c`；`switch_animates_on_user_click_and_skips_on_programmatic_change`、`number_field_accepts_typed_text_including_chinese_period`、`numeric_field_keeps_row_cursor_after_itself`、`stepper_keeps_row_cursor_after_itself` |
| 布局契约：图册间距断言 | 已恢复 | `d8a5c77b`；`GalleryEnd` 基准组邻行等距、步长 28、累计偏差与末项可达断言 |
| 图册矩阵与高 DPI 模拟 | 已修复 | `8e8fb388`（右栏三分栏）、`0c2fcc9c`（高 DPI 不再裁弹窗）；12 组矩阵记录见 `docs/2026-12/desktop-ui-acceptance-2026-12.md` |
| 展示样板与重复实现清理 | 已解决 | `77651796`；删除 `ui_kit/inspector_page.rs`、`ui_kit/showcase.rs` 与无生产调用的布局/组件/compat/令牌项，移除 `#![allow(dead_code)]`；Taffy 依赖已移除（`f1918f3e`），设置页与布局试验改纯函数槽位 |
| 44 页验收 | 待复核 / 未验收 | 执行者已完成结构、几何、交互、适配自查；视觉项缺同状态设计稿与叠图记未测，等待独立复核（见 `desktop-ui-acceptance-2026-12.md`） |
| 实机场景：原生标题栏/红绿灯、多屏、真实 DPI、系统输入法、release `.app` 实机点击、Android/iOS | 未测 | 本轮仅离屏 egui_kittest 与图册；未实机点击 |
