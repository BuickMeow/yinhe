# 桌面编辑 HUD 第二轮（F1～F6）实施进度

本轮起点：`6db3c3f5ef5e0e6376c0c57463b6847963958b26`（分支 `master`，规格提交后的实际 HEAD）
规格：`docs/2027-01/edit-hud-followup.md`；前序：[首轮进度](edit-hud-progress.md)、[原计划](edit-hud-plan.md)

## 开工状态

- 并行未提交/未跟踪内容（其他会话，禁止覆盖/纳入）：`TODOS.md`、`docs/2026-12/spec-mirinae-vision.md`、`docs/2026-12/spec-mirinae-vision-2.md`、`查AM力度部分ghost的绘制引擎.miora`。本轮未纳入/未覆盖。
- 本轮仅桌面端与必要共享核心；不改移动端，不改类人化试听策略与范围，不推送。
- 4 个只读调查子任务已核对：PR/HUD/滚动条输入顺序与 seek 链、Riff/时间渐变与任务容器、量化/切分算法与菜单/i18n 触点。
- 固定起点 `6db3c3f5e` 相对前轮 H0/H3 只追加文档，代码等价；改前 release 核心基线沿用 `target/edit-hud/h0-bench-quick-base.log` 与前轮 H3 日志（1M notes / 16 tracks，release，Apple M5/macOS；`ok=true`、`workload_ok=true`、`stats_rescan_notes=0`，selection_materialize 1.837ms、midi_export_1m 8.972ms、undo_100 1.298ms）。新功能（收起动画、四项精确任务）在旧版没有对应路径，不能伪造旧基线；以当前 release 实测与核心回归日志对照记录。

## 编号进度

| 编号 | 状态 | 提交 | 摘要 |
|---|---|---|---|
| F1 输入归属 | 通过（自动帧序列/状态）；未测（真实前台分离窗/播放听感） | `0420ecfca` | 按下归属跨帧保持；HUD/两轴滚动条松手不穿透；seek 纯函数边界验证 |
| F2 收起与动画 | 通过（自动状态/离屏截图）；未测（真实前台/高 DPI 分离重并） | `c05c819a1` | 移除眼睛；标题仅收起按钮，固定移入标题右键；角落单按钮原位展开；旧 hidden 迁移、菜单恢复直接展开、静息不吞收起；动画可反向/裁剪/命中随可见范围 |
| F3 Riff 任务 | 通过（核心/任务/入口/状态/截图）；未测（真实前台听感/分离窗） | 核心 `58df5c87c`；UI `3c750c303` | 拖动实时延伸/周期/尾段 HUD；精确双轴延伸与新增次数、尾段余量、精确统计（音符/区域/生成量）与共享瓦片规则 |
| F4 时间渐变任务 | 通过（核心/任务/入口/状态/截图）；未测（真实前台可读性/分离窗） | 核心 `58df5c87c`；UI `7710f48fd` | 拖动实时弯曲与前后读数、HUD 真实映射曲线；精确端点/弯曲/重置/对比/应用取消；同 tick 重音保留 |
| F5 选中音符量化 | 通过（核心/任务/入口/状态）；未测（真实前台） | 核心 `1121b811a`/`58df5c87c`；UI `3ba61d1fd` | 起点/长度独立、当前量化档默认、强度；拍号/小节原点、最近合法网格等距取晚、半 tick 向较大、锁定/隐藏/非 MIDI 与混合子集过滤 |
| F6 参数化切分 | 通过（核心/任务/入口/状态/截图）；未测（真实前台） | 核心 `60bb83db8`/`58df5c87c`；UI `7da1819ae` | 保留剪刀/原网格即切；网格与等分、占空比、原始/结果数量、非法输入整体拒绝；首段保留 id、其余新 id、一次撤销 |

