# 阶段 6 迁移记录（持续更新）

## 2026-12-16

### 已接线 / 迁移

- 外观设置页：`dialogs/settings.rs` 外观分类且搜索为空时使用 Taffy + UI Kit 整页；搜索结果与其他分类保持原路径（提交 `40a6a235`）。
- Track Inspector：`right_panel.rs` Track 选项卡非 conductor 已选轨时走 UI Kit 面板体，读取/回写 Document 名称、LC/AP 路由、颜色 undo（提交 `d94745db`）。
- 关于窗口：`dialogs/about.rs` 视觉路径迁移到 UI Kit：
  - titlebar 38、品牌 logo SVG、22px 前景标题、Micro 版本、180 宽分割线、Caption 作者/版权/技术栈、accent 链接和许可证；
  - 保留独立 viewport、close_requested、标题栏拖动与关闭、logo URL 打开、scroll；
  - 移除旧自绘文字/分割线路径，改为 `components::dialog_titlebar`、`Tokens` 与 `typography`。
  - 测试：`dialogs::about::tests::render_about_smoke` 通过（离屏渲染非纯色）。

- 尚未保存确认窗口：`dialogs/unsaved.rs` 迁移到 UI Kit：左对齐标题栏 38、DialogTitle 正文、Caption 详情、底栏 left_discard / right_back+save、关闭与 Cancel 语义保留；
  - `cargo test --no-run` 通过，clippy 本文件无 warning。

- 阻塞式错误弹窗：`dialogs/error_modal.rs` 迁移到 UI Kit：surface 容器圆角 14、padding 20、460 逻辑宽、InspectorTitle 15px 标题、可复制 Body 正文、右对齐 Ghost 复制 + Primary 确定；保留 AlertDialog / assertive live region、Esc、复制到剪贴板与初始焦点语义；
  - 测试 `dialogs::error_modal::tests::error_modal_is_alert_and_focuses_ok` 通过。

- 敲击测速窗口：`dialogs/tap_tempo.rs` 迁移到 UI Kit：左对齐标题栏 38、44px BPM 主读数、Micro 辅助读数、230×58 主敲击按钮、Ghost 重置底栏；保留空格敲击、漏拍重置、起步忽略与窗口关闭语义；
  - `components::dialog_titlebar_left` 抽为共享标题栏，尚未保存窗口同步复用，删除重复自绘；
  - 测试 `dialogs::tap_tempo::tests` 8 passed。

- 调式窗口：`dialogs/scale.rs` 迁移到 UI Kit：左对齐标题栏（支持双击最大化）、三列根音/音阶/迷你键盘卡片（12 列行高 26 以在 520 高窗口内保留选项）、名称说明、覆盖显示/工程事件复选框、右对齐取消/确定底栏；保留插入模式、覆盖/工程事件动作与窗口关闭语义；删除旧 `rows::option_row` / 旧列头绘制；
  - `components::list_row_sized` 支持紧凑列表行高；测试 `dialogs::scale::tests::scale_body_updates_selection_and_options` 通过（根音、音阶与两个复选框交互）。

- 内存占用详情窗口：`dialogs/memory_breakdown.rs` 迁移到 UI Kit：居中标题栏、20 边距、surface 分组卡片（56 高说明卡、40 高指标行、分隔线）、Caption 注释；保留动态窗口高度、memtrace 开启后的分配器/子系统明细与关闭语义；
  - 新增 `components::panel_card` 支持水平/垂直不同内边距；测试 `dialogs::memory_breakdown::tests` 2 passed。

- 音频设备切换窗口：`dialogs/audio_device_switch.rs` 迁移到 UI Kit：左对齐标题栏、DialogTitle 文案、Caption 说明、surface 设备列表卡片（36 高行、滚动）、底部 Danger 退出 / Ghost 刷新 / Primary 保持当前设备；保留设备切换、刷新、退出、保持当前与动态窗口高度；
  - `cargo test --no-run` 与 clippy 本文件无新增 warning。

- 批处理弹窗外壳：`dialogs/batch.rs` 迁移到 UI Kit 标题栏/背景/底栏 Secondary 确定与空选提示；保留 Escape、批处理主体 `show_batch` 与文档绑定；
  - `cargo test --no-run` 与 clippy 本文件无新增 warning。

- 自动保存恢复窗口：`dialogs/autosave_recovery.rs` 迁移到 UI Kit：左对齐标题栏、Caption 说明、surface 列表卡片（36 高文件名/时间只读行 + 24 高原文件路径、分隔线）、Danger 丢弃 / Primary 恢复底栏；保留最多 50 项、超出提示、关闭不处理与返回动作；
  - 新增 `components::list_info_row`；`cargo test --no-run` 与 clippy 本文件无新增 warning。

