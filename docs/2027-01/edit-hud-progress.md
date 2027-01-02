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
| H1.1 | 未开始 | - | PR 常驻浮岛宿主与持久化 |
| H1.2 | 未开始 | - | 普通音符字段与表达式/相对拖动 |
| H1.3 | 未开始 | - | 侧栏共享、快捷键/菜单/主题/可访问性复核 |
| H2.1 | 未开始 | - | MIRINAE 五种上下文 |
| H2.2 | 未开始 | - | 网格/占空比/力度渐变参数 |
| H2.3 | 未开始 | - | 生成量统计与窗口复用 |
| H2.4 | 未开始 | - | 实画漏斗、复制/Riff/保存重开/栅格化 |
| H3.1 | 未开始 | - | 非模态类人化 |
| H3.2 | 未开始 | - | 播放/试听/对比/异步验证 |
| H3.3 | 未开始 | - | 量化/时间渐变/Riff/切分迁移 |
| H3.4 | 未开始 | - | 清理旧路径与回归、验收交付 |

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

