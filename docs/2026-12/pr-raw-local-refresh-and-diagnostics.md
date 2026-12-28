# PR Raw 局部刷新与 GPU 诊断专项（第一轮）

2026-12-28 · 基线 HEAD `c1900f2a`（Build 4254），Apple M5 32 GB，macOS，release 构建。本轮聚焦关闭 LOD 的原始音符渲染、编辑/Undo/Redo → GPU 上传 → 渲染调度 → 最终画面链路；未修改音频、移动端与渲染精度选项。

## 一、结论摘要

| 用户现象 | 根因（源码核实） | 本轮处理 |
|---|---|---|
| Undo/Redo 后整屏刷新、卡顿 | 数据指纹使用全局 `note_sig`，任一音符编辑令 `front`/`horizontal` 立即失效；超预算时无旧画面预览 | 数据/样式指纹分离；普通音符增量编辑按 key/tick 局部矩形重绘；数据变化超预算保留旧画面隐藏重建；文档切换强制清空 |
| 一次 Undo 后后续滚动持续变慢 | 复杂成员选区的排除表每帧 `get_persisted` 克隆 Vec、`gpu.rs` 再 `to_vec`、逐项哈希、渲染器逐项比较 | 排除表 Arc 共享 + 内容指纹缓存；渲染器按指纹+长度去重上传 |
| 选区/配色等轻量变化卡整帧 | `progressive/state.rs::pump_general` 的 `style_only` 在超预算时直接 `draw_full_to_front` 绕过帧预算 | 删除绕过，样式变化统一走 chunk 预算，超预算走隐藏渐进 |
| 翻页/滚动/自由移动表现不一致 | 横向复用画布要求 Raw、同布局、无 pending；编辑后画布被清空；斜向滚动改变 `scroll_y` 不兼容 | 普通音符增量编辑现在在已建立的横向环画布上按 Canonical 列映射局部更新（含物理回绕拆分），布局不变时不再清空 |
| 分散编辑摘要变慢 | `plan_summary_key_edit` 对每个摘要档每个不相邻脏区间重新过滤/排序完整 `old_notes`，最坏 O(L×R×K) | 每档排序一次 + `partition_point` 切片，消除 O(R×K) 重复扫描 |
| 性能探针自身污染 | `YIN_PERF` 每帧遍历 128 key 逐音符 `count()` | 改为分桶长度 + 区域计数，O(128) |
| 无法定位回退原因 | 上传动作/回退、横向画布拒绝/失效无结构化统计 | `UploadOutcome` + Tracy plot；横向建立/失效原因计数；局部刷新 Tracy 区间与矩形/chunk plot |
| 隐藏音符手势触发整键重建 | `hidden_changed` 走 `DirtyKeys`，整 key 原始层重传 | GPU 原始层保留全部实例并用 `end_tick` bit31 隐藏标记，cull compute/压缩分类跳过；隐藏/恢复/提交帧只写受影响实例 12B/个 |
| LOD 摘要横向平移不复用 | 横向画布 seed 仅接受 Raw | `HorizontalCanvas` 记录 layer/quality，支持 Summary 档位局部补列，摘要平移逐像素一致 |
| AR/AM 自动化被无关编辑失效 | 自动化快照键含全局 `revision` | 可见自动化 lane 事件内容指纹 + (模型身份, revision) 缓存；无关音符编辑不再重建自动化曲线 |
| 单轨显示仍准备全轨 raw | `upload_all_with_summaries` 原始层固定 `&[]` 全轨上传，`track_visible` 只影响摘要 | 初始 raw 仅包含当前可见轨；首次可见轨按 `tracks_key_presence` 只重建其有音符的 key；已上传轨道保留在 raw 中由 mask 屏蔽，来回切轨零重传；raw 不完整时增量路径安全回退脏 key |

## 二、改动明细

