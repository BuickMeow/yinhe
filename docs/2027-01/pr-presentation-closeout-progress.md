# PR 呈现收尾执行记录（C0–C5）

## 开工状态

- 实际开工 HEAD：`5aea0aac6db76e183c255dcc1405df8d533321aa`（`docs(PR): 明确纹理交接与共同呈现决策的收尾验收`），分支 `master`。
- 审查基点：`4339c5333`（`docs(PR): 补记 P5 最终 guard 快照`）。开工 HEAD 相对审查基点仅新增收尾文档 `docs/2027-01/pr-presentation-closeout.md` 与 `opencode-pr-presentation-closeout-goal.md`，无生产代码差异。
- 保护不动：`M TODOS.md`，未跟踪 `docs/2026-12/spec-mirinae-vision.md`、`docs/2026-12/spec-mirinae-vision-2.md`、`.miora` 文件；其他会话/用户配置不动。
- 平台：macOS 27.3（Darwin 27.3.0），Apple M5 arm64，32 GiB；wgpu Metal 后端（headless 设备使用 `INDIRECT_FIRST_INSTANCE` 与时间戳查询）。
- 独立输出目录：`target/pr-presentation-closeout/`（本单所有基线、反例、性能、Tracy、guard 与日志）；旧 `target/pr-presentation/` 报告不作为本单通过证据。

## C0 基线、证据与反例

### 环境与修前基线

- 修前工作树：仅受保护文件有差异；生产源码与开工 HEAD 一致。
- 修前 release 回归：`cargo test --release -p yinhe-egui --no-run`（`target/pr-presentation-closeout/release-build.json`/`.err`），随后 `cargo test --release -p yinhe-egui --bin yinhe-egui piano_view::progressive::tests -- --test-threads=1`：`105 passed; 0 failed`（`baseline-release-tests.log`）。
- 性能基线：在开工 HEAD `5aea0aac6` 编译的独立 release 测试二进制保存为 `target/pr-presentation-closeout/base-bench-bin`，不被后续构建覆盖。
- 样本/设备：Broken World 44,444,444 音符、193 轨，关闭 LOD 的 Raw，1280×720 PR 视口（AR 360 高）；合成像素回归使用 320×200、`ppu=2`、不同轨颜色与可选真实 16-tick 摘要档。性能/归因均为 headless Metal，非真实前台窗口。
- 无真实 macOS 前台可交互会话、无 Windows 设备；前台录屏/输入采样/前台 Tracy 与 Windows 真机按未测/受阻记录，不伪造。

### 工作方法

- 每个问题先运行确定性反例（测试钩子/屏障控制顺序，不以 sleep 碰运气，超时释放暂停点），保存失败日志，再改生产代码并保存转绿日志。
- 单项测试均低于 120 秒；只运行本单涉及 crate 及其等价验证，不改基线、不跑全 workspace。

## C1 封存 CPU 暂存纹理与提交事实

- 提交：`edc43a495`（`fix(PR): 封存 CPU 暂存纹理提交事实与写权交接`）。
- 复现序列：同文档同代次同后缓冲，暂停工作线程预排 A/B 两帧（不同投影/隐藏集合/数据版本）。用测试钩子分别在「B 先提交后 UI 观察」与「UI 先封存后旧任务放行」两种顺序推进；另验证被拒任务已上传/写入的层键与有效载荷恢复。
- 修改前失败断言（`red-c1.log`，4 项全失败）：
  - `cpu_handoff_b_submitted_before_seal_uses_actual_scene_and_pixels`：封存拿到的提交序号/场景与真实已提交 B 不一致（`left: 4, right: 3`）。
  - `cpu_handoff_b_mismatched_version_keeps_legal_front_and_converges`：不满足当前请求的 B 被接管上屏（`left: 600, right: 0`）。
  - `cpu_handoff_ui_seals_before_old_writer_cannot_overwrite_selected_texture`：封存后旧任务仍覆盖 A 所选目标，目标像素不是 A 红色。
  - `cpu_handoff_rejected_upload_does_not_erase_recoverable_layer`：被拒 B 改写层后被当成有效载荷，再请求 A 发生空层覆盖。
- 生产改动：
  - `RenderThreadHandle::seal_and_handover` 与最终提交共用 `target_lock`，在单一临界区核验目标 token/epoch/generation/doc 与最新提交事实，按调用方资格判定决定是否封存；成功后一次完成撤销旧写权、交接下一可写目标与清空旧提交事实，失败不改变状态、不丢失合法预览与任务。
  - `RenderContext::swap_staging_target` 校验后缓冲 token 后才交换并返回下一目标。`SubmittedFrameMeta` 记录 `target_token`/`lod_block`，`CpuDisplayedFrame` 绑定实际采样目标的 token/epoch/层型；删除 `submitted_meta` 旁路读取与提交后假装可写的窗口。
  - `NoteLayerData.payload_attached` 显式区分完整载荷与省略载荷；工作线程上传前把共享层键标为未知并记录实际写入层键；省略载荷但自身层键不匹配时丢弃任务、清除去重键并唤醒 UI 重发，防止空载荷覆盖有效层。
