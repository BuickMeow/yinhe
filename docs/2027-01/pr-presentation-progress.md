# PR 画面连续性与实时交互统一执行记录

## 开工基线

- 开工 HEAD：`5093f259464d9595c4984d6df859de7bd0c80980`（`docs(PR): 明确双路径画面连续性与共同决策验收`），分支 `master`。原始基点固定为 `5093f2594`，后续区间均以它计算。
- 平台：macOS 27.3（Darwin 27.3.0），Apple M5 arm64；桌面离屏测试 wgpu Metal 后端（headless Apple M5 GPU，测试夹具显式请求 `INDIRECT_FIRST_INSTANCE` 与可用时间戳特性）。
- 已有差异（非本任务，保护不动）：`M TODOS.md`；未跟踪 `docs/2026-12/spec-mirinae-vision.md`、`docs/2026-12/spec-mirinae-vision-2.md`、`.miora` 文件。上轮 `pr-cull-progress.md` 仅作定位线索，不继承其通过结论。
- 本任务提交：`1f7498a4e`（`fix(PR): 统一双路径呈现交接并修复动画与 Ghost 竞态`）、`5f4f0893a`（LOD 摘要档 AR/Ghost 逐帧回归）、`193429c8a`（P5 Tracy/性能验收记录）。
- 仅改桌面 PR 呈现与共享渲染基础；未改移动端、裁剪算法、GPU 默认/旧配置、音频、工程格式、编辑语义与 `TODOS.md`。

## P0 基线、反例与取证

### 基线命令

- 修前 debug：`cargo test -p yinhe-egui --bin yinhe-egui piano_view::progressive::tests -- --test-threads=1`：95 passed。
- 修前 release：`cargo test --release -p yinhe-egui --bin yinhe-egui piano_view::progressive::tests -- --test-threads=1`：95 passed（0 failed）。
- 修前 wgpu：`cargo test -p yinhe-wgpu --lib -- --test-threads=1`：210 passed，12 ignored（与后续一致）。
- 环境/样本：`VIEW_W=320 / VIEW_H=200 / ppu=2 / key_height=10 / scroll_y=620` 合成工程；含不同轨颜色（红轨 0 / 绿轨 1）、主音符 key60 tick10..40、额外 320 个键 40..80 音符用于制造可见多 chunk 工作；真实布局动画捕获序列来自 workspace 300px、宽 320、`arr_split=0.3`、无混音台、60Hz、`cubic_out`、`PANEL=0.18s`。
- 修前红测失败日志：`target/pr-presentation/red-p0.log`（摘录）。

### 修前失败与根因取证

1. **连续 AR 动画目标逐帧重建**
   - 新测试 `ar_collapse_animation_keeps_target_capacity_and_tracks_viewport` 修前失败：`AR 连续高度变化每帧重建了目标：gen0=2 当前 gen=4 帧 2`。
   - 根因：`piano_view::show` 每帧调用 `RenderContext::ensure_size(pw,ph)`；AR 收起动画每帧改变 `piano_content_rect` 高度，`recreate_target` 递增代次并把刚完成的中间目标释放/降级；CPU 路径 `PaintPlan::Present` 用 `paint_texture_only` 把 retired 旧纹理整张拉到新 rect，未提供已显示纹理的实际场景、有效视口与 UV，也未使用共享重投影；GPU 渐进在 `projection_changed` 期间不启动新任务，但目标仍每帧重建。
   - 同时 Scroll 测试暴露 CPU 旧纹理不按当前视口平移（整图拉伸而非 `placement_to`），新露出区域只能等底图追平。
2. **CPU 按下选框进入 Ghost 的竞态闪烁**
   - 新测试 `ghost_press_race_between_ui_select_and_sample_does_not_flash` 修前失败：`UI 选帧后工作线程提交不得让已选合成画面闪成空白（overlay=false）`。
   - 根因：CPU 分支在 UI 判定 `ghost_overlay` 后、egui 采样前，工作线程仍向同一 `RenderContext.front` 纹理提交隐藏源后的新底图；UI 先因底图未追平把 Ghost 置空（旧分支 `ghost_overlay = None`），随后采样到已清掉源的新底图 -> 空白帧。
   - 已确认 GPU 控制路径同一时刻无此 CPU 线程写前缓冲路径；但 GPU 旧判定仍以 `front_shows_raw_data(data_sig)` + 模式分支推断源是否已隐藏，且隐藏变化无法局部刷新时未与 CPU 共用源可见规则。

