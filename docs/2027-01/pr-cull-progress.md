# PR 双裁剪可靠性执行记录

## 开工基线与差异

- 开工 HEAD：`073d385fd96a52aa8cdeba7de5dc6f2716a9451d`（`docs(PR): 明确双裁剪呈现修复与默认模式验收顺序`），分支 `master`。
- 平台：macOS 27.3（Darwin 27.3.0），Apple M5，arm64。桌面 Rust 后端由 eframe 默认 wgpu（本机 Metal，离屏测试 headless Apple M5）。
- 已有差异（非本任务，保护不动）：`M TODOS.md`；未跟踪 `docs/2026-12/spec-mirinae-vision.md`、`docs/2026-12/spec-mirinae-vision-2.md`、`LFN 2026...miora` 文件。
- 本任务只读写 `docs/2027-01/pr-cull-progress.md` 与本任务代码，不修改 `TODOS.md`、真实用户配置、移动端。
- 基线配置：`AudioSettings::default().use_gpu_cull = false`（`crates/yinhe-editor-core/src/audio_settings.rs`），结构 `#[serde(default)]`；S3 前默认仍为 CPU。

## S0 基线

### 代码路径核对（开工时）

- 输入到首个正确像素（CPU `use_gpu_cull=false`）：
  1. `piano_view.rs::show`：`compute_layout` → `render_ctx.ensure_size(pw, ph)` 在尺寸变化时 `recreate_target` 递增 `target_generation` 并保留 `retired` 旧纹理 → `rt.update_target(view, aw, ah, generation)`。
  2. `view_interaction::handle_input` 修改 scroll/zoom → `gpu::upload_and_prepare`。
  3. `gpu::upload_and_prepare`：`render_ctx.sync_document(doc_id)` → 非 cull 分支 `release_back`、`progressive.invalidate_texture`、`apply_presentation(Pending)` → `rt.update_target` → `note_cache.update` 构建窗口实例 → `RenderJob{target_generation, doc_id, ...}` → `content_key = fingerprint()` → `render_ctx.poll_device()` → `rt.is_content_rendered(gen, content_key)` 决定 `Ready/Pending` → `rt.send_job(job)`（同 `(gen, fingerprint)` 去重）。
  4. `yinhe-wgpu::render_thread`：`recv` → 暂停门 → 合并队列（保留同 generation 未上传层）→ 校验目标代次 → 上传 uniform/选择/层 → 编码 → 提交前再校验代次 → `queue.submit` → `on_submitted_work_done` 回调写 `rendered_generation/completed_content_key` 并 `wake` → `device.poll(Poll)`。
  5. UI 下一次帧：`paint_texture_only`/`paint_front_placed` 画 `preview_texture_id()`（交接期 retired，否则 front），仅 `has_displayable_frame` 时绘制。
- 已登记的可疑点：
  - `is_content_rendered` 要求 GPU 完成内容指纹与当前 UI 帧指纹完全相同；连续滚动/改尺寸后每帧指纹变化，`Ready` 可能永远不出现，`retired` 旧纹理不释放 → 画面冻结。需红测确认。
  - 首次提交比 GPU 完成回调晚唤醒；新文档无旧纹理时依赖完成回调与 `device.poll(Poll)`。需唤醒红测确认。
  - `update_target` 仅按代次早退，没有文档身份；同尺寸切文档时旧文档任务可能仍满足代次检查。
  - `completed_content_key` 与 `rendered_generation` 只在完成回调写入，与 `is_target_rendered` 旧注释“已提交过画面”不一致。

### 基线命令与结果

- `cargo test -p yinhe-egui --bin yinhe-egui cpu_render_thread_ -- --test-threads=1`：4 passed（修前既有）
- `cargo test --release -p yinhe-egui --bin yinhe-egui cpu_render_thread_ -- --test-threads=1`：4 passed（修前既有）

## S1 CPU `render_thread` 修复（提交 `19d6bbd66`）

