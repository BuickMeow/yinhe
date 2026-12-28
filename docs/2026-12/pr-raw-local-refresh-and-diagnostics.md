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
| AR 音符层被屏外编辑取消/重建 | AR 缓存键/`data_sig` 使用全局 `note_sig` | 改用当前预取窗口的 `window_note_signature`：NoteBucket 按 65536 音符块维护内容修订，只哈希与窗口相交的块；屏外编辑不再推翻当前 AR 层 |
| 选区/配色变化整视口重着色 | `style_sig` 变化无局部范围，只能整帧渐进 | 选区高亮/轨道配色变化按受影响 key 整行局部重绘；选区取新旧矩形键域与排除表并集，配色用 `tracks_key_presence` 定位；仍受 chunk 预算约束，其它样式继续整帧渐进 |
| 斜向/纵向滚动退出横向环复用 | `HorizontalKey` 绑定 `scroll_y`，纵向行没有 spare 容量 | 二维环（列 `(c+K) mod P`、行 `r mod H`）：纵向/斜向按新旧覆盖差集同步补写新行/列，控制预算内完成覆盖，超预算回退渐进；补跨接缝逐像素回归 |
| 单轨编辑因 raw 不完整回退整键重建 | `raw_tracks_complete=false` 禁用增量/隐藏快速路径 | `RawLayer` 局部轨道 shadow 直接二分旧/新下标，编辑/Undo/Redo/跨键/隐藏/恢复均 12B~局部写入，不扫描模型音高桶 |
| 大隐藏集合每帧复制 Vec | `done_hidden_entries` 每帧 clone + Skip 帧先做轨道/隐藏准备 | 改为 Arc 快照 + 切片零拷贝；Skip 帧提前返回，不构造轨道过滤表与新轨集合 |
| 环画布文件过长、规划重复 | 横向 pending 与局部刷新各写 wrap/uniform 计算 | 拆出 `horizontal/display.rs` 与 `horizontal/plan.rs`；`plan_region_tasks` 共用二维平移/局部刷新 |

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
| 既有 PR 渐进/低负载/缩放/横向像素回归 | 通过 | `cargo test -p yinhe-egui --release piano_view`（262 passed，10 ignored） |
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

### 第三轮补充（AR 窗口指纹、选区/配色局部刷新）

#### AR 窗口级音符指纹

- `NoteBucket` 为每个 65536 音符块维护内容修订号，所有写路径（单点/批量/范围删除/retain/iter_mut 等）只在真正改写块时推进修订；`NoteBucket::window_revision` 只哈希与窗口相交的块。
- `YinModel::window_note_signature(tick_lo, tick_hi)` 汇总普通音符块与区域状态；AR 的 `data_sig`、音符层缓存键与结果校验改用 `arr_window_note_signature`（当前预取窗口），屏外编辑不再取消/重建 AR 当前窗口。
- 边界：块粒度保守到 65536 音符；区域对象仍使用全局区域修订；隐藏轨道编辑暂未按轨过滤。
- 回归：`window_revision_only_tracks_chunks_intersecting_window`、`window_note_signature_ignores_out_of_window_note_edits_and_restores_on_snapshot`、`arr_window_signature_and_layer_key_stable_for_out_of_window_edit`。

#### 选区/轨道配色局部刷新

- `ProgressiveState` 记录上一帧选区样式指纹、选区覆盖 key、轨道配色与非局部样式指纹；仅当非局部样式未变且仅选区/配色变化时给出受影响 key 整行范围。
- 选区影响 key = 旧/新选区矩形键域 ∪ 旧/新排除表键；按整行重绘覆盖跨越选框边界的长音符。配色变化通过 `tracks_key_presence` 定位该轨有音符的 key。
- 局部样式刷新复用既有 `render_progressive_rect_batches`（含横向环画布与固定前缓冲路径），只接受完整 Raw 且无在途任务，仍检查单帧 chunk 预算；超预算回退隐藏渐进。固定前缓冲会把整行脏 tick 夹到可见时间范围，避免单键工作窗口扩成全曲。
- 其它样式变化（主题/描边/轨道置顶/幽灵/力度悬停等）仍走整帧渐进。
- 回归：`plan_style_dirty_tracks_selection_and_track_colors`、`selection_style_partial_refresh_matches_full_render`、`selection_style_partial_refresh_fixed_front_matches_full_render`、`selection_key_mask_unions_rects_and_exclude_entries`。

### 第四轮补充（二维环、单轨局部编辑、验收基准与收敛）

- 二维/斜向环：`4395f19a`；跨接缝/预算回退/纵向局部刷新逐像素回归通过。
- 单轨局部 raw：`16a814d7`；编辑/Undo/Redo/隐藏恢复 12B 增量，局部 shadow 不扫描模型桶；全轨路径保持不变。
- 隐藏快照：`HiddenFilter::hidden_entries_slice` + `Option<Arc<[HiddenNoteEntry]>>` + Skip 提前返回。
- 重构：`6b629056` 将 `horizontal.rs` 拆为调度/显示/规划三文件；`plan_region_tasks` 统一二维平移与局部刷新规划。
- 验收基准：`3e03c0c4` 新增 `perf_audit_bench`（单轨/全轨实测、严格 Undo 前后滚动 A/B、操作到首精确帧/收敛/预览年龄/Clamp/GPU 时间）；Tracy 应用与流程见 `docs/2026-12/desktop-tracy-collection.md`、`2d5ac3ea`。
- 实测与前后对照详见 `docs/2026-12/architecture-regression-audit.md`。

## 四、尚未解决的问题（下一轮优先）

1. **单轨加载 CPU 扫描仍遍历整个音高桶**：44M 实测单轨/全轨 `build_key_notes_cull` 都扫描 44,444,444 音符；GPU 上传字节约 1/80、加载总耗时约 1/5.2、编辑已走 shadow 12B 增量，但 CPU 扫描收益仍需模型侧 per-track 索引/分轨存储才能成立，不能以 GPU 字节减少冒充扫描已优化。
2. **复杂隐藏集合变化帧的 diff 仍 O(H)**：隐藏 hash 变化帧 `hidden_toggles_from_diff` 仍构造两个 HashMap 做全量 diff，连续改变成员的大隐藏集合仍有每帧按集合大小拷贝 Arc 快照的成本。
3. **真实桌面 UI 交互 Tracy 基线**：已构建 Tracy 版应用与完整操作流程（`desktop-tracy-collection.md`），但本会话无前台触控板/鼠标会话，需要用户采集；headless 结果不能当作桌面 FPS。
4. **亿级工程端到端手感**：当前实测 44.4M 真实 MIDI；1 亿及 1.64 亿完整工程未测。
5. **持续 GPU 回归矩阵**：已有 headless 逐像素测试、`perf_audit_bench` 与 Tracy 流程，尚未接入 CI/统一矩阵入口。
6. **残留重复逻辑**：纯横向多帧 `HorizontalPending` 与纵向/斜向同步 `plan_diagonal_batch` 仍并列（横向有 keyboard 列 spare 可跨帧、纵向无 spare 行必须同步覆盖）；`partial.rs` 固定前缓冲分支与环画布分支仍分开。
7. **其它样式变化**（主题/描边/轨道置顶/幽灵/力度悬停等）仍整帧渐进。