## P1–P2 共享呈现事实、接管与 Ghost 交接

### 真实调用链（提交后）

**CPU 异步窗口路径**

1. `piano_view::show`：布局传入当前内容尺寸与动画容量；`render_ctx.ensure_capacity(viewport, capacity)`（容量不变不重建）。
2. `gpu::upload_and_prepare` CPU 分支：
   - `RenderContext::ensure_staging_target()` 取得后缓冲视图与 `token`；仅 `(token, generation, doc_id)` 变化时 `RenderThreadHandle::update_target_with_capacity`，在同目标锁下换代 `target_epoch` 并清空未绑定的提交事实。
   - `NoteLayerCache::update` 构建失效 key；`take_instances` 取走载荷，若线程层未真实持有该 cache key（`note_layer_uploaded == false`）从分键桶恢复，不缓存空层。
   - 隐藏源变化当帧在 UI 线程对**当前显示纹理**（可能是 retired 旧尺寸预览）执行 `render_legacy_note_rects`：按显示场景 uniform 对受影响 key 行做透明清除+重画（`NoteLayerCache::instances_for_keys`），保留旁观/重音行；不再依赖下一帧整窗追平。提交帧（`retained_still_in_model`）保留目标 Ghost 补位，不把目标同时画进旧底图。
   - 构建 `RenderJob{ data_sig/style_sig/hidden_hash/hidden_empty/hidden_keys/viewport/uv_max, target_generation, doc_id }`；`send_job` 绑定当前 `target_epoch`。
   - 工作线程：暂停门后合并队列 -> 校验 generation/doc/epoch -> 上传层与 uniforms -> 设置 target capacity -> 以有效视口 draw -> 提交目标锁内再次校验 generation/doc/epoch -> `queue.submit` -> 发布 `SubmittedFrameMeta` 与真实 `SubmittedFrameMeta.viewport/uv_max/data/hidden/layer keys` -> 锁外唤醒 UI。完成回调与重复唤醒字段已删除（见 P4）。
   - UI 下一帧：`submitted_meta` 与当前请求内容一致且带来新画面时 `RenderContext::swap_front_and_back_keep` 提升后缓冲，再 `apply_presentation(adopt_presentation(has_front, retired_legal, doc_matches))` 释放 retired；记录 `CpuDisplayedFrame` 作为**实际采样纹理**事实（`content/scene/viewport/uv_max/target_generation`）。
   - 呈现：`presented(target_generation)` -> `fixed_placement` -> `classify_coverage` 决定 `PaintPlan::Preview(placement)`/`Blank`；`paint_front_placed` 按有效 UV 采样；失效/不兼容返回 `Blank`，不假造内容。
3. Ghost：`GhostHandoff::update` 接收 `source_presence`（由实际显示内容与当前请求计算）与 `displayed_matches_data`；不再存在 CPU 专属 `ghost_overlay = None` 抑制或模式分支源补位。`SourcePreview` 统一在旧底图仍隐藏源且当前隐藏为空时补位。

**GPU Progressive 路径**

1. `gpu::upload_and_prepare` GPU 分支计算同一 `data_sig` 与 `ContentVersion::with_hidden`；`piano_view::show` 同样只按容量变化调用 `ensure_capacity`。
2. `ProgressiveState::frame` 设置 renderer 目标容量；`DisplayedFrame` 记录 `version/doc_id/target_generation/scene/uv_max/quality`；`presented_texture()` 输出绑定实际前缓冲的事实，`RenderedQuality::Partial` 明确标记不完整。
3. 呈现与调度共用规则：`paint_for_current` 走 `fixed_placement`（环形画布仍保留原 `HorizontalDisplay` 专属寻址与 pending/覆盖）；`more_work_pending` 与 `coverage_input` 走 `classify_coverage`（区分 Empty/Invalid/Preview/NeedsFill/CaughtUp；边界 Clamp 不算覆盖）；`draw_full_to_front`、`detail`、`swap` 的接管结论走 `adopt_presentation`。
4. Ghost 与 CPU 共用 `source_presence`、`displayed_matches_data` 和 `GhostHandoff::update`；GPU 局部隐藏刷新仍由 GPU upload/partial 调度器负责，不把环形寻址复制到 CPU。

### 共享决策与测试对应

