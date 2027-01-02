# 编辑 HUD 实施进度

本轮起点：`38f3b35a3e8fda7cbf2caa8ff509a11080efa5fc`（分支 `master`）
规格：`docs/2027-01/edit-hud-plan.md`；目标：`docs/2027-01/opencode-edit-hud-goal.md`

## 开工前仓库状态（H0.1）

- HEAD：`38f3b35a3e8fda7cbf2caa8ff509a11080efa5fc` `docs(ui): 明确编辑 HUD 分阶段实施与验收范围`
- 并行未提交改动（其他会话，禁止纳入本任务提交或覆盖）：
  - `TODOS.md`
  - `crates/yinhe-editor-core/src/audio_settings.rs`
  - `crates/yinhe-egui/locales/*.yml`（15 个语言文件，各 +2）
  - `crates/yinhe-egui/src/app.rs`
  - `crates/yinhe-egui/src/dialogs/settings.rs`
  - `crates/yinhe-egui/src/dialogs/settings/constants.rs`
  - `crates/yinhe-egui/src/dialogs/settings/render.rs`
  - `crates/yinhe-egui/src/theme/colors.rs`
  - 未跟踪：`docs/2026-12/spec-mirinae-vision-2.md`、`docs/2026-12/spec-mirinae-vision.md`、`查AM力度部分ghost的绘制引擎.miora`
- 本轮开始前无暂存内容（`git diff --cached --stat` 为空）。

## 编号进度

| 编号 | 状态 | 提交 | 摘要 |
|---|---|---|---|
| H0.1 | 通过 | 见 `c8cf209ef` 前盘点记录 | 盘点现状、调用链、既有测试与并行改动 |
| H0.2 | 通过 | `c8cf209ef` | release 基线与身份/无变化/历史回归已建立 |
| H0.3 | 通过 | 见下 | 生成量/试听/单位/网格持久化四类清单 |
| H1.1 | 通过（离屏）/未测（真实前台） | `6d864146d`、`46cff542c` | PR 常驻浮岛宿主与持久化 |
| H1.2 | 通过 | `d73d10bb9` | 普通音符字段与表达式/相对拖动 |
| H1.3 | 通过（离屏/状态）/未测（真实前台） | `f3a0c1999` | 侧栏共享、快捷键/菜单/主题/可访问性复核 |
| H2.1 | 通过（状态）/未测（真实前台） | `d7f90f323`、`380994569` | 新建默认值/草稿/激活/多选/混合子集 |
| H2.2 | 通过（状态） | `d7f90f323`、`380994569` | 网格/对齐/占空比%/力度/渐变定向编辑 |
| H2.3 | 通过 | `d7f90f323`、`380994569` | 无物化生成量/预计量/视口窗口预览 |
| H2.4 | 通过（自动/离屏）/未测（前台目检/听感） | `9a39899c4`、`d7f90f323` | 画布绘制、复制/镜像、保存重开、可逆栅格化与离屏截图 |
| H3.1 | 通过（状态/离屏）/未测（真实前台） | `f57ebf253`、`15b5423cb`、`cd09bcb3a` | 浮岛非模态类人化：锁定目标/固定种子/对比/试听/取消/一次应用 |
| H3.2 | 部分通过（状态/事件规划/引擎会话）/未测（真实前台听感与人工操作） | `15b5423cb`、`263727197`、`8146933b4` | 试听规划去重、取消停止、旧目标/版本拒绝、走带与试听互斥；真实播放听感未测 |
| H3.3 | 部分完成（原手势保留；HUD 参数反馈与精确编辑待决策） | 见下 | 时间渐变/Riff/切分原入口已非模态且等价回归通过，但未接 HUD 参数反馈/双向联动；量化命令不存在登记待决策 |
| H3.4 | 部分通过 | `15b5423cb`、`263727197` | 清理旧模态路径、单预览门控与回归 |

## 详细记录

### H0.1 现状盘点
- 状态：通过
- 现状与调用链（基于 HEAD `38f3b35a3` 源码核对）：
  - 选区摘要：`selection/panel.rs::compute` 每帧现算 `summarize_selected`（`batch_ops.rs`），全选计数有 O(1) 快路径，但 uniform 字段遇差异提前退出；侧栏信息、批处理弹窗各自调用，无共享缓存，无 min/max 范围字段。
  - 批处理：`dialogs/batch/panel.rs` 复用 `parse_num_expr` + `Document::apply_note_field_edit`；字段力度/Gate/Key/起点；表达式支持链式赋值/加减乘除/百分比与 `=` 公式（`v` 为原值）。发现批处理提交直接 `push_undo`，未调用 `finish_history_change` 和音频通知（旧路径仍保留完整入口，HUD 走 `with_undo_result`）。
  - 区域：模型 `MirinaeRegion` 已支持 `RegionGrid{step_ticks,align,gate}`、`VelocityGradient::{Fixed,Linear,Row}`、力度，`.yin` 第 7 段 v2 与剪贴板 v3 已持久化；`generated_stats/generated_note_count_before` 可无物化统计。草稿 `RegionDraft` 仅有几何/links/velocity/ppq，尚无 grid/渐变参数与默认值；菜单预设只覆盖 4 种网格 + 3 种力度预设。区域工具只挂 `Tool::Line`，草稿有局部撤销历史；快速创建/闭合提交路径已接。
  - 类人化：`dialogs/humanize.rs` 为模态弹窗，打开生成 UUID 种子，调参保持种子；确认走 `apply_humanize_dialog` → `humanize_selected_with_seed`；无实时预览/原始对比/试听。同窗同文档取消路径在 `dialog_state.rs`。
  - 输入归属：PR 输入用 `view_interaction::pointer_over_popup`（Foreground/Tooltip 层 + Popup + modal 状态），`escape.rs` 分层 Esc，`input_focus::any_text_edit_focused` 跨视口汇总，`input_target::command_target` 统一命令目标；HUD 需接入同一层叠与焦点合同。
  - 视图宿主：主窗 PR 在 `show_pianoroll_split`（`app/layout/content/views.rs`），分离窗在 `app/floating.rs::show_float_pianoroll`，共用 `piano_view::show`；`compute_layout` 计算 `content_rect/music_rect`（避开键盘/标尺/滚动条/面板），HUD 需消费同一有效绘图区。
  - 通知：`with_undo_result` 按 `action_is_notes_only` 选择 `notify_notes_changed` 或 `notify_audio_model_changed`；无变化 `None` 不写历史不通知。
  - 菜单/快捷键：`EditAction` 统一分发；视图菜单在 `chrome/menu_popups.rs::show_view_menu` + macOS 原生 `platform/macos/menu.rs` / `menu_refresh.rs`；HUD 显隐入口两处需同步。
- 既有测试基线：`cargo test -p yinhe-editor-core --lib batch_ops::` 23 passed；`field_edit` 19 passed；`humanize` 22 passed；`mirinae` 4 passed；`cargo test -p yinhe-egui --bin yinhe-egui region_menu` 2 passed；`i18n_tests` 6 passed。既有警告/错误：本轮开工时未发现编译错误；保留其他会话未提交改动，未计入本轮。

