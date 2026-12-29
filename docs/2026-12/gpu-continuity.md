# 桌面 GPU 画面连续性修复与验证（2026-12-29）

## 基线、提交与范围

- 参考基线：`f197385c`（Build 4350）。
- 修复提交：
  - `dd7b393f` `fix(AR): 编辑失效时优先重画安全画面并保留覆盖预览`
  - `51036107` `fix(AM): 力度异步摘要等待期保留连续画面与提交预览`
  - `3e149840` `fix(PR): 编辑开始隐藏走局部刷新并在途保持底图连续`
  - `9b51cefe` `fix(PR): LOD 摘要层隐藏变化按 key 行局部刷新`
  - `f68bca4c` `fix(PR): 统一呈现交接并修复 CPU render_thread 画面连续性`
  - `26e2d0e6` `test(AM): 补齐多面板连续性与最终合成像素回归`
  - `d5640e31` `fix(PR): CPU 隐藏源补位仅在变化时记录并在恢复后释放`
  - `afcb4e77` `fix(AM): 切文档立即清空旧力度预览并阻断旧画面`
- 机器：Apple M5，32 GB，macOS，release；headless Apple M5 GPU。
- 样本：Broken World 44,444,444 音符 / 193 轨，Raw 关闭 LOD，可见 689,865 音符。
- 44M 最终五轮对照的当前代码为 `afcb4e77`；本文件单独提交。

## 重构前逐帧失败对照（release，基线 f197385c）

逐帧检查模型身份、隐藏状态、GPU 层、纹理代次、实际绘制、`PaintPlan`、Ghost、异步任务和最终像素后，复现到的失败如下；不同视图不是同一处原因：

| 视图/场景 | 基线首个异常帧 | 判定 |
|---|---|---|
| AR 窗口内编辑且 GPU 在途（`ar_edit_or_hidden_inside_window_rejects_stale_layer_and_late_result`） | `front_data_valid` 失败后 `front=None; adopt_target()`；`in_flight` 分支返回 `preview_paint = Blank`。GUI 层消失，旁观像素也消失 | 整层消失 |
| AR 预取窗口变化后编辑（`ar_edit_after_zoom_keeps_covering_old_gpu_window`） | `try_local_note_patch` 要求 `win_lo/win_hi/track_range` 完全相等而跳过；旧 GPU 层不再被承认为可覆盖，旧前帧失效返回 `Blank` | 整层消失 |
| PR 编辑开始隐藏（`gpu_upload::hidden_toggle...`、`progressive::hidden_edit_start...`） | 带几何条目的纯隐藏切换 `partial_eligible=false`；在途帧跳过局部矩形刷新，旧底图保留源音符同时叠加目标 Ghost | 源/目标双影，旧目标残留 |
| PR LOD 摘要层编辑开始隐藏（默认 `lod_enabled=true`） | 隐藏只重建受影响 key 的原始层/摘要但不报告局部范围，前纹理回到整层隐藏渐进，旧源音符继续显示 | 双影/延迟清源 |
| PR 默认 CPU `render_thread` 尺寸变化（`use_gpu_cull=false`）（基线探针 `baseline_cpu_render_thread_size_change_discards_retired_preview`） | CPU 分支在送入新任务前 `render_ctx.adopt_target()`；`paint_texture_only` 也先无条件 `adopt_target`（基线注释：“异步 CPU/render_thread 路径不保留旧尺寸预览，直接显示当前目标”）。尺寸重建后首帧 `has_retired()==false`，`preview_texture_id()` 已切到空新目标 | 整层消失/旧预览提前释放 |
| PR 默认 CPU `render_thread` 编辑开始/取消/切文档（基线源码路径核对） | `ghost_handoff.clear()` 后当前目标 Ghost 直接叠在仍显示源音符的旧底图上，双影；取消时旧底图仍隐藏源且无源补位；渲染线程完成无 UI 唤醒；无文档身份阻断 | 双影、取消空档、切文档残留旧内容 |
| AM 力度提交后异步摘要未到（`velocity_base_and_immediate_preview_composite_in_real_panel`） | `velocity_source=Empty` 上传空实例层并清除几何身份，`gpu_dirty=true` 触发 `RenderContext::paint` 把空纹理画到前缓冲并 `adopt_target`，旁观力度条随整层消失 | 整层消失 |
| AM 力度提交松手预览交接 | 松手帧后预览撤销，新摘要尚未到达时先闪回旧力度，随后再切到新力度；worker 完成无主动唤醒 | 目标闪回/延迟收敛 |
| AM 切换文档 | 面板渲染上下文没有文档身份，旧文档力度层与 egui 保留预览沿用旧数据键的过期预览规则 | 旧文档内容残留 |
| AM 自动化曲线编辑结束（新增回归基线通过） | 松手当帧 Ghost 保留，下一帧同步重建并清除 Ghost；未复现空帧 | 保持回归保护 |