| 决策 | 实现位置 | 生产消费者 | 主要测试 |
|---|---|---|---|
| 固定纹理身份/位置/有效 UV | `gpu_view::fixed_placement`（复用 `ViewParams::placement_to` + `TexturePlacement::pieces/uv_max`） | CPU 分支 `PaintPlan::Preview`；GPU `state::paint_for_current` | `ar_collapse_animation_keeps_target_capacity_and_tracks_viewport`、`shared_presentation_slow_producer_follows_view_and_rejects_incompatible_projection`、`placement_to_reuses_identity_transform_and_rejects_layout_change` |
| 覆盖/缺口/追平 | `gpu_view::{CoverageInput, classify_coverage, CoverageState}` | CPU `upload_and_prepare` 覆盖分类；GPU `ProgressiveState::coverage_input/more_work_pending` | `shared_presentation_rules_match_real_cpu_gpu_facts_and_counterexamples`、`shared_presentation_slow_producer_follows_view_and_rejects_incompatible_projection` |
| 源与 Ghost 交接 | `gpu_view::{source_presence, displayed_matches_data}` + `GhostHandoff::{update, retained_still_in_model}` | CPU/GPU 同一入口 `upload_and_prepare` 末尾 | `cpu_gpu_shared_ghost_case_table_keeps_single_visible_outcome`、`cpu_gpu_shared_ghost_cancel_restores_single_source`、`cpu_gpu_real_marquee_gesture_press_move_zoom_release_and_cancel`、`ghost_press_race_between_ui_select_and_sample_does_not_flash` |
| 身份与接管 | `gpu_view::adopt_presentation` + `RenderContext::{apply_presentation, swap_front_and_back_keep, ensure_capacity}` | CPU 分支与 GPU `detail/state` | `cpu_gpu_mode_switch_isolates_inflight_jobs_and_recovers_edits`、`cpu_gpu_cpu_roundtrip_recovers_taken_window_payload_after_switch`、`gpu_empty_restore_blocks_late_cpu_writer_before_first_sample`、`render_context::tests::capacity_reuses_target_across_viewport_changes` |

### 已删除/收拢的旧分支

- 删除 CPU 路径 `PaintPlan::Present` 与 `RenderContext::paint_texture_only`（改为共享 `Preview(placement)`，不再整图拉伸）。
- 删除 CPU 专属 Ghost 抑制分支和仅 CPU 生效的隐藏源 `remember_hidden_sources`/source preview 条件；`GhostHandoff` 改为统一消费实际底图 `SourcePresence`。
- 删除 GPU `gpu.rs` 对 `front_shows_raw_data(v.data)` 的直接判定与无消费者的 `is_content_submitted`/`is_content_rendered`/完成字段；`ContentVersion` 显式带 `hidden_hash/hidden_empty`，不再由当前请求倒推。
- 删除 `RenderThreadHandle` 提交后的重复 `on_submitted_work_done` 唤醒与 `rendered_*` 记录；提交即唤醒仍保留，`notify_submitted`/渲染器计时与 GPU 预算通知未动。

### 共同用例与反例

- 共同用例表 `cpu_gpu_shared_ghost_case_table_keeps_single_visible_outcome`：同一合成内容/视口/生成器分别走真实 CPU `render_thread`（暂停底图制造慢生产者）与真实 GPU `ProgressiveState`，逐步验证静止按住同位置单次合成（与空底图 Ghost 参考像素一致）、移动后旧位置清空/目标即时出现、仅视口平移 Ghost 不消失且位置正确、松手提交单份并收敛；`cpu_gpu_shared_ghost_cancel_restores_single_source` 覆盖取消恢复。
- 真实手势 `cpu_gpu_real_marquee_gesture_press_move_zoom_release_and_cancel`：用真实 `sel_drag_frame`（已有选框按下/按住/移动/非整数缩放/松手/Esc）产生 Ghost/隐藏源与 `NoteDragDelta`，验证两路径同规则。
- 反例 `shared_presentation_rules_match_real_cpu_gpu_facts_and_counterexamples`：从两套真实适配器取得等价底图事实后，分别只改文档、隐藏版本、视口、覆盖/待补画、目标代次，断言只有对应决策变化（文档 -> Unavailable/Cleared；隐藏 -> StaleShows/StaleHides；视口 -> 映射平移但数据仍匹配；边界复制/待补画 -> NeedsFill 不算 CaughtUp；代次/顺序 -> Ready/Pending/Cleared）。

## P3 连续尺寸变化