说明：F3～F6 各有独立提交并逐提交编译/测试核对：F3 UI `3c750c303`（4 个任务测试）、F4 UI `7710f48fd`（8 个）、F5 UI `3ba61d1fd`（13 个）、F6 UI `7da1819ae`（16 个）；共享核心为 `58df5c87c`，F5/F6 核心另有 `1121b811a`/`60bb83db8`。专项基准与截图夹具在 `b614b73fe`，Tracy 阶段埋点在 `64396cb45`/`a288a1523`/`bba197385`，进度文档为最终 docs 提交。

## F1 输入归属

- 提交：`0420ecfca`（`fix(PR): 修正 HUD 与滚动条松手穿透定位播放头`）。
- 旧版根因（通过阅读当前帧顺序确认）：PR `interaction::dispatch` 先于滚动条/HUD 运行；egui 在 release 帧把 `press_origin` 清为 `None`，旧 `hud_blocks_pointer` 在释放帧返回 false；`drag/interact.rs` 释放分支只用 `hover_pos` 写 `cursor_tick`，调用 `cursor_tick_from_click`（选择工具），滚动条/HUD 松手都落入该分支；下一帧 `audio_transport::interpolate_playback_cursor` 检测 cursor 差并发 `Seek`。
- 修复：`view_interaction` 保存跨帧 `PointerGesture {viewport, doc_id, owner(Hud/Canvas/Other), press_pos}`；`begin_pr_pointer_frame` 在 PR 帧首从原始按下事件判定归属（同帧按下松开取事件位置；HUD 用上一帧登记可见矩形；弹层/画布外为 Other；切文档/失焦/指针丢失把当前手势标为 Other 直到松开）；`interaction::dispatch` 与 `handle_input` 点击分支拒绝非画布归属；`hud_blocks_pointer` 使用归属而非 release 帧 press_origin；抽取 `playback_user_seek_sample` 为 Seek 判定纯函数。
- 回归：`cargo test -p yinhe-egui --bin yinhe-egui followup_input_tests`（5 passed：HUD 点击/拖出/同帧点击不穿透与下一次点击生效；水平/垂直滚动条拖入画布保留滚动且 cursor_tick 不变；画布穿越 HUD；失焦/切文档旧松手被拦截；收起后仅小按钮拦截）；`user_seek_sample_only_when_playhead_actually_changed`（1 passed）。
- 第二轮新任务/类人化下的穿透复测：`precision_tests`、`edit_hud::humanize::tests`、`followup_input_tests` 均通过；任务面板按钮和控件使用同一 F1 归属机制；MIRINAE 复用同一 HUD 容器无独立输入路径。真实前台/分离窗/播放听感未测。

## F2 收起与动画