基线 release 失败输出摘录（含基线 CPU 探针）：

```text
arrange::scheduler::tests::ar_edit_after_zoom_keeps_covering_old_gpu_window ... FAILED
  缩放窗口变化后编辑不得整层 Blank: Blank
arrange::scheduler::tests::ar_edit_or_hidden_inside_window_rejects_stale_layer_and_late_result ... FAILED
  GPU 忙但新音符层已覆盖视口时不得返回 Blank: Blank
partial_refresh::hidden_edit_start_refreshes_local_rect_during_in_flight_without_stale_source ... FAILED
  在途时局部矩形仍应按队列顺序立即提交 (skipped left: 1, right: 0)
gpu_upload::hidden_toggle_with_note_entries_patches_only_changed_instances ... FAILED
  带几何条目的隐藏切换应按受影响行局部刷新而不是整层重建
automation_panel::render::tests::velocity_base_and_immediate_preview_composite_in_real_panel ... FAILED
  新摘要到达前不得清空整层导致旁观音符消失
progressive::tests::cpu_baseline_probe::baseline_cpu_render_thread_size_change_discards_retired_preview ... FAILED
  基线在新尺寸帧完成前丢弃了 retired 预览（paint_texture_only/CPU 分支提前 adopt_target）
```

## 根因与修复

### 公共呈现决策与纹理接管（gpu_view / RenderContext）

根因：各视图分别直接调用 `adopt_target` 或按局部条件画纹理，无法区分“当前目标已有安全可展示画面”“新内容尚未准备好但旧画面仍安全”“合法空内容或跨文档显式失效”；`paint_texture_only`/`paint_front_placed` 还会无条件绘制或释放旧目标。

修复：
- `gpu_view::Presentation { Ready, Pending, Cleared }` 作为内容层向纹理层报告的唯一呈现结论：`Ready` 表示当前目标已有可安全展示画面（最新内容或明确预览，**不要求**渐进全部 100% 完成）并结束尺寸交接；`Pending` 保留当前目标/retired 预览并继续背景推进与完成唤醒；`Cleared` 表示合法空内容或显式失效，不得继续展示旧画面。
- `RenderContext` 记录 `front_has_frame`、`retired_has_frame`、`document_id`，新增 `apply_presentation`、`has_displayable_frame`、`sync_document`（返回是否切换文档）；`adopt_target` 改为私有，仅由 `apply_presentation` 调用。
- `paint()` 在同步绘制提交后使用 `Ready`；`paint_texture_only` 删除无条件 `adopt_target`；`paint_texture_only`/`paint_front_placed` 无安全画面时不绘制旧目标；尺寸重建保留 retired，只有 Ready/Cleared 才释放。
- 覆盖范围：AR 调度统一使用 `Presentation::Ready/Cleared`；PR 渐进与详情统一使用 `Ready/Cleared`；PR CPU `render_thread` 按渲染线程完成事实使用 `Ready/Pending`；AM 面板在 `RenderContext::paint` 提交后 `Ready`，切文档时 `sync_document` 触发 `Cleared`。AR 文档身份不匹配仍走 `Cleared`；AM 补齐 `doc_id` 透传。

### AR（普通与浮动共享 `ArrScheduler`，独立 `RenderContext`）

根因：数据能否采纳与当前纹理能否展示混在同一个 `front_data_valid` 分支；失败即清 `front` 并提前 `adopt_target`。同时局部 patch 要求预取窗口完全相等，缩放后旧 GPU 窗口即使仍覆盖当前视口也无法复用；GPU 在途时已就绪的新层仍返回空 `preview_paint`。删除最后一个音符/合法空内容也会被当成等待中的空白。

