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
