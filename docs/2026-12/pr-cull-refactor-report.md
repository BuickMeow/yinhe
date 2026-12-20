# PR 裁剪技术债重构报告

2026-12-20 · 基线 `170189d2` · 按[裁剪代码减下来](pr-cull-simplification.md)七阶段执行 · 本机 macOS Release（headless Metal / M5）

## 一、结论摘要

本轮把桌面 PR 的 GPU 裁剪收敛到唯一的 D 局部候选工作区路径：全曲原始音符与五档摘要常驻，可见索引与 draw args 只在 `workspace.rs` 的 3 槽在途池中按帧分配。生产代码中的旧全驻留 visible/args 缓冲、对应 bind group、模式开关、整曲上传入口和实验构造器均已删除；测试与基准改用生产逐键接口和 CPU/全新 D 对照。

- 仍可进入的生产工作区模式：**1 种**（D）；旧全驻留 GPU 工作区分支已无生产入口。
- 流式调度实现：**1 份**（`gpu_upload/stream.rs::run_key_stream`），首次装载与显隐重建共用。
- 桌面 GPU 整键摘要构建入口：**1 份**（`build_key_summaries_from_source`）；增量脏块与 CPU 单档窗口按需只算所需范围，保留 `build_key_summary_blocks_with` / `aggregate_notes_in_range`。
- 公开渲染器构造器：**2 个**（`InstanceRenderer::new`、`InstanceRenderer::new_with_caps`）；不再有自定义档位、工作区模式或压紧开关的公开构造器。
- 行为与正确性：wgpu lib 124 passed / 11 ignored；egui `gpu_upload` 25 passed / 9 ignored；跨 crate 编译（`yinhe-flutter`、`yinhe-mobile-core`、`yinhe-tests --all-targets`）通过；`cargo xtask app` 已产出 release `.app`。

## 二、交付提交

| 阶段 | 提交 | 结果 |
|---|---|---|
| 1 行为基线 | `a6476f25 test(PR): 补齐裁剪上传决策表行为基线` | 固定跳过帧 mask 同步/保留日志、key 255 隐藏恢复并集、同帧编辑+显隐+隐藏三条行为 |
| 2 测试分离 | `c47e5701 refactor(PR): 分离裁剪测试并统一读回测试工具` | 上传测试与增量测试移出生产文件；统一 headless/离屏目标/256B 对齐读回/像素差分 |
| 3 决策与状态 | `11453ba6 refactor(PR): 提取上传决策纯函数并集中跨帧同步状态` | `gpu_upload/plan.rs` 纯决策；`UploadSyncState` 分开记录已写 mask 与已完成版本；表驱动测试 |
| 4 流式调度 | `2437bb70 refactor(PR): 合并首次加载与显隐重建的流式调度` | 单一有界按键生产/主线程消费管线；失败/取消释放载荷、不发布半成品 |
| 4 整键单遍 | `4ffaa5e7 perf(PR): 整键重建摘要改为单遍五档构建` | `upload_key_with_summaries` 复用 `build_key_summaries_from_source`，报告速度/峰值 |
| 5 工作区 | `76f5297b refactor(PR): 抽离局部工作区所有权` | `cull/workspace.rs` 独占槽位、容量对齐、切片、在途回收与统计 |
| 5 编辑规划 | `ece0194a refactor(PR): 拆出增量编辑纯规划` | 纯 CPU `rank_key_changes`/原始拷贝计划/摘要脏块计划可无 GPU 验证 |
| 5 资源分离 | `da2482fa refactor(PR): 分离原始层与共享绑定资源` | `shared.rs`、`raw.rs`；原始层资源/上传/编辑替换归 RawLayer，摘要复用共享绑定 |
| 5 派发绘制 | `d66285d5 refactor(PR): 拆出裁剪派发与绘制模块` | `cull/state/dispatch.rs`、`draw.rs`；`state.rs` 缩为协调器；SummaryLevel 字段私有 |
| 6 旧路径退役 | `ae8efe1b refactor(PR): 退役全驻留 GPU 裁剪与整曲上传接口` | 删除旧全驻留缓冲/分支、实验构造器/开关、整曲上传 API 与历史档位基准；D-only |
| 7 清理 | `2c2d0d2a refactor(PR): 清理裁剪退役后的注释与基准统计` | 更新模块说明、移除全驻留估算/旧档位统计打印，清理测试装载命名 |

