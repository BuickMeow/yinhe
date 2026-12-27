# 基础编辑交互性能与回归体系记录

2026-12-27 · 本轮范围：性能回归基础设施、Undo/Redo 整桶扫描与 COW、历史通知分类、PR/AR 音符几何失效。环境：Apple M5 32 GB，macOS，release 构建，固定合成数据，无外部 MIDI/音色库。

## 一、已经落地的工具

| 命令 | 作用 |
|---|---|
| `cargo xtask bench quick` | 运行编辑、Undo/Redo、选区、MIDI 导出/解析快速基准，校验正确性与工作量不变量，追加到 `target/perf/history.jsonl` |
| `cargo xtask bench edit` | 只运行编辑/历史核心场景 |
| `cargo xtask bench baseline` | 重新运行 quick 并显式写入 `perf/baseline.json`（失败时拒绝写入） |
| `cargo xtask bench compare --base baseline` | 与基线比较；`--base <commit>` 从本地历史查找该版本，`--base <json>` 读取文件 |
| `cargo xtask bench report` | 生成 `target/perf/report.html` 趋势页面 |
| `cargo xtask bench <原有八个场景>` | 原有 MIDI/工程/音频入口保持可用 |

每个 case 输出多轮采样的中位数、最差、P95 与工作量字段（`cow_chunks`、`added_chunks`、`stats_rescan_notes`、受影响 key）。`quick` 的硬失败只来自正确性与工作量不变量，不设任意墙钟百分比阈值；墙钟噪声由多轮采样和 `compare` 历史趋势观察。

CI：`.github/workflows/perf-check.yml` 运行 `note_bucket::tests`、`history::tests` 与 release `quick --no-history --rounds 3`，只校验确定性不变量并上传结果 artifact。

## 二、Undo/Redo 修复前后

对比基线 `1e868bd8`（修复前）与修复后（合成 100 万音符工程，保持模型快照共享，5 轮中位数）：

| case | 修复前 ms | 修复后 ms | COW chunk 前→后 | rebuild_dirty 重扫音符 前→后 |
|---|---:|---:|---:|---:|
| undo_single | 0.020 | 0.014 | 1 → 1 | 0 → 0 |
| redo_single | 0.103 | 0.013 | 1 → 1 | 11,364 → 0 |
| undo_100 | 1.316 | 1.095 | 88 → 88 | 0 → 0 |
| redo_100 | 17.060 | 0.984 | 88 → 88 | 999,900 → 0 |
| undo_3000 | 0.823 | 0.090 | 88 → 0 | 0 → 0 |
| redo_3000 | 12.505 | 0.299 | 176 → 88 | 997,000 → 0 |
| undo_single_hotkey（单键多块） | 0.682 | 0.044 | 16 → 1 | 0 → 0 |
| redo_single_hotkey | 10.553 | 0.061 | 16 → 1 | 999,999 → 0 |
| undo_same_tick_chord（10 万同 tick） | 0.108 | 0.080 | 2 → 1 | 0 → 0 |
| redo_same_tick_chord | 2.230 | 1.074 | 3 → 2 | 99,900 → 0 |
| move_single_commit / undo / redo | 0.009 / 0.010 / 0.009 | 0.009 / 0.009 / 0.009 | 1 → 1 | 0 → 0 |
| selection_materialize | 1.763 | 约 1.7–2.3（噪声） | — | — |

对应实现：
- `NoteBucket::remove_by_positions` 按 `(start_tick, id)` 只检查候选块，同 tick 跨块全部检查；未命中块保持 `Arc`，命中块单趟压缩并只刷新本块元数据。
- `NoteBucket::insert_batch_sorted` 未受影响块复用原 `Arc`，只归并并入新音符的块；`remove_by_id`/`remove_by_ids` 不再对未命中块写时复制或全桶重建元数据。
- `apply_note_delta` 删除路径改用 `apply_removed_notes_stats` + `mark_dirty_track_stats_current`，不再触发 `rebuild_dirty` 重扫整桶轨道统计。
- `Document::undo_with_sync`/`redo_with_sync`/`jump_history_to_with_sync` 与 `action_is_notes_only` 统一分类；纯音符 Undo/Redo 使用 `notify_notes_changed`，跳过自动化重建、chase 与 skip mask 重发，非纯音符操作保持完整同步。