### H0.2 release 基线、旧行为样本与回归
- 状态：通过
- 提交：`c8cf209ef`（`test(PR): 固定编辑 HUD 身份、无变化与旧行为样本`）。
- 环境：macOS 27.3 / Apple M5 arm64；本次基准 `cargo xtask bench quick --no-history --rounds 3`（release，1,000,000 notes / 16 tracks）日志 `target/edit-hud/h0-bench-quick-base.log`：`ok=true`、`workload_ok=true`、`stats_rescan_notes=0`；中位 `undo_single=0.017ms`、`redo_single=0.014ms`、`undo_100=1.298ms`、`move_single_commit=0.011ms`、`selection_materialize=1.837ms`、`midi_export_1m=8.972ms`、`midi_parse_1m=6.948ms`。开工时 `target/release/yinhe-egui` 时间戳早于本轮（10:47），作为未改 release 展示基线；真实前台窗口与听感未测。
- 旧行为样本（测试固定）：
  - 力度表达式（两颗 40/80）：`+10 → 50/90`，`x0.8 → 32/64`，`100 → 100/100`；各一次撤销/重做恢复。
  - 固定种子类人化（默认 8ms/6/5%/80/自然，种子 `0x0BAD_5EED_5757_1234`，输入 `(60,100..200,v100)/(64,100..220,v90)/(60,300..420,v110)`）输出 `(60,102..199,v102)/(60,299..416,v107)/(64,102..224,v91)`。
  - 身份/无变化：同轨同 tick 同 key 双音只改显式成员；交叠选框 +10 只应用一次；`+0/x1/-0/=v` 不写历史、不置脏、不推进修订号。
- 新增回归测试名：`hud_batch_velocity_samples_match_legacy_results`、`hud_identity_edits_only_explicit_member_at_duplicate_position`、`hud_overlapping_rects_apply_once_and_leave_bystander_track`、`hud_noop_edit_keeps_history_dirty_and_revision_unchanged`、`hud_humanize_fixed_seed_legacy_sample_is_stable`。
- 验证命令：`cargo test -p yinhe-editor-core --lib hud_`（5 passed; 0 failed）；`cargo clippy -p yinhe-editor-core --lib --tests -- -D warnings` 通过。

### H0.3 能力/单位/生成量/持久化清单
- 状态：通过
- 已支持：
  - 普通音符字段：力度 0..=127 整数（相对拖动现有 `adjust_selected_velocity` 下限 1），Gate = `end-start` tick 且最小 1、上限 `u32::MAX - start`，Key 0..=255（MAX_KEY=255），起点 tick 且保持原 gate。
  - 批处理表达式：链式（`100/+2/-2/x2/*2/×2/2/÷2/20%/x50%`）与 `=` 公式（`v`、`+-* / ^ %`、括号、`| |`、`sqrt/√/abs`、中文句号折算），除零/负数开方/非有限不写入。
  - MIRINAE：`RegionGridAlign::{Grid,RowStart}`、自定义 `step_ticks`、`gate` 占空比 0.05..=1.0（0.5 等），固定力度、二维空间线性渐变与行内渐变、自定义端点；生成量 `generated_stats` 与 `generated_note_count_before` 不物化；区域栅格化、Riff、镜像复制、混合对象删除/移动/复制已有内核与撤销。
  - 类人化：确定性随机（种子+音符身份）、时间 ms/tick、长度 %/tick、力度、和弦同步度、自然/均匀分布、重新随机；`humanize_selected_with_seed` 原子扫描/写回。
  - 持久化：`.yin` MIRINAE 段 version 2（含 grid 与 velocity_gradient，旧 v1 无损读入），剪贴板 v3；无需更改工程格式。
- 可复用：`num_expr::parse_num_expr/apply_ops`、`apply_note_field_edit/adjust_selected_velocity`、`selection::panel::compute`、区域模型与 `generated_stats`、`RegionDraft` 局部历史、`with_undo_result` 通知、`send_note_previews`/`PreviewSessions` 试听会话、`ghost_notes` GPU 预览通道、视图菜单与原生菜单框架、`AudioSettings.layout` 持久化。
- 确需扩展：
  - 选区摘要补 min/max 范围，并按文档身份/数据修订/选区指纹共享同一份计算结果，HUD/侧栏不再每帧各算一次。
  - `EditState` 增加每文档区域新建默认参数（网格/力度渐变/力度）与草稿的可变 grid/gradient；区域内核增加“只写被改字段”的混合多选编辑与草稿参数编辑。
  - HUD 宿主状态/偏好（角、固定、折叠、隐藏、静息行可见性）、视图菜单与 macOS 菜单显隐项、i18n 文案。
  - 非模态任务容器：任务锁定目标、固定种子、重随机、原始对比、预览 ghost/试听、取消/一次应用、冲突/切页/关闭安全取消；旧模态类人化路径迁移后删除。
- 试听承载：现有 `PreviewNotes` 可按会话替换一组试听音符，适合任务预览短音/当前选区样本，不等于整段工程播放覆盖；H3 预览需复用会话并确保取消/切页/关闭结束会话，完整工程播放保持已提交模型。
- 待决策：仓库不存在“把选中音符按量化吸附”的命令/算法（只有吸附档位与网格切割）；H3.3 将登记为待决策，不自行发明。
- 下一步：进入 H1.1（PR 常驻浮岛宿主）。

### H1.1 PR 常驻浮岛宿主
- 状态：通过（离屏/状态）；真实前台视觉与分离窗手测未测。
- 提交：`6d864146d`（`feat(ui): 持久化编辑浮岛的角落、固定与显隐偏好`）、`46cff542c`（`feat(PR): 新增可折叠拖拽吸附的常驻编辑浮岛`）。
- 实际行为：
  - 偏好：`LayoutSettings.edit_hud` 存角落/固定/折叠/隐藏/静息行；旧配置缺字段走默认右上角/可见/静息行开；不存绝对屏幕坐标。测试 `edit_hud_preferences_default_for_old_saves_and_roundtrip`。
  - 宿主：主窗与分离 PR 共用 `show_pianoroll_split` → `show_edit_hud`；`piano_view::show` 回传本帧 `music_rect`（避开键盘/标尺/事件行/AM 面板/滚动条）。
  - 浮岛：静息一行工程音符（`model.view_note_count()` = 普通音符 + 已提交区域生成量）；折叠保留目标名/数量；标题拖动四角吸附、固定位置锁角落不锁选区；隐藏后由视图菜单与 macOS 原生菜单独立勾选项恢复；静息行另有勾选项。
  - 输入：Middle 层主题半透明岛；`view_interaction` 登记 HUD 矩形，悬停/从 HUD 起手拖动/点击被 HUD 占用，画布起手拖动穿越 HUD 继续由画布收移动与松手；隐藏/PR 未渲染时清占用。
- 验证：
  - `cargo test -p yinhe-egui --bin yinhe-egui edit_hud::`（当步 7 passed）：角落锚点/吸附、窄区夹紧宽度、折叠/固定/隐藏恢复、标题拖动吸附、指针占用与画布穿越。
  - `cargo test -p yinhe-egui --bin yinhe-egui i18n_tests`（6 passed）、`menu`（42 passed）、`view_interaction`（12 passed）。
  - `cargo clippy -p yinhe-egui --all-targets -- -D warnings` 通过。
- 未测：真实前台窗口手感、macOS 原生菜单真机点击、分离 PR 窗口真机拖动/重并（只见共用路径）；移动端未改。