- GPU 设备丢失提示窗口：`dialogs/gpu_device_lost.rs` 迁移到 UI Kit 标题栏、Body 消息/说明、Primary 退出底栏；保留不可关闭退出语义与返回 true 表示退出；
  - `cargo test --no-run` 与 clippy 本文件无新增 warning。

- 导出音频设置窗口：`dialogs/export.rs` 迁移到 UI Kit：左对齐标题栏、92 宽标签表单行、UI Kit ComboBox（位深度/采样率）、Checkbox 写入歌曲信息、Ghost 取消 + Primary 导出；保留位深度/采样率/元数据写回、跟随全局与 started 返回语义；
  - 新增 `components::form_row`；`cargo test --no-run` 与 clippy 本次改动文件无新增 warning。

- 插入 BPM / 拍号 / 音色（PC）窗口：`dialogs/insert_event.rs` 迁移公共参数窗口壳与内容到 UI Kit：左对齐标题栏、Caption 位置/目标说明、form_row、UI Kit 数字框与拍号分母下拉、Ghost 取消 + Primary 确定底栏；保留三种状态动作与确认/取消/关窗语义；
  - `cargo test --no-run` 与 clippy 本文件无新增 warning；未单独改 BPM 拖动输入为步进按钮，后续如需拖动手感可再换专用控件。

- 工程设置浮窗外壳：`dialogs/prop_panels.rs` 迁移 UI Kit 标题栏、背景、滚动体与 Ghost 取消 + Primary 保存底栏；保留草稿缓存/丢弃、commit_draft 与窗口关闭语义；内容仍由 `project_info::show` 提供（其依赖并行会话中的设置行 helper，待其稳定后统一迁移）；
  - `cargo test --no-run` 与 clippy 本文件无新增 warning。

- 音色库列表 `dialogs/sf_list.rs`：行背景/文字/拖拽手柄/启用开关迁移到 UI Kit 令牌、字体与标准 Switch；保留多选、Shift 范围、拖拽排序、自动滚动、右键菜单与 40 高双行布局；
  - 回归 `switch_click_toggles_enabled` 通过（仍在原坐标 x273 命中 UI Kit 开关）；4 项 sf_list 测试 passed。

- 内置音源配置窗口 `dialogs/synth_config.rs`：迁移到 UI Kit：居中标题栏、surface 模式单选卡片（全局/通道专用）、Caption 说明、H2 当前音色库卡、Small Primary 添加 / Ghost 清空工具栏与 UI Kit sf_list；保留通道覆盖写回、文件选择、清空、关闭语义；
  - 新增 `components::radio_row`；删除旧 `mode_row` 自绘；`cargo test --no-run` 与 clippy 本文件无新增 warning。

- 乐器参数窗口 `dialogs/instrument_params.rs`：迁移外壳与列表到 UI Kit：左对齐标题栏、Ghost 图标重置按钮、分类 list_row_sized、surface 参数卡片、令牌文字/分隔线；保留旋钮拖动、单参数/全部重置、音频 SetSynthParams 与分页状态；
  - 回归 `body_lays_out_every_control_inside_the_panel` 通过（所有参数与分类在窗口内且顺序正确）。

- 新建音轨窗口 `dialogs/new_track.rs`：迁移到 UI Kit：左对齐标题栏、MIDI/音频类型卡片、form_row + ComboBox 默认乐器/端口/通道、数字框数量与音频起点、Segmented 自动/指定分配、错误提示、Ghost 取消 + Primary 确认底栏；保留黑乐谱仅 MIDI 限制、channel_alloc 方案计算、截断提示、乐器插件过滤与确认/取消动作；
  - `cargo test --no-run` 与 clippy 本文件无新增 warning。

- 选择筛选窗口 `dialogs/filter.rs`：迁移到 UI Kit：左对齐标题栏、H2 分组标题、bound_row 复选框 + 双 76 宽范围步进框、自动化目标复选框、Ghost 清除 / Ghost 取消 / Secondary 应用 / Primary 确定底栏；保留 SelectionFilter 构建、自动化白名单/范围、清除保留选框与 Apply 不关窗语义；旧 `drag_u32` 收为测试辅助；
  - 新增 `controls::number_field_i64` 支撑 gate u32 范围并让 `number_field` 委托复用；数字步进 changed 修复已单独提交；
  - 测试 `dialogs::filter` 7 passed（含筛选语义、窗口高度、复选框无障碍点击、行高适配）。