修复：
- `try_local_note_patch` 按 GPU 层**自己的窗口与构建参数**重建受影响 key；隐藏集合非空时受影响 key 用原始层（摘要段无法逐音符过滤），其余 key 保持旧实例；预取窗口变化不再阻止旧窗口局部修正。
- `frame` 先区分：`front_data_valid`（当前像素是否仍对应当前内容）、`gpu_layer_covering`/`gpu_layer_valid`（新层有效性与覆盖范围）、`in_flight`/后台任务（是否还需推进）。
- 新层覆盖当前视口时立即整帧重画；即使上一提交在途，命令在同一队列中按序执行，新画面覆盖旧命令后再由 egui 采样，避免先清空再等。
- 新层尚未覆盖新视口但旧层内容已有效时，按旧投影重画旧层并继续用公共 `TexturePlacement` 重投影，等新窗口层就绪再交接（`ViewParams::apply_to_uniforms` 复用投影字段）。
- 仅在真正提交整帧后 `apply_presentation(Ready)` 结束尺寸交接预览；明确失效/跨文档才 `Cleared`；合法空内容提交空纹理并返回可见 `PaintPlan::Preview`，不再用 `Blank` 表示空结果。
- 复用公共 `GpuCompletion`、`UiWake`、`TexturePlacement`、`Rect` 后缓冲与 `RenderContext` 的 `back/retired` 资源；普通/浮动 AR 仍各自持有独立调度器和目标。
- 补回归：`ar_overlapping_move_matches_full_arrangement_rebuild`（同 key 移动重叠与完整 AR 重建逐像素一致）、`ordinary_and_floating_ar_schedulers_keep_independent_fronts`（普通与浮动 AR 互不改写前帧/目标）。

### PR（GPU cull 渐进路径）

根因：显隐变化没有局部脏范围（带几何条目的纯隐藏切换只改隐藏位仍报告 `partial_eligible=false`）；在途提交直接跳过局部矩形刷新；LOD 摘要层无法局部刷新且退化为整层隐藏渐进，导致开始编辑时旧源音符与 Ghost 同时可见。

修复：
- `gpu_upload` 对可枚举隐藏集合的纯隐藏切换生成受影响 key/tick 范围并标记 `partial_eligible`；Raw 使用精确旧/新跨度，LOD 使用整 key 行范围，因为摘要段代表可能跨块移动。
- `render_progressive_rect_batches` 支持 `ProgressiveLayer::Summary`；局部刷新仅对 Raw 允许任意 tick 范围，对摘要层要求整 key 行范围，安全复用现有清矩形 + 重采样路径。
- 取消 `in_flight.is_some()` 对局部矩形的阻塞：局部矩形与旧提交在单队列按序执行；成功后取消已无意义的隐藏后缓冲/待交换任务并释放 back，避免旧结果反过来交换覆盖新画面。
- 继承既有 `PaintPlan`/`TexturePlacement`/`HorizontalDisplay`/`GhostHandoff`；松手提交与取消仍由既有 Ghost 交接规则处理。
- 公共呈现接入：渐进提交/详情重绘后 `apply_presentation(Ready)`，跨文档/失效 `Cleared`，未完成时保底由渐进 state 维持当前可展示纹理并继续推进。

### PR 默认 CPU `render_thread`（`use_gpu_cull=false`）

根因：CPU 分支在送入新任务前就 `adopt_target`，`paint_texture_only` 再次无条件 `adopt_target`，尺寸变化时立即释放 retired 旧预览并先画空白新目标；隐藏开始/取消与 Ghost 交接没有统一事实，会双影或空档；渲染线程不跟踪目标代次/内容完成且完成不唤醒 UI；切文档没有身份阻断。