### H1.2 普通音符字段与表达式/相对拖动
- 状态：通过。
- 提交：`d73d10bb9`（`feat(PR): 编辑浮岛支持普通音符字段表达式与相对拖动`）。
- 实际行为：
  - `SelectedNoteSummary` 增 `velocity/gate/key/tick_range`，一次扫描同时维护 uniform 单值与 min/max；`selection::panel` 共享摘要缓存按 `(doc_id, revision, selection.state_hash)` 复用，HUD/侧栏/批处理不再各自每帧重算（编辑/撤销/选区变化自动失效）。
  - `selection::note_fields` 共用字段行：力度/Gate/音高/起点；统一值显示数值、混合显示 `min–max` 范围；表达式复用 `parse_num_expr` 与 `apply_note_field_edit`/`adjust_selected_velocity`；标签横向相对拖动从原起始值预览、松手一次请求；`FieldTargetKey` 绑定版本，切目标/版本变化拒绝旧请求。
  - 无变化表达式（`+0/x1/-0/=v`）与无位移拖动不写历史、不置脏、不通知音频；有效输入/拖动一次撤销重做；Esc 取消最内层编辑并清缓冲；Enter/失焦提交；保留完整批处理入口与语法。
- 验证：
  - `cargo test -p yinhe-editor-core --lib hud_`（8 passed）：旧批处理 samples（+10/x0.8/100）、身份重音/交叠框去重、无变化、类人化固定样本、Gate/Key/Tick 间距与旁观者、摘要范围。
  - `cargo test -p yinhe-egui --bin yinhe-egui edit_hud::`（H1.2 阶段 4 passed，最终累计 14 passed）：HUD 力度三种表达式一次撤销重做、相对拖动 +10（40/80→50/90）、无变化、旧请求拒绝、HUD/侧栏共享摘要计数（同版本 1 次 miss，编辑后 2 次）。
  - Clippy 通过。
- 未测：真实音频引擎通知听感（自动化只验证返回值/历史；音频句柄存在时走 `with_undo_result` 的 notes 轻量通知路径）。

### H1.3 侧栏共享与复核
- 状态：通过（状态/离屏）；真实前台视觉/听感未测。
- 提交：`f3a0c1999`（`feat(ui): 选框统计侧栏共享编辑浮岛的字段与摘要`）。
- 实际行为：选框统计面板在 PR/AR 音符选区显示与 HUD 相同的四字段行和共享摘要；侧栏提交走同一请求校验、快照、`finish_history_change`；批处理弹窗入口与内容保留；新增无效表达式/Esc 取消、混合范围/深浅主题、视图菜单宽度回归。
- 验证：
  - `cargo test -p yinhe-egui --bin yinhe-egui edit_hud::`（13 passed，含 invalid/Esc/mixed/theme 测试；截图测试 ignored 单独运行通过）。
  - `cargo test -p yinhe-egui --bin yinhe-egui right_panel::info_panel::selection::tests`（1 passed）。
  - `cargo test -p yinhe-egui --bin yinhe-egui chrome::action_bar::tests`（18 passed）。
  - 离屏截图：`target/edit-hud/h1-hud-resting-dark.png`、`target/edit-hud/h1-hud-notes-light.png`（800×420，wgpu 离屏渲染；手动目检尚未执行）。
  - 批处理/旧侧栏未删除；i18n 15 语言 key 一致。
- 未测：真实前台截图/焦点链/滚动与批量入口人工点击；分离窗重并；移动端。




## H2 MIRINAE 创作闭环

### H2.1 五种上下文与目标隔离
- 状态：通过（状态自动测试）；真实前台手测未测。
- 提交：`d7f90f323`（核心默认值/草稿参数/定向编辑）、`380994569`（浮岛区域上下文与工具接线）。
- 实际行为：
  - 新建默认值存 `EditState.region_create_defaults`（不落盘），只影响后续新建；草稿参数与几何共用局部撤销，不进入工程历史；永久区域/多选走工程历史；激活对象只在无冲突选区时写入；名称/数量冲突显示不可编辑且隐藏参数控件。
  - 混合选择（普通音符 + 区域）分列计数，不默认落到任一类；显式选择子集后单类属性只写该子集，另一类旁观对象不变，选区指纹变化重置子集。
  - 编辑区域 A 不修改新建默认值；新建区域 B 继承当前默认值，不继承 A 的单次修改。
- 验证：`cargo test -p yinhe-editor-core --lib mirinae_edit`（7 passed）、`region_draft`（5 passed）；`cargo test -p yinhe-egui --bin yinhe-egui edit_hud::region::tests`（8 passed，覆盖五种上下文/过期/锁定/混合子集/无变化不写历史）。

### H2.2 生成参数、单位与定向写入
- 状态：通过（状态自动测试）。
- 提交：`d7f90f323`、`380994569`。
- 实际行为：浮岛区域面板呈现连续填充/网格开关、步长 tick、全局网格/每行起点、占空比 %（与普通音符 Gate tick 区分）、固定力度、固定/水平线性/行内渐变、起止力度与渐变预览条；不适用或锁定参数禁用；线性渐变统一按几何外接范围拟合；多选只写被改字段（含起始/结束力度分别定向），异构区域各自网格对齐/占空比/渐变端点保留；分段控件支持混合态。
- 验证：`edit_hud::region::tests` 8 passed（含单位百分比、禁用控件、线性拟合、异构多选、锁定/冲突/过期拒绝）；`i18n_tests` 6 passed（15 语言新增区域/任务文案一致）；`cargo clippy -p yinhe-egui --all-targets -- -D warnings` 通过。

### H2.3 无物化统计与窗口预览
- 状态：通过。
- 提交：`d7f90f323`、`380994569`、`263727197`。
- 实际行为：区域摘要按对象累计 `generated_stats`（不物化音符）；草稿显示“预计”生成量，永久区域显示生成量，未就绪显示未知态（—）；预览与永久对象共用 `MirinaeRegion` 生成器（网格/渐变），只按当前视口窗口生成可见 ghost，避免整区域物化；高密度百万格统计不生成音符。
- 验证：core/yin 已有边界/行起点/窗口/重叠/密集网格测试 + `edit_hud::region::tests::dense_region_summary_uses_stats_without_materializing_notes`、`...multi_region_edits...`、`piano_view::region_tool::preview::tests`（2 passed）与 `...editing::tests`（1 passed）；`pen_` 39 passed（捏线/插点/主线联动/局部撤销/闭合提交保持）。