## 三、生产调用图（改前 / 改后）

### 1. 改前

- 首次装载：`gpu_upload::upload` 在自身函数内计算 `note_key`、检查变化、决定 full/cached 分支，随后执行内联工作线程池构建原始层+摘要并逐 key 上传；另有一套内联工作线程池用于显隐摘要重建。
- 显隐重建：`upload` 内联重建流程构建整曲摘要容器后上传；整键脏键路径 `upload_key_with_summaries` 循环五次单档 `build_key_summary_from_source`。
- 框架资源：`CullState`（约 2060 行）同时持有管线、track mask、dispatch args、每键原始/摘要缓冲、可见索引/args 缓冲、工作区字段、dispatch/draw/readback 与摘要更新；`state/edit.rs` 混合排序规划与 GPU 写拷贝。
- 整曲接口：`InstanceRenderer::upload_all_notes_for_cull` / `upload_summary_for_cull` 转发到 `CullState::upload_all_notes` / `upload_summary_all`；全驻留 GPU 模式与 D 模式并存，由 `local_workspace`/`compact_duplicates` 等开关切换。
- 基准与测试仍可构造整曲数组与旧工作区模式，即使无生产调用。

### 2. 改后

- 上传同步入口：`gpu_upload::upload(GpuUploadState)` → `plan::plan_upload(&PlanInput)`（纯函数，输入 `UploadSyncState` 与变化/日志）→
  - mask 始终先写：`InstanceRenderer::upload_track_selected` / `CullState::upload_track_mask` → `SharedGpu::upload_track_mask` / `upload_track_selected`；
  - `Full`：`upload_all_with_summaries` → `stream::run_key_stream`（工作线程 `build_key_notes` + `build_key_summaries_from_source`，有界通道）→ `InstanceRenderer::stream_upload_key_raw` → `CullState::upload_one_key` → `RawLayer::upload_key`；`stream_upload_key_summary` → `CullState::upload_summary_key_initial` → `SummaryLevel::upload_key`；`flush_cull_stream_writes` 按 64MiB/收尾节奏提交；
  - `DirtyKeys`：`upload_dirty_keys` → `upload_key_with_summaries` → `RawLayer::upload_key` + 单遍 `build_key_summaries_from_source` + `SummaryLevel::upload_key`；
  - `Incremental`：`InstanceRenderer::try_incremental_edit_upload` → `CullState::apply_note_edits` → `edit::plan::{plan_raw_key_edit, plan_summary_key_edit}` → `RawLayer::apply_edit_plan` / `SummaryLevel::apply_key_patches`；
  - 显隐摘要重建：`upload` 判定 `plan.rebuild_all_summaries` → `rebuild_lod_summaries_streaming` → 同一 `stream::run_key_stream`（仅构建摘要）→ `try_incremental_summary_key`；
  - 无论哪种动作，只有全部成功才执行 `UploadSyncState::commit(...)`；取消/失败直接返回，不提交版本。
- 普通编辑（拖动/改力度/插入/删除）：
  `gpu_upload::upload` → `plan_upload`（`Incremental` 或 `DirtyKeys`）→ `CullState::apply_note_edits` → `plan_raw_key_edit` 输出 `Direct`/`Replace` 计划 → `RawLayer::apply_edit_plan`（直写变化区间，或新 buffer + `copy_buffer_to_buffer` 未变段）；`plan_summary_key_edit` 计算脏块补丁 → `SummaryLevel::apply_key_patches`（段数不变写段/扩保守索引，段数变化新 buffer + GPU 拷贝）。下一帧 `dispatch_cull` 按 `RawLayer` 桶索引与 `compact_key` 走标准/压紧管线，`draw_visible_notes_indirect` 从工作区切片绘制。