修复：
- `RenderJob` 增加 `target_generation`、`doc_id` 与 `fingerprint()`；`RenderThreadHandle` 记录 `rendered_generation`、`completed_content_key`，提交完成回调置位并调用 `wake` 主动请求 UI 重绘；`send_job` 对相同 `(generation, fingerprint)` 去重，避免唤醒循环。
- 渲染线程在合并队列、提交前与完成回调中校验目标代次，并发缩放产生的旧任务不得写进新目标或把旧结果冒充当前完成；`is_content_rendered(generation, key)` 供 UI 判断当前内容是否已可展示。
- CPU 分支先构建任务与内容指纹，`poll_device` 后按 `is_content_rendered` 决定 `Presentation::Ready/Pending`，再送回任务；未完成时继续显示旧目标或 retired 旧尺寸预览，完成后由唤醒推进接管，不等整帧同步 GPU。
- 测试用 `test-support` feature 的可暂停门（仅测试依赖启用，不进入生产构建）精确控制异步晚到，验证完成回调唤醒。
- CPU/Cull 共用 `GhostHandoffFacts`：隐藏源底图尚未画出时抑制目标 Ghost 避免旧源+目标双影；底图完成后显示目标 Ghost；提交后保留目标 Ghost 补位直到新底图追平；取消时旧底图仍隐藏源则临时补位模型仍存在的源音符，恢复底图完成后立即撤销。
- 隐藏源补位仅在 `!cull_ready` 路径记录，按 `hidden_hash` 去重（拖动期间隐藏集合不变不复制），有切片时零额外枚举拷贝，恢复后释放；不进入 GPU cull 路径，不保留永久缓存。
- 切文档先 `sync_document(doc_id)` 触发 `Cleared`，旧文档内容不再绘制，新文档首帧完成后 `Ready`。

### PR LOD 摘要层隐藏

根因与修复见上：隐藏变化对 LOD 摘要层按受影响 key 行生成局部范围并走 Summary 局部刷新，不再把整层退回隐藏渐进；保留整帧回退用于摘要遮挡/非可枚举隐藏等无法精确定位的情况。

### AM（`RenderContext::paint` 同步底图、力度异步摘要与多面板）

根因：
- 力度摘要数据键变化且新摘要未到时，`prepare_with_stats_and_wake` 选择 `Empty`，上传空实例层并清掉几何身份；返回 `gpu_dirty=true` 使 `RenderContext::paint` 将空纹理写入前缓冲并 `adopt_target`，旁观音符整体消失。
- 松手提交预览只存在于当帧；之后闪回旧力度。摘要 worker 完成只写通道，没有 UI 唤醒，静止时可能等到下一次输入才刷新。
- 切文档时面板渲染上下文没有文档身份，旧文档力度层和 egui 保留预览仍被当作过期预览继续显示。
- 多 AM 面板共享帧预算与预览资源，每个面板对象持有独立 `InstanceRenderer`/`RenderContext`，此前缺少同时编辑时的逐帧最终合成像素回归。

修复：
- 摘要等待期保留上一份有效 GPU 实例作显式预览；几何身份保持旧数据键，不冒充当前精确覆盖；仅当同文档当前可见窗口确无音符（可快速检查）/无模型时按合法空内容清空。
- 力度摘要 worker 完成后用公共 `AutomationCurveWake` 唤醒 UI；`velocity_layer_is_current` 统一消费端判断当前底层是否已追平数据键与可见范围。
- 提交松手预览按世界坐标保留到新摘要底图追平再撤销，按当前面板投影重建，不会因滚动/缩放产生错误几何；底图追平后经 `RenderContext::paint` 收敛为与完整重绘逐像素一致。
- `PanelsCfg` 透传 `doc_id`；`render_panel_content` 调用 `render_ctx.sync_document(doc_id)`，切文档时删除旧文档的 egui 保留预览、清空 AM 力度摘要并丢弃旧力度实例层，同时由 `Presentation::Cleared` 阻断旧纹理；新文档首帧按合法空内容/新摘要重建后由 `RenderContext::paint` 提交为 `Ready`。同文档编辑仍保留旧力度层作显式过期预览。
- 自动化曲线编辑结束保持同步重建：松手 Ghost 当帧保留、下一帧底图与 Ghost 撤销同帧提交；补齐曲线/力度独立回归及双 AM 面板回归。

### 展开收起（AR/PR 尺寸变化）

共享 `RenderContext::ensure_size` 保留 `retired` 旧尺寸纹理，直到内容层真正提交新目标后 `apply_presentation(Ready)` 释放；`recreate_target` 记录 retired 是否含有效画面。修复后 AR 编辑失效路径、PR 渐进/整帧路径和 CPU `render_thread` 均不再提前 `adopt_target`；尺寸切换、连续缩放、GPU 在途和旧尺寸预览的逐帧像素回归继续通过。切换文档或 `Presentation::Cleared` 时立即丢弃旧画面，新文档首帧提交后才可展示。

## 验证

### 聚焦与全量回归