### H2.4 创作闭环、保存重开与可逆栅格化
- 状态：通过（自动/离屏）；未测：真实前台目检、真实音频试听、人工 AR/播放/导出核对。
- 提交：`d7f90f323`、`380994569`、`9a39899c4`。
- 实际步骤与证据：
  1. 画布绘制/区域工具默认参数：`piano_view::region_tool::editing::tests::blank_click_starts_draft_with_create_defaults`、`pen_quick_drag_creates_closed_region` 等 `pen_` 39 passed。
  2. 调整密度/力度与叠加预览：`edit_hud::region::tests`（对称/多选/单位/锁定）；`preview::tests` 验证草稿/新建默认网格渐变与视口窗口只生成可见音符。
  3. 混合旁观普通音符：`mixed_selection_requires_explicit_subset_and_preserves_the_other_kind`；core `region_copy_isolates_edits_and_rasterize_only_converts_selected_region` 验证未选区域/旁观音符不变。
  4. 镜像/Riff/副本隔离：core 镜像复制参数与原件保留断言、`repeat_riff_tiles_selected_regions_with_independent_ids`、`repeat_riff_tiles_regions_across_tracks_and_skips_invalid_tracks`（Riff 独立 RegionId、越界跳过）；`region_copy_isolates...` 验证修改副本不影响原件。
  5. 保存副本重开：`cargo test -p yinhe-yin --lib mirinae_section`（6 passed），`section_roundtrip_preserves_grid_and_velocity_gradient` 核对身份/轨道/轮廓/力度/网格/渐变及生成音符逐项一致。
  6. 仅栅格化选中区域、可逆：`region_copy_isolates_edits_and_rasterize_only_converts_selected_region`、既有 `region_rasterize` 混合选区测试；撤销恢复原区域身份/参数/轮廓并移除生成音符，重做再次转换。
  7. 离屏截图（800×420，wgpu 离屏；人工目检未执行）：`target/edit-hud/h2-hud-region-defaults-dark.png`、`target/edit-hud/h2-hud-regions-light.png`；测试 `render_hud_screenshots_dark_light_and_notes`（ignored 单独运行 1 passed）。
- 验证：`cargo test -p yinhe-editor-core --lib hud_`（8 passed）、`mirinae_edit`（7）、`region_draft`（5）、`yinhe-yin::mirinae_section`（6）、egui `edit_hud::`（28 passed，1 ignored 截图另跑）、`region_tool`（3）、`pen_`（39）、`i18n_tests`（6）、`view_interaction`（12）；`cargo xtask bench quick --no-history --rounds 3`（`target/edit-hud/h3-bench-quick.log`，`ok=true/workload_ok=true/scan 0`）、`cargo xtask bench edit --rounds 3`（`target/edit-hud/h3-bench-edit.log`，`ok=true`）。AR/播放/导出未改动公共模型路径，自动回归通过；真实工程前台核对未测。

## H3 非模态任务

### H3.1 非模态类人化
- 状态：通过（状态/离屏）；未测：真实前台视觉/焦点链、真实音频听感。
- 提交：`f57ebf253`（纯预览内核）、`15b5423cb`（浮岛非模态任务与生命周期）、`263727197`（测试拆分）、`cd09bcb3a`（离屏截图用例）、`4aa752aea`（滚动缩放/选区变化/任务切换/撤销重做连续交互回归）。
- 实际行为：
  - 菜单/快捷键/右键单音符共用同一任务入口；启动时冻结目标音符快照、选择范围与数据修订（`HumanizeTask::start`），忽略任务期间选区变化；目标为空/失效不写。
  - 面板保留时间 ms/tick、长度 %/tick、力度、和弦同步度、自然/均匀分布与双单位独立值；参数/种子变更只刷新纯预览，不推进文档修订、不置脏、不写历史；仅显式重新随机换种子。
  - 支持按住原始对比（松开/失焦/指针丢失安全复位）、试听开关（原始对比时播放原样）、取消、无变化禁用应用、一次应用一条撤销；应用前逐音符身份与版本校验，过期不写。
  - PR 叠加按视口窗口生成的预览 ghost 并按身份隐藏原音符；原始对比恢复原样；任务归属窗口/活动文档/版本变化（O(1)）立即取消并清理 ghost/试听；旧模态 `dialogs/humanize.rs` 与弹窗状态/渲染/模态判定路径已删除。
- 验证：
  - `cargo test -p yinhe-editor-core --lib humanize`（24 passed，含 `humanize_preview_matches_apply_and_is_independent_of_target_order`）。
  - `cargo test -p yinhe-egui --bin yinhe-egui edit_hud::humanize::tests`（11 passed：种子/双单位、锁定目标/选区变化/一次撤销/重做/过期、窗口 ghost/隐藏原件、面板按钮/对比/试听/取消/应用禁用、版本/归属失效；新增滚动/缩放重裁与选区变化无残留、应用→撤销→重做→后续编辑→新任务连续交互、任务槽替换不残留旧目标、小窗口夹紧与底栏可达）。
  - `cargo test -p yinhe-egui --bin yinhe-egui task_preview_gate_tests`（1 passed：手势 ghost/hidden 存在时任务预览让位）。
  - `edit_hud::` 总计 32 passed + 1 ignored；`i18n_tests` 6 passed；`cargo clippy -p yinhe-egui --all-targets -- -D warnings` 通过。
  - 离屏截图 `target/edit-hud/h3-hud-humanize-dark.png`（人工目检未执行）。
- 未测：真实前台拖动参数/滚动缩放/暂停播放中调整/听感、右键在分离窗的入口；移动端未改。

### H3.2 播放/试听/对比生命周期
- 状态：部分通过（纯状态/事件规划已测）；未测：真实前台听感、悬挂音与连续播放人工核对。
- 提交：`15b5423cb`、`263727197`。
- 已测：试听请求由预览/原样音符逐项生成（track/key/velocity/start/duration）；纯决策 `plan_task_audio` 验证首次开启播放、无变化不重复通知、参数/重随机/对比变化替换试听组、对比松开恢复预览、关闭试听停止会话、未开试听时对比不发音频；`PreviewSessions` 既有会话隔离测试；取消/应用/切文档/关窗/隐藏视图/任务失效均发送 `PreviewReq::Stop`；其他 PR 手势接管试听会话时通过 `yield_audio_to_other_preview` 关闭任务试听/对比并避免后续重复通知；预览在滚动/缩放窗口间逐帧重裁、选区变化保持锁定目标；旧任务因 `doc_id/owner/revision` 校验拒绝渲染与应用，撤销/重做不会使旧任务复活。
- 未测：实际音频引擎试听音与悬挂音听感、真实播放中调参/暂停再播放人工验证（自动只核对事件与会话状态）。

### H3.3 量化/时间渐变/Riff/切分核实
- 状态：核对通过；量化待决策；时间渐变/Riff/切分保留原非模态入口。
- 核实结果与提交：本轮未改这些命令的入口与算法（无旧模态重复路径可删），仅固定等价回归证据：
  - 量化选中音符：仓库只有网格吸附档位（`QuantizePreset`）与网格切割，不存在“把选中音符起点/长度吸附到量化网格”的命令/算法；不自行发明，登记待决策。
  - 时间渐变：PR 选框时间边副轴拖动（`piano_view/drag/edge_gesture.rs`）→ `handle_selection_warp` → `Document::warp_selected_time`，已是非模态直接手势，保留原取消/方向锁定/两端固定语义。等价回归：`cargo test -p yinhe-editor-core --lib time_warp`（5 passed）、`warp_selection`（1 passed，两端/内部移动/选区不变/撤销增量）、`cargo test -p yinhe-egui --bin yinhe-egui left_edge_vertical_drag_commits_time_warp`（1 passed）。
  - Riff：选框右下角拖拽（`sel_riff_frame`）→ `handle_riff_repeat` → `repeat_selected_keys_extent`/`repeat_selected_tracks_extent`，已是非模态直接手势；保留次数/间距/首尾裁剪/区域独立 ID/越界跳过语义。等价回归：`cargo test -p yinhe-editor-core --lib riff`（3 passed）、`cargo test -p yinhe-egui --bin yinhe-egui riff`（2 passed 预览与纵向平铺）。
  - 音符切分：网格切割菜单/快捷键/右键与剪刀锚点线均已是直接命令/画布手势；保留量化解析、成员/轨道作用域、余数、零长度/边界不切与撤销。等价回归：`cargo test -p yinhe-editor-core --lib split_`（18 passed，含网格/剪刀/ARR/音频片段分割与零切点）；菜单/快捷键映射未改。