- 修改后验证：上述 4 项转绿（`green-c1.log`：4 passed）；`piano_view::progressive::tests` 109 passed（`progressive-c1.log`）；`cargo clippy -p yinhe-wgpu --all-targets --features test-support -- -D warnings` 与 `cargo clippy -p yinhe-egui --all-targets -- -D warnings` 通过（`clippy-*-c1.log`）；`cargo fmt --all`。
- 残余风险：仅离屏/状态验证；真实前台的 egui 提交顺序与 GPU 呈现时序未测。

## C2 共同呈现规则驱动真实生产动作

- 提交：`212eefd91`（`fix(PR): 让共同呈现规则驱动真实调度与 Ghost 交接`）。
- 问题与反例：
  - CPU 在覆盖分类前按内容指纹发任务，候选/就绪与覆盖各自判断；样式变化未进入覆盖事实，GPU 忙时可能不请求下一帧。`red-c2-style.log`：`gpu_style_change_while_busy_requests_next_frame_and_converges` 修前失败（不再请求下一帧、画面不更新）。
  - CPU 同步隐藏补画跨 note_cache 窗口时清空旧纹理同 key 旁观音符，并把旧图标成已应用新隐藏集合；`red-c2-patch.log`：`cpu_hidden_patch_rejects_stale_cross_window_scene_and_converges` 修前把旧隐藏哈希写得原样（`11400714819323198485 == 11400714819323198485`）。
  - 无合法底图或投影不兼容时当前手势 Ghost 被直接抑制；`red-c2-ghost-nobase.log`：`ghost_preview_stays_interactive_without_legal_base_and_clears_after_converge` 修前无 Ghost 叠加层。
- 生产改动（在现有 `gpu_view/presentation.rs`、`piano_view/gpu.rs`、`progressive/*`、`ghost_handoff.rs` 内就地收口，未新增总控对象）：
  - `CoverageInput` 改为真实事实 `complete`/`target_matches`/`style_matches`/`valid_overlap`/`fully_covered`，删除循环定义的 `has_pending_fill`；`CoverageState::{displayable, needs_work}` 与 `CaughtUp` 分开「本帧可显示」「仍欠内容」，CaughtUp 要求数据/样式/隐藏/目标/质量/场景与完整覆盖全部成立。CPU 先封存/接管/补画，再判覆盖并只在需要工作且请求未被跟踪时发任务；GPU pump/呈现共用同一结论。
  - 删除 `adopt_presentation` 固定布尔入口，改为 `AdoptionFacts + decide_adoption`：按真实请求、当前显示、候选与 retired 预览身份/可用性确定 Ready/Pending/Cleared。GPU 同步整帧、首批直写、等待交换均先判目标合法性，再按实际绘制/交换结果发布；等待交换失败保留任务。CPU 封存写权前核验，失效不复活。
  - `pr_style_facts` 统一生成样式签名并进入发布事实。CPU 同步行补画要求目标代次/层型匹配、note_cache 分键桶仍新鲜且覆盖旧显示场景；不满足时保留合法旧预览，不发布错误隐藏事实。
  - Ghost 依据本次实际可见底图、隐藏源与手势只判定一次后构建一次叠加层；`SourcePresence::Incomplete` 独立，无合法底图仍显示当前手势 Ghost，源补位/保留仅在合法完整底图成立时使用。
- 修改后验证：新增跨窗口补画、隐藏 A→B→取消、无底图/不兼容投影 Ghost、GPU 忙时样式变化请求下一帧并收敛、样式变化拖动保留 Ghost、CPU 在途任务去重与完成后唤醒；共享规则反例覆盖旧代次/跨文档/合法空/仅视口/仅样式/隐藏集合变化/部分覆盖/无重叠/首批不完整/任务倒序。`piano_view::progressive::tests` 115 passed（`c2-final-tests.log`）；clippy/fmt 通过（`clippy-*-c2.log`）。
- 残余风险：GPU cull 摘要选中轨绘制顺序旧问题不在 C2 范围，记录于 C3；前台交互手感未测。

## C3 统一 LOD 摘要组装与置顶轨顺序

- 提交：`ac78d104c`（`fix(PR): 统一摘要分键拼装与恢复补画的选中轨置顶`）。
- 复现序列：实际 16-tick 摘要档、两轨同 key 同 tick 重叠异色 + 旁观键，切换/多选置顶轨但不改音符；比较正常整窗、任务丢弃恢复、CPU→GPU→CPU 互切恢复、隐藏后补行及 Raw 对照的实例次序与顶层像素。
- 修改前失败：
  - `red-c3-unit.log`：`summary_assembly_uses_same_key_order_for_flat_recovery_keys_and_patch` 正常整窗顺序已使用置顶排序，但恢复/局部键拼装仍是原始桶顺序（实例 `(0,2)` 错在顶层）。
  - `red-c3-pixels.log`：`lod_summary_selected_track_order_survives_recovery_switch_and_hidden_patch` 单选/多选置顶后顶层像素等待超时。