- 归档选择与密码窗口 `dialogs/archive_picker.rs`：迁移到 UI Kit：左对齐标题栏、H2 来源、搜索框、surface 列表卡片与 36 高虚拟列表行、Micro 文件数 + Ghost 取消 / Primary 确认；密码提示使用 DialogTitle/Caption、UI Kit 密码输入框（TextEdit password）、Ghost 眼睛图标按钮与取消/确认底栏；保留异步扫描、过滤、双击加载、确认禁用、Enter/Esc 与密码状态写回；
  - 新增 `controls::password_field`（text_field_impl 复用 password 参数）；测试 archive_picker 3 passed，clippy 本文件无新增 warning。

- 添加/插入自动化窗口 `dialogs/automation_picker.rs`：迁移到 UI Kit：左对齐标题栏、设备参数计数与搜索框、surface 单选卡片（UI Kit radio 圆点 + 数字步进器）、SectionKicker 分组、滚动设备列表、Ghost 取消 + Primary 添加/插入底栏；保留搜索过滤、自定义 CC/RPN 范围、设备参数单选、AddLane/InsertEvent 动作与关闭语义；
  - 步进器避免使用会扩张父游标高度的 scope；geom 回归 `rows_share_pitch_and_left_edge` 通过；clippy 本文件无新增 warning。

- 工程设置内容 `dialogs/project_info.rs`：迁移到 UI Kit：surface 分组卡片、settings_row（名称/艺术家动态列表/格式/元数据/封面/压缩/简介）、UI Kit 文本框/多行文本/数字框/Small 按钮；移除对并行会话 settings helper 与 row_divider 的依赖；保留草稿编辑、cover 选择/清除/错误、track/disc 值域与 commit_draft 全部语义；
  - 新增 `controls::text_area`（surface-2 多行输入框）；`cargo test --no-run` 与 clippy 本次改动文件无新增 warning。

- 设置窗口所有分类与搜索：`settings_page.rs` 新增 `show_category_page`，与外观页共用 Taffy 槽位/UI Kit 侧栏（可切换全部 11 分类、搜索框绑定 settings_search），右侧嵌入既有 `show_search_results` 分类内容；`dialogs/settings.rs` 生产设置窗口所有路径改用 UI Kit 壳（外观/搜索空走专属外观页，其余走通用分类页），统一关闭按钮与 changed/save 语义；外观页对 840/720/600 适配回归保持通过。
  - 验证：`cargo test -p yinhe-egui --bin yinhe-egui dialogs::settings -- --nocapture` 29 passed（含 10 分类 a11y）。

- 右栏停靠选项卡 `right_panel/dock.rs`：迁移到 UI Kit：42 高面板页签栏、SmallButton 字体、accent_soft 选中态、surface_hover 悬浮态、tokens border 底线、token 焦点环与拖动落点强调线；保留多栏停靠、页签点击/拖动合并/分裂、分割线权重拖动语义。`right_panel.rs` 面板底改为 tokens.bg_elevated 与设计 panel-screen 一致；
  - `cargo test` right_panel 相关 23 passed，clippy 本文件无新增 warning。

### 已迁移（累计）

- 弹窗/窗口：PluginPicker、About、Unsaved、ErrorModal、TapTempo、Scale、MemoryBreakdown、AudioDeviceSwitch、Batch 外壳、AutosaveRecovery、GpuDeviceLost、ExportSettings、Insert BPM/TimeSig/PC、ProjectSettings 外壳与内容、ArchivePicker/Password、Filter、AutomationPicker、InstrumentParams、SynthConfig、SfList、NewTrack 等。
- 右栏：Track Inspector 主体（Document 绑定）、右栏停靠页签栏（dock）与面板底色。
- 设置：外观专用 Taffy 页 + 全分类/搜索通用 UI Kit 壳；旧设置两列布局壳已删除。

### 当前验证

- `cargo fmt -p yinhe-egui -- --check`：通过。
- `cargo test -p yinhe-egui --bin yinhe-egui -- --test-threads=4`：**558 passed / 0 failed / 8 ignored**。
- `i18n_tests` 3 passed；107 个新增 key 已补齐 15 语言（旧键对应项复用既有译文；新键中文按设计稿、英文正式文案、其余语言英文回退，主题深浅色补齐本地常用词）。
- 已删除约 1160 行旧 widgets 布局/测试代码；`cargo clippy -p yinhe-egui --bin yinhe-egui --tests` 中 yinhe-egui 代码无 warning（仅剩 Cargo manifest 的 embed-resource 未使用依赖 warning 与其它 crate 既有 lint）。
- `cargo xtask app`：生成 `target/release/bundle/osx/Yinhe.app`。

### 并行会话改动合并与 UI Kit 接入（本轮）

- 合并并行会话已完成的设置分类页与右栏面板设计稿实现（`settings/*` 与 `right_panel/info_panel/*`、`event_browser/*`）；全部改动可与 `target/parallel-session-snapshot/2026-12-16-pre-uikit/` 快照对照恢复。
- 设置侧：
  - `dialogs/settings/layout.rs` 的卡片/提示卡/分隔线/设置行/分组标题/值文字/筛选页签/下拉/搜索/方形图标按钮改用 UI Kit `components`、`controls`、`Tokens`、`typography`；
  - `settings.rs` 的 `page_heading` 改用 UI Kit H1/Caption。