- 未测：真实前台 Riff 拖拽目检与预计数量 UI 展示（当前仅选框扩展预览，未新增 HUD 预计数量控件）；量化算法待决策。

### H3.4 清理重复路径、单预览门控与回归
- 状态：部分通过（旧模态路径已删除、状态回归通过）；未测：真实前台逐对切换预览与录像目检。
- 提交：`15b5423cb`、`4aa752aea`。
- 清理：删除 `crates/yinhe-egui/src/dialogs/humanize.rs`（421 行）及 `DialogState`/`dialog_dispatch`/`input_target` 中的旧模态执行/取消/模态判定路径；菜单、快捷键、右键统一走同一浮岛任务执行规则；无重复类人化执行入口。
- 单预览门控：PR 交互产生手势 ghost/hidden 时不叠加任务预览；其他手势触发 PR 试听时关闭任务试听开关；任务修订/归属变化触发取消并结束试听；同一时刻只保留一个 `humanize_task`，新任务启动前取消旧任务并停止试听；`replace_humanize_task` 返回旧任务供调用方发 Stop，新任务预览/隐藏表只含新锁定目标，无旧目标残留。
- 回归：H1/H2 套件（`edit_hud::` 28 passed + 1 ignored、`region_tool` 3、`pen_` 39、`i18n_tests` 6、core `hud_`/`mirinae_edit`/`region_draft`/`humanize` 非零通过）；`cargo xtask bench quick --no-history --rounds 3` 与 `bench edit --rounds 3` 通过（日志 `target/edit-hud/h3-bench-quick.log`、`target/edit-hud/h3-bench-edit.log`）。
- 未测：真人逐对切换任务/手势预览的录像与听感；真实前台帧分位/Tracy 交互归因与关闭 Tracy release 五轮交替见下节。


## 2027-01-02 续跑：P0 性能专项、P1 截图修正、音频复核与 H3.3 重记

### P0 类人化大选区性能专项（先测量再优化）

- 状态：通过（release 专项基准/自动回归）；未测：真实前台交互 Tracy 归因、关闭 Tracy 五轮帧分位、真人听感。
- 提交：`e7dc25a4e`（`perf(PR): 类人化大选区预览与试听改为视口窗口`）。
- 基准：新增 `crates/yinhe-egui/src/edit_hud/humanize_bench.rs`（ignored，release 运行）。数据集固定 16 轨 / 24 keys / 每 120 tick 一颗 / 120 tick 长度；视口 1200×600、ppt 0.2、scroll_y 560；覆盖任务启动、连续调参（纯 refresh 与含视口 ghost 的整帧）、重随机、原始对比、视口 ghost、试听请求构造（窗口 vs 全量 fallback）、应用一次性提交、取消释放；输出各阶段中位/p95/max、`target_frames` 工作量、探测音符数、候选数、试听事件数与 `ps`/`time -l` RSS。
- 运行命令：
  `cargo test --release -p yinhe-egui --bin yinhe-egui hud_humanize_bench --no-run`
  `HUD_BENCH_NOTES={1000,10000,100000,1000000} HUD_BENCH_ROUNDS=5 /usr/bin/time -l <release test bin> hud_humanize_bench --ignored --nocapture`
  日志：基线 `target/edit-hud/hud-humanize-baseline-{1000,10000,100000,1000000}.log`；优化后 `target/edit-hud/hud-humanize-baseline2-{1000,10000,100000,1000000}.log`。
- 基线根因（未改代码前）：1M 选区每次 `refresh_preview` 全量调用 `humanize_preview_notes`、二次遍历统计 `changed_count`、全量重建并按桶排序 ghost、保留全量 `preview` Vec；`HumanizeTask::start`  Clone 全量 originals/HiddenNotes/selection；试听一次构造 1M 条 `PreviewReq`。1M 选区单帧约 44ms、启动 63ms、应用 119ms、峰值 RSS 242,401,280B。
- 改动（不降精度、不设数量阈值、与提交共用同一纯函数 `humanize_preview_note_with_tempo`）：
  - `HumanizeTask` 只冻结 originals（按 key/start/id 排序）+ key 偏移 + 轻量 `Arc<TempoMap>` 速度快照，不持有整模型 Arc（避免应用时整模型写时复制），不再物化全量预览；
  - `refresh_preview` 只做精确 `has_changes` 早停探测（全零参数零扫描；遇到首个真实变化即停；无变化时仍全量校验以保持精度）；
  - 视口 ghost 与试听共用最近一帧 PR 可见窗口 `(key_lo,key_hi,tick_lo,tick_hi)`，用最大 BPM 与最大原始长度（含零长度按 1 tick）做保守候选外扩，再对计算结果精确过滤窗口相交；滚动/缩放每帧更新窗口；无窗口 API fallback 保持全量语义；
  - 新增 `WindowRange` 内部结构消除多参数；测点只在 `#[cfg(test)]` 记录，不进入生产。
- 优化前后对比（Apple M5 / macOS / release；单位 ms/字节；`refresh` 与整帧 `drag` 区分）：

| 选区规模 | start | refresh（纯） | drag 整帧 | reroll | apply | 峰值 RSS |
|---|---:|---:|---:|---:|---:|---:|
| 1k | 0.315→0.292 | 0.110→0.000 | 0.112→0.083 | 0.106→0.000 | 0.624→0.697 | 14,204,928→14,417,920 |
| 10k | 0.910→0.269 | 0.579→0.000 | 0.579→0.285 | 0.537→0.000 | 1.337→1.607 | 16,875,520→16,711,680 |
| 100k | 6.390→1.479 | 4.037→0.000 | 4.068→0.705 | 4.074→0.000 | 11.994→11.357 | 40,271,872→37,076,992 |
| 1M | 62.986→14.528 | 44.389→0.000 | 43.957→0.633 | 43.380→0.000 | 119.445→120.718 | 242,401,280→212,041,728 |

- 1M 实际工作量：`frame_ghost_v=19,584`（视口窗口固定，不随 1M 全选物化）；`start_probes=(1,0)`（启动首音即检出变化）；`drag_probes=(12,97920)`（5 轮拖动+整帧共 10 次 refresh，仅探测到首个变化累计 12 颗）；`audition_preview_ms=0.635ms/19,584 事件`（基线 1.377ms/1,000,000 事件）；`audition_original_ms=0.026ms/19,584`（基线 1.424ms/1,000,000）；全量 fallback 对照仍为 31.965ms/1M 事件，仅保留未渲染窗口的兼容路径。
- 诚实说明：`window_med_ms` 基线 0.050ms 是读取已物化缓存桶，优化后 0.635ms 是从候选现场计算 ghost 的整项成本，二者口径不同；对应的整帧延迟仍由 43.96ms 降到 0.63ms。apply 仍是一次全量写入（119.45→120.72ms，约同量级），启动仍要复制 originals + HiddenNotes + 显式成员位图（1M 约 14.5ms / 峰值约 202MiB），这是单任务快照成本，未通过阈值或偷懒绕过；1k 小选区因视口窗口重算多出约 0.04ms/行级开销，仍远低于帧预算。
- 回归测试：`cargo test -p yinhe-editor-core --lib humanize`（24 passed）；`cargo test -p yinhe-egui --bin yinhe-egui edit_hud::humanize::tests`（14 passed，新增 `window_preview_matches_full_preview_across_units_tempo_and_boundaries`、`zero_length_target_gate_expansion_is_included_in_window_candidates`、`preview_window_and_audition_work_only_on_visible_slice`，覆盖多速度/毫秒/百分比/零长度/边界/原始对比/窗口外不残留与早停工作量）；`cargo clippy -p yinhe-editor-core -p yinhe-egui --bin yinhe-egui --lib --tests` 通过。