- 生产改动：
  - 抽取 `append_key_bucket` 统一分键拼装：Raw 保持桶原顺序，摘要按当前置顶轨集合在输出片段上调用 `sort_key_z_order_selected`；不永久保存有序副本、不重扫模型。
  - `NoteLayerCache` 正常 flat、`cached_instances`、`instances_for_keys`、`patch_instances_for_scene` 全部复用同一分键逻辑；恢复与补画显式接收当前置顶轨集合，调用方复用已有 `z_selected` 事实。
  - `plan_style_dirty` 仅置顶轨变化时不再重建桶（`dirty_keys` 为空），只更新受影响样式事实。
- 修改后验证：`cargo test -p yinhe-wgpu --lib -- --test-threads=1`：212 passed / 12 ignored（`wgpu-lib-c3.log`）；`piano_view::progressive::tests` 116 passed（`c3-final-tests.log`）；clippy/fmt 通过（`clippy-*-c3.log`）。新测试覆盖正常/恢复/局部/多选/Raw/仅置顶变化零重建/真实摘要档 `Some(16)` 像素与旁观键。
- 残余风险：GPU cull 摘要选中轨绘制顺序若有独立问题需另单处理，本单不扩展；真实摘要档性能以 C5 基准为准。

## C4 动画新区域、恢复接管与重复工作优化

- 提交：`d328fca6f`（`fix(PR): 补全动画新区域收敛并推迟重复载荷与 Ghost 计算`）。
- 动画与布局证据：
  - 新测试 `ar_animation_production_layout_exposes_new_region_and_converges` 通过 `app::layout::test_island_transition_frame`（复用生产 `island_rects/island_content_rects/union_positive_rects/cubic_out`）与 `piano_view::compute_layout` 生产容量公式，覆盖 CPU/GPU × Raw/真摘要 × 慢/正常生产者 × 收起/反向/中途反转，共 24 组。逐帧断言旧音符跟手误差、初始视口外蓝音符首次正确出现、最终场景/数据匹配、缺口清零、容量变化与代次对齐、静止后无重复提交/无纹理更新/无 retired；正常生产者每组蓝音符在布局内保持正确出现，慢生产者不强制追赶中间帧，放行后收敛。日志 `c4-ar-animation.log`：最长旧图误差 4.61 px；collapse/reverse `capacity_changes=1`、mid reversal `3`、代次增量等于容量变化；正常生产者所有组 `blue_ever_seen=true`，慢 CPU 的收起与中途反转在暂停期保持未见、放行后收敛；LOD 实际档位 `Some(16)`。
  - 发现并修复容量抖动：`piano_view.rs` 容量改按未截断逻辑内容尺寸 `layout.content_rect + extra` 计算，避免动画分数高度取整造成 ±1px 目标重建；代次变化只随真实容量变化。
- 重复工作测量与反例：
  - CPU 同键任务在途时，渲染线程每帧在 `send_job` 去重前调用 `cached_instances` 整窗复制后再丢弃；`red-c4-payload.log`：`cpu_payload_recovery_is_deferred_until_send_and_copies_once` 在冷却帧提前复制 `(1,1) vs (0,0)`。修复为恢复载荷延迟到覆盖结论要求发送且请求未被跟踪时才物化；换代后的唯一有效载荷仍保留并恢复。转绿 `c4-payload.log`：`V=24`，冷却/在途 0 复制，真实恢复仅 1 次 24 实例复制（`c4-payload.log` 早期小样本还记录 `copy_calls=1/instance=1` 的计数验证）。
  - 大选区 Ghost 拖动即使底图已隐藏源也每帧 clone `Vec` 并建源集合表，提交交接帧对同一批目标重复查询模型；`red-c4-ghost-map.log`：`ghost_large_selection_avoids_unused_maps_and_reuses_model_query` 拖动 `map_builds=1 vs 0`。修复为 `GhostHandoff::update` 转移 owned `Vec` 所有权、仅在 `base_shows_sources && hidden_sources.is_some()` 时建表比较、每帧至多一次模型存在性查询并复用于补画跳过与 Ghost 交接。转绿 `c4-ghost.log`：`K=128`，拖动/移动/提交 `map_builds=0`，提交帧 `model_query_delta=1`、总查询 2。
  - 选择受影响 key 位图按选区签名变化惰性生成，CPU 路径与未变风格帧不再遍历大型排除表。
- 修改后验证：`piano_view::progressive::tests` 119 passed（`c4-final-tests.log`）；`cargo test -p yinhe-wgpu --lib` 继承 C3 的 212 passed/12 ignored；clippy/fmt 通过（`clippy-*-c4.log`）。
- 残余风险：重复工作收益为确定性计数证据，整体性能见 C5 的 release 交替复测；未引入新缓存或阈值。

## C5 验收、性能与归因

### 验收覆盖（Raw 关 LOD 为主 + 真摘要补充）