1. **选区排除表**（`yinhe-core::exclude_table_signature`、`piano_view.rs`、`gpu.rs`、`renderer.rs`）
   - 缓存值改为 `Arc<Vec<[u32;2]>>` + 内容指纹；命中时无 Vec 拷贝、无逐项哈希/比较。
   - `upload_selection_exclude_hashed` 指纹+长度命中直接返回；扩容重建绑定时清缓存强制重写。
2. **局部矩形刷新**（`progressive/partial.rs`、`gpu_upload.rs`、`progressive.rs` 新字段）
   - `gpu_upload::upload` 返回 `UploadOutcome`：仅普通音符增量成功且无显隐/轨道/区域变化时给出每个受影响 key 的旧+新 tick 范围。
   - `FrameRequest` 增加 `style_sig`、`doc_id`、`dirty_note_edits`；内容指纹改为 `data_sig ⊕ style_sig`。
   - 局部刷新按当前 Raw 画面/横向环画布映射为物理矩形，复用 `render_progressive_rect_batches` 清除+裁剪重绘；变化完全在覆盖区外时零 GPU 提交，仅推进版本。
   - 预算不足、样式变化、显隐/轨道/区域变化、非 Raw 画面自动回退原调度，不降低正确性。
3. **旧画面预览与文档隔离**
   - 数据/样式变化超预算时保留旧前缓冲重投影显示，后缓冲隐藏渐进完成后原子交换；交换仍校验 content/data/style。
   - 文档切换（`doc_id` 变化）立即丢弃 front/detail/horizontal/preview/swap，防止旧文档画面贴到新文档。
   - 移除 `style_only` 绕过预算。
4. **摘要增量复杂度**
   - `build_key_summary_blocks_with` 改为消费已排序 extras 的二分切片；`plan_summary_key_edit` 每档排序一次。
5. **诊断与探针**
   - `UploadOutcome` 记录 action 码、`tv_changed`/`hidden_changed`/`region_changed`/`incremental_fallback`/`partial_eligible`。
   - 横向画布 `SeedReject` 8 类建立拒绝原因与 `InvalidateReason` 4 类失效原因计数；Tracy plot 用稳定数字代码。
   - 局部刷新 `PR::PartialRefresh` 区间与矩形/chunk 数 plot；上传决策 plot。
   - `YIN_PERF` 音符总数统计从逐音符遍历改为桶长 + 区域计数。

## 三、验证结果

| 验证项 | 状态 | 证据 |
|---|---|---|
| 局部矩形刷新像素一致性（单 key 新增/删除、跨 key 移动、横向环平移回绕） | 通过 | `cargo test -p yinhe-egui --release piano_view::progressive`（含 `tests::partial_refresh` 6 项，headless GPU 逐像素对照完整重绘） |
| 屏外编辑零 GPU 工作、超预算旧画面预览、文档切换隔离 | 通过 | `partial_refresh` 对应断言 |
| 上传结果摘要与 Undo 范围 | 通过 | `piano_view::gpu_upload::tests::incremental_note_edit_reports_partial_ranges_and_undo` |
| 摘要增量分散脏区间语义 | 通过 | `yinhe-wgpu` `summary_plan_scattered_dirty_ranges_match_reference` 及既有 `cull::state::edit` 测试 |
| 既有 PR 渐进/低负载/缩放/横向像素回归 | 通过 | `cargo test -p yinhe-egui --release piano_view`（252 passed，10 ignored） |
| Clippy（受影响 crate，含 tracer feature 检查） | 通过 | `cargo clippy -p yinhe-egui --tests --release`、`cargo clippy -p yinhe-wgpu --tests --release`、`cargo check -p yinhe-egui --features tracy` |
| 核心快速性能回归 | 通过 | `cargo xtask bench quick --no-history --rounds 3`：全部 `correctness=true` / `workload_ok=true`，`undo_single` 中位 0.0156ms、`redo_single` 0.0136ms、`undo_3000` 0.0828ms、`redo_3000` 0.2943ms |
| 44M Raw 工程 Tracy 调度基线（滚动/翻页/播放跟随/编辑/Undo/Redo） | 通过 | `target/perf/tracy/*.tracy` + `tracy-csvexport` CSV（见三点五节） |
| 真实桌面窗口 UI 手势/触控板 Tracy 时间线 | 未测 | 无前台交互式桌面会话；需要用户手势或 UI 自动化采集 |
| 亿级（100M）完整工程与桌面输入延迟 | 未测 | 目前实测 44.4M 真实 MIDI；亿级需更多内存与时间单独采集 |
| 大型真实 MIDI / 亿级工程端到端手感 | 未测 | 需要真实前台会话与设备采集 |
| 既有测试失败 | 其它会话相关 | `cargo test -p yinhe-egui --release` 中 `ui_kit::components::tests::settings_row_assertion_still_catches_oversized_child` 失败，与本轮改动无关 |