### P1 离屏截图逐张复核与 HUD 可读性修正

- 状态：通过（离屏截图/自动回归）；未测：真实前台/高 DPI/分离窗/长翻译实拍。
- 提交：`08686ec49`（`fix(ui): 修正 HUD 单位统计与混合值可读性`）。
- 已确认并修复的可见问题：
  1. 类人化毫秒起始时间误显示 `8%`：根因 `slider_row` 布尔 `is_symmetric` 混用符号与单位。改为显式 `SliderValueFormat::{Signed,SignedPercent,SignedMilliseconds,SignedTicks,Percent}`，按各语言最大可能值统一测量数值列宽；当前显示 `± 8 毫秒`、`± 5%`、`± 12`、`80%`，tick 时显示 `± N tick`，单位紧贴数值且列对齐，避免截断。
  2. 区域标题 `区域 · 2` 与正文统计 `区域 2 · 可改 1 · 生成 240` 重复：统计行现在只补 `可改 N`（仅与对象数不一致时）与 `生成 N`/`预计 N`；草稿只显示预计量；移除 15 语言中未用的 `edit_hud.region.objects`。
  3. 混合值与禁用态：启用中的混合范围（`40–100`/`60–64`/`0–480`）原占位色误用 Disabled（alpha 150）显得像禁用，改为正文弱色 `text_3`；禁用只读值（如锁定力度 `90`）`ColorRole::Disabled` alpha 150→200，既保留禁用区分又可读；检查了区域步长/占空比单位后缀位置、禁用/混合/选中态与深浅主题。
  4. 真实画布背景证据：截图夹具改用生产 PR 音符 GPU shader（`InstanceRenderer` + `ProgressiveState` + 真实 `NoteInstance`/track colors）离屏渲染密集彩色音符，经 egui 纹理合成到画布底色（透明底，不含键盘/网格 overlay），再叠加 HUD；截图输出固定到工作区 `target/edit-hud/`。
- 逐张目检记录（800×420，wgpu 离屏；人工通过图像查看器检查）：
  - `target/edit-hud/h1-hud-resting-dark.png`：静息行/标题/图标可读，无多余说明小字。
  - `target/edit-hud/h1-hud-notes-light.png`：四字段混合范围 `40–100`/`60–64`/`0–480` 清晰可读，Gate 单值正常。
  - `target/edit-hud/h1-hud-notes-dense-light.png`：密集彩色音符背景上浅色浮岛文字/输入框可读。
  - `target/edit-hud/h2-hud-region-defaults-dark.png`：新建区域默认值、步长 tick/占空比 % 单位位置、混合禁用态正常。
  - `target/edit-hud/h2-hud-regions-light.png`：标题 `区域 · 2` 与统计 `可改 1 · 生成 240` 不重复；禁用力度 `90` 清晰可读；浅色渐变预览条可见。
  - `target/edit-hud/h2-hud-regions-dense-dark.png`：密集背景深色浮岛可读，锁定/多选统计正确。
  - `target/edit-hud/h3-hud-humanize-dark.png`：起始时间 `± 8 毫秒`（不再为 `8%`）、音符长度 `± 5%`、力度 `± 12`、和弦同步度 `80%`，单位选择行与数值语义一致。
  - `target/edit-hud/h3-hud-humanize-dense-dark.png`、`h3-hud-humanize-dense-light.png`：密集高饱和音符上深浅任务面板文字、滑条、按钮与底栏均可读，无遮挡。
- 验证：`cargo test -p yinhe-egui --bin yinhe-egui edit_hud::`（37 passed，2 ignored；含 `slider_value_format_units_are_explicit_and_ms_never_shows_percent`、`region_stats_line_avoids_repeating_header_object_count`）；截图用例 `render_hud_screenshots_dark_light_and_notes -- --ignored --nocapture`（1 passed）；`i18n_tests`（6 passed）；`ui_kit::tokens`（2 passed）。
- 边界：截图背景是真音符 shader 离屏图，不是完整 PR 前台窗口（无琴键/小节网格/工具栏）；长翻译仅按当前语言样例测量列宽并跑 key 对齐测试，未在 15 语言逐张截图。

### 音频：持续播放重复发声、试听停止/切换/重随机残留复核

- 状态：通过（自动规划/引擎会话事件）；未测：真实声卡听感、悬挂音人工核对、真实前台播放中调参/暂停再播放。
- 提交：`8146933b4`（`fix(audio): 走带与类人化试听互斥并清理旧音`）。
- 调查结论：
  - 旧行为真实存在叠响路径：引擎走带播放把工程原音符送入混音通道，同时任务 `audio_live` 的 `PreviewNotes` 经 `inject_preview` 注入同一混音器；播放中开启试听或调参/重随机/对比会把任务预览与原播放同时送出。`AudioCommand::Play/Seek/Stop/StopTransport` 会调用 `stop_preview_all`，但 `Resume` 不会；任务 `audio_live` 状态此前也不随走带同步，导致按钮仍显示“停止试听”而引擎已清空预览，且之后调参又会重新叠加。
  - 同会话替换路径：引擎 `apply_preview_notes` 先 `end_preview_session(session)` 再建新组；该路径本身会清旧组待触发、给已响内置音/插件音发 NoteOff。补了专项回归确认无旧音残留/晚到；任务侧在取消/应用/切文档/关窗/隐藏/失效/换任务时发 `PreviewReq::Stop`，新任务槽替换返回旧任务并由调用方结束会话。
- 修复：
  - `plan_task_audio` 增加 `transport_active`，需要发预览且走带活动时返回 `pause_transport`；任务试听点击/调参触发预览前先暂停走带，再按 Pause → PreviewNotes 的可靠命令顺序发送，避免原音符与预览叠响。
  - `handle_playback` 开始/恢复/停止前调用 `suspend_humanize_audition_for_transport`：关闭任务 `audio_live/original_compare/audio_compare_state` 并向 PR 试听会话发 Stop（在 Play/Resume/StopTransport 之前），Resume 不再留下旧预览；仅视觉对比不打断走带。
  - 引擎回归新增 `same_session_replacement_drops_old_pending_and_releases_old_voices`：同会话替换清旧待触发、插件旧音 NoteOff、旧待触发不晚到，`pause` 清空内置与插件预览。
- 验证：`cargo test -p yinhe-audio --lib preview`（11 passed）；`cargo test -p yinhe-egui --bin yinhe-egui edit_hud::humanize::tests`（15 passed）；相关 clippy 通过（见最终验证）。
- 未覆盖：真实音频听感、持续播放中真实调参/暂停再播放/重随机/切换任务的悬挂音人工核对未测；自动验证覆盖决策、命令顺序与引擎会话事件，不等同真实声卡输出。