- 最终专项（`0831816ab` 起，`e6834c7f2` 仅调整测试布局夹具；保护文件未计入）：
  - `cargo test -p yinhe-egui --bin yinhe-egui piano_view::progressive::tests -- --test-threads=1`：120 passed / 0 failed（debug，`c5-final-tests.log`）。
  - `cargo test --release -p yinhe-egui --bin yinhe-egui piano_view::progressive::tests -- --test-threads=1`：120 passed / 0 failed（release，`c5-release-tests.log`）。
  - `cargo test -p yinhe-wgpu --lib -- --test-threads=1`：212 passed / 12 ignored（`c5-wgpu-lib.log`；ignored 为真实设备/大样本条件项）。
  - `cargo fmt --all -- --check`、`cargo clippy -p yinhe-wgpu --all-targets --features test-support -- -D warnings`、`cargo clippy -p yinhe-egui --all-targets -- -D warnings`：通过（`clippy-*-final.log`）。

| C5 覆盖项 | 实际测试与断言（离屏像素/状态） | 结果 |
|---|---|---|
| 首显无输入、静止 | `shared_cpu_gpu_raw_scenarios_keep_pixels_and_convergence`（CPU/GPU×Raw/LOD 四组）冷首显直接出正确红音符，静止无重复提交/无换代 | 通过 |
| 连续 resize 与滚动 | 同上尺寸序列/滚动期间持续合法预览、停稳后旧纹理退出并追平；`ar_animation_production_layout_exposes_new_region_and_converges` 生产布局 AR 动画伴随容量/视图变化，新露出蓝音符收敛且静止零提交 | 通过 |
| 切页、合法空与恢复 | 同一切页序列断言新文档音符出现且旧位置清空；空工程清空无红像素再恢复；全隐藏/取消隐藏；`cpu_render_thread_document_switch_hides_old_until_new_frame`、`cpu_render_thread_same_size_document_switch_rejects_pending_old_doc_job`、`dual_path::cpu_without_render_thread_draws_sync_and_clears_legal_empty`、`dual_path::gpu_not_ready_falls_back_without_switching_mode_then_clears_empty` | 通过 |
| CPU/GPU 双向互切 | `cpu_gpu_mode_switch_isolates_inflight_jobs_and_recovers_edits`、`cpu_gpu_cpu_roundtrip_recovers_taken_window_payload_after_switch`、`cpu_gpu_cpu_same_state_switch_resubmits_same_fingerprint`、`lod_summary_selected_track_order_survives_recovery_switch_and_hidden_patch`（实际 16-tick 摘要档、CPU→GPU→CPU 恢复顺序与像素） | 通过 |
| 真实选框按下/拖动/松手/取消 | `cpu_gpu_real_marquee_gesture_press_move_zoom_release_and_cancel`（两路径真实手势）、`cpu_render_thread_cancel_restores_source_preview_without_gap`、`cpu_gpu_shared_ghost_cancel_restores_single_source`、`cpu_hidden_set_switch_and_cancel_patch_affected_rows_only`、LOD `lod_summary_ghost_hold_move_cancel_keeps_single_pixels` | 通过 |
| 重音与跨轨旁观对象 | `shared_accent_cross_track_and_move_undo_redo_scroll_matches_control`（同 key 同起止红/绿重音顶层为 track1 绿，跨轨旁观 key62 保持绿色且模型身份不变）；C3 摘要多选置顶与旁观键保留 | 通过 |
| 小组移动后立即 Undo/Redo + 连续滚动 vs 同状态对照 | 上述 C5 测试：真实选框移动三枚 track0 小组音符，提交后不等待收敛立即撤销/重做并连续滚六步；模型数据精确等于目标，Ghost 清空，最终画面与直接处于目标状态并重放同滚动的对照逐像素一致；CPU/GPU 均执行 | 通过 |
| 真摘要档补充 | `lod_summary_ar_animation_tracks_frames_without_per_frame_realloc`、`lod_summary_ghost_hold_move_cancel_keeps_single_pixels`、`lod_summary_selected_track_order_survives_recovery_switch_and_hidden_patch`、`ar_animation_production_layout_exposes_new_region_and_converges`，均断言 `renderer.lod_block() == Some(16)` 与真实摘要像素 | 通过 |

边界：以上均为离屏/headless 像素与状态证据，不等同真实前台窗口/输入手感或 Windows 驱动验证。

### 无 Tracy release 同条件交替复测（headless Metal，非前台）

- 基线：`5aea0aac6` 的独立二进制 `target/pr-presentation-closeout/base-bench-bin`；候选：代码 `0831816ab` 编译的 `candidate-bench-bin`（无 Tracy，release）。同机 macOS 27.3 / Apple M5 / 32 GiB / Metal，Broken World 44,444,444 音符、193 轨、关闭 LOD 的 Raw、可见 689,865、1280×720 PR / 360 AR。
- 方法：场景 30 帧×5 场景、Raw Undo/Scroll 全序列、single_track_ab 全序列，奇偶轮交替 base/cand（1/3/5 base→cand，2/4 cand→base），各 5 轮；日志 `target/pr-presentation-closeout/perf/{scenarios,raw,single}/`，汇总 `target/pr-presentation-closeout/perf/summary.txt`。
- 条件说明：采集期间机器有其他桌面负载，`uptime` 起始 load average 34.79（后续约 12–17），绝对耗时存在轮间噪声；因此同时报告中位/最差与工作量计数，未把小幅差异归因于本单。