## 三点五、第二轮补充（隐藏音符、摘要横向复用、AM、Tracy 基线）

### 隐藏音符手势实例级更新

- `NoteInstance` 原始 GPU 层新增隐藏标记（复用 `end_tick` bit31，ghost 层不经过 cull），cull compute 与同几何压缩分类直接跳过；模型顺序/索引全部按掩码 tick 比较。
- `HiddenNotes` 携带 id/key/几何条目；`gpu_upload` 对旧/新隐藏表求差，只把变化实例按模型排序写回原槽位（每实例 12B）。手势提交帧（隐藏清空 + 编辑增量同帧）在增量日志覆盖全部旧隐藏实例时走增量写入，不满足条件自动回退脏 key 重建。
- 回归证据：`hidden_toggle_with_note_entries_patches_only_changed_instances` 断言隐藏/恢复/提交各 5 个实例只写 60B，画面与全量上传逐像素一致；44M 工程 `raw_undo_scroll_bench` 中隐藏原理同路径（直接编辑增量 + partial refresh，full_redraws=0）。
- 同类保护：`hidden_change_incremental_rebuild`、`simultaneous_edit_visibility_and_hidden_matches_fresh_upload`、`hidden_restore_union_covers_key_255` 等 12 项 gpu_upload 测试通过。

### LOD 摘要横向复用

- `HorizontalCanvas` 记录 `quality/layer`，`seed` 接受 Raw 与 Summary(level)，仅拒绝 Partial；横向补列与缩放整帧判断按画布层派发。
- 新测试 `summary_lod_horizontal_pan_matches_full_render` 上传摘要层并在小 ppu 下左右平移，显示采样与强制摘要整帧零像素差。

### 自动化无关失效

- `arrange/view_ui/render.rs` 用可见自动化 lane 事件内容指纹（tick/value/shape）替换全局 revision 参与 `am_key`；按 (模型身份, revision) 缓存指纹，关联编辑或无关编辑都不会误重建未改变的曲线。
- 测试 `automation_content_signature_ignores_revision_and_tracks_event_changes` 覆盖稳定与事件/形状变化。

### 单轨可见轨优先上传

- `upload_all_with_summaries_masked` / `upload_key_with_summaries` 原始层按可见轨过滤；摘要仍按当前 `track_visible` 精确构建。
- `NoteSource::tracks_key_presence`（`YinModel` 用 `bucket_track_stats` + 区域 key）定位新可见轨涉及的 key，只重建这些 key；`UploadSyncState.uploaded_tracks` 记录已上传轨道集合，已上传过的隐藏轨道保留在 raw 中由 GPU mask 屏蔽，切回零重传。
- 原始层尚未覆盖全部轨道时，普通音符增量/隐藏快速路径自动回退受影响 key 重建，避免同位置索引/计数错配；所有轨道都隐藏时保留一份 raw 防止 cull 未就绪导致每帧空全量上传。
- 回归：`single_track_priority_upload_and_track_switch_exact` 验证单轨初次仅写 24B（2 实例）、新增轨只重建相关 key（9×12B、6×12B）、隐藏已上传轨/切回已上传轨 0B，每步与全轨上传 + mask 逐像素一致；`new_visible_track_rebuilds_only_its_keys` 验证同帧编辑联合脏 key。`tracks_key_presence_uses_bucket_track_stats` 覆盖存在性索引。