- 容量模型：`RenderContext` 区分物理纹理容量（`width/height`）与有效绘制视口（`frame_info(requested).actual = min(requested, capacity)`）及 `uv_max = requested/capacity`；渲染深度附件按容量分配（`InstanceRenderer::set_target_capacity`/`ensure_depth_for_viewport`），draw viewport/scissor/缩放按有效视口；CPU `SubmittedFrameMeta` 记录有效视口与 UV，GPU `DisplayedFrame` 记录实际场景与 UV。
- 布局供给：`LayoutInfo::piano_capacity_rect` 用 `union_positive_rects` 合并当前内容矩形、目标内容矩形与动画起始槽位矩形；高度/间隙线性插值时当前槽位位于凸包内，所以 AR 收起/反向展开/中途反转整段动画容量恒定，仅动画开始/结束各准备一次目标。`show_pianoroll_split` 将容量传给 `piano_view::show`；自由窗口拖动无动画终点时容量按当前请求处理，不靠延时猜测结束，短时预览走 `placement_to` 合法重投影。
- 测试：`ar_collapse_reverse_and_mid_reversal_track_without_per_frame_realloc`（纯收起、反向展开、动画途中反转逐帧像素对齐，容量变化次数与目标代次对齐）、`ar_collapse_animation_keeps_target_capacity_and_tracks_viewport`（收起同时滚动）、`piano_capacity_rect_covers_collapse_and_expand_animation`、`capacity_reuses_target_across_viewport_changes`、`shared_presentation_slow_producer_follows_view_and_rejects_incompatible_projection`（横向/反向/纵向/非整数缩放/不兼容布局）。
- 未用整图拉伸、锁旧帧、停动画、阻塞 UI、降精度或无限重绘；未按全屏最大尺寸永久预留；动画结束后容量落到目标值（一次重建）。

## P4 遗留审查与按证据处理

- **待上传载荷丢失**：新增红测 `cpu_gpu_cpu_roundtrip_recovers_taken_window_payload_after_switch`（scroll 与 edit 两例）修前失败：切 GPU 再切回 CPU 后空白。修复：`RenderThreadHandle::note_layer_uploaded` 跟踪实际持有的音符层 cache key；任务被目标换代丢弃后 UI 从 `NoteLayerCache` 分键桶 `cached_instances()` 恢复载荷，不重建模型、不缓存空层、不每帧全量重传。
- **就绪变化/旧写入**：`update_target_with_capacity` 按 `(token, generation, doc_id, view)` 换代 `target_epoch` 并清空提交事实；`send_job` 绑定 epoch，工作线程入队、提交前、目标锁内均校验 generation/doc/epoch；CPU 双缓冲保证 UI 选帧后工作线程只写另一缓冲。`gpu_empty_restore_blocks_late_cpu_writer_before_first_sample` 验证 GPU 空模型/恢复期间旧 CPU 绿色不同位置任务最后放行仍不覆盖首采样。
- **目标锁与提交临界区**：只在目标/视图/文档/代次变更时更新目标（稳定帧不再每帧加锁）；提交临界区只覆盖最终校验+`queue.submit`+发布元数据，不覆盖上传/绘制/GPU 等待。`update_target_with_token` 与提交共用 `target_lock`，未恢复检查与写入间竞态。
- **重复唤醒/完成字段**：检索确认 `is_content_rendered`/`is_content_submitted` 无生产/测试消费者；提交后已有主动唤醒，`on_submitted_work_done` 仅重复唤醒和写无用完成字段，已删除，保留 `notify_submitted` 计时通知与渐进 `GpuCompletion`。
- **LegacyDraw**：桌面 `App` 启动后 `render_host.render_thread` 恒为 `Some`（`app.rs` 创建即挂载）；PR `LegacyDraw` 仅用于测试/无渲染线程夹具及渐进不支持批处理/绘制失败回退（`supports_progressive_batches` 等硬件能力）。保留回退以覆盖兼容场景与移动端共享视图，不将测试夹具当作生产兜底理由；已知无渲染线程路径仍走同步 fallback 并由 `dual_path` 测试覆盖。若后续确认桌面构建永远存在线程且所有目标 GPU 支持批处理，可在 `piano_view` 入口按能力条件删除同步 fallback，但需补 Windows 老驱动复测证据。

## P5 验证、交付与停止条件

### 本轮已执行