- 显隐变化（轨道勾选/取消）：`upload` → `plan_upload` 发现 `tv_changed` → `CullState::upload_track_mask` → `SharedGpu::upload_track_mask` 写 8KB mask；动作完成（或 `MarkOnly`）后 `rebuild_lod_summaries_streaming` 单遍构建五档并由主线程逐 key 逐档替换 `SummaryLevel` 缓冲；`UploadSyncState.sync.commit` 后才算完成。随后首帧 `draw_with_cull_mode` 选档 → `dispatch_summary`（`SummaryLevel::write_dispatch_info` → `layout_workspace`/`WorkspacePool::begin_frame` → `SharedGpu::bindings().create_workspace_bind_group`）→ `draw_summary_indirect`（`workspace.visible_binding/args_binding` + `SummaryLevel::all_bind_group`）。
- GPU 缓冲创建、使用、释放的拥有者见第六节表格。

## 四、状态唯一写入者与失败恢复

| 状态 | 唯一拥有/写入者 | 失败/切换恢复 |
|---|---|---|
| 跨帧上传版本（已写 mask hash、已完成 key/revision/hidden 版本） | `gpu_upload/plan.rs::UploadSyncState`，仅 `upload()` 成功后 `commit` | 取消/失败不提交；重试重新按 `PlanInput` 计算；切文档/清空重传重置 |
| 本轮动作（Skip/MarkOnly/Full/DirtyKeys/Incremental、mask/摘要重建） | `plan::plan_upload` 纯计算 | 表驱动测试覆盖跳过帧不消费日志、隐藏并集 key255、同帧混合等 |
| 待消费编辑日志 | `gpu_upload::upload` 只在非 Skip 时取走清空 | 增量失败/日志缺失由 `plan` 回退 `DirtyKeys`/`Full`；无变化不写历史 |
| 局部工作区槽位/切片/在途计数 | `cull/workspace.rs::WorkspacePool`（`begin_frame`/`frame_submitted`/`clear`） | 槽位满时 `device.poll` 等回调回收；不覆盖在途槽；`clear_cull` 清空 |
| 原始层每键数据/bind group/counts/桶索引/compact 标记/args CPU 缓存 | `cull/raw.rs::RawLayer`（`upload_key`/`apply_edit_plan`/`clear`） | 增量失败返回 None → `upload()` 全量流式重建；空 key 释放资源；`begin_streaming_cull_upload` 清半成品 |
| 五档摘要每键数据/bind group/counts/桶索引/块位图 | `cull/summary.rs::SummaryLevel`（`upload_key`/`apply_key_patches`/`clear`） | 部分上传失败清该档；补丁预算/缺 buffer 返回错误 → 上层回退全量 |
| 共享布局/掩码/dispatch args/预算/uniform | `cull/shared.rs::SharedGpu` | `clear_cull` 不清 mask 布局，只清原始/摘要/工作区/版本；drop 随 CullState 释放 |
| 管线/跨帧 skip 标志/最近 dispatch 层 | `cull/state.rs` 协调器；派发/绘制只读 `dispatch.rs`/`draw.rs` 编码 | `clear_cull` 重置 `last_cull_uniforms/level/chunks/notes_dirty`；首次上传惰性建管线 |
| 编辑排序/拷贝/脏块规则 | `cull/state/edit/plan.rs` 纯函数 | 无 GPU 单测覆盖 Direct/Replace/非法计数/摘要块迁移；失败不产生半成品计划 |
| 单元测试开关（仅 `cfg(test)`） | `cull/state.rs` 的 `compact_duplicates`；生产恒压紧 | 不进生产构造/开关；跨 crate 基准不再引用 |

## 五、删除内容与保留理由

### 删除