```text
cargo test -p yinhe-egui --bin yinhe-egui -- --test-threads=1
  -> 1107 passed, 0 failed, 15 ignored (66.07s)

cargo test -p yinhe-wgpu --lib -- --test-threads=1
  -> 199 passed, 0 failed, 11 ignored (13.39s)

cargo test --release -p yinhe-egui --bin yinhe-egui -- --test-threads=1
  -> 1106 passed, 1 failed（既有非本任务 debug_assertions should_panic:
     ui_kit::components::tests::settings_row_assertion_still_catches_oversized_child，
     release 下断言未触发；与本任务无关）, 15 ignored

cargo test --release -p yinhe-egui --bin yinhe-egui cpu_render_thread_
  -> 4 passed
cargo test --release -p yinhe-egui --bin yinhe-egui automation_panel::render::tests::
  -> 7 passed

cargo clippy -p yinhe-wgpu -p yinhe-egui --all-targets -- -D warnings
cargo fmt --check
cargo xtask bench quick --no-history --rounds 3
  -> 全用例 ok=true / correctness=true / workload_ok=true（commit afcb4e77）
```

新增/更新的关键回归：
- 公共呈现：`render_context::tests::frame_info_tracks_generation_uv_and_completion` 扩展覆盖 `Ready/Pending/Cleared`、retired 保留/释放、`sync_document` 立即失效与返回切换；`paint_texture_only`/`paint_front_placed` 不再污染无有效画面目标。
- AR：`ar_edit_or_hidden_inside_window_rejects_stale_layer_and_late_result`（移除错误 Blank 断言，GPU 忙编辑仍立即出新像素、无旧目标、旁观连续、晚到旧结果仍拒收）、`ar_edit_after_zoom_keeps_covering_old_gpu_window`、`ar_zoom_out_edit_redraws_old_projection_until_new_window_ready`、`ar_delete_last_notes_draws_legal_empty_scene`、`ar_overlapping_move_matches_full_arrangement_rebuild`、`ordinary_and_floating_ar_schedulers_keep_independent_fronts`。
- PR cull：`hidden_toggle_with_note_entries_patches_only_changed_instances`、`hidden_drag_release_move_and_undo_uploads`、`hidden_edit_start_refreshes_local_rect_during_in_flight_without_stale_source`、`summary_hidden_key_row_refreshes_locally_without_full_redraw`、`pending_note_edits_merge_across_in_flight_and_retry`、`ghost_handoff_keeps_preview_until_real_base_then_drops_without_gap_or_double`、`cross_key_move_and_delete_redraws_dirty_rects_exactly`（工作树在途局部刷新与完整重绘逐像素一致）。
- PR CPU `render_thread`（可控暂停门模拟异步晚到，逐帧检查最终合成像素）：`cpu_render_thread_size_change_keeps_retired_preview_until_rendered`（旧尺寸预览持续显示→完成唤醒→新目标接管）、`cpu_render_thread_first_edit_and_commit_keep_continuous_pixels`（首次编辑隐藏不双影、底图就绪后显示目标 Ghost、提交 Ghost 补位、撤销重做收敛）、`cpu_render_thread_cancel_restores_source_preview_without_gap`（取消无空档、无目标残影）、`cpu_render_thread_document_switch_hides_old_until_new_frame`（切文档旧内容立即失效、新内容完成后显示）。
- AM：`velocity_base_and_immediate_preview_composite_in_real_panel`（等待期保留有效底图与旁观条）、`velocity_release_preview_handoff_waits_for_summary_without_snapback`、`automation_curve_edit_end_replaces_ghost_without_empty_frame`、`velocity_waits_for_matching_key_without_fake_coverage`（含删除最后音符合法清空）、`background_summary_completion_wakes_ui`、`multi_am_panels_keep_independent_continuity_and_pixels`（双面板独立编辑/尺寸切换/摘要等待，面板 1 像素不被面板 0 更新改写）、`velocity_panel_document_switch_clears_old_doc_preview`（切文档首帧旧力度条清零，新摘要到达只显示新文档力度条）。

覆盖矩阵核对：首次编辑（AR/PR cull/PR CPU/AM）、连续编辑（PR 在途合并与重试、连续 Ghost 拖动、连续缩放）、移动重叠（AR 重叠移动、PR 跨 key 删除+新增局部刷新与完整重绘）、删除（AR/AM 合法清空、PR 删除局部刷新）、隐藏（AR/PR/AM）、Ghost（开始/提交/取消/撤销）、撤销重做（PR CPU/上传增量/AR 隐藏与移动）、窗口变化（AR 缩放、PR 渐进与 CPU 尺寸切换、AM 多面板尺寸变化）、普通及浮动 AR、多 AM 面板均有用例；旁观区域连续、旧目标不残留、最终像素与完整重绘一致均有断言。