- 提交：`c05c819a1`（`feat(ui): HUD 收起为角落小按钮并支持可打断动画`）。
- 行为：展开标题只保留一个收起按钮，移除眼睛与固定按钮；固定/解除固定移入标题右键菜单，四角拖动吸附和位置偏好保留。收起态为单主题小图标按钮（宽 38/高 42 逻辑点），原位展开，无标题/计数/整行隐形热区；四项新任务复用同一外壳。
- 兼容：`EditHudPreferences` 自定义 serde 以 `hud_v2` 标记做一次性迁移（旧 `hidden=true` → `collapsed=true, hidden=false`）；新格式菜单隐藏保留；视图菜单/macOS 菜单恢复调用 `set_menu_visible` 直接展开并重置首帧；静息偏好关闭不吞主动收起按钮；`reveal_for_task` 确保显式新任务可见。
- 动画与命中：复用 `ui_kit::animation::animate_f32(PANEL)`；外框宽高过渡、内容裁剪+透明度随进度，字体不缩放；四角锚点保持；`host.last_rect` 返回当前动画实际矩形，收起后旧区域回到画布；快速反向从当前进度续播。收起清 HUD 文本焦点与半输入缓冲、释放原始对比、抑制当帧字段/任务提交输出，不取消任务、不丢种子/参数、不隐式写盘。
- 回归：`panel_renders_collapses_and_restores_without_eye`、`collapse_animation_reverses_from_progress_and_hit_follows_visible_rect`、`title_context_menu_toggles_pin_without_eye_or_header_pin`、`collapsing_hud_cancels_half_typed_field_without_implicit_commit`、`resting_preference_does_not_swallow_collapsed_button`、`collapse_preserves_humanize_task_seed_params_and_preview`、`collapsed_hud_only_blocks_small_button_and_frees_old_panel_area`、`warp_task_editable_endpoints_compare_hold_and_collapse_preserve_params`。
- 截图证据（离屏 wgpu 真实渲染，`target/edit-hud/`，由 `render_followup_hud_screenshots -- --ignored` 生成）：`followup-collapsed-dense-dark.png`、`followup-collapsed-dense-light.png`、`followup-collapsed-narrow-de.png`、`followup-collapse-start/mid/end.png`、`followup-collapse-reverse-mid/end.png`、`followup-task-{riff-dark,warp-light,quantize-dark,split-light}.png`；原有一套 `render_hud_screenshots_dark_light_and_notes` 重跑通过（静息/普通音符/区域/类人化深浅与密集背景）。已目检收起按钮/面板无标题占位、长德语窄窗不溢出错位、任务面板字段可读、Warp 弯曲数值框截图后发现过窄已加宽并重跑（当前截图以最终 HEAD 夹具 `b614b73fe` 为准）。
- 未测：真实前台交互、高 DPI 缩放、分离窗拖出/重并、macOS 红绿灯/窗口切换的实际观感；截图不能替代前台验收。

## F3 Riff 精确任务

- 入口：操作菜单与 PR 右键「Riff 精确重复…」（`EditAction::RiffTask`，快捷键体系可选绑定，macOS 原生菜单同步）。
- 拖动反馈：`group_scale.rs` 在拖动/松手帧写入当前帧 `RiffDragFeedback`（extent_ticks/extent_keys/period）；HUD 临时上下文显示步距、横向/纵向实际延伸、完整周期与尾段（`riff_extent_breakdown` 不四舍五入）。下一帧自动失效；松手仍走原 `handle_riff_repeat` 提交并扩框。
- 任务：`RiffTask::start` 冻结文档、选区与区域快照；默认 0 延伸禁用应用；延伸量是唯一事实源，新增次数由延伸量换算，编辑次数时保留当前余量；步距只读为原选框周期（内核固定周期，无独立间距算法）。统计 `Document::repeat_keys_extent_stats` 与提交共用 `copy_cell_target`/区域候选遍历，不物化音符副本；显示新增普通音符、新增区域、区域生成量及原选区+新增的结果总量；参数变化当帧先显示「待计算…」，刷新后显示精确值。视口 ghost `riff_ghost_notes_in_window` 只扫描命中窗口的源音符与瓦片，不随视口改变提交范围。
- 验证：核心 `riff_task` 5 passed（原件+2 次=3 份、部分 150 tick 尾段裁剪、双轴 5 副本、key 边界、重叠跳过、区域独立 ID/生成量、零跨度、副本独立）；任务 `precision_tests` 覆盖混合音符+区域计数、预览/ghost 与提交逐项对照、撤销重做、锁定成员、另一选区旁观不动、修订变化失效。release `hud_followup_bench` 50k 选区（关闭 Tracy，5 轮连续复核中位/最差）：启动 0.40/0.97ms、调参中位 0.70/1.03ms、窗口 ghost 中位 0.03/0.03ms、应用 17.15/25.48ms。

## F4 时间渐变精确任务