- 生产文件中的内联测试与重复 GPU 读回辅助：`gpu_upload.rs` 测试迁至 `tests.rs`，`state/edit.rs` 测试迁至 `tests/edit.rs`；统一 `test_util.rs`；`architecture_bench` 过时八档注释与无效 D 代理清理。
- 重复状态与内联决策：分散的五组上传跟踪字段替换为 `UploadSyncState`；`upload()` 内联决策移入纯 `plan.rs`；首次装载/显隐重建两份工作线程池与有界通道合并为 `stream::run_key_stream`。
- 整键五档重复循环：`upload_key_with_summaries` 五次 `build_key_summary_from_source` 删除，复用 `build_key_summaries_from_source`；单遍输出逐字段等价由 `summary_multilevel_matches_per_level_from_source` 固定。
- 旧全驻留 GPU 工作区：删除 `RawLayer`/`SummaryLevel` 的每键 `per_key_visible_buffers`、`per_key_draw_args_buffers`、`per_key_bind_groups`、`per_key_chunks` 与对应全驻留上传/编辑/派发/绘制的分支和 bind group 拼接；删除 `CullShared::create_full_cull_bind_group`。
- 实验开关与构造器：删除 `InstanceRenderer::new_with_summary_blocks`、`new_with_summary_blocks_and_workspace`、`set_local_workspace_mode`、`local_workspace_mode`、`set_duplicate_compaction`、`duplicate_compaction_enabled`；删除 `CullState` 的旧模式构造器与模式字段；`SummaryLevel` 的 `indirect_execution/local_workspace` 重复模式字段删除。
- 整曲上传调用链：删除 `InstanceRenderer::upload_all_notes_for_cull`、`upload_summary_for_cull`、`CullState::upload_all_notes`、`upload_summary_all`；wgpu/egui 测试与基准改用逐键生产接口（测试辅助改用明确测试装载函数）；`retirement_bench` 初始化改走生产流式 `upload`；`architecture_bench` 删除 8/5/4 档 `lod_config_bench`/`lod_config_long_bench` 及对应常量/汇总辅助/全驻留对比分支。
- `cull.wgsl` 删除旧全驻留容量假设下的两处 `visible_indices` 越界条件写入分支（局部工作区绑定容量恒为 `candidate_chunks * 256`，槽位由 `out_chunk < candidate_chunks` 保证在界内），并更新注释。
- 过时统计字段：`CullWorkspaceStats.enabled`、`GpuInitMetrics.summary_levels/workspace_bytes/payload_buffer_bytes` 等随模式退役删除。

### 保留及理由

- CPU 路径与 `use_gpu_cull` 设置**保持不变**（`audio_settings.rs` 默认仍 `false`）；GPU 未就绪时进入 CPU 绘制，CPU/GPU 切换由产品后续决定。
- `InstanceRenderer::new` / `new_with_caps` 保留给 Flutter、自动化面板及其他普通图层消费者；这些消费者不上传裁剪数据，不派发裁剪，`WorkspacePool::new` 不分配 GPU 槽位。
- `use_indirect` 设备能力分支及 Adreno 直接绘制/args 回读保留（`draw_visible_notes`、`readback_args_to_cpu`）；这是设备能力差异，不是旧架构模式。
- 增量失败回退链（`Incremental` → `DirtyKeys` → 全量流式）与摘要按档清空/重试保留，保护半新半旧覆盖风险。
- CPU 摘要整曲构建 `build_all_notes`/`build_summaries`/`build_summaries_from_source` 作为测试/基准/示例的独立参考计算保留，不再有生产 GPU 上传调用者。
- wgpu crate 内 `#[cfg(test)]` 的 `compact_duplicates` 仅用于测试对照压紧开/关；生产始终对存在同几何重音的原始 key 开启按 key 压紧，不从公开 API 暴露开关。
- `sync`/`plan`/`edit/plan` 等纯计算测试与既有断言全部保留；没有通过删除断言降低测试强度。

## 六、GPU 缓冲创建、使用、释放位置