- 起点：`073d385fd`。改动：`crates/yinhe-wgpu/src/render_thread.rs`、`crates/yinhe-egui/src/piano_view.rs`、`gpu.rs`、`progressive/tests/cpu_render_thread.rs`。
- 修前红灯（新增两例，旧逻辑下实际失败）：
  - `cpu_render_thread_continuous_scroll_after_resize_adopts_submitted_target`：失败 `连续改尺寸/滚动时，新目标有合法提交画面就应接管，不能等最新指纹命中`
  - `cpu_render_thread_first_frame_wakes_ui_on_submission_before_completion`：失败 `有效提交必须在 GPU 完成回调注册/触发之前主动唤醒 UI`（暂停在 `queue.submit` 后、完成回调注册前，旧逻辑无唤醒）
- 实现：
  - `SharedState` 分开记录目标 `(generation, doc_id)`、已提交 `submitted_generation/submitted_doc_id/submitted_content_key` 与 GPU 完成 `rendered_generation/rendered_doc_id/completed_content_key`。
  - `queue.submit` 成功后发布提交事实并在锁外 wake；`is_target_submitted` 决定 `Presentation::Ready`，`is_content_submitted` 供 Ghost 精确判定，`is_content_rendered` 保留 GPU 完成语义。
  - `update_target` 增加 `doc_id` 并同时更新同尺寸文档身份；`target_lock` 串行化目标切换与“最终检查+submit+发布”；render thread 出队、提交前、完成回调均校验代次与文档。
  - `send_job` 去重保持 `(generation, fingerprint)`；指纹含 doc_id、uniforms、选择、排除表、轨道配色与 note cache_key（含隐藏/编辑/选区/窗口）。
- 验证：
  - `cargo test -p yinhe-egui --bin yinhe-egui cpu_render_thread_ -- --test-threads=1`：9 passed, 0 failed（连续滚动接管、尺寸交接、编辑 Ghost、取消补位、切文档、提交唤醒、尺寸链 A→B→C 旧任务拒收、同尺寸切文档旧文档任务拒收、同指纹重请求与静止空闲）
  - `cargo test --release -p yinhe-egui --bin yinhe-egui cpu_render_thread_ -- --test-threads=1`：9 passed
  - `cargo test -p yinhe-wgpu --lib`：209 passed, 12 ignored
  - `cargo clippy -p yinhe-wgpu --all-targets --features test-support -- -D warnings`、`cargo clippy -p yinhe-egui --all-targets -- -D warnings`：通过
- 测试专用暂停门与提交计数仅在 `test-support` feature 下编译，不进入生产构建。
- 未测：Windows 真机前台；Tracy 首显分段（S4 补）；Android/iOS 未改。
- 下一步：S2 精简双路径重复呈现/失效/Ghost 决策，先核对 `progressive/state.rs`、`pump.rs`、`gpu.rs`、`render_context.rs` 与 AR/AM 调用者。

## S2 双路径共用呈现、失效、Ghost 与 LOD 规则（提交 `187597a24`）

- 现有重复判定核对：
  - 呈现：`overlay.rs` 按 `cull_ready` 分叉为 `present_paint_plan`/`paint_texture_only`，CPU 路径 `paint` 恒为 `LegacyDraw` 未进入公共计划。
  - 失效：文档切换同时由 `gpu.rs` 的 `sync_document` 与 `progressive/state.rs` 的 `apply_presentation(Cleared)` 各自决定。
  - Ghost：`gpu.rs` 两条路径分别构造 `GhostHandoffFacts`；保留同一 `GhostHandoff` 状态机。
  - LOD：`note_cache.rs`、`gpu.rs` 状态栏/音名标签条件、`progressive.rs` 各自重复 `select_summary_level` + `SUMMARY_BLOCK_TICKS`。
- 改动：
  - `PaintPlan::Present` 承载已提交纹理展示；`present_paint_plan` 统一分派；PR overlay 删除 `cull_ready` 分支，CPU 测试 app 也走同一入口。
  - 文档清屏统一归 `RenderContext::sync_document`；渐进状态仅在自身记录文档变化时释放 back/清帧。
  - `GhostHandoffFacts` 单点构造，两条路径只提供 `display_active`/`front_shows_data`。
  - 新增 `select_lod_summary_level`/`lod_summary_block`，CPU 窗口、GPU 渐进选层、状态栏、音名标签共用；关闭 LOD 恒为 None。
  - 渲染线程不可用时 CPU 路径上传本帧 uniforms/音符层并用 `LegacyDraw` 同步绘制，不再显示空目标。
