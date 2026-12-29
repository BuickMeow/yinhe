# 桌面 GPU 画面连续性修复与验证（2026-12-29）

## 基线、提交与范围

- 参考基线：`f197385c`（Build 4350）。
- 修复提交：
  - `dd7b393f` `fix(AR): 编辑失效时优先重画安全画面并保留覆盖预览`
  - `51036107` `fix(AM): 力度异步摘要等待期保留连续画面与提交预览`
  - `3e149840` `fix(PR): 编辑开始隐藏走局部刷新并在途保持底图连续`
  - `9b51cefe` `fix(PR): LOD 摘要层隐藏变化按 key 行局部刷新`
- 机器：Apple M5，32 GB，macOS，release；headless Apple M5 GPU。
- 样本：Broken World 44,444,444 音符 / 193 轨，Raw 关闭 LOD，可见 689,865 音符。

## 重构前逐帧失败对照（release，基线 f197385c）

逐帧检查模型身份、隐藏状态、GPU 层、纹理代次、实际绘制、`PaintPlan`、Ghost、异步任务和最终像素后，复现到的失败如下；不同视图不是同一处原因：

| 视图/场景 | 基线首个异常帧 | 判定 |
|---|---|---|
| AR 窗口内编辑且 GPU 在途（`ar_edit_or_hidden_inside_window_rejects_stale_layer_and_late_result`） | `front_data_valid` 失败后 `front=None; adopt_target()`；`in_flight` 分支返回 `preview_paint = Blank`。GUI 层消失，旁观像素也消失 | 整层消失 |
| AR 预取窗口变化后编辑（`ar_edit_after_zoom_keeps_covering_old_gpu_window`） | `try_local_note_patch` 要求 `win_lo/win_hi/track_range` 完全相等而跳过；旧 GPU 层不再被承认为可覆盖，旧前帧失效返回 `Blank` | 整层消失 |
| PR 编辑开始隐藏（`gpu_upload::hidden_toggle...`、`progressive::hidden_edit_start...`） | 带几何条目的纯隐藏切换 `partial_eligible=false`；在途帧跳过局部矩形刷新，旧底图保留源音符同时叠加目标 Ghost | 源/目标双影，旧目标残留 |
| PR LOD 摘要层编辑开始隐藏（默认 `lod_enabled=true`） | 隐藏只重建受影响 key 的原始层/摘要但不报告局部范围，前纹理回到整层隐藏渐进，旧源音符继续显示 | 双影/延迟清源 |
| AM 力度提交后异步摘要未到（`velocity_base_and_immediate_preview_composite_in_real_panel`） | `velocity_source=Empty` 上传空实例层并清除几何身份，`gpu_dirty=true` 触发 `RenderContext::paint` 把空纹理画到前缓冲并 `adopt_target`，旁观力度条随整层消失 | 整层消失 |
| AM 力度提交松手预览交接 | 松手帧后预览撤销，新摘要尚未到达时先闪回旧力度，随后再切到新力度；worker 完成无主动唤醒 | 目标闪回/延迟收敛 |
| AM 自动化曲线编辑结束（新增回归基线通过） | 松手当帧 Ghost 保留，下一帧同步重建并清除 Ghost；未复现空帧 | 保持回归保护 |