- `cargo test -p yinhe-egui --bin yinhe-egui piano_view::progressive::tests -- --test-threads=1`：105 passed，0 failed（含 P0/P2/P3/P4 用例及新增 LOD 摘要档 AR/Ghost 逐帧用例）。
- `cargo test -p yinhe-wgpu --lib -- --test-threads=1`：210 passed，12 ignored。
- `cargo test --release -p yinhe-egui --bin yinhe-egui piano_view::progressive::tests -- --test-threads=1`：105 passed，0 failed（日志 `target/pr-presentation-release-tests.log`）。
- `cargo clippy -p yinhe-wgpu --all-targets --features test-support -- -D warnings`：通过。
- `cargo clippy -p yinhe-egui --all-targets -- -D warnings`：通过。
- `cargo fmt --all`：通过。
- `cargo xtask bench quick --no-history --rounds 3`：ok=true，workload_ok=true，16 用例 correctness/workload_ok 全部通过，全部 Undo/Redo `stats_rescan_notes=0`。
- `cargo xtask guard --plan --base 5093f2594` 与 `cargo xtask guard --base 5093f2594`：干净 worktree（提交 `193429c8a`，含新增 LOD 测试，无用户未提交文件）通过；31 项全部通过（含架构/文档/fmt/clippy/PR/AR/AM/编辑/保存/移动端共享回归/bench-quick；egui-progressive 141 通过），报告 `/Users/jieneng/Documents/GitHub/yinhe/target/guard/run-1798823106-6625`，日志 `target/pr-presentation-guard-final.log`。此前干净快照 `051c5b82c` 报告 `target/guard/run-1798821871-98757` 亦通过；主工作树直接执行因保护性未提交文件受阻（报告 `target/guard/run-1798821739-97700`），不拿工作树冒充提交快照。
- `cargo xtask quality --base 5093f2594`：完成；核心对象字段 `InstanceRenderer 31→32`（目的容量）、`ProgressiveState 25→25`、`Document 11→11`、`App 42→42`；源码行数 +2502，非空文件 +1（`gpu_view/presentation.rs`）；无新增循环/禁用边失败（日志 `target/pr-presentation-quality.log`）。
- `cargo xtask app`：生成 `target/release/bundle/osx/Yinhe.app`（`Yinhe 0.1.0 Build 4516 (051c5b82c)`），日志 `target/pr-presentation-app.log`。
- 附加回归：`arrange::scheduler::tests` 20 passed、`automation_panel::render::tests` 8 passed、`render_context::tests` 9 passed、`app::layout::tests` 9 passed。

### 补充 LOD 真实摘要档逐帧回归（提交 `5f4f0893a`）

- `lod_summary_ar_animation_tracks_frames_without_per_frame_realloc`：CPU/GPU 两路径在 `ppu=0.2`、`select_lod_summary_level(true, 0.2)=Some(4)`、`renderer.lod_block()==Some(16)`（真 16-tick 摘要档）下重放 AR 收起与中途反转逐帧像素，断言音符几何中心对齐、持续摘要档、容量不变时不重建目标、放行后收敛。
- `lod_summary_ghost_hold_move_cancel_keeps_single_pixels`：同真实摘要档下验证静止按住（合成色等于空底图单 Ghost 参考色）、移动（旧位置无摘要残影、目标即时）、取消（源恢复、目标清空、不叠预览）、提交（目标持续一份并收敛），并检查旁观绿轨像素保留、全程 `lod_block()==Some(16)`。
- 两条测试 CPU/GPU 两模式均通过；debug 全量 `piano_view::progressive::tests` 105 passed，release 同过滤 105 passed。

### Tracy 分阶段归因（headless production，非前台 UI）

本机 `tracy-capture`/`tracy-csvexport` 可用；无前台窗口状态下不冒充真实桌面 UI/采样/呈现采集，以下为真实 Broken World 44M 生产 `ProgressiveState`/`ArrScheduler`/`InstanceRenderer`/`Edit` 链路的 Tracy 归因（`--features tracy`，release）。