- 验证：
  - `cargo test -p yinhe-egui --bin yinhe-egui piano_view::progressive::tests -- --test-threads=1`：86 passed（含新 `dual_path` 2：同步兜底/无数据/空模型清空/LOD 状态栏；GPU 未就绪兜底后恢复接管/空结果清空/不静默切模式）
  - `arrange::scheduler::tests` 20 passed、`automation_panel::render::tests` 8 passed、`render_context::tests` 8 passed、`gpu_view::tests` 2 passed
  - `cargo test -p yinhe-wgpu --lib`：210 passed, 12 ignored；`cargo clippy` 两 crate `-D warnings` 通过；`cargo fmt`
- 保留：CPU 窗口构建+渲染线程异步绘制、GPU 常驻增量上传+渐进绘制；未双算双传，未合并调度器。
- 未测：Windows 真机；Android/iOS 未改。
- 下一步：S3 模式真实切换、清理副作用与资源释放、默认 GPU 配置迁移。

## S3 可靠互切与默认 GPU（提交 `cd4bcdad1`、`ce3c758bf`、`eb8903921`、`63c6b1f5b`）

- 起点 `073d385fd`。真实模式所有者核对：`settings/render.rs::use_gpu_cull` → `app/layout/content/views.rs` 传入 PR → `gpu::upload_and_prepare` 读取；`RenderHost` 持有跨帧 PR GPU 资源与上传同步。主循环 `App::update` 每帧调用 `RenderHost::sync_pr_render_mode`，上传入口也调用同一 `ensure_pr_render_mode`，仅当 `upload_sync.render_mode` 从 `Some(prev)` 变为新值清理一次；稳定帧直接返回。
- 修复：
  - 新增 `RenderContext::begin_new_target_identity`（复用同一纹理但递增目标代次，不丢弃当前可展示画面）与 `document_id()`；切换时同步更新 RenderThread 目标代次/文档，旧 CPU 任务在队列/提交前/完成回调均不匹配，旧渐进 `SwapPending` 代次检查拒收。
  - GPU→CPU 新 `InstanceRenderer::release_cull_resources`/`clear_cull_only` 只释放 Raw、摘要、工作区与键绑定并清状态栏档位，保留力度摘要/自动化曲线；不等待 GPU，底层资源由 wgpu 在提交完成后保活；`begin_streaming_cull_upload` 与 LOD 重开也只清 cull 层（文档切换仍用完整 `clear_cull`）。
  - CPU→GPU 与 GPU→CPU 均复位 `UploadSyncState` 的 GPU 完成记录并保留模式标记；回 GPU 走当前文档/修订全量上传，不依赖 CPU 期间被清空的增量日志；切换时释放渐进后缓冲/状态并清理 Ghost 交接。
  - `AudioSettings::use_gpu_cull` 桌面默认改为 true；serde 缺字段默认 true，已有显式 true/false 原样保留；`load_from/save_to` 供隔离配置全链路测试。移动端独立 `crate::audio::AudioSettings` 无此字段，未修改。
- 验证：
  - `cargo test -p yinhe-egui --bin yinhe-egui cpu_gpu -- --test-threads=1`：3 passed（在途旧 CPU 任务隔离开关/编辑恢复、同尺寸同文档同指纹往返重新提交、手势中互切与取消恢复）
  - `cargo test -p yinhe-egui --bin yinhe-egui dual_path -- --test-threads=1`：5 passed（GPU→CPU 资源一次释放/保留非 cull 状态/4 轮往返零常驻增长、CPU 期间编辑/隐藏/切轨/选区/撤销/空工程后恢复、渐进在途切换 CPU 丢弃旧结果）
  - `app::render_host::tests::sync_pr_render_mode_cleans_once_and_keeps_document_state`：1 passed（稳定帧不重复清理、文档/修订/undo/脏状态不变）
  - `cargo test --release -p yinhe-editor-core --lib audio_settings`：39 passed（默认 GPU、缺字段/显式值、隔离配置保存重开）
  - `cargo clippy` 三 crate `-D warnings`、`cargo fmt` 通过