### 44M Raw 工程 Tracy 实测（headless 生产调度器，非完整桌面 UI）

- 源：`Broken World 44,444,444 Notes`，193 轨，关闭 LOD，可见 ~689,865 notes；Apple M5，release `--features tracy`。
- 轨迹：`target/perf/tracy/yinhe_bw_scroll.tracy`（`pr_playback` + `pr_pan_forced_16` + `pr_zoom_then_pan_forced`，各 120 帧）；`target/perf/tracy/yinhe_undo_scroll.tracy`（`raw_undo_scroll_bench`：编辑/Undo/Redo/Undo 后滚动/翻页/播放跟随，各 8~24 帧）。
- 场景摘要（bench 自身输出）：
  - `pr_playback`：gap p50/p95/p99=16.67ms，>16.67ms 0%，work_avg=6.83ms，GPU total_avg=5.21ms，full_redraws=0。
  - `pr_pan_forced_16`：work_avg=2.76ms，GPU total_avg=1.27ms，tex_updates=45.7/s，partial=90，full_redraws=0，clamp_ratio=0.034。
  - `pr_zoom_then_pan_forced`：work_avg=2.05ms，full_redraws=0，starts=3，partial=112，clamp_ratio 最大 1.0（缩放过渡期）。
  - `raw_undo_scroll`：settle 5 帧；`Edit::Undo` 2 次共 0.50ms，`Edit::Redo` 1 次 0.24ms；`PR::Upload` 78 次共 0.97ms；`PR::PartialRefresh` 3 次共 1.09ms（3 矩形/3072 chunks）；`PR::Frame` 78 次共 110.9ms；`full_redraws=0`，`partial_skipped=1`（回退隐藏渐进）。
- `tracy-csvexport` 可见 span：`PR::Frame`、`PR::Upload`、`PR::PartialRefresh`、`PR::DrawRects`、`PR::DrawDetail`、`PR::PlanHorizontal`、`PR::VisibleWork`、`PR::DevicePoll`、`GPU::Submit`、`Edit::PushUndo`、`Edit::Undo`、`Edit::Redo`。

## 四、尚未解决的问题（下一轮优先）

1. **隐藏音符手势仍整键重建**：`hidden_changed` 走 `DirtyKeys`，`upload_dirty_keys` 重新构建整 key 原始层（LOD 关闭时不建摘要，但大热点 key 仍然昂贵）。需要让原始层保留全部实例并用 GPU 隐藏标记/局部实例补丁，避免选中 3000 音符在单 key 上触发整键上传。
3. **选区/配色样式变化仍需整视口重绘**：已不再阻塞主线程（受预算渐变），但视觉内容确实需要全量重新着色；长期方案是把选区高亮做成独立叠加层或局部范围更新。
4. **斜向/纵向滚动不进入横向环复用**：`HorizontalKey` 含 `scroll_y`/投影身份；斜向触控板移动会回退整帧投影/重绘。需要二维环或分层条带复用设计，不能靠忽略坐标变化换取假性能。
5. **AR 音符层仍有全局 `note_sig`**：AR 音符构建缓存/取消仍由全局音符几何指纹驱动，屏外音符编辑可能取消在途 AR 窗口构建；需要按时间窗口拆分音符修订依赖。
6. **真实桌面 UI 交互 Tracy 基线**：已采集 44M Broken World MIDI、关闭 LOD Raw 模式的生产 `ProgressiveState`/GPU 调度 Tracy 轨迹（滚动、翻页、播放跟随、编辑/Undo/Redo），但尚未在真实桌面窗口用手势/快捷键执行同一矩阵；需要前台交互会话由用户或自动化 UI 采集。
7. **亿级工程端到端手感**：当前实测为 44,444,444 音符真实 MIDI；1 亿音符完整工程与桌面输入延迟未测。