| 缓冲/资源 | 创建与释放（唯一拥有者） | 使用方 |
|---|---|---|
| 每键原始 `all_notes_key`（`RawLayer::per_key_buffers`） | `cull/raw.rs::RawLayer::upload_key` / `apply_edit_plan` 创建；`apply_edit_plan`/`clear`/空 key 释放 | 计算绑定：`dispatch_cull` 取 `RawLayer::buffer` → `SharedGpu::bindings().create_workspace_bind_group`；顶点间接读：`RawLayer::all_bind_group` 在 `RawLayer` 由 `SharedGpu::create_all_bind_group` 创建，`draw.rs` 使用 |
| 每档每键摘要 `summary_notes_key`（`SummaryLevel::per_key_buffers`） | `cull/summary.rs::SummaryLevel::upload_key` / `apply_key_patches` 创建替换；`clear`/`apply_key_patches(new_total==0)` 释放 | 计算绑定：`dispatch_summary` 取 `SummaryLevel::buffer` → `create_workspace_bind_group`；绘制：`SummaryLevel::all_bind_group` |
| 工作区 visible/args（`cull_local_visible_workspace` / `cull_local_args_workspace`） | `cull/workspace.rs::WorkspacePool::acquire` 创建/扩容（受 `GpuBudget` 检查）；`clear` 清空；槽位替换前确认 `pending==0` | `visible_binding`/`args_binding` 供 `SharedGpu::create_workspace_bind_group`、`draw.rs` 顶点/间接读、`dispatch.rs::readback_args_to_cpu`；`frame_submitted` 登记 `on_submitted_work_done` 递减期望，防覆盖在途 |
| 共享 `track_mask`/`track_selected`/`dispatch_args`/bind group layouts | `cull/shared.rs::SharedGpu::new` 创建；随 CullState drop 释放 | `SharedGpu::upload_track_mask/upload_track_selected` 写入；`CullShared` 传给原始/摘要/工作区绑定创建与 `dispatch.rs` |
| uniform buffer | `InstanceRenderer` 创建注入；`CullState::upload_one_key`/摘要上传/`set_uniform_buffer` 记录当前引用 | 所有 cull bind group binding 0；`SharedGpu::bindings` 借用 |
| 管线（标准/压紧 prepass/主 pass） | `CullState::ensure_pipeline` 首次上传惰性创建；随 CullState drop 释放 | `dispatch.rs` 按 `compact_key` 选标准或压紧管线；摘要恒定标准管线 |

所有 GPU 缓冲经 `TrackedBuffer` RAII 创建/释放并计入 `yinhe-memtrace`，没有跨模块裸 buffer 字段或双份同步所有权。

## 七、验收指标与测试结果

### 1. 代码与结构统计（当前 HEAD，不含本报告）

| 范围 | 生产代码 | 测试与基准代码 |
|---|---:|---:|
| `crates/yinhe-wgpu/src/cull` 模块（含 `cull.wgsl` 不计） | 约 3,364 行（协调/工作区/共享/原始/摘要/编辑/桶/派发/绘制） | 约 5,181 行（`tests.rs` 3,734、`bench.rs` 758、内联与 `plan/tests.rs`、`state/edit/tests.rs`、`workspace/tests.rs`） |
| `crates/yinhe-egui/src/piano_view/gpu_upload` | 约 951 行（编排 424 + plan 184 + stream 157 + edit_delta 186） | 约 7,232 行（上传/计划/流测试、`test_util`、架构/退役基准） |

生产 `CullState` 状态协调器 438 行（原 2,060 行）；内联测试移出后生产文件不再混测试。

### 2. 算法验收数值（Release，本机 M5 headless Metal）

阶段 4 单遍摘要构建器对照（`Ouranos - HDSQ & The Romanticist [v1.6.6].mid`，4,721,961 段，release）：

- `summary_build_bench`：旧逐档并行 112.9ms → 单遍 85.6ms（1.32x）；串行 256 键 499.0ms → 449.7ms（1.11x）。
- 单键构建峰值：394,272B → 660,000B（最坏键 61，+约 253KiB）；单遍同时持有五档输出与 5 份 scratch，释放无泄漏。该峰值为单键局部增量，流式整曲在途峰值仍由有界工作线程/通道限制。

本轮重构后抽测（未变算法，不作为跨轮加速比）：