- 场景 trace：`target/pr-presentation/tracy/candidate-scenarios/`（`capture.tracy` 152.56 KB，10.48 s，3,276 zones；`capture.events.csv`/`summary.txt`；`YIN_BENCH_FRAMES=120`，五场景）。
  - `PR::Frame`：501 次，总 624.74 ms，mean 1,247 µs，P50 1,250 µs，P95 2,035 µs，P99 2,485 µs，max 4,128 µs。
  - `PR::DrawRects`：381 次，总 505.30 ms，mean 1,326 µs，P50 1,500 µs，P95 1,853 µs，P99 2,293 µs，max 3,951 µs。
  - `PR::DrawDetail`：76 次，total 58.26 ms，P50 703 µs，P95 1,215 µs，P99 2,236 µs，max 2,571 µs。
  - `PR::PlanHorizontal`：422 次，total 34.02 ms，P50 93 µs，P95 172 µs，P99 190 µs；`PR::VisibleWork`：435 次，total 45.02 ms，P50 103 µs，P95 173 µs。
  - `PR::DevicePoll`：501 次，total 1.99 ms，P50 3.4 µs，P95 8.3 µs，P99 12.2 µs。
  - `GPU::Submit`：465 次，total 46.94 ms，P50 100 µs，P95 134 µs，P99 195 µs，max 492 µs（时间戳 GPU 真实耗时由场景日志输出，见下）。
  - `AR::Scheduler`：246 次，P50 456 µs，P95 745 µs，P99 959 µs；`AR::Draw`：246 次，P50 446 µs，P95 725 µs，P99 953 µs。
- 编辑/撤销 trace：`target/pr-presentation/tracy/candidate-raw/`（1.91 s，509 zones，85 个 PR 帧）。
  - `PR::Upload`：85 次，total 1.20 ms，P50 2.3 µs，P95 21.5 µs，P99 333.8 µs，max 371.2 µs。
  - `PR::PartialRefresh`：5 次，P50 206.9 µs，P95 1,353.7 µs；`PR::DrawRects`：49 次，P50 2,108 µs，P95 2,363 µs，P99 2,446 µs。
  - `PR::Frame`：85 次，P50 1,730 µs，P95 2,564 µs，P99 3,529 µs，max 3,712 µs；`PR::DrawDetail`：6 次，P50 1,714 µs，max 3,234 µs。
  - `Edit::PushUndo` 1 次 9.7 µs；`Edit::Undo` 2 次 mean 554 µs；`Edit::Redo` 1 次 552 µs；`PR::DevicePoll` P50 4.2 µs；`GPU::Submit` P50 104 µs。
- 归因边界：headless trace 无 egui 窗口/真实输入采样/egui-wgpu present 与前台帧；`frame_mark` 在前台 present 路径，headless 仅 3 个 frame；`UI::Input`/`UI::Prepare`/`UI::Overlay` 等需真实桌面会话采集，故前台 Tracy 与窗口呈现仍列未测。未新增逐事件埋点；使用既有 `PR::*`/`AR::*`/`GPU::Submit`/`Edit::*` zones 与 GPU timestamp 读回。

### 无 Tracy release 基线/候选同条件 5 轮交替复测

- 条件：基线提交 `5093f2594`（独立 worktree 编译）、候选提交 `5f4f0893a`（release，无 Tracy）；macOS 27.3 / Apple M5 / 32GB / headless Metal；Broken World 44,444,444 音符、193 轨、可见 689,865；关闭 LOD 的 Raw；每轮奇偶交替顺序（1/3/5 base→cand，2/4 cand→base），两版本各 5 轮；日志 `target/pr-presentation/perf/{scenarios,raw,single}/`，汇总 `target/pr-presentation/perf/summary.txt`。
- `scenarios`（`YIN_BENCH_FRAMES=30`，5 场景；中位数 [最小~最大]）：