- 未测/风险：Windows 真机 GPU 兼容与驱动保留显存未验证；旧机器默认 GPU 的兼容风险见最终报告，用户仍可手选 CPU 且旧 false 配置保留。

## S4 共享场景、构建与验收

### 共享场景矩阵（离屏像素，Raw 关闭 LOD 为主，LOD 开启补充）

共享测试：`piano_view::progressive::tests::cpu_render_thread::shared_cpu_gpu_raw_scenarios_keep_pixels_and_convergence`，同一输入序列/断言跑 CPU/Raw、GPU/Raw、CPU/LOD、GPU/LOD 四组，全部通过。

| 场景 | CPU/Raw | GPU/Raw | CPU/LOD | GPU/LOD | 说明/边界 |
|---|---|---|---|---|---|
| 冷首显、静止 | 通过 | 通过 | 通过 | 通过 | 离屏合成像素；首显示时间分段未测 |
| 连续改尺寸和滚动 | 通过 | 通过 | 通过 | 通过 | 预览保持、旧纹理释放、追平最终视口；真实 AR 面板拖拽未测 |
| 播放中缩放及跳转 | 通过 | 通过 | 通过 | 通过 | 视图缩放/跳转序列；真实音频播放驱动未测 |
| 切页/空工程/全隐藏恢复 | 通过 | 通过 | 通过 | 通过 | 切文档、空模型、隐藏与恢复；GUI 关闭重开未测 |
| 重音、旁观者、预览提交/取消 | 通过 | 通过 | 通过 | 通过 | 既有 progressive/immediate_ghost 92 例 + Ghost 提交/撤销矩阵；同位置多重叠音像素由既有回归覆盖 |
| 小组选移动后立即撤销/重做再滚动 | 通过 | 通过 | 通过 | 通过 | 共享矩阵覆盖撤销后滚动与重做后继续滚动；真实群组手势像素见既有回归 |
| 双向快速互切（含上传或绘制途中） | 通过 | 通过 | 通过 | 通过 | CPU 在途任务/GPU 渐进在途/上传/资源释放测试；GPU shader 上传途中无独立暂停门 |
| 新旧配置及重启 | 通过 | 通过 | 不适用 | 不适用 | 隔离配置文件链：新建、缺字段、显式 true/false 保存重开 |

### 2027-01-01 命令证据

- `cargo test -p yinhe-egui --bin yinhe-egui cpu_render_thread_ -- --test-threads=1`：9 passed；另 `cpu_gpu` 3 passed（同一 CPU 回归文件共 12 例）。
- `cargo test --release -p yinhe-egui --bin yinhe-egui piano_view::progressive::tests -- --test-threads=1`：92 passed, 0 failed。
- `cargo test --release -p yinhe-egui --bin yinhe-egui sync_pr_render_mode_cleans_once -- --test-threads=1`：1 passed。
- `cargo test -p yinhe-wgpu --lib`：210 passed, 12 ignored（与 `cargo xtask guard` 的 wgpu 分组一致）。
- `cargo test -p yinhe-editor-core --lib audio_settings`：39 passed。
- `cargo clippy -p yinhe-wgpu --all-targets --features test-support -- -D warnings`、`cargo clippy -p yinhe-egui --all-targets -- -D warnings`、`cargo clippy -p yinhe-editor-core --all-targets -- -D warnings`：通过，无新增警告。
- `cargo xtask bench quick --no-history --rounds 3`：`ok=true, workload_ok=true`，16 用例 correctness/workload 全部通过，12 个 Undo/Redo 用例 `stats_rescan_notes=0`；无基线重跑对照（本轮改动不触及编辑/导出链路，按计划作为不变量检查）。
- `cargo xtask guard --plan --base 073d385fd`（干净 worktree `63c6b1f5b`）后执行 `cargo xtask guard --base 073d385fd`：总体状态通过；36 项中 35 项通过，条件项 `synth-sfz-samples` 缺本地 SFZ 样本标记未测（6 通过/0 失败/0 忽略）。报告：`/Users/jieneng/Documents/GitHub/yinhe/target/guard/run-1798816551-73142`。
- `cargo xtask quality --base 073d385fd`：完成；`ProgressiveState` 直接字段 25→25、`Document` 11→11、`App` 42→42、`InstanceRenderer` 31→31；新增 `DualPathState` 仅测试模块；多参数豁免行 348→349（测试/助手）。
- `cargo xtask app`：生成 `target/release/bundle/osx/Yinhe.app`（代码提交 `63c6b1f5b` 时 `Yinhe 0.1.0 Build 4512`）。