- `streaming_load_bench`（Ouranos，`YIN_LOAD_MIDI=...`，Release）：解析 24,337,991 音符 / 136 轨 / tick_len 1,360,080，加载墙钟 217.6ms；构建临时总量 332.6MiB，在途峰值 38.2MiB；写入 note 278.5MiB/128 + summary 54.0MiB/640 = 332.6MiB/768 calls；flush 6 次（332.6MiB）；显式 GPU 资源增量 +332.8MiB；五档全部就绪。此处显式 GPU 资源仅计 wgpu 资源，不与进程 footprint/Metal 分配相加。
- `architecture_d_bench`（`YIN_ARCH_N=1000000 YIN_ARCH_OVERLAP=low`，Release，单样本）：总音符 3,000,192、每屏可见候选约 1,000,064、最大候选容量 1,048,576；D first 14.59ms（main 1.71），still 10.21ms（main 0.37），scroll total P50/max 13.49/15.76ms（main 0.58/0.72），jump 13.18/16.99ms（main 0.56/0.59）；显式 GPU resident +38.7MiB，D 工作区 4.25MiB（1 次分配，0 在途）；与 CPU 路径最大像素差 0px。
- `architecture_edit_bench`（`YIN_EDIT_N=1000000 YIN_EDIT_OVERLAP=low YIN_EDIT_LOD=1`，Release，单样本）：初始化生产流式上传 30.3ms、3,000,192 音符、37.2MiB/769 calls；普通编辑（固定 key 60、单音符 K=1）：移动/力度/插入/删除/撤销/重做全部像素差 0px；移动 copy 0.268MiB/3 calls、write 0.063MiB/2 calls，力度 copy 0、write 0.063MiB/2 calls，插入/删除 copy 0.268MiB/2 calls、write 约 0.062–0.063MiB；主线程耗时约 0.5–1.0ms 区间（详见命令输出）。受影响摘要块数该基准未单独打印，列为未测。
- 说明：历史上 [最终评估](pr-cull-final-evaluation.md) 与 [后续评估](pr-cull-next-round-evaluation.md) 的 7 曲/30M 数据为旧构建实测；本轮不把跨轮负载差当作收益。本轮运行负载约 2–5，且抽查算法未改，故不把本轮绝对墙钟与旧低负载表直接相减。

### 3. 定向测试与跨 crate 检查

已实际执行并通过：

```bash
cargo fmt --all --check
cargo clippy -p yinhe-wgpu -p yinhe-egui --tests
cargo test -p yinhe-wgpu --lib
cargo test -p yinhe-egui gpu_upload
cargo check -p yinhe-flutter
cargo check -p yinhe-mobile-core
cargo check -p yinhe-tests --all-targets
```

- `cargo test -p yinhe-wgpu --lib`：**124 passed / 11 ignored**。忽略项为既有 benchmark/探测测试（`bench_synthetic_scale`、`bench_real_midi`、`bench_cpu_summary`、`workspace_bind_group_bench`、`upload_probe` 等），非跳过正确性回归。覆盖原始层/五档摘要逐字段、GPU 回读、像素、桶索引边界、随机增量编辑逐字节对照、同几何压紧、跨 256 chunk/跨轨/选中置顶、长音跨块、真实大 MIDI 逐 key 计数与多帧交互。
- `cargo test -p yinhe-egui gpu_upload`：**25 passed / 9 ignored**。忽略项为架构/退役基准与合成基准；通过项覆盖决策表、流式失败/取消载荷释放、流式取消后重试与参考像素一致、隐藏恢复 key 255、同帧编辑+显隐+隐藏与全新上传一致、文档编辑/撤销/重做与全新上传一致且旁观 key 保留、切轨摘要首帧与 CPU 参考一致、增量单音符写入/拷贝字节约束、多帧在途轮转/回收与 CPU/全新 D 像素 0px。
- 新增无 GPU 纯计算单测：`state/edit/plan/tests.rs`（Direct/Replace/Clear/非法计数/摘要补丁与 presence）与 `workspace/tests.rs`（256B 对齐布局、槽位在途回收与扩容）。
- `cargo clippy` 当前无新增 warning；Release 构建存在既有 `yinhe-egui` manifest 警告 `unused dependency tracy-client 0.19.1`（与本次改动无关，未屏蔽）。
- `cargo xtask app` 已执行生成 release `.app`（用于桌面端直接验收）。

### 4. 未测与边界