回归测试：
- `note_bucket::tests::remove_by_positions_reuses_untouched_chunks_and_updates_meta`
- `note_bucket::tests::remove_by_positions_and_insert_batch_handle_same_tick_across_chunks`
- `note_bucket::tests::insert_batch_sorted_only_rewrites_hit_chunk`
- `history::tests::undo_redo_note_delta_touches_only_hit_chunk_and_no_stats_rescan`
- `history::tests::history_sync_classification_matches_applied_actions`
- `app::actions::history::tests::notes_only_sync_*`

## 三、PR/AR 过度失效

- 新增 `yinhe_core::note_geometry_signature(note_revisions, region_revisions)`，只编码音符/区域内容版本。
- PR 的 `data_sig`、内容签名、排除表缓存键与 AM 力度摘要 `data_key` 改用该指纹，不再依赖全局文档 `revision`；文档 `revision` 继续负责保存与历史语义。
- AR 音符层 key、`ArrNoteBuildMeta::same_document_data`、取消判定与视图 `data_sig` 改用会话内稳定 `doc_id` + `note_sig`，不再依赖 `Arc<YinModel>` 指针或全局 `revision`。
- 文档 revision 写时复制/轨道名/颜色/通道乐器/混音参数变化不再让 PR 旧几何或 AR 在途音符层失效；配色与选区仍通过内容签名刷新。
- 覆盖测试：`source::tests::note_geometry_signature_ignores_non_note_metadata_and_tracks_note_changes`、`arrange::note_build::tests::*`、`arrange::scheduler::tests::cancellation_only_for_hard_invalidation_or_disjoint_view`、`arrange::` 全部 42 项。

## 四、尚未处理的高优先级风险（需下一轮实测）

1. **缩放/拖动起手的隐藏音符 GPU 重建（P0，未完成）**
   - 源码：`piano_view/gpu_upload/plan.rs` 对 `hidden_changed` 强制 `try_incremental = false` 并走 `DirtyKeys`；`gpu_upload.rs::upload_dirty_keys` 对受影响 key 构建完整原始层与全部五档摘要，松手隐藏清空再次触发。
   - 影响：工作量为受影响 key 的全部音符与摘要，不取决于实际隐藏 K；大工程单键隐藏也可能重建整个 key。
   - 下一步需要建立 GPU 上传字节/首次正确预览基线（`InstanceRenderer::gpu_upload_stats`、Tracy），再设计独立预览层或隐藏切换的增量摘要/原始层更新；不能仅凭本报告把墙钟卡顿比例归因于该路径。

2. **单轨显示仍准备全轨 GPU 原始数据（P1，未完成）**
   - 源码：`gpu_upload.rs::upload_all_with_summaries` 用 `build_key_notes(midi_src, key, hidden_notes, &[])` 准备全轨 raw；`track_visible` 只进入摘要；切显隐触发 `rebuild_lod_summaries_streaming` 重算全部 key 摘要。
   - 下一步：按文件读取、解析、模型、原始层、摘要、首次可见、首次可编辑分阶段测量，评估可见轨优先与局部上传，保留切轨速度。

3. **桌面交互呈现与通知实测（P0 基准缺口）**
   - 现有 `quick` 是同步核心路径探针，尚未包含真实鼠标事件、Tracy 阶段、GPU 呈现、音频引擎自动重建耗时。
   - `piano_view/perf.rs` 的 `YIN_PERF` 采样每帧遍历 128 个 key 统计 `total_notes`，会污染帧探针；建立 Tracy 基线时需避开或单独修正。

4. **AR 自动化与模型重建仍有全局 revision 入口**
   - `prepare_automation` 仍接收 `cfg.revision`；后续应按自动化事件/轨道结构依赖拆分失效范围。

## 五、基线更新规则

- 不因一次较慢就自动覆盖基线；确认代码、测试条件与正确性后显式执行 `cargo xtask bench baseline`。
- 同环境对照至少交替 5 轮，记录中位与最差；缺少样本/设备/环境标记未测。
- 禁止改测试数据、降低工作量或放宽断言掩盖退化。
