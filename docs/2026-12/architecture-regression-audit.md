# PR Raw 专项：真实问题复现、架构收敛与前后对照（2026-12-28）

基线：`c1900f2a`（Build 4254）。本轮工作直接围绕用户审计缺口：
真实工程回归、单轨加载/编辑冲突、每帧重复工作、架构去重与旧画面延迟，
不再以新增 fast path 数量作为完成标准。机器：Apple M5 32 GB，macOS，release。

## 一、本轮新增提交

- `4395f19a` `feat(PR): 支持纵向与斜向平移的二维环复用`
- `16a814d7` `fix(PR): 单轨局部 raw 编辑走 CPU shadow 增量`
- `6b629056` `refactor(PR): 拆分环画布显示与规划模块`
- `3e03c0c4` `test(PR): 补齐单轨与 Undo 滚动 A/B 验收基准`
- `2d5ac3ea` `build(desktop): 增加 Tracy 版应用构建入口与采集流程`

## 二、实际用户问题复现

### 2.1 单轨 vs 全轨真实测量（44,444,444 音符 Broken World，关闭 LOD Raw）

`perf_audit_bench::single_track_ab_bench`（生产 `gpu_upload` + `InstanceRenderer` + `ProgressiveState`）：
目标轨 track 29，550,668 音符；总工程 44,444,444 音符、193 轨。

| 操作 | 单轨 | 全轨 |
|---|---:|---:|
| 初始加载总耗时 | 32.91 ms | 170.47 ms |
| upload CPU+队列写入 | 27.40 ms | 157.40 ms |
| 首次精确显示总耗时（含等待） | 32.91 ms | 170.47 ms |
| GPU upload bytes | 6,608,016 B（6.3 MiB） | 533,333,328 B（509 MiB） |
| 首帧后收敛额外耗时 | 0.04 ms | 11.27 ms |
| 实际扫描模型音符数（`build_key_notes_cull`） | 44,444,444（128 key） | 44,444,444（128 key） |
| 单音符改 gate | 12 B / Incremental / 0 copy | 12 B / Incremental / 0 copy |
| Undo / Redo | 12 B / 12 B | 12 B / 12 B（Undo/Redo 对照见下） |
| 隐藏 / 恢复 | 12 B / 12 B（DirtyKeys 标签但走 shadow 局部写） | 12 B / 12 B |
| 全轨先加载再切单轨 | — | 0 B / MarkOnly / 2 帧内精确 |

边界与未解决项：
- 单轨加载收益已实测（上传字节约 **1/80**、加载墙钟约 **1/5.2**），首帧即精确、首编辑单音符只写 12 B，未再用整键重建。
- **`build_key_notes_cull` 仍然按 key 扫描全部轨道后过滤**，实际扫描音符数两者都是 44,444,444；因此“单轨加载 CPU 扫描也降低”尚未成立。要消除该扫描需增加模型侧 per-track 索引/分轨存储（当前未做，不能把 GPU 字节减少冒充 CPU 扫描已解决）。
- 单轨编辑通过 `RawLayer` 局部轨道 shadow 直接二分下标（无模型桶扫描、不放宽下标校验）；shadow 仅在局部轨道模式存在，全轨模式清空。

### 2.2 Undo 前后相同视口的严格 A/B 与内容收敛

`perf_audit_bench::interaction_ab_bench`：44M 工程、同一固定视口（第 253 小节附近，
`ppu=0.069396`，可见 689,865 音符）、同一 12 帧滚动输入轨迹（16ms headless 输入节拍，
仅用于让异步 GPU 有时间完成，不是桌面 FPS），比较编辑前轨迹与 Undo 后相同轨迹：

覆盖：单音符 gate、3000 音符选区、复杂显式成员选区（3000 矩形/1500 成员）、
跨键移动、缩放、删除/恢复；每个 case 均包含
`before_edit_scroll`、`undo_immediate_scroll`、`undo_settled_scroll`、
`undo_clear_selection_scroll`、`redo_immediate_scroll`、`repeated_undo_redo_scroll`。
全部阶段 `converged_exact=true`；输出文件保存在本机临时目录
`interaction_ab.txt`（本次运行摘要）：
- Undo 后立即滚动：单音符/3000 音符/显式成员在 **第 1 帧约 20 ms** 达到当前内容精确，
  `full_redraws=0`、`tex_updates=12~13`，无旧画面长时间遮挡；