- 未运行全部被忽略的性能/真实 MIDI 基准（如 start.mid 164M 音符全曲、7 曲 LOD 长矩阵、退休对照和 30M 合成），只抽测 Ouranos 流式加载、1M low 的 D/编辑；这些未作为“通过”统计。
- 未在 Android/iOS 真机验证；本轮未改移动端代码，仅通过 `yinhe-flutter`/`yinhe-mobile-core` 编译检查。未测 Windows/Linux 平台编译与 GPU 驱动差异（含 Adreno 真机的直接绘制/回读路径）。
- 未进行桌面实景 UI 截图验收、音频听感验证、Metal 分配/进程峰值 footprint 复测；显式 GPU 资源数字来自 `yinhe-memtrace`，不代表 Metal/进程峰值，不与旧报告内存相加。
- 单键超过设备 `max_storage_buffer_binding_size` 的分片/批处理、8B 压缩未实现也未测。
- 外部仓库之外（workspace 外）是否有人直接依赖已删除的公开方法无法由仓内测试证明；仓内所有 crate 已检索并编译通过。

## 八、给最终三个问题的直接回答

1. **以后改一次显隐规则，需要同步修改几份实现？**
   - 渲染期轨道显隐的 GPU 路径只有一份 bit mask（`SharedGpu::upload_track_mask` 写入 + `cull.wgsl` 对 `track_mask` 的读取/判定，原始标准/压紧共用 `note_classify`；摘要走同一 cull shader）。上传同步对显隐变化的唯一协调入口是 `gpu_upload::plan` + `upload()` 的 `rebuild_all_summaries`。
   - 但若修改“摘要统计可见轨集合”的语义，CPU 摘要仍有 **3 个入口需同步检查**：`pianoroll/summary.rs` 的 `aggregate_notes_in_range_with`（CPU 单档/查询）、`build_key_summaries_from_source`（生产整键单遍：首次/显隐/脏键）、`build_key_summary_blocks_with`（增量脏块），另有 CPU 原始层独立过滤 `pianoroll/instances.rs::instance_visible`。本轮已把生产 GPU 整键重建统一到 `build_key_summaries_from_source` 并删除整键五次循环，但没有把增量脏块和 CPU 单档也改成多算/复用同一循环；这是明确剩余的简化点，不能宣称只有一处。若规则仅指渲染期轨道 mask/显隐首帧更新，则桌面唯一入口已是 `SharedGpu::upload_track_mask` + `plan.rebuild_all_summaries`。
   - 平票/主导轨规则已经由 `SummaryScratch::add` 单点决定，所有摘要构建路径共用；在途工作区回收只由 `WorkspacePool` 决定；撤销后上传范围只由 `plan::plan_upload` 与 `edit_delta` 决定。

2. **一块 GPU 缓冲出了问题，能否直接找到谁创建、谁使用、谁释放？**
   可以。原始层缓冲的唯一创建/释放者是 `RawLayer`，摘要缓冲是 `SummaryLevel`，可见索引/args 工作区是 `WorkspacePool`（`acquire`/`clear` + `pending` 回调），共享 mask/dispatch args/budget 是 `SharedGpu`；使用方只能通过各资源的访问器/`CullShared` 绑定方法取得切片，实际绑定创建集中在 `shared.rs`（`create_all_bind_group` / `create_workspace_bind_group`），派发/绘制/读回分别只读这些句柄。具体对应见第六节表。

3. **删掉的旧逻辑能否由现有测试证明已经没有用户依赖？**
   在仓内可以给出证据：删除前 `upload_all_notes_for_cull` / `upload_summary_for_cull` 及旧全驻留模式的调用者仅在测试与基准；生产桌面 PR 使用 D，Flutter/自动化等仅调用普通图层绘制且不上传裁剪数据，`use_gpu_cull` 默认仍 `false` 保持 CPU 设置路径；删除后 `yinhe-egui`、`yinhe-flutter`、`yinhe-mobile-core`、`yinhe-tests` 全部编译通过，wgpu/egui 定向测试通过，D 端到端以 CPU/全新 D 对照 0px、在途/取消/编辑回归均通过。严格说，仓内测试不能证明工作区外未知第三方不调用已删除的内部公开 API，也不能替代 Android/iOS 真机与实景 UI/音频验收；这两类已列为未测/边界。