场景（5 轮中位 [min~max]）：

| 场景 | 版本 | gap P50/P95/P99 ms | >16.67ms | work_avg ms | gpu_total_avg ms | tex/s | full/starts/partial | preview_age_max ms |
|---|---|---|---:|---:|---:|---:|---|---:|
| pr_playback | base | 16.67/16.67/33.33 | 3.3% | 10.79 | 7.92 | 60.4 | 0/0/0 | 0 |
| pr_playback | cand | 16.67/16.67/16.67 | 0% | 11.92 | 7.02 | 60.6 | 0/0/0 | 0 |
| pr_pan_forced_16 | base | 16.67/16.67/16.67 | 0% | 6.03 | 6.11 | 48.7 | 0/0/23 | 417.16 |
| pr_pan_forced_16 | cand | 16.67/16.67/16.67 | 0% | 2.87 | 1.63 | 49.4 | 0/0/23 | 416.83 |
| pr_zoom_then_pan_forced | base | 16.67/16.67/16.67 | 0% | 3.47 | 1.27 | 53.7 | 0/0/26 | 469.41 |
| pr_zoom_then_pan_forced | cand | 16.67/16.67/16.67 | 0% | 4.68 | 2.11 | 53.7 | 0/0/26 | 467.82 |
| ar_pr_paused_manual_scroll | base | 16.67/16.67/33.33 | 3.3% | 9.81 | 3.07 | 122.7 | 30/0/0 | 0 |
| ar_pr_paused_manual_scroll | cand | 16.67/33.33/33.33 | 3.3% | 6.82 | 1.57 | 122.6 | 30/0/0 | 0 |
| ar_playback | base | 16.67/16.67/16.67 | 0% | 6.06 | 2.14 | 61.6 | 30/0/0 | 0 |
| ar_playback | cand | 16.67/16.67/16.67 | 0% | 7.64 | 2.50 | 60.9 | 30/0/0 | 0 |

- 工作量一致：PR 平移/缩放均为 partial 23/26、full_redraws=0、starts=0；AR/合成场景 full=30/场景；`tex_updates` 在轮间波动内。`pr_playback`/`ar_pr_paused_manual_scroll` 的 >16.67ms 比例两版本都落 0–6.7%/0–10% 范围，中位相同。
- bench 未单独输出帧间隔 max；最长帧以 Tracy headless `PR::Frame` max 7.87ms（scenarios trace，带 Tracy 开销）与 preview_age_max 列表示意，真实前台最长帧未测。

Raw Undo/Scroll（中位 [min~max] ms）：

| 阶段 | base | cand |
|---|---:|---:|
| edit (×8) | 19.74 [19.52~19.86] | 19.92 [19.47~19.97] |
| undo (×8) | 18.10 [17.93~19.00] | 18.15 [17.76~19.49] |
| redo (×8) | 18.34 [17.99~19.11] | 18.18 [18.02~18.97] |
| undo_scroll (×24) | 17.29 [16.66~17.90] | 17.47 [16.81~17.83] |
| page_jump (×1) | 17.22 [16.09~18.74] | 17.03 [16.16~17.55] |
| page_settle (×8) | 18.74 [18.41~19.26] | 18.43 [18.19~19.06] |
| playback_follow (×24) | 17.01 [16.56~17.75] | 16.86 [16.62~17.48] |

- 工作量：cand 5 轮全部 `full_redraws=0, tex_updates=53, partial 0→3, rects=3, chunks=3084, skipped=2`；base 5 轮出现 `full_redraws=1/2/0/0/0`（跳过 1–3），其余 tex/partial/rects/chunks 一致。cand 无整帧重绘，Undo/Redo 后局部刷新 3 次/3 rects 保持。

single_track_ab（5 轮中位 [min~max] ms）：

| 指标 | base | cand |
|---|---:|---:|
| load single total | 30.590 [25.390~36.830] | 32.050 [27.120~35.970] |
| first frame | 1.420 [1.370~1.430] | 1.390 [1.340~1.450] |
| later settle（首帧已精确） | 0.010 [0.010~0.020] | 0.010 [0.010~0.010] |
| load full total | 146.990 [127.390~175.830] | 144.690 [126.020~151.900] |
| edit | 1.15 [0.88~3.00] | 0.90 [0.80~16.42] |
| undo | 1.19 [0.82~15.04] | 0.84 [0.73~10.65] |
| redo | 0.87 [0.79~10.40] | 0.81 [0.68~2.97] |
| hide | 0.61 [0.47~2.38] | 0.60 [0.50~3.73] |
| unhide | 0.53 [0.51~0.66] | 0.59 [0.46~7.70] |
| full edit total / first exact | 16.64 [1.35~18.75] / 同左 | 15.22 [9.84~16.98] / 同左 |
| hide_from_full | 13.53 [2.94~14.84] | 10.80 [3.61~13.44] |