- 入口：操作菜单与 PR 右键「时间渐变参数…」（`EditAction::WarpTask`，macOS 同步）。
- 拖动反馈：`edge_gesture.rs` 交叉轴拖动实时写入 `WarpDragFeedback`（t0/t1/bend + 真实 `warp_front_back_percent` 前后 10% 读数），tooltip 用同一读数（本地化），HUD 临时面板显示数值并绘制按 `warp_curve_samples` 采样的横轴原时间/纵轴结果时间真实映射曲线（不画示意曲线）。松手仍走 `handle_selection_warp`。
- 任务：独立编辑起点/终点/弯曲（±`FULL_BEND`，默认中性 0），前段/后段只读派生，支持重置回原始端点+中性、按住对比原始、取消/应用；`WarpTask::ghost_notes_in_window` 用单调映射反查源 tick 范围并逐音符调用 `warp_note`；提交调用 `warp_selected_time`；无效/中性不置脏不写历史。
- 验证：核心 `time_warp` 7 passed（中性、正反弯曲、镜像、端点、极短 1 tick 跨度、越界夹取、同 tick 不合并、极大跨度不 panic、真实采样点）；任务测试覆盖编辑端点后预览/提交等价、±8/±40 预览与提交逐项一致、同 tick 重音各自保留、无效端点禁用并安全重置、对比按住/松开、收起保留参数。release 50k（关闭 Tracy，5 轮中位/最差）：启动 0.55/0.65ms、调参中位 0.00/0.00ms（首个变化早停，O(1) 探测）、窗口 ghost 中位 0.02/0.02ms（视口 34,320 ghost）、应用 17.48/18.93ms。

## F5 选中普通音符量化

- 入口：操作菜单、时间线/PR 右键「量化选中音符…」（`EditAction::QuantizeNotes`，macOS 同步）。
- 核心：`QuantizeNotesParams { interval, quantize_start, quantize_length, strength }`；`Document::editable_selected_notes_in` 只保留 MIDI、PR 可见、未锁定并在选中轨集合内的音符（锁定/隐藏/非 MIDI 跳过，区域不参与）。起点最近合法网格使用工程拍号/小节原点（`QuantizeGridContext::from_model` + `nearest_grid_with_bars`，小节起点/下一小节/按小节原点取整网格为候选，等距取较晚）；长度向最近正网格时值靠拢且至少一个时值；按原值+目标差×强度，宽位运算，四舍五入半 tick 向较大值；异常零长度输入规范为至少 1 tick；结果夹合法 u32 不回绕，重叠/同起点重音逐个保留身份与力度。
- 任务：默认仅起点、网格取当前 PR 量化档（`resolved_with_time_sig`）、强度 100；两项都关/强度 0/网格不可用禁用应用（并展示网格不可用状态）；混合选择显示作用普通音符数与忽略音符/区域数；预览与提交共用 `quantize_note_with_context`（任务冻结网格上下文）；按住对比、取消、应用一次撤销；锁定显式选区应用避免动态轨道状态二次过滤。
- 验证：核心 `quantize_selection` 7 passed（固定 120 tick 110/245/370 在 100%→120/240/360、50%→115/243/365、0%、等距取晚、短音/等距长度、双项原值计算、拍号 3/4 + 512 tick 小节原点与边界等距取晚、零长度/越界、重叠重音、锁定/隐藏/非 MIDI、撤销重做与新分支）；任务测试覆盖默认档/预览提交对照/调整开关/强度/网格不可用/混合过滤/目标选择隔离/视口窗口局部预览但提交全目标。release 50k（关闭 Tracy，5 轮中位/最差）：启动 0.72/0.81ms、调参中位 0.00/0.00ms、窗口 ghost 中位 0.15/0.16ms、应用 22.34/22.72ms。

## F6 参数化切分