基线 release 失败输出摘录：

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
```

## 根因与修复

### AR（普通与浮动共享 `ArrScheduler`，独立 `RenderContext`）

根因：数据能否采纳与当前纹理能否展示混在同一个 `front_data_valid` 分支；失败即清 `front` 并提前 `adopt_target`。同时局部 patch 要求预取窗口完全相等，缩放后旧 GPU 窗口即使仍覆盖当前视口也无法复用；GPU 在途时已就绪的新层仍返回空 `preview_paint`。删除最后一个音符/合法空内容也会被当成等待中的空白。

修复：
- `try_local_note_patch` 按 GPU 层**自己的窗口与构建参数**重建受影响 key；隐藏集合非空时受影响 key 用原始层（摘要段无法逐音符过滤），其余 key 保持旧实例；预取窗口变化不再阻止旧窗口局部修正。
- `frame` 先区分：`front_data_valid`（当前像素是否仍对应当前内容）、`gpu_layer_covering`/`gpu_layer_valid`（新层有效性与覆盖范围）、`in_flight`/后台任务（是否还需推进）。
- 新层覆盖当前视口时立即整帧重画；即使上一提交在途，命令在同一队列中按序执行，新画面覆盖旧命令后再由 egui 采样，避免先清空再等。
- 新层尚未覆盖新视口但旧层内容已有效时，按旧投影重画旧层并继续用公共 `TexturePlacement` 重投影，等新窗口层就绪再交接（`ViewParams::apply_to_uniforms` 复用投影字段）。
- 仅在真正提交整帧后 `adopt_target` 结束尺寸交接预览；明确失效/跨文档才丢弃旧帧；合法空内容提交空纹理并返回可见 `PaintPlan::Preview`，不再用 `Blank` 表示空结果。
- 复用公共 `GpuCompletion`、`UiWake`、`TexturePlacement`、`Rect` 后缓冲与 `RenderContext` 的 `back/retired` 资源；普通/浮动 AR 仍各自持有独立调度器和目标。

### PR（GPU cull 渐进路径）

根因：显隐变化没有局部脏范围（带几何条目的纯隐藏切换只改隐藏位仍报告 `partial_eligible=false`）；在途提交直接跳过局部矩形刷新；LOD 摘要层无法局部刷新且退化为整层隐藏渐进，导致开始编辑时旧源音符与 Ghost 同时可见。

修复：
- `gpu_upload` 对可枚举隐藏集合的纯隐藏切换生成受影响 key/tick 范围并标记 `partial_eligible`；Raw 使用精确旧/新跨度，LOD 使用整 key 行范围，因为摘要段代表可能跨块移动。
- `render_progressive_rect_batches` 支持 `ProgressiveLayer::Summary`；局部刷新仅对 Raw 允许任意 tick 范围，对摘要层要求整 key 行范围，安全复用现有清矩形 + 重采样路径。
- 取消 `in_flight.is_some()` 对局部矩形的阻塞：局部矩形与旧提交在单队列按序执行；成功后取消已无意义的隐藏后缓冲/待交换任务并释放 back，避免旧结果反过来交换覆盖新画面。
- 继承既有 `PaintPlan`/`TexturePlacement`/`HorizontalDisplay`/`GhostHandoff`；松手提交与取消仍由既有 Ghost 交接规则处理，补充了低预算/在途下隐藏/取消/撤销/release 的像素断言。

### AM（`RenderContext::paint` 同步底图与力度异步摘要）

根因：
- 力度摘要数据键变化且新摘要未到时，`prepare_with_stats_and_wake` 选择 `Empty`，上传空实例层并清掉几何身份；返回 `gpu_dirty=true` 使 `RenderContext::paint` 将空纹理写入前缓冲并 `adopt_target`，旁观音符整体消失。
- 松手提交预览只存在于当帧；之后闪回旧力度。摘要 worker 完成只写通道，没有 UI 唤醒，静止时可能等到下一次输入才刷新。
- 修复：
  - 摘要等待期保留上一份有效 GPU 实例作显式预览；几何身份保持旧数据键，不冒充当前精确覆盖；仅当当前可见窗口确无音符（可快速检查）/无模型时按合法空内容清空。
  - 力度摘要 worker 完成后用公共 `AutomationCurveWake` 唤醒 UI；新增 `velocity_layer_is_current` 统一消费端判断当前底层是否已追平数据键与可见范围。
  - 提交松手预览按世界坐标保留到新摘要底图追平再撤销，按当前面板投影重建，不会因滚动/缩放产生错误几何；底图追平后经 `RenderContext::paint` 收敛为与完整重绘逐像素一致。
  - 自动化曲线编辑结束保持同步重建：松手 Ghost 当帧保留、下一帧底图与 Ghost 撤销同帧提交；补齐曲线/力度独立回归。

### 展开收起（AR/PR 尺寸变化）

共享 `RenderContext::ensure_size` 保留 `retired` 旧尺寸纹理，直到内容层真正提交新目标后 `adopt_target`。修复后 AR 在编辑失效路径不再提前 `adopt_target`，PR 渐进/整帧路径只在提交后释放；尺寸切换、连续缩放、GPU 在途和旧尺寸预览的既有像素回归继续通过。

## 验证

### 聚焦与全量回归

```text
cargo test -p yinhe-egui --bin yinhe-egui -- --test-threads=1
  -> 1100 passed, 0 failed, 15 ignored (65.27s)