- 未停稳直接连续 Undo 再滚动：收敛时间约比立即路径多几十 ms（如删除恢复
  `settle_ms≈14.7ms`），但不会出现错误内容永久驻留；
- 所有 case 测试最终 `converged_exact=true`；`full_redraws=0` 不作为唯一证据，
  同时记录首精确帧/时间、input/settle/converge 时间、纹理更新次数、局部刷新、
  `max_clamp`（新暴露区域缺失比例）、旧画面 preview age 与 GPU 累计时间。
- 操作延迟（静态视口精确收敛）：单音符约 20.8ms/4 帧，3000 音符约 18.1ms/4 帧，
  显式成员约 4.5ms/1 帧，跨键移动约 20.2ms/3 帧，删除恢复约 20.2ms/4 帧。

注意：以上是 headless 生产调度器测量，**不能当作真实桌面前台 FPS 或触控板手感**。
真实桌面 Tracy 采集受阻于当前会话无前台交互，已准备：
- `cargo xtask app --tracy` 可产出 Tracy 版可用 `.app`（本次已生成 Build 4279）；
- 完整采集/操作/导出流程见 `docs/2026-12/desktop-tracy-collection.md`；
- 需要用户按该文档在桌面会话操作并回传 `.tracy`/CSV；普通 release 与 Tracy release 均需采集。

## 三、每帧重复工作审查

- `UploadSyncState.done_hidden_entries` 从 `Option<Vec<HiddenNoteEntry>>` 改为
  `Option<Arc<[HiddenNoteEntry]>>`；隐藏未变化帧只 clone Arc（O(1)）。
- `HiddenFilter::hidden_entries_slice` 允许 `HiddenNotes` 零拷贝借出切片；只有隐藏 hash
  真正变化时才创建一次新 Arc 快照。
- `upload` 在无变化（`cull_ready && !region_changed && note_key == done_key`）时提前返回
  Skip：不构造隐藏条目、不构造 `build_tracks`/新轨集合/新可见轨 key 位图，只同步 mask/选中轨。
- 仍保留的工作：非 Skip 帧的 `build_tracks` 为 O(track 数) 小 Vec；隐藏 hash 变化帧的
  `hidden_toggles_from_diff` 仍构造两个 HashMap 做全量 diff；大隐藏集合连续改变成员时
  仍会每帧拷贝一次新 Arc 快照（但不再每帧 clone 旧 Vec）。这两项是后续可继续优化点。

## 四、架构前后对照

### 新增状态
- `HorizontalCanvas`：`anchor_scroll_y/anchor_sy/covered_y_floor`（二维环覆盖与采样）。
- `RawLayer`：`track_filter` + `partial_shadows`（仅局部轨道 raw 模式的 CPU 顺序 shadow）。
- `NoteBucket.chunk_revs`（上一轮窗口指纹的块修订，保留）。
- `ProgressiveState::current_display_exact` 诊断查询（仅测试/基准使用）。

### 消除/统一
- `HorizontalDisplay` 统一承担横向/纵向/斜向/缩放的环形 UV 拆分与双轴 Clamp，
  不再只有横向一维映射。
- `HorizontalCanvas::pending_for` 统一覆盖区/待补画判断，替代 `state.rs` 中只算 x 的旧逻辑。
- 新增 `plan_region_tasks` 供二维环平移与 `partial.rs` 局部编辑/选区样式刷新共用，
  删除 `partial.rs` 中手写的横向 wrap 拆分、render uniforms 与 key 工作查询分支。
- 删除 `gpu_upload` 中 `raw_tracks_complete` 对 Incremental / `only_note_edits` /
  隐藏快速路径的三处旧门禁；全轨走模型 KeyView，局部轨道走 shadow 下标计划。
- 删除 `done_hidden_entries` 每帧 Vec clone 与 Skip 帧无关准备。
- `horizontal.rs` 1484 行拆为 878 行调度 + 244 行显示 + 377 行规划。

### 仍保留的重复逻辑及原因
- 纯横向多帧渐进 `HorizontalPending/plan_horizontal_batch` 与纵向/斜向同步
  `plan_diagonal_batch` 仍并列：横向可利用 keyboard 列作为 spare 跨帧推进，
  纵向无 spare 行必须同一提交覆盖已滚出物理行；两者已共享采样/显示/局部任务底座，
  但批次推进状态机仍分叉。
- `partial.rs` 固定前缓冲分支与环画布分支仍分开：前者需夹到可见 tick/key 行，
  后者按环规范矩形拆分并裁剪覆盖区；共享 `ProgressiveRectBatch` 提交。