- 入口：操作菜单、时间线/PR 右键「参数化切分…」（`EditAction::SplitNotes`，macOS 同步）；原剪刀线与网格即切命令保持不变。
- 核心：`SplitNotesParams { mode: Grid|Equal, interval, parts, duty_percent }`；网格模式复用 `grid_cuts_in_note` 绝对切点（首尾不足格保留）；等分从原始总长度直接计算每个边界（`start + len*i/parts`，不逐段累加）；占空比 1～100，每段从自身起点缩短且至少 1 tick 不超段尾；参数或任一目标非法整体拒绝（`NoGrid/ZeroParts/PartsExceedLength/InvalidDuty/IdExhausted`），不静默减段；片段继承轨道/音高/力度等属性，首段保留原 id、其余新 id，一次 Notes 撤销。
- 任务：默认网格模式+当前量化档+占空比 100%，可切换每颗等分；默认等分数 2、网格可输入 tick；显示作用子集/原始数量/结果数量；非法输入明确提示并禁用应用，预览保持原件占位；锁定显式成员应用；对比/取消/应用、修订失效清理与 F2 收起一致。
- 验证：核心 `split_parameterized` 7 passed（10 tick 等分 3 段完整覆盖、50% 间隙与 1 tick 下限、1 段/无切点无变化、跨格短尾/首尾保留、非法输入原子拒绝、锁定/隐藏与旁观区域、同 tick 重音与计数对照）；任务测试覆盖网格/等分/占空比/预览提交对照/错误/撤销/混合过滤/目标选择隔离/面板禁用。release 50k（关闭 Tracy，5 轮中位/最差）：启动 1.68/1.72ms、调参中位 0.88/0.94ms、窗口 ghost 中位 0.07/0.08ms、应用 23.92/23.98ms。

## 跨项验证与证据

- 回归命令摘要（最终 HEAD，逐功能提交均已单独编译测试）：
  - `cargo test -p yinhe-egui --bin yinhe-egui edit_hud::`：58 passed / 4 ignored（含 precision 16、humanize、region、HUD 输入测试与两个截图夹具）。
  - `cargo test -p yinhe-egui --bin yinhe-egui piano_view::drag`：86 passed / 1 ignored；`followup_input_tests`：5 passed；`i18n_tests`：6 passed；`chrome::menu_actions`：5 passed；`dialogs::settings::shortcuts`：9 passed。
  - `cargo test -p yinhe-editor-core --lib document::note_edit`：166 passed；`time_warp` 7；`shortcuts` 9；`audio_settings` 41；`audio_settings::layout` 4。
  - 截图：`render_hud_screenshots_dark_light_and_notes -- --ignored` 与 `render_followup_hud_screenshots -- --ignored` 通过，输出 `target/edit-hud/*.png`。
  - `cargo clippy -p yinhe-editor-core -p yinhe-egui --lib --tests --bin yinhe-egui` 无 warning；`cargo fmt --all`。