cargo test -p yinhe-wgpu --lib -- --test-threads=1
  -> 199 passed, 0 failed, 11 ignored (14.42s)

cargo test --release -p yinhe-egui --bin yinhe-egui -- --test-threads=1
  -> 1099 passed, 1 failed（既有非本任务 debug_assertions should_panic:
     ui_kit::components::tests::settings_row_assertion_still_catches_oversized_child，
     release 下断言未触发；与本任务无关）, 15 ignored

cargo clippy -p yinhe-wgpu -p yinhe-egui --all-targets -- -D warnings
cargo fmt --check
cargo xtask bench quick --no-history --rounds 3
  -> 全部用例 ok=true / correctness=true / workload_ok=true
```

新增/更新的关键回归：
- AR：`ar_edit_or_hidden_inside_window_rejects_stale_layer_and_late_result`（移除错误 Blank 断言，GPU 忙编辑仍立即出新像素、无旧目标、旁观连续、晚到旧结果仍拒收）、`ar_edit_after_zoom_keeps_covering_old_gpu_window`、`ar_zoom_out_edit_redraws_old_projection_until_new_window_ready`、`ar_delete_last_notes_draws_legal_empty_scene`。
- PR：`hidden_toggle_with_note_entries_patches_only_changed_instances`、`hidden_drag_release_move_and_undo_uploads`、`hidden_edit_start_refreshes_local_rect_during_in_flight_without_stale_source`、`summary_hidden_key_row_refreshes_locally_without_full_redraw`、`pending_note_edits_merge_across_in_flight_and_retry`、`ghost_handoff_keeps_preview_until_real_base_then_drops_without_gap_or_double`（强制整帧超预算下验证隐藏局部刷新）。
- AM：`velocity_base_and_immediate_preview_composite_in_real_panel`（改写为等待期保留有效底图与旁观条）、`velocity_release_preview_handoff_waits_for_summary_without_snapback`、`automation_curve_edit_end_replaces_ghost_without_empty_frame`、`velocity_waits_for_matching_key_without_fake_coverage`（含删除最后音符合法清空）、`background_summary_completion_wakes_ui`。

### 44M Raw 关闭 LOD：基线与修复交替 5 轮

条件：基线 `f197385c` worktree，当前修复工作树（Raw 场景与 `9b51cefe` 的 LOD 改动路径不重合）；release；Broken World 44,444,444 音符 / 193 轨，关闭 LOD，可见 689,865 音符；`YIN_BENCH_FRAMES=30`，场景 `pr_playback,pr_pan_forced_16,pr_zoom_then_pan_forced,ar_pr_paused_manual_scroll,ar_playback`；`raw_undo_scroll_bench` 与 `single_track_ab_bench` 同轮交替；每轮顺序奇偶交替，单进程测试 0.5～3.3 s。下表为中位数（最小～最大）。

| 场景 | 指标 | 基线 f197385c | 当前修复 |
|---|---|---:|---:|
| pr_playback | gap p95 / p99 ms | 16.67 / 16.67 | 16.67 / 16.67 |
| pr_playback | work_avg / gpu_total_avg ms | 5.34 / 3.33 | 5.17 / 3.53 |
| pr_playback | tex_updates/s / full / partial | 61.4 / 0 / 0 | 61.1 / 0 / 0 |
| pr_playback | preview_age max ms | 0.00 | 0.00 |
| pr_pan_forced_16 | gap p95 / p99 ms | 16.67 / 16.67 | 16.67 / 16.67 |
| pr_pan_forced_16 | work_avg / gpu_total_avg ms | 2.31 / 0.73 | 2.34 / 0.71 |
| pr_pan_forced_16 | tex_updates/s / full / partial / clamp | 49.5 / 0 / 23 / 0.034 | 49.2 / 0 / 23 / 0.034 |
| pr_pan_forced_16 | preview_age max ms | 415.68 (414.96~421.42) | 419.40 (416.50~421.34) |
| pr_zoom_then_pan_forced | gap p95 / p99 ms | 16.67 / 16.67 | 16.67 / 16.67 |
| pr_zoom_then_pan_forced | work_avg / gpu_total_avg ms | 2.56 / 0.31 | 2.13 / 0.22 |
| pr_zoom_then_pan_forced | tex_updates/s / full / partial / clamp | 53.6 / 0 / 26 / 0.034 | 53.9 / 0 / 26 / 0.034 |
| pr_zoom_then_pan_forced | preview_age max ms | 468.05 (465.96~472.88) | 467.60 (466.61~468.32) |
| ar_pr_paused_manual_scroll | work_avg / gpu_total_avg ms | 6.74 / 1.68 | 6.20 / 1.51 |
| ar_pr_paused_manual_scroll | tex_updates/s / full | 122.1 / 30 | 122.7 / 30 |
| ar_playback | work_avg / gpu_total_avg ms | 3.11 / 0.58 | 3.24 / 0.42 |
| ar_playback | tex_updates/s / full | 61.8 / 30 | 61.6 / 30 |

工作量不变量一致（`full_redraws`、`partial`、`tex_updates`、`clamp`、`preview_age` 分布相同或落在测量波动内），无新增整帧重绘、取消或预算行为。

### #16 首次编辑、隐藏与切页保护

`raw_undo_scroll_bench`（44M Raw，同条件 5 轮中位）：

| 阶段 | 基线 f197385c | 当前修复 |
|---|---:|---:|
| edit / undo / redo ms | 23.01 / 20.92 / 20.92 | 22.95 / 20.33 / 21.05 |
| undo_scroll / page_jump / page_settle ms | 18.51 / 17.28 / 20.99 | 18.47 / 17.07 / 20.73 |
| playback_follow ms | 18.62 | 18.54 |
| full_redraws / tex_updates / partial / rects / chunks / skipped | 0 / 53 / 3 / 3 / 3084 / 2 | 0 / 53 / 3 / 3 / 3084 / 2 |

`single_track_ab_bench`（44M Raw，同条件 5 轮中位）：

| 操作 | 基线 f197385c | 当前修复 |
|---|---:|---:|
| load_single total / first_frame ms / bytes | 28.17 / 1.43 / 6,608,016 | 28.64 / 1.38 / 6,608,016 |
| edit total / first_exact ms / bytes / copy | 1.55 / 1.55 / 12 / 0 | 0.98 / 0.98 / 12 / 0 |
| undo / redo total ms | 0.85 / 0.79 | 0.87 / 0.81 |
| hide total / first_exact ms / full_redraws | 2.24 / 2.24 / 1 | 0.64 / 0.64 / 0 |
| unhide total / first_exact ms | 2.21 / 2.21 | 0.56 / 0.56 |
| full_edit total / bytes / copy | 5.79 / 12 / 0 | 6.27 / 12 / 0 |
| load_full total ms / bytes | 149.89 / 533,333,328 | 142.92 / 533,333,328 |
| single_end RSS MB / GPU resource MB | 786.5 (774.7~818.0) / 533.7 | 797.9 (785.0~826.2) / 533.7 |

结论：隐藏/取消隐藏从一次整帧重绘变为局部刷新（`full_redraws 1→0`，首次精确约 2.2→0.6 ms）；首次编辑、撤销重做、全轨编辑、切页/分页跳转耗时与上传复制字节处于测量波动内，显存一致，无 #16 退化。真实桌面“编辑→切另一工程→切回”的交互验收仍需要前台会话，本轮无法替代。

## 未覆盖与剩余独立问题

- 真实桌面前台呈现、交互手感、Tracy 采集：未测（需要前台会话）；离屏像素通过不等于前台已解决。
- 1 亿音符完整工程端到端：未测（本轮 44M）。
- Windows / Linux / Android / iOS：未测（只改桌面端）。
- PR 的 CPU `render_thread` fallback（`use_gpu_cull=false`）：未改动、未测；本轮修复针对 GPU cull 渐进链路。
- LOD 遮挡下后台摘要/非可枚举隐藏过滤：保持整帧回退，未做局部刷新。
- AM 力度摘要等待期间保留的是上一份有效 GPU 层作显式过期预览；新摘要到达前旧力度目标可能仍可见，到达后清除并逐像素收敛。
- 既有独立问题：#24 力度条历史问题、Ghost 前台复验、debug GPU 时间戳敏感测试偶发超限（已知单次 flake，未修）。
- `cargo xtask guard`：工具当前未实现。