- 旧 `gpu_upload.rs` 仍约 800 行（上传编排+隐藏 diff+shadow 触发），后续可按
  hidden diff/轨道规划继续拆分，但当前不影响正确性。

## 五、优化前后实测（5 轮交替，基线 c1900f2a）

### 5.1 44M Broken World Raw 调度（60 帧，5 轮交替）

命令：`YIN_BENCH_FRAMES=60 YIN_BENCH_SCENARIOS=pr_playback,pr_pan_forced_16,pr_zoom_then_pan_forced`
分别运行基线 worktree 与当前版本，5 轮交替取中位数/最差：

| 场景/指标 | 基线 c1900f2a 中位（最差） | 当前 中位（最差） |
|---|---:|---:|
| playback work_avg | 5.220 (5.750) ms | 5.840 (7.540) ms |
| playback gpu_total_avg | 3.630 (4.030) ms | 3.400 (5.610) ms |
| pan16 work_avg | 2.380 (2.910) ms | 2.250 (2.560) ms |
| pan16 gpu_total_avg | 0.570 (0.830) ms | 0.520 (1.040) ms |
| zoom→pan work_avg | 2.880 (3.340) ms | 2.330 (3.070) ms |
| zoom→pan gpu_total_avg | 0.300 (0.610) ms | 0.230 (0.340) ms |
| 三场景 preview_age_max | 917.5 / 983.9 ms | 916.6 / 984.3 ms |
| 三场景 full_redraws | 0 | 0 |

结论：pan/zoom 场景当前工作量下降（约 -5% ~ -19%）；playback work_avg 中位略高、
最差存在抖动（波动，需持续观察），GPU total 中位略低；不能据此宣称
所有场景均变快。preview_age 两者在持续强制移动、不等待停稳时均可达 ~1s，说明
长时间强制移动仍会显示旧画面（符合隐藏重建/预算设计的边界，见旧画面延迟章节）。

### 5.2 Undo / Redo 核心（`yinhe-bench quick`，5 轮交替单轮进程）

当前相对基线：
- `undo_single`: 0.0240 → 0.0172 ms 中位（约 -28%），最差 0.0338 → 0.0186 ms
- `redo_single`: 0.0172 → 0.0164 ms（基本持平）
- `undo_3000`: 0.0803 → 0.0801 ms（持平）
- `redo_3000`: 0.2843 → 0.2923 ms（约 +2.8%，噪声级）
- `move_single_commit`: 0.0143 → 0.0113 ms（约 -21%）
- `undo_move_single`: 0.0101 → 0.0111 ms；`redo_move_single`: 0.0097 → 0.0097 ms
全部 5 轮 `correctness=true`、`workload_ok=true`。

### 5.3 已知历史退化来源与处理
- 历史上“Undo 后滚动持续变慢”来自复杂选区排除表每帧复制/hash/比较：已由
  选区排除表共享 Arc + 内容指纹修复。
- “Undo/Redo 整屏刷新”来自全局 note_sig 与样式变化绕过预算：已拆数据/样式指纹、
  局部刷新与旧画面隐藏重建；AR 全局 note_sig 已改窗口指纹。
- 单轨优先加载曾令单轨编辑/隐藏回退整键重建：本轮由局部轨道 shadow 增量修复。
- 当前仍需关注：playback work_avg 的轻微抬头/抖动；其它样式整帧渐进；
  斜向/纵向二维环已实现，但缩放组合路径的 full_redraws 与纹理更新统计口径仍需
  结合实际 draw 计数复核，不能只看 full_redraws=0。

## 六、仍未完成 / 阻塞
1. **真实桌面 UI 手势/触控板/快捷键 Tracy**：需要用户按 `docs/2026-12/desktop-tracy-collection.md`
   在本机前台会话采集；当前只能提供 Tracy 版应用和 headless 生产调度轨迹。
2. **1 亿工程端到端**：本轮实测 44.4M 真实 MIDI；1 亿/1.64 亿完整工程未测。
3. 单轨加载 CPU 扫描仍遍历全 key 桶，尚无 per-track 索引；编辑性能已解决。
4. 部分样式变化（主题/描边/轨道置顶/幽灵等）仍整帧渐进。
5. 持续 GPU 回归矩阵：已有 headless 逐像素测试 + perf_audit_bench + Tracy 工具链，
   尚未接入 CI/统一任务入口。