| 场景 | 指标 | 基线 `5093f2594` | 候选 `5f4f0893a` |
|---|---|---|---|
| pr_playback | gap P50/P95/P99 ms | 16.67/16.67/16.67 | 16.67/16.67/16.67 |
| pr_playback | work_avg / gpu_total_avg ms | 6.15 / 3.47 | 5.65 / 3.38 |
| pr_playback | tex/s; full/starts/partial | 61.1; 0/0/0 | 61.5; 0/0/0 |
| pr_playback | preview_age_max ms | 0 | 0 |
| pr_pan_forced_16 | gap P50/P95/P99 ms | 16.67/16.67/16.67 | 16.67/16.67/16.67 |
| pr_pan_forced_16 | work_avg / gpu_total_avg ms | 2.26 / 0.47 | 2.10 / 0.50 |
| pr_pan_forced_16 | partial; tex/s; preview_age_max ms | 23; 49.4; 416.69 | 23; 49.6; 415.56 |
| pr_zoom_then_pan_forced | gap P50/P95/P99 ms | 16.67/16.67/16.67 | 16.67/16.67/16.67 |
| pr_zoom_then_pan_forced | work_avg / gpu_total_avg ms | 1.99 / 0.15 | 1.88 / 0.13 |
| pr_zoom_then_pan_forced | partial; tex/s; preview_age_max ms | 26; 53.8; 468.11 | 26; 53.6; 470.12 |
| ar_pr_paused_manual_scroll | gap P50/P95/P99 ms | 16.67/16.67/16.67 | 16.67/16.67/16.67 |
| ar_pr_paused_manual_scroll | work_avg / gpu_total_avg ms | 7.21 / 2.10 | 7.15 / 1.83 |
| ar_pr_paused_manual_scroll | full/tex/s; preview_age_max ms | 30; 122.8; 0 | 30; 122.4; 0 |
| ar_playback | gap P50/P95/P99 ms | 16.67/16.67/16.67 | 16.67/16.67/16.67 |
| ar_playback | work_avg / gpu_total_avg ms | 3.09 / 0.44 | 3.09 / 0.44 |
| ar_playback | full/tex/s | 30; 61.5 | 30; 62.0 |

  所有场景两版本 `>16.67ms` 与 `>33.33ms` 比例均为 0.0%；候选 `pr_pan`/`pr_zoom` 的 `preview_age_max` 落在基线轮间波动内（+0.4~2.0ms，范围重叠）；工作量（full/starts/partial/tex）一致。bench 仅输出 gap P50/P95/P99，不单独输出 max frame gap；最长底图年龄以 `preview_age_max`/`content_age_max` 记录（`pr_zoom_then_pan_forced` 基线 468.11/483.28ms vs 候选 470.12/485.08ms）。

- `raw_undo_scroll`（真实 Undo/Redo 后连续滚动；每轮 edit/undo/redo 各 8 次、undo_scroll/playback_follow 各 24 次）：

| 阶段 | 基线中位 [min~max] ms | 候选中位 [min~max] ms |
|---|---:|---:|
| edit | 22.85 [21.41~23.37] | 22.77 [22.64~23.17] |
| undo | 20.17 [19.41~21.89] | 20.46 [20.01~21.07] |
| redo | 20.53 [19.79~21.58] | 20.15 [19.53~20.96] |
| undo_scroll | 18.55 [18.02~18.63] | 18.26 [18.15~18.92] |
| page_jump | 16.72 [16.25~20.37] | 16.93 [16.04~20.18] |
| page_settle | 20.38 [19.98~21.51] | 20.89 [19.73~22.17] |
| playback_follow | 18.68 [18.47~18.94] | 18.05 [17.94~18.89] |

  工作量两版本均为 `full_redraws=0, tex_updates=53, partial 0→3, rects=3, chunks=3084, skipped=2`（基线第 4 轮出现 1 次 `full_redraws=2, tex_updates=52, skipped=1` 离群；候选 5 轮全部一致）。

- `single_track_ab`（单轨首帧/编辑/撤销/隐藏/全轨对照；5 轮中位 [min~max]）：

| 指标 | 基线 | 候选 |
|---|---:|---:|
| load_single total ms | 23.25 [22.89~23.51] | 23.76 [22.99~29.18] |
| first_frame ms | 1.30 [1.28~1.40] | 1.38 [1.29~1.39] |
| exact settle ms | 0.01 [0.01~0.02] | 0.01 [0.01~0.02] |
| load_full total ms | 116.61 [114.20~118.65] | 114.66 [114.07~121.37] |
| edit total/first_exact ms | 0.97 [0.92~4.54] | 0.99 [0.96~1.08] |
| undo / redo ms | 0.85 / 0.84 | 0.89 / 0.82 |
| hide / unhide ms | 0.66 / 0.66 | 0.68 / 0.64 |
| full_edit total/first_exact ms | 7.07 [4.69~7.08] | 7.10 [4.02~7.14] |

  两版本 `first_exact_ok=true`、`exact_ok=true`、`frames=1`、`full_redraws=0`；`load_bytes=6,608,016`、`load_full bytes=533,333,328`、编辑增量 bytes=12/copy=0 一致；RSS 样本基线 802.5MB / 候选 809.5MB，GPU 资源 533.7MB 相同（轮间波动范围内）。

### 状态分类