### 净变化与重复判定

- 生产代码（含内联测试以外，排除测试文件/内联测试与文档）：约 +460 / -135，净 +325；测试代码约 +1914 / -12，净 +1902。
- 删除/合并的重复判定：overlay 的 `cull_ready` 呈现分支；文档清屏的双重 `apply_presentation(Cleared)`；两条路径分别构造 `GhostHandoffFacts`；PR LOD 选择/状态栏公式四处重复；CPU 每帧重复 `invalidate_texture`/`release_back`；GPU 与 CPU 各自的旧预览接管判定。
- 新增/调整状态归属：`UploadSyncState.render_mode` 记录真实切换且随文档失效复位；`RenderContext.target_generation` 新增模式换代语义；`SharedState` 分开提交/内容追平/GPU 完成事实；`ProgressState` 不再自行清屏。各状态失效由 `sync_document`→`ensure_pr_render_mode`→`prepare`/`reset` 驱动，测试覆盖稳定帧、文档切换、模式切换与在途结果。
- 保留独立路径理由：CPU 低显存窗口构建 + 异步线程与 GPU 常驻增量上传 + 渐进绘制在数据供应/执行阶段语义不同；只共享呈现计划、失效、Ghost 事实与 LOD 规则，未合并调度器或双算。

### 状态分类与遗留

- 通过：离屏像素/状态回归（CPU/GPU Raw+LOD）、配置隔离全链路、guard（35 项；`synth-sfz-samples` 未测）、bench quick、quality、release app。
- 失败：无。
- 受阻：无。
- 未测（不声称通过）：Windows 真机前台（执行 WorkBuddy 复测单前不宣称 Windows 已修好）；真实 macOS 前台人工交互/录屏、真实音频播放驱动、桌面设置开关点击路径、关闭重开 GUI；Tracy 首显分段与 GPU 时间线（本机未采集）；1 亿音符端到端；GPU 驱动保留显存与物理释放差异（仅验证逻辑资源计数归零与既有 memory 统计）。
- 遗留风险：桌面默认 GPU 后，未验证的 Windows 老驱动若 GPU 裁剪异常，用户需手选 CPU（旧配置 false 保留，无自动探测切换）；`Renderer::clear_cull` 在文档切换/流式上传中仍保留原有等待 GPU 行为，仅模式切换使用不等待的 cull-only 释放。

### Windows WorkBuddy 复测单（缺 Windows 设备，未执行）

1. 记录基线/候选 SHA：基线 `073d385fd`，候选 `63c6b1f5b`；记录 Windows 版本、GPU、驱动版本、实际 wgpu 后端（DX12/Vulkan）、窗口分辨率与缩放（100%/150%）、是否前台、同一 MIDI 文件与音符数。
2. 前台录屏 + Tracy 输出目录（含 `YIN_PERF=1`/Tracy 采集日志），每步保留前后帧时间 P50/P95/P99、最长停滞。
3. 隔离配置显式选 CPU，关闭 LOD，重启打开样本后不碰输入：记录首次可见、首次正确底图、可编辑、可播放与后台完成，检查无输入唤醒。
4. 连续开关 AR 面板并立即滚动、改变窗口尺寸、停下观察：确认预览有效、旧纹理退出、滚动位置持续推进；空间允许最后再按空格作为诊断，不用空格作为恢复手段。
5. 再测播放中缩放/跳转、编辑、撤销/重做与立即滚动，随后 CPU→GPU→CPU 快速往返（同尺寸/同文档），确认无串帧、旧画面残留、丢编辑、置脏或多余 undo。
6. 显式选 GPU 重复上述 3–5；最后用隔离新配置验证默认模式为 GPU，并验证保存重启后显式 true/false 与原值一致。记录缺字段旧配置读取结果；不修改真实用户配置。