### 44M Raw 关闭 LOD：基线与修复交替 5 轮

条件：基线 `f197385c` worktree，当前 `afcb4e77` 工作树；release；Broken World 44,444,444 音符 / 193 轨，关闭 LOD，可见 689,865 音符；`YIN_BENCH_FRAMES=30`，场景 `pr_playback,pr_pan_forced_16,pr_zoom_then_pan_forced,ar_pr_paused_manual_scroll,ar_playback`；`raw_undo_scroll_bench` 与 `single_track_ab_bench` 同轮交替；每轮顺序奇偶交替。下表为中位数（部分标注最小～最大）。

| 场景 | 指标 | 基线 f197385c | 当前 afcb4e77 |
|---|---|---:|---:|
| pr_playback | gap p95 / p99 ms | 16.67 / 16.67 | 16.67 / 16.67 |
| pr_playback | work_avg / gpu_total_avg ms | 5.67 / 3.89 | 6.03 / 3.68 |
| pr_playback | tex_updates/s / full / partial | 61.4 / 0 / 0 | 61.5 / 0 / 0 |
| pr_playback | preview_age max ms | 0.00 | 0.00 |
| pr_pan_forced_16 | gap p95 / p99 ms | 16.67 / 16.67 | 16.67 / 16.67 |
| pr_pan_forced_16 | work_avg / gpu_total_avg ms | 2.74 / 1.25 | 2.56 / 1.36 |
| pr_pan_forced_16 | tex_updates/s / full / partial / clamp | 49.1 / 0 / 23 / 0.034 | 49.4 / 0 / 23 / 0.034 |
| pr_pan_forced_16 | preview_age max ms | 418.67 (415.45~420.24) | 417.12 (415.79~419.80) |
| pr_zoom_then_pan_forced | gap p95 / p99 ms | 16.67 / 16.67 | 16.67 / 16.67 |
| pr_zoom_then_pan_forced | work_avg / gpu_total_avg ms | 2.18 / 0.55 | 2.23 / 0.44 |
| pr_zoom_then_pan_forced | tex_updates/s / full / partial / clamp | 53.8 / 0 / 26 / 0.034 | 53.8 / 0 / 26 / 0.034 |
| pr_zoom_then_pan_forced | preview_age max ms | 468.76 (466.16~469.44) | 466.93 (464.57~469.68) |
| ar_pr_paused_manual_scroll | gap p95 / p99 ms | 16.67 / 33.33 | 16.67 / 16.67 |
| ar_pr_paused_manual_scroll | work_avg / gpu_total_avg ms | 8.56 / 2.64 | 6.17 / 1.37 |
| ar_pr_paused_manual_scroll | tex_updates/s / full | 122.0 / 30 | 122.9 / 30 |
| ar_playback | work_avg / gpu_total_avg ms | 2.87 / 0.37 | 3.43 / 0.50 |
| ar_playback | tex_updates/s / full | 61.7 / 30 | 61.8 / 30 |

工作量不变量一致（`full_redraws`、`partial`、`tex_updates`、`clamp`、`preview_age` 分布相同或落在测量波动内），无新增整帧重绘、取消或预算行为。需要保留观察的波动：本轮 `ar_playback` 的 `work_avg`/`gpu_total_avg` 中位高于基线（3.43 vs 2.87 ms、0.50 vs 0.37 ms），但 `tex_updates`/`full_redraws` 完全一致且范围存在重叠，本轮改动路径不涉及该播放循环；`pr_playback` `work_avg` 中位 6.03 vs 5.67 ms、`gpu_total_avg` 3.68 vs 3.89 ms，同样无工作量变化。首次有效内容延迟以 `preview_age max` 与 #16 `first_frame/first_exact` 表示；渐进推进速度以 `tex_updates`、`partial`、chunks 与逐步局部刷新保持不变核对。

### #16 首次编辑、隐藏与切页保护

`raw_undo_scroll_bench`（44M Raw，同条件 5 轮中位）：