- 通过（离屏像素/状态回归）：CPU/Raw 与 GPU/Raw 的 AR 收起/展开/反转/同时滚动逐帧像素与容量复用；Ghost 静止/移动/仅视口/提交/取消/真实选框手势；共同用例表与反例；慢生产者视口变换/不兼容投影；尺寸与模式往返、待上传载荷恢复、旧写入阻断；LOD 开启且实际命中 16-tick 摘要档的 CPU/GPU AR 动画与 Ghost 按住/移动/取消/提交逐帧像素；既有共享矩阵覆盖 CPU/GPU × LOD 开/关。
- 通过（headless 性能/归因）：Tracy 生产调度与编辑/撤销链路分阶段 zone（见上）；无 Tracy release 基线 `5093f2594` vs 候选 `5f4f0893a` 5 轮交替场景/Undo-Scroll/单轨 A-B 复测，工作量与收敛指标一致，无新增整帧重绘或持续退化。
- 未测（不声称通过）：真实桌面前台 macOS/Windows 窗口逐帧动画与录屏、真实鼠标/触控板交互手感、前台 egui 输入/采样/present 与前台 Tracy；Windows 真机驱动兼容；1 亿音符真实工程端到端；真实音频设备播放跟随；Android/iOS 未改（不适用/未触达）。
- 失败：无（当前自动化与 headless 性能）。
- 受阻：前台窗口/Tracy UI present 采集与 Windows 设备不在当前可用环境；主工作树 guard 因保护性未提交文件受阻，已用干净 worktree 提交快照验证替代。
- 不适用：移动端适配、裁剪算法、默认 GPU/旧配置、发布打包。

### 净变化与职责

- 代码提交 `1f7498a4e`：25 文件（含测试），+2835/-333；其中生产代码主要新增 `gpu_view/presentation.rs` 共享规则，CPU 分支改用双缓冲/局部行补画/共享 placement，RenderContext 增加容量与 staging，renderer 增加容量深度与 legacy rect patch，render_thread 增加 epoch/token/元数据与载荷恢复；测试新增大量真实适配器/逐帧像素回归。
- 新增状态归属：`PresentedContent/PresentedTexture` 只由实际采样纹理的发布者维护（`CpuDisplayedFrame` 来自 `SubmittedFrameMeta`；GPU `DisplayedFrame`）；`RenderContext` 持有 front/retired/back 与容量，`RenderThreadHandle` 持有目标 epoch 与已上传层键，`GhostHandoff` 持有手势生命周期与隐藏源几何。失效由文档切换 `sync_document`（清 CPU 事实/GPU 帧）、容量/代次重建、模式切换 `ensure_pr_render_mode`、任务 epoch 拒收和 `GhostHandoff` 模型校验统一驱动。
- 保留差异理由：CPU 仍窗口实例构建+异步线程写后缓冲，GPU 仍全曲驻留+渐进/局部调度；两者只共享事实与呈现/交接决策，未合并调度器。测试便利性辅助（暂停门/测试 wgpu setup/捕获序列）仅在测试模块和 `test-support` feature 下生效。

### Windows WorkBuddy 复测单（缺 Windows 设备，未执行）

1. 记录基线与候选：基线 `5093f2594`，候选 `1f7498a4e`；Windows 版本、GPU、驱动、wgpu 后端（DX12/Vulkan）、窗口分辨率与缩放（100%/150%）、MIDI 样本及音符数、CPU/GPU 模式与 LOD 开关、是否前台。
2. 关闭 LOD、Raw、显式选 CPU：AR 连续收起/展开同时滚动，逐帧录屏并记录每帧准备/提交/采样与目标分配次数；期望动画期间目标容量复用（仅开始/结束最多一次重建），音符/key 行/网格对齐，新区域持续补齐，无冻结跳变。
3. 显式选 CPU：已有选框内按住进入 Ghost、移动、拖至边缘自动滚动、缩放、松手提交、Esc 取消；逐帧检查旧位置不残留、目标恰一份、旁观/重音不误伤、提交收敛后不再叠 Ghost；与 GPU 对照。
4. GPU 模式：空模型→恢复、GPU 未就绪时编辑/撤销、CPU→GPU→CPU 同视口往返并延迟旧 CPU 任务；确认旧写入不覆盖、首帧不闪空；重复 CPU/GPU 往返无资源泄漏。
5. 真实 Undo/Redo 后立即连续滚动与缩放；播放跟随；切页/关闭重开/全隐藏；用 Tracy 记录 UI/准备/等待/队列/绘制/采样/呈现，关闭 Tracy 同条件 release 复测至少 5 轮交替基线/候选，记录中位/最差/P50/P95/P99、内存与纹理峰值；对照前台 60Hz 目标，不能只看平均 FPS。
6. 运行 `cargo xtask guard --base 5093f2594`、`bench quick` 与 release 构建；保留日志/报告路径。未完成以上前台项目前不宣称 Windows 真机已通过。