- 两版本均 `first_exact_ok=true, exact_ok=true, frames=1, full_redraws=0`；`load_bytes=6,608,016`、`load_full bytes=533,333,328`、编辑增量 bytes=12/copy=0 一致；GPU 资源 533.7 MB 相同，RSS 差异在轮间噪声内。首次正确反馈：单轨首帧即精确（cand first_frame 中位 1.39ms，整个 load 中位 32.05ms）；最终追平：exact_frames=1/later_settle 0.01ms，Raw undo_scroll 每阶段按 16ms 节拍收敛，无重扫；C4 动画测试正常生产者蓝区域在布局内帧内出现、慢生产者放行后收敛且静止零提交。

### Tracy 归因（headless production，非前台 UI）

- 工具：`tracy-capture` / `tracy-csvexport`；候选 `0831816ab`，`--features tracy` release，日志 `target/pr-presentation-closeout/tracy/{scenarios,raw}/`（`capture.tracy`、`summary.csv`、`events.csv`、`frames.csv`、`bench.log`）。
- 场景 trace：10.76s，3,292 zones，120 帧×5 场景；关键 zone（events 汇总，µs）：

| zone | n | total ms | p50 | p95 | p99 | max |
|---|---:|---:|---:|---:|---:|---:|
| PR::Frame | 505 | 569.39 | 1186 | 1702 | 2358 | 7873 |
| PR::DrawRects | 381 | 418.75 | 1073 | 1578 | 2152 | 7640 |
| PR::DrawDetail | 80 | 75.25 | 847 | 1442 | 4461 | 5486 |
| PR::VisibleWork | 435 | 55.71 | 142 | 177 | 206 | 225 |
| PR::PlanHorizontal | 422 | 40.57 | 135 | 169 | 202 | 245 |
| GPU::Submit | 469 | 44.51 | 90.5 | 142.1 | 173.6 | 597.2 |
| PR::DevicePoll | 505 | 3.25 | 6.1 | 13.1 | 19.2 | 29.4 |
| AR::Scheduler | 246 | 137.32 | 521 | 954 | 1058 | 1197 |
| AR::Draw | 246 | 133.34 | 505 | 935 | 1034 | 1171 |

- 编辑/撤销 trace：1.71s，510 zones，85 个 PR 帧（`raw`）；`PR::Upload` 85 次 total 1.37ms p50 3.2µs p95 5.6µs p99 415µs max 470µs；`PR::PartialRefresh` 5 次 total 2.20ms p50 205.5µs p99 604µs max 1.39ms；`PR::Frame` 85 次 total 90.39ms p50 1355µs p95 2457µs p99 2756µs max 4490µs；`PR::DrawRects` 49 次 p50 1374µs p99 2436µs；`GPU::Submit` 64 次 p50 93.3µs p99 194.7µs；`Edit::PushUndo` 9.5µs、`Edit::Undo` 2 次 max 579µs、`Edit::Redo` 550µs。
- 归因结论：headless 生产链路耗时主要在 PR 调度/绘制（DrawRects/DrawDetail/PlanHorizontal）与 AR 调度绘制，上传与锁内提交（GPU::Submit 仅 ~0.1ms）不是主要耗时；Tracy 开启的采样不能替代无 Tracy release 结论。锁等待/事件循环/egui 输入与上屏（`UI::Input`/`UI::Prepare`/`UI::Overlay`/`Pump::WaitLock`/前台 present）需要真实前台会话，本次未覆盖，未伪造。未新增逐事件 Tracy 埋点。

### bench quick 与最终检查

- `cargo xtask bench quick --no-history --rounds 3`：`ok=true, workload_ok=true`；16 用例全部 correctness/workload_ok 通过，所有 Undo/Redo 用例 `stats_rescan_notes=0`（`target/pr-presentation-closeout/bench-quick.log`）；未覆盖基线、未改基线。
- 最终干净提交快照：先以 `e6834c7f2` 在独立 detached worktree（`/private/var/folders/gs/_prs479j56bdvpc9ggv9c9880000gn/T/opencode/yinhe-closeout-guard`）运行，保护性 `TODOS.md` 与外部未跟踪文件不在快照内，不拿主工作树冒充提交。
- 修前首次 guard 失败（保留证据 `guard-first-failure-architecture.log`）：`architecture` 检查失败 1 项，`piano_view/progressive/tests/cpu_render_thread.rs → crate::app`（共享渐进测试直接引用业务布局）。以 `e6834c7f2` 在视图层增加 `#[cfg(test)]` 布局夹具转发（仍调用 `app::layout` 生产布局计算），渐进测试改引视图夹具；不改变生产路径。
- `cargo xtask guard --plan --base 5aea0aac6`（`guard-plan-final.log`）核对端点 `5aea0aac6… → e6834c7f2…`、19 个变更文件与 30 项选测检查后执行 `cargo xtask guard --base 5aea0aac6`：总体状态通过，30 项全部通过（无失败/无零命中；条件项正常执行；日志 `guard-base-final.log`、复制报告 `guard-report-final.md/json`；原报告 `/private/var/folders/gs/_prs479j56bdvpc9ggv9c9880000gn/T/opencode/yinhe-closeout-guard/target/guard/run-1798857795-45017`；构建 8492ms，检查 31291ms）。重点有效用例：`egui-progressive` 156 通过、`egui-render-context` 9 通过、`egui-gpu-view` 2 通过、`wgpu-pr` 59 通过/4 既有忽略、`document-edit` 23 通过、`architecture` 3 通过、`bench-quick` 16 通过；其他既有忽略数保持（egui-actions 1、egui-automation 4、wgpu-am 4、wgpu-common 2、wgpu-pianoroll 2、wgpu-pr 4），未新增忽略/跳过。
- `cargo xtask quality --base 5aea0aac6`（`quality.log`）：完成；核心对象字段 `App 42→42`、`Document 11→11`、`InstanceRenderer 32→32`、`ProgressiveState 25→25` 均不变；新增规则实现 `CoverageState 0→1`；多参数豁免行 351→353；`piano_view.rs 955→1006`、`gpu.rs 1094→1130`、`note_cache.rs 1613→1860`、`render_thread.rs 686→1013`、`cpu_render_thread.rs 3195→5249`、`progressive/tests.rs 2625→2636`；源码行数 459527→462508（+2981），非空文件 1061→1061。
- `cargo xtask app`（`app.log`）：成功生成 `target/release/bundle/osx/Yinhe.app`，版本 `Yinhe 0.1.0 Build 4528 (e6834c7f2)`（未签名/未打 dmg，不发布；日志显示 release 构建与 bundle）。