### H3.3 重新记为部分完成：手势参数与 HUD 双向联动可行性调查

- 状态：**部分完成**（原入口/算法保留且等价回归通过；HUD 参数反馈、预计数量显示、精确编辑/双向联动未实现，等待产品语义决策）。撤销此前“核对通过”的表述，不把“已是直接手势/菜单命令”当作完成 HUD 迁移。
- 现状核对（基于当前源码）：
  - **量化选中音符**：仓库只有 `QuantizePreset` 网格解析/吸附（绘制、剪刀、网格切割等共用 `quantize.rs`），没有“把已选音符起点/长度按网格吸附并提交”的领域命令或历史动作；不得自行发明算法。待决策。
  - **时间渐变**：`piano_view/drag/edge_gesture.rs` 选框时间边副轴拖动，`bend_from_dy` 将 dy∈[-120,120]px 经二次响应映射为 bend∈[-40,40]，`warp_fraction/warp_note` 保持 t0/t1 两端固定；拖动中已有 tooltip 显示 `front X% · back Y% (bend +k)` 与 ghost，松手提交 `selection_warp=(t0,t1,bend)` → `handle_selection_warp` → `Document::warp_selected_time`。参数只存在于瞬态 `EdgeGestureState`/`SelDragFrameState`，松手即提交，未接入 HUD，也无任务锁定/预览/取消阶段。
  - **Riff**：选框右下角 press 进入 `sel_riff_state=(t0,t1,k0,k1)`；`riff_extents_at` 用当前量化吸附指针 tick/key 计算相对原选框的延伸量 `(extent_ticks, extent_y)`，拖动中只更新 `sel_rect.preview_rects` 扩展框；松手立即 `handle_riff_repeat` → `Document::repeat_selected_keys_extent(sel_start,sel_end,extent,key_start,key_end+1,extent_y)` 按瓦片复制。现参数语义是“延伸 tick / 延伸 key”，不是“次数 / 间隔”；周期数、首尾裁剪、重叠策略（`allow_overlapping_notes`）、key/track 越界跳过、区域副本独立 ID 与区域生成量都会影响实际新增数量。精确“预计音符数”需复用瓦片/裁剪/重叠规则做不物化计数（或从选中摘要 + 瓦片数推导，区域则累加生成统计），当前无此计数接口；HUD 也未读取手势状态。
  - **音符切分**：网格切割 `split_selection_by_grid` 与剪刀锚点线 `split_scissors_line` → `split_notes_at` 均为立即命令/手势提交（一次 undo），切点严格位于音符内部、只作用选中/可见轨；参数是当前 `quantize_pianoroll`/选框与剪刀线，不是可编辑任务，未接 HUD。
- 双向联动可行性与方案（不重复实现算法，均复用现有 core/手势）：
  1. **只读手势反馈（低风险，建议先做）**：PR 交互输出增加轻量 `GestureSnapshot`（Riff: extent tick/key、可由 tiling 规则推导的周期数/预计新增量；时间渐变: bend/front/back%；切分: 当前量化网格与预览切点数），HUD 在手势进行中显示只读数值，不改提交语义与 undo。需要新增少量跨模块反馈通道及 HUD 只读上下文，仍需决定展示哪些指标（尤其 Riff 预计数量是否包含区域生成量）。
  2. **手势后参数任务（精确编辑的完整路径，需决策）**：Riff 松手后不立即提交，改为锁定源选区/原参数的任务，HUD 可改“重复次数/间距/方向”，预览按同一 `repeat_*` 规则逐帧生成并支持取消/一次应用；时间渐变同理提供 bend 或 front/back 百分比任务；切分可提供网格/切点任务。需要产品先定：参数用“延伸量”还是“次数/间距”、间隔是否为原选区宽度、是否允许负向/两轴、部分尾段裁剪/重叠跳过如何计数、区域生成量是否计入预计、预览生成预算与保存/撤销边界。
  3. **拖动中双向直编（高复杂，暂不建议）**：HUD 数值框与画布指针同时修改同一手势状态，需要解决输入焦点与画布捕获竞争、每帧反向映射与一次提交/取消语义；易引入双状态机。
- 待用户决策问题：
  1. 量化选中音符是否新增命令？起点/长度分别处理还是联动？目标网格、强度/是否保留原时值、作用轨与撤销语义？
  2. Riff HUD 先做只读反馈还是直接做可编辑任务？可编辑参数用延伸 tick/key 还是次数/间距？预计数量要求“精确（按重叠/裁剪规则计数）”还是“仅源对象数×周期数”？
  3. 时间渐变 HUD 展示/编辑 bend 还是前后比例？是否要任务式确认/取消，还是仅保留拖动？
  4. 切分是否需要 HUD 参数（网格、切点位置/数量）及预览任务，还是维持直接命令只显示当前网格？
- 提交：本轮未修改 H3.3 入口/算法（保持手势不重复实现）；仅文档改记与上面调查结论。

### 2027-01-02 补充验证（质量与基准）

- `cargo xtask bench quick --no-history --rounds 3`（日志 `target/edit-hud/p0-p1-bench-quick.log`）：16 用例全部 `ok=true`/`workload_ok=true`，所有 Undo/Redo `stats_rescan_notes=0`；1M 场景 `selection_materialize 1.803ms`、`midi_export_1m 8.341ms`、`midi_parse_1m 6.691ms`、`undo_100 1.070ms`，与 H3 基线同量级；提交标识 `8146933b4`。
- `cargo xtask quality --base 38f3b35a3` 退出码 0（日志 `target/edit-hud/p0-audio-quality.log`）：`Document`/`App`/`InstanceRenderer`/`ProgressiveState` 直接字段保持 34/52/32/25 未增；新增 `SliderValueFormat` 1 实现；`humanize.rs` 1318 行、`humanize_tests.rs` 1318 行、`humanize_bench.rs` 302 行（测试拆分保持）；`edit_hud.rs` 2060 行（含新增截图夹具/密集背景离屏渲染测试辅助）；多参数豁免 353→357 未再增加。保留复杂性说明：`HumanizeTask` 仍为单一任务状态机（窗口查询/试听/生命周期集中），未引入通用任务框架或缓存；`bench`/`tests` 测试文件通过 `#[path]` 分离。
- 说明：以上 quality/bench 针对代码提交；完整 guard 与最终 `.app` 结果见后续提交后的最终验证记录。

### 剩余阻塞与未测（2027-01-02 更新）

- 真实前台（需真人操作真实 MIDI）：HUD 手势/焦点链/分离窗重并/真实播放中调参、暂停再播放、试听听感与悬挂音、Tracy 交互阶段归因、关闭 Tracy release 五轮帧分位与最长帧/峰值内存；当前只完成状态、离屏 GPU 截图、release 专项基准与事件/引擎测试，不冒充通过。
- 量化选中音符命令与算法：待决策，未自行实现。
- H3.3 手势 HUD 双向联动/预计数量/精确编辑：待上述产品语义决策。

## 最终验证记录