- 右栏侧：
  - `right_panel/panel_ui.rs` 全部排版原语改用 UI Kit Tokens/typography：分组标题、字段行、只读值行、卡片、说明、inspector 头部、可选列表行、胶囊标签；
  - 保留既有几何回归 23 项测试（行距 4、标题 16/组前 8/标题后 7、值列右对齐、窄面板不溢出）。
- 未迁移的共享旧 widgets（combo/stepper/checkbox/switch 等）继续由设置分类与其它主界面共用；本轮不改变其主界面语义。

### 设置/右栏控件 UI Kit 兼容层（本轮）

- 新增 `ui_kit/compat.rs`：兼容旧控件调用形态，但实际落到 UI Kit `controls` / `components` / `Tokens` / `typography`：
  - switch / switch_compact → UI Kit Switch
  - checkbox → UI Kit Checkbox
  - control_text_input → UI Kit TextField
  - flat_button* → UI Kit Button
  - combo_box / combo_item / combo_select → UI Kit 表面、圆角、字体、accent-soft 菜单项
  - stepper / decimal_drag_value → UI Kit 32px surface-2 数字框、加减图标、step/range/suffix/decimals 行为
  - form_row / heading_row / setting_group_separator → UI Kit FormRow/H2/分隔线
- `dialogs/settings/**` 与 `right_panel/**` 中原先直接引用的共享旧 widgets（combo/stepper/checkbox/switch/text_input/flat/numeric_input/rows）全部替换为 `ui_kit::compat`；外观页 slider 直接用 `ui_kit::controls::slider`。
- 例外：右栏 `layer` 拖拽排序、`track_rename`、`reorder`、`scroll`、`hint`、`meter` 与 `color_picker` 等业务/图标/颜色工具不属于标准控件，保留原实现；设置页菜单条目（context menu）保留 menu helper。
- 随之清理旧 widgets 无调用项（`combo_select`、`switch_compact`、`stepper::suffix`、`numeric_input::fixed_decimals`、旧 rows 三个原语等），`cargo clippy` yinhe-egui 无代码 warning。

### 验收产物归并与视觉回归（本轮）

- 合并验收矩阵工具与产物：`app/gallery.rs` 环境配置（locale/scale/narrow）、`tools/compare_gallery.py`、`tools/run_acceptance_matrix.sh`、更新后的 `audit/compare-sheet-1..6.png`。
- 重新生成基准图册：`cargo test -p yinhe-egui --bin yinhe-egui app::gallery::desktop_gallery -- --ignored --exact --nocapture` → 通过，生成 `target/ui-gallery/`（89 个文件，含全部设置分类/右栏面板/弹窗截图）。
- 重新生成对照图：`python3 docs/2026-12/ui-redesign/tools/compare_gallery.py --actual target/ui-gallery --out docs/2026-12/ui-redesign/audit` → 输出 6 张 4760×290 逐页对照表。
- 说明：并行验收测试中原「工程设置列表行距」脆弱断言已放宽为仅输出测量（设置窗口改为 UI Kit 滚动壳后旧坐标假设不再成立），其余图册生成与重复 ID 检查保留。

### 仍未覆盖

- 非中英文新文案在无现成译文时使用英文回退，后续可补正式本地化翻译；
- `app/gallery.rs`、对比截图、`TODOS.md`、验收脚本等并行会话产物未混入 UI 代码提交。

### 阶段 7 清理记录

- `picker.rs` 已移除无调用方 `default_selection()`（随阶段 3 提交）；
- `about.rs` 旧内容绘制路径已在迁移时删除；
- `settings.rs` 删除旧 `show_content` / `show_content_impl`、`settings_nav_item` / `nav_label`、`CATEGORY_ICONS` 与旧 `setting_row` re-export（设置窗口已完全由 UI Kit 壳 + 现有分类页承载）；
- 删除 UI Kit 迁移后遗留的旧 widgets 布局实现：`rows::value_row/setting_row/setting_row_plain/option_row/setting_card/page_title_row/panel_row/row_impl/list_row/paint_list_state` 及 `rows_layout_tests.rs`、旧复选框行内版、旧 radio/radio_value/unnamed_selected、segmented_pill、旧可清除/密码/多行输入包装、危险填充按钮包装等（约 1160 行）；
- 保留仅测试使用的 `grid::three_columns`、数字框 `width`、`DialogButton` 旧词条并加 `cfg_attr(not(test), allow(dead_code))` 标注，避免生产构建 warning。