## 交付汇总

### 每项旧失败、新证据与生产动作

| 项 | 旧失败（证据） | 新证据 | 生产动作 | 删除/保留 |
|---|---|---|---|---|
| C1 提交/写权交接 | 4 项红测（`red-c1.log`）：B 提交后元数据/场景不符、旧写覆盖已选纹理、被拒层键空覆盖 | `green-c1.log`、`progressive-c1.log` | 单临界区封存+核验最新提交+交接写权；token/epoch/层绑定实际采样；显式载荷附着与真实层键恢复 | 删除 `submitted_meta` 旁路读取与交换后可写窗口；保留 CPU 双缓冲/生产者安全检查 |
| C2 共同规则接生产 | 样式忙不请求下一帧（`red-c2-style.log`）、跨窗口补画误标隐藏/清旁观（`red-c2-patch.log`）、无底图 Ghost 被抑制（`red-c2-ghost-nobase.log`） | `c2-final-tests.log` 115 passed、共享规则/真实适配器/像素回归 | 事实输入 `CoverageInput`/`AdoptionFacts`/`SourcePresence` 驱动 CPU/GPU 调度、接管、补画和 Ghost 一次判定 | 删除 `has_pending_fill` 循环定义、固定布尔 `adopt_presentation`、CPU 仅模式 Ghost 抑制；保留 CPU/GPU 各自绘制调度 |
| C3 摘要组装 | `red-c3-unit.log` 恢复/补画顺序回退；`red-c3-pixels.log` 单选置顶像素超时 | `wgpu-lib-c3.log` 212/12 ignored、`c3-final-tests.log` 116 passed | `append_key_bucket` 统一正常/恢复/局部补画；按当前置顶轨排序；Raw 保持原顺序；置顶变化不重建桶 | 删除三套分散拼桶路径；不永久复制有序窗口、不重扫全曲 |
| C4 动画与重复工作 | `red-c4-payload.log` 在途每帧整窗复制 (1,1)；`red-c4-ghost-map.log` 隐藏源仍建表 1；动画容量抖动 | `c4-ar-animation.log` 24 组、`c4-final-tests.log` 119 passed、`c4-payload.log` V=24 复制1次、`c4-ghost.log` K=128 建表0/模型查询+1 | 容量按未截断布局尺寸；载荷延迟到真实发送；Ghost Vec 转移所有权/按需建表；模型存在性同帧复用；选区 key 位图惰性生成 | 删除同键在途重复复制、Ghost 每帧 clone/无效建表、重复模型查询；不新增缓存/阈值；保留慢生产者暂停门与真实换代恢复 |
| C5 验收 | 缺少同几何重音+跨轨旁观+真实选框+立即 Undo/Redo+连续滚动同状态逐像素对照 | `c5-accent-undo.log`、`c5-final-tests.log` 120 passed、`c5-release-tests.log` 120 passed、相关矩阵表、性能/Tracy/bench quick | 验收测试补齐；无新生产逻辑改变 | 保留双后端及 Raw/摘要差异，不扩大范围 |

### 净变化（5aea0aac6..e6834c7f2，git numstat）