- 性能与基线：
  - 固定起点 `6db3c3f5e` worktree release 基线（`target/edit-hud/followup-baseline-anim.log`、`followup-baseline-humanize.log`）：旧 HUD 无收起过渡动画（瞬时切换）60 帧面板开销中位 0.626ms / p95 0.714ms / max 1.046ms（total 38.50ms）；旧版 50k 选区类人化任务启动 1.302ms、调参 drag 中位 1.079ms/p95 1.461ms、窗口 ghost 1.065ms、应用 9.869ms、峰值 RSS 25.4MB。新四项任务/收起动画在旧版无对应路径，未伪造旧基线。
  - release `hud_followup_bench` 关闭 Tracy 连续 5 轮（50,000 notes / 16 tracks / 7 调参轮，日志 `target/edit-hud/followup-bench-notracy-5x.log`）：Riff 启动中位 0.40ms/最差 0.97ms、调参 0.70/1.03ms、窗口 ghost 0.03/0.03ms、应用 17.15/25.48ms；时间渐变 0.55/0.65ms、0.00/0.00ms、0.02/0.02ms、17.48/18.93ms；量化 0.72/0.81ms、0.00/0.00ms、0.15/0.16ms、22.34/22.72ms；切分 1.68/1.72ms、0.88/0.94ms、0.07/0.08ms、23.92/23.98ms；收起动画反向 60 帧每帧最大 0.004~0.005ms（总 0.12~0.13ms，反向中间帧 8 帧），关闭 Tracy 无逐帧额外开销。
  - `cargo xtask bench quick --no-history --rounds 3`（日志 `target/edit-hud/followup-bench-quick.log`，1M notes/16 tracks/Apple M5）：16 用例 `ok=true`/`workload_ok=true`、`stats_rescan_notes=0`；中位/最差 `undo_single 0.014/0.018ms`、`redo_single 0.015/0.017ms`、`undo_100 1.147/1.662ms`、`redo_100 1.056/1.093ms`、`undo_3000 0.087/0.089ms`、`redo_3000 0.284/0.286ms`、`move_single_commit 0.009/0.025ms`、`selection_materialize 1.996/2.379ms`、`midi_export_1m 9.228/9.816ms`、`midi_parse_1m 6.379/7.070ms`；与改前 `target/edit-hud/h0-bench-quick-base.log` 同量级。
  - 真实 44M MIDI / GPU Raw 关闭 LOD：`cargo test --release -p yinhe-egui --bin yinhe-egui single_track_ab_bench -- --ignored --nocapture`（`target/edit-hud/followup-raw-single.log`，Apple M5，44,444,444 notes/193 tracks，BenchDriver 默认 `lod_enabled=false`）：解析 1019ms；单轨加载 112.16ms（upload 97.03ms，首帧 8.79ms，1 帧精确），单音符编辑 9.01ms、Undo 2.59ms、Redo 1.19ms、hide/unhide 1.13/0.95ms；全轨加载 384.89ms，全轨编辑 9.64ms，RSS 781.3MB / GPU 资源 531.6MB。`interaction_ab_bench` 在编译阶段超出 120s 单项预算后中止，未计入通过。
  - Tracy 启动空闲样本：`cargo xtask tracy --seconds 8 --out target/edit-hud/tracy-followup` 采集 57 帧/344 zones（仅启动，不作为交互证据）。
  - Tracy 自动交互阶段样本（headless release `--features tracy`，非真实前台）：`target/edit-hud/tracy-followup-interaction/`（`capture.tracy` 11KB、`capture.csv`、`capture.events.csv`、`capture.frames.csv`、`bench.log`）。以 `HUD_BENCH_NOTES=200000` 运行 `hud_followup_bench`，采到 3 帧 / 85 zones / 1.7s：`HUD::TaskStart` 4、`HUD::TaskTune` 26、`HUD::TaskWindowGhost` 28、`HUD::TaskApply` 4、`HUD::TaskUndo` 4、`HUD::TaskRedo` 4、`HUD::CollapseAnimation` 1，以及 `Edit::PushUndo`/`Edit::Undo`/`Edit::Redo` 各 4；无逐音符埋点。该样本验证了跨任务阶段/收起动画/撤销重做的粗粒度归因链路；不等同于真实前台 HUD 点击与帧分位。
- 未测/未决（不报通过）：
  - 真实前台窗口操作、真实鼠标手势、播放/暂停跳转听感、分离窗拖出重并、高 DPI 显示与 macOS 菜单栏真实点击未测；所有离屏截图/状态断言不能替代前台验收。
  - 真实前台 Tracy 交互（人工 HUD 点击/收起/调参/应用撤销/听感）未测；`target/edit-hud/tracy-followup-interaction` 为自动 headless 阶段样本，仅覆盖任务状态/动画计算与 Undo/Redo 阶段，不能替代前台帧分位与听感。关闭 Tracy 的 release 任务基准已连续复测 5 轮（见上），但未测真实前台窗口帧分位。
  - Broken World 44M Raw 关闭 LOD 已完成 `single_track_ab_bench` 单轨加载/编辑/撤销/显隐与全轨对照；`interaction_ab_bench` 未完成（编译超 120s 预算中止），完整多场景矩阵未测。
  - 严格改前 release 基线：固定起点前轮 H0/H3 日志可作核心回归基线；F2/F3～F6 为新增行为，旧版无对应实现可供同条件对比，已明确标注而不是伪造。
- 其他会话文件未纳入本提交；未推送；移动端未改。