### 自动回归、guard 与质量
- 干净临时 worktree（代码最终提交 `4aa752aea`，无并行会话未提交文件污染）执行：
  - `cargo xtask guard --plan --base 38f3b35a3 --profile editor`，日志 `target/edit-hud/h3-guard-4aa7-plan.log`，比较端点 `38f3b35a3 → 4aa752aea`，实际运行快照 commit。
  - `cargo xtask guard --base 38f3b35a3 --profile editor`：总体状态通过；51 项通过（含 fmt/clippy/architecture/文档/核心/编辑/音频/保存/Flutter 桥/移动核心/GPU 条件项等），`synth-sfz-samples` 因缺 `YINHE_TEST_SFZ` 样本未测，`bench-quick`/`bench-edit` 由 perf profile 另行覆盖；报告 `target/guard/run-1798872896-25719/report.md`，日志 `target/edit-hud/h3-guard-4aa7-editor.log`（构建 98.9s，检查 82.1s）。
  - `cargo xtask guard --base 38f3b35a3 --profile perf`：`bench-quick`（16 用例）与 `bench-edit`（14 用例）通过，correctness/workload 全通过且所有 Undo/Redo `stats_rescan_notes=0`；报告 `target/guard/run-1798873085-28782/report.md`，日志 `target/edit-hud/h3-guard-4aa7-perf.log`。
- `cargo xtask quality --base 38f3b35a3` 退出码 0，日志 `target/edit-hud/h3-quality.log`：`HumanizeDialogState` 实现 1→0（旧模态删除），新增 `HumanizeTask`/`RegionParamSummary`/`FieldTargetKey`/`GradientMode`/`NumberKind` 各 1 处；`mirinae_edit.rs` 508→1071 行（区域参数/定向编辑 API 与测试），`region_tool/editing.rs` 881→1052 行；`Document`/`App` 直接字段 34/52→34/52 未增加；多参数豁免 353→357。保留复杂性说明：`edit_hud/humanize.rs` 承载任务状态+UI+生命周期（约 958 行，测试拆至 `humanize_tests.rs` 约 590 行），未再抽万能任务框架；区域与任务面板各自独立内容模块，共用浮岛容器。
- `cargo fmt --all` 已执行；相关 crate `cargo clippy`（`-D warnings`）通过；测试均非零用例，未削弱断言。

### 性能与 Tracy
- release 基线对比（Apple M5，1,000,000 notes / 16 tracks，`cargo xtask bench quick --no-history --rounds 5`，日志 `target/edit-hud/h3-bench-quick-5.log`）：`ok=true`、`workload_ok=true`、全部 Undo/Redo `stats_rescan_notes=0`；中位/最差 `undo_single 0.014/0.019ms`、`redo_single 0.014/0.015ms`、`undo_100 1.090/1.687ms`、`redo_100 0.947/1.032ms`、`undo_3000 0.084/0.096ms`、`redo_3000 0.292/0.298ms`、`move_single_commit 0.008/0.027ms`、`selection_materialize 1.861/2.153ms`、`midi_export_1m 8.826/10.388ms`、`midi_parse_1m 6.669/7.080ms`。与 H0 基线（`target/edit-hud/h0-bench-quick-base.log`：selection_materialize 1.837ms、export 8.972ms、parse 6.948ms、undo_100 1.298ms）同量级，无工作量退化。3 轮首测日志 `target/edit-hud/h3-bench-quick.log` 与 `h3-bench-edit.log`（`ok=true`）保留，首测波动大于 5 轮中位。
- Tracy 采集尝试：`cargo xtask tracy --seconds 8 --out target/edit-hud/tracy`（日志 `target/edit-hud/h3-tracy.log`）成功采集启动空闲阶段：66 帧、342 zones，`capture.frames.csv` 统计 median 114.5ms / p99 1.19s（首帧/启动离群值）；`capture.csv` 见 `UI::Frame` 等阶段。由于未加载真实 MIDI、未执行 HUD 手势/撤销重做/缩放滚动且无人操作试听，**交互阶段 Tracy 归因、前台帧 P50/P95/P99/最长帧、关闭 Tracy release 五轮交替复测与听感均未测**，不得把启动空闲样本当作交互验收；需要真人在前台操作 MIDI 后复采。

### 交付与未测
- `cargo xtask app` 已成功生成 `target/release/bundle/osx/Yinhe.app`（见 `target/edit-hud/h3-app-build.log`；最终交付以本记录提交后重建的 .app 为准）。
- 可试用路径：PR 工具栏/编辑菜单/快捷键/右键音符打开类人化浮岛任务；PR 选中普通音符看属性；区域工具空白进入新建默认值、单击起草稿/拖拽画区域、选中/多选区域或混合选区调整网格/占空比/渐变；视图菜单恢复隐藏 HUD。
- 真实前台人眼视觉/焦点链/分离窗重并/真实音频试听/移动端均未测；早期截图未目检，2027-01-02 续跑已补齐 9 张离屏截图目检与真实 GPU 音符背景证据（见下节）；量化选中音符待决策。
- 外部并行改动保护：`TODOS.md` 与未跟踪 `docs/2026-12/spec-mirinae-vision*.md`、`查AM力度部分ghost的绘制引擎.miora` 未纳入提交、未修改。



### 2027-01-02 最终 guard（覆盖 38f3b35a3..dff9026a5 完整区间）

- 在干净临时 worktree（HEAD `dff9026a5815265bde82e580966f79deec5b0e05`，不含并行会话 `TODOS.md` 与未跟踪文件）先跑计划再执行，日志 `target/edit-hud/p0-audio-guard-plan.log`：
  - `cargo xtask guard --base 38f3b35a3 --profile editor`：退出码 0，总体**通过**；51 项通过，`synth-sfz-samples` 因缺 `YINHE_TEST_SFZ` 样本**未测**，`bench-quick`/`bench-edit` 按 profile 分工由 perf 另跑；包含 fmt/clippy/architecture/架构审计/核心/编辑/音频（含新增同会话替换回归）/保存重开/Flutter 桥/移动核心/GPU 设备条件项等；`real-midi-save` 条件项本机 1 通过；报告 `target/guard/run-1798876360-45977/report.md`，日志 `target/edit-hud/p0-audio-guard-editor.log`（构建 76.8s，检查/测试 64.3s）。
  - `cargo xtask guard --base 38f3b35a3 --profile perf`：退出码 0，总体**通过**；`bench-quick`（16 用例）与 `bench-edit`（14 用例）correctness/workload 全通过，所有 Undo/Redo `stats_rescan_notes=0`；报告 `target/guard/run-1798876511-49048/report.md`，日志 `target/edit-hud/p0-audio-guard-perf.log`（构建 16.2s，检查 1.1s）。
- 最终代码范围含 P0 `e7dc25a4e`、P1 `08686ec49`、音频 `8146933b4` 与进度记录 `dff9026a5`；本节为纯文档补充，不改变生产代码。交付 `.app` 在本记录提交后以 `cargo xtask app` 重建，日志 `target/edit-hud/p0-audio-app.log`，版本以构建输出与最终回复为准。

### 剩余阻塞（需用户/人工前台）
- H3 规格的 Tracy 交互阶段归因、关闭 Tracy 的 release 五轮交替、首个正确反馈/收敛/最长帧/峰值内存、真实播放中试听与悬挂音听感、真实前台 HUD 手势与分离窗目检：均需要真人打开真实 MIDI、在前台执行 HUD 手势/滚动缩放/Undo-Redo/试听/对比后采集，自动环境只能采到启动空闲样本，不能伪装为通过。
- 量化选中音符：仓库无明确命令定义或算法，等待用户确认是否新增及语义；未自行实现。