- 独立测试文件：`+2166/-28`（净 +2138），含 `cpu_render_thread.rs`、`partial_refresh.rs`、`progressive/tests.rs`、`app/layout.rs` 测试专用生产布局辅助。
- 生产文件（按路径分组）：`+1349/-506`；其中生产文件内的内联测试/测试钩子约 +417/-10（`render_thread` 测试信号/暂停钩子、`note_cache` 计数与单测、`ghost_handoff` 计数、`gpu/progressive/piano_view` cfg(test) 夹具），生产逻辑约 `+932/-496`（净 +436）。
- 测试合计（含内联）约 `+2583/-38`（净 +2545）；文档 `docs/2027-01/pr-presentation-closeout-progress.md` 为记录本身（约 +240 行，不进入生产代码）。全部测试与文档未通过压行/删注释/弱化测试换净减。
- 新增持久状态与归属：`SubmittedFrameMeta.target_token/lod_block` 与 `CpuDisplayedFrame.target_token/epoch/lod_block` 由渲染线程实际提交/UI 封存发布者唯一维护；`RenderThreadHandle` 持有实际已上传层键与写权/提交互斥；`NoteLayerData.payload_attached` 描述本次载荷是否完整；`GhostHandoffFacts.retained_in_model` 为同帧复用事实（不跨帧缓存）。失效：文档/目标代次/容量变化重建并使旧写权/提交失效，模式切换清 CPU 显示事实，任务拒收保留有效载荷，`GhostHandoff` 随 doc_id/模型/隐藏变化清理。测试计数（`Cell`/字段、`cached_copy_calls`、`profile_stats`）仅 `cfg(test)`/`test-support`，不进入生产构建。
- 保留差异理由：CPU 仍走窗口实例异步线程+双缓冲，GPU 仍全曲驻留+渐进/环形调度；差异来自数据供给/显存/执行阶段，不统一算法也不新增并行状态机/线程/缓存/阈值。

## 状态分类

- 通过：C0–C4 反例红转绿与回归、C5 覆盖矩阵/重做对照、离屏像素/状态（CPU/GPU、Raw/真摘要）、headless release 5 轮交替、headless Tracy 归因、bench quick、fmt/clippy/专项、最终提交快照 guard（30 项）/quality/app。
- 未测（不声称通过）：真实 macOS 前台窗口逐帧录屏与真实鼠标/触控板交互手感、真实前台输入到采样/present 与前台 Tracy（`UI::*`/`Pump::WaitLock`/前台帧）；Windows 真机驱动兼容；1 亿音符真实工程端到端；真实音频设备播放跟随；Android/iOS（未改，不适用）。
- 受阻：当前会话无交互前台窗口、无 Windows 设备；主工作树有保护性 `TODOS.md` 与外部未跟踪文件，已在干净 detached worktree 提交快照执行最终 guard/quality，不拿工作树冒充提交。
- 失败：首次 guard 的 architecture 1 项失败已由 `e6834c7f2` 修正并复跑全量通过；无未解决失败。
- 不适用：移动端、裁剪算法、默认/显存策略、发布打包（不发布）。

## Windows WorkBuddy 复测单（缺 Windows 设备，未执行）

1. 记录基线与候选：基线 `5aea0aac6`，候选代码 `e6834c7f2`；Windows 版本、GPU/驱动、wgpu 后端（DX12/Vulkan）、窗口分辨率与缩放（100%/150%）、MIDI 样本（Broken World 或同规模副本）及音符数、CPU/GPU 模式、Raw 关闭 LOD 为主并补开启真摘要 LOD。
2. 构建：`cargo xtask app`（或 Windows `cargo build --release` 对应入口）生成候选；先运行 `cargo xtask bench quick --no-history --rounds 3`、`cargo test --release -p yinhe-egui --bin yinhe-egui piano_view::progressive::tests -- --test-threads=1` 记录实际用例数。
3. 优先前台序列（每步录屏逐帧 + 保留日志）：快速切页互切（两工程同尺寸同视口来回切，确认旧文档不串帧/首屏正确）；AR 收起/展开同时连续滚动并中途反转（确认旧图跟手、新露出区域按布局出现、停稳追平且静止无重复纹理更新、容量仅真实变化时重建）；选框按下立即拖动并向视口边缘拖（旧位置不残留、Ghost 恰一份、旁观/重音颜色正确）；松手提交后立即 Undo/Redo 并继续滚动（与未走历史同状态路径画面对照）；Esc 取消提交、隐藏集合 A→B→取消、合法空/恢复；CPU↔GPU 快速往返（含任务在途）；首显无输入（冷/暖启动）。
4. 模式：显式 CPU 与 GPU 各跑 Raw 关闭 LOD 全序列，再跑真摘要 LOD 补充（断言/观察实际摘要档 16-tick），记录当前模式/图层/容量代次与提交/丢弃计数。
5. 失败证据采集：保留 `target/pr-presentation-closeout` 同类独立目录（不要覆盖既有证据）：`YIN_PERF=1` 日志、Tracy `capture.tracy`/`events.csv`/`summary.csv`、逐帧截图或录屏及操作时间戳、日志中的 `PR::Frame`/`PR::DrawRects`/`PR::Upload`/`GPU::Submit`/`AR::*`/`Edit::Undo`、`full_redraws`/`tex_updates`/`partial`/`chunks`/`skipped` 与目标代次；另存失败时的相机/窗口/DPI/驱动与复现步骤。未完成以上前台项目前不宣称 Windows 真机通过。
