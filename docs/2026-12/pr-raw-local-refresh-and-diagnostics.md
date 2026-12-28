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
| 既有 PR 渐进/低负载/缩放/横向像素回归 | 通过 | `cargo test -p yinhe-egui --release piano_view`（248 passed，10 ignored） |
| Clippy（受影响 crate，含 tracer feature 检查） | 通过 | `cargo clippy -p yinhe-egui --tests --release`、`cargo clippy -p yinhe-wgpu --tests --release`、`cargo check -p yinhe-egui --features tracy` |
| 核心快速性能回归 | 通过 | `cargo xtask bench quick --no-history --rounds 3`：全部 `correctness=true` / `workload_ok=true`，`undo_single` 中位 0.0156ms、`redo_single` 0.0136ms、`undo_3000` 0.0828ms、`redo_3000` 0.2943ms |
| 真实桌面 Tracy 时间线（UI 手势/触控板/亿级工程） | 未测 | 本轮无交互式桌面前台会话；埋点已补齐但未采集 tracy-capture 基线 |
| 大型真实 MIDI / 亿级工程端到端手感 | 未测 | 需要真实前台会话与设备采集 |
| 既有测试失败 | 其它会话相关 | `cargo test -p yinhe-egui --release` 中 `ui_kit::components::tests::settings_row_assertion_still_catches_oversized_child` 失败，与本轮改动无关 |

## 四、尚未解决的问题（下一轮优先）

1. **隐藏音符手势仍整键重建**：`hidden_changed` 走 `DirtyKeys`，`upload_dirty_keys` 重新构建整 key 原始层（LOD 关闭时不建摘要，但大热点 key 仍然昂贵）。需要让原始层保留全部实例并用 GPU 隐藏标记/局部实例补丁，避免选中 3000 音符在单 key 上触发整键上传。
2. **单轨显示仍上传全轨原始数据**：`build_key_notes(..., hidden_notes, &[])` 不按可见轨裁剪，切轨靠 GPU mask。需要按可见轨优先/按 key 分块加载与局部重建设计，避免牺牲切轨首帧正确性。
3. **选区/配色样式变化仍需整视口重绘**：已不再阻塞主线程（受预算渐变），但视觉内容确实需要全量重新着色；长期方案是把选区高亮做成独立叠加层或局部范围更新。
4. **斜向/纵向滚动不进入横向环复用**：`HorizontalKey` 含 `scroll_y`/投影身份；斜向触控板移动会回退整帧投影/重绘。需要二维环或分层条带复用设计，不能靠忽略坐标变化换取假性能。
5. **LOD Summary 横向画布**：`seed` 仍只接受 Raw；关闭 LOD 主要验收路径不受影响，开启 LOD 的水平平移仍可能整视口重绘。
6. **AR/AM 全局失效**：AR `note_sig`、AM `am_key` 仍可能被无关音符/文档 revision 触发；需按时间窗口/自动化数据身份拆分失效粒度。
7. **真实桌面 Tracy 基线**：需用 `cargo run --release --features tracy`（或等效构建）+ `tracy-capture` 按矩阵采集 Undo 前后/滚动/翻页/播放跟随，记录 P50/P95/P99、最长帧、GPU 时间戳与队列等待；本报告的数值仅限核心 bench 与 headless 像素正确性。