| 阶段 | 基线 f197385c | 当前 afcb4e77 |
|---|---:|---:|
| edit / undo / redo ms | 19.72 / 18.74 / 18.19 | 19.74 / 18.52 / 18.27 |
| undo_scroll / page_jump / page_settle ms | 17.49 / 16.99 / 18.56 | 17.38 / 16.83 / 18.69 |
| playback_follow ms | 17.38 | 17.38 |
| full_redraws / tex_updates / partial / rects / chunks / skipped | 0 / 53 / 3 / 3 / 3084 / 2 | 0 / 53 / 3 / 3 / 3084 / 2 |

`single_track_ab_bench`（44M Raw，同条件 5 轮中位；`first_exact` 见括号）：

| 操作 | 基线 f197385c | 当前 afcb4e77 |
|---|---:|---:|
| load_single total / first_frame ms / bytes | 28.21 / 1.51 / 6,608,016 | 28.86 / 1.38 / 6,608,016 |
| edit total (<first_exact) ms / bytes / copy | 1.14 (1.14) / 12 / 0 | 0.97 (0.97) / 12 / 0 |
| undo / redo total ms | 1.17 / 0.81 | 0.85 / 0.84 |
| hide total (<first_exact) ms / full_redraws | 1.56 (1.56) / 1 | 0.64 (0.64) / 0 |
| unhide total (<first_exact) ms | 1.47 (1.47) | 0.60 (0.60) |
| full_edit total ms / bytes / copy | 6.61 / 12 / 0 | 6.66 / 12 / 0 |
| load_full total ms / bytes | 155.27 / 533,333,328 | 148.05 / 533,333,328 |
| single_end RSS MB / GPU resource MB | 786.9 (778.3~823.3) / 533.7 | 793.8 (785.8~801.0) / 533.7 |

结论：隐藏/取消隐藏从一次整帧重绘变为局部刷新（`full_redraws 1→0`，首次精确约 1.56→0.64 ms、1.47→0.60 ms）；首次编辑、撤销重做、全轨编辑、切页/分页跳转耗时与上传复制字节处于测量波动内，显存一致，RSS 范围重叠（中位 +6.9 MB，无新增 GPU 资源或持久缓存），无 #16 退化。真实桌面“编辑→切另一工程→切回”的交互验收仍需要前台会话，本轮无法替代。

### 净行数与公共覆盖

按 `f197385c..afcb4e77` 统计（排除文档与本文件，Cargo 配置单独计）：

- 生产代码：新增 1105、删除 233，净 **+872** 行。
- 测试代码（含内联测试模块与 `progressive/tests/*`）：新增 2403、删除 80，净 **+2323** 行。
- Cargo 配置：+3 行（`test-support` feature 及测试依赖启用；生产默认不启用）。

公共修复覆盖：AR（普通/浮动共享调度器）、PR GPU cull 渐进与 LOD 摘要、PR 默认 CPU `render_thread`、AM 自动化曲线/力度异步摘要、多 AM 面板、PR/AM 切文档失效、AR/PR/AM 尺寸变化。各视图仅提供内容有效性与覆盖范围/呈现结论，纹理接管集中在 `Presentation` + `RenderContext::apply_presentation`，Ghost 交接集中在 `GhostHandoff`。

## 未覆盖与剩余独立问题

- 真实桌面前台呈现、交互手感、Tracy 采集：**未测**（需要前台会话）；离屏逐帧像素通过不等于前台已解决。
- 1 亿音符完整工程端到端：**未测**（本轮 44M）。
- Windows / Linux / Android / iOS：**未测**（只改桌面端；`test-support` 不进入生产构建）。
- PR 默认 CPU `render_thread`：已有可控暂停门的离屏逐帧回归；真实前台 `use_gpu_cull=false` 交互尚未实测。
- LOD 遮挡下后台摘要/非可枚举隐藏过滤：保持整帧回退，未做局部刷新。
- AM 力度摘要等待期间在同一文档内保留的是上一份有效 GPU 层作显式过期预览；新摘要到达前旧力度目标可能仍可见，到达后清除并逐像素收敛。切文档已改为立即清空，不再显示旧文档内容。
- 既有独立问题：#24 力度条历史问题、Ghost 前台复验、debug GPU 时间戳敏感测试偶发超限（已知单次 flake，未修）；release 全量既有 `settings_row_assertion_still_catches_oversized_child` 因 debug_assertions 关闭不触发 `should_panic`（与本任务无关）。
- `cargo xtask guard`：工具当前未实现。
