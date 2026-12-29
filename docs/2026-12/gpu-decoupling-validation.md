# 桌面 GPU 解耦验证记录（2026-12-29）

## 对照条件

- 基线：`f31de446`（Build 4339）
- 当前：`44374faf`（重构后生产代码；后续仅新增本审计/验证文档）
- 机器：Apple M5，32 GB，macOS，release；headless Apple M5 GPU
- 样本：Broken World 44,444,444 音符 / 193 轨，关闭 LOD Raw，可见 689,865 音符
- 场景：`YIN_BENCH_FRAMES=30`，`pr_playback,pr_pan_forced_16,pr_zoom_then_pan_forced,ar_pr_paused_manual_scroll,ar_playback`；基线/当前交替各 5 轮，单进程测试耗时 3.1～4.2 s（低于 120 s）。

## 44M GPU 行为、工作量与性能对照（5 轮中位，括弧最小～最大）

| 场景 | 指标 | 基线 f31de446 | 当前 44374faf |
|---|---|---:|---:|
| pr_playback | work_avg ms | 5.54 (5.06～5.68) | 5.77 (5.27～6.35) |
| pr_playback | gpu_total_avg ms | 3.45 (3.22～3.99) | 3.52 (3.24～4.13) |
| pr_playback | tex_updates/s / full / partial | 61.3 / 0 / 0 | 61.7 / 0 / 0 |
| pr_pan_forced_16 | work_avg ms | 2.02 (1.93～2.73) | 1.97 (1.95～2.17) |
| pr_pan_forced_16 | gpu_total_avg ms | 0.46 (0.43～0.55) | 0.49 (0.46～0.51) |
| pr_pan_forced_16 | tex_updates/s / full / partial / clamp | 49.1 / 0 / 23 / 0.034 | 49.7 / 0 / 23 / 0.034 |
| pr_pan_forced_16 | preview_age max ms | 416.43 (413.13～423.76) | 414.59 (412.81～416.98) |
| pr_zoom_then_pan_forced | work_avg ms | 1.80 (1.74～2.23) | 1.91 (1.73～2.12) |
| pr_zoom_then_pan_forced | gpu_total_avg ms | 0.17 (0.00～0.18) | 0.16 (0.07～0.16) |
| pr_zoom_then_pan_forced | tex_updates/s / full / partial / clamp | 53.7 / 0 / 26 / 0.034 | 53.6 / 0 / 26 / 0.034 |
| pr_zoom_then_pan_forced | preview_age max ms | 468.09 (465.70～473.06) | 466.84 (465.36～471.63) |
| ar_playback | work_avg ms | 2.77 (2.76～3.65) | 2.93 (2.62～3.68) |
| ar_playback | gpu_total_avg ms | 0.44 (0.43～0.44) | 0.43 (0.42～0.44) |
| ar_playback | tex_updates/s / full | 61.8 / 30 | 61.5 / 30 |
| ar_pr_paused_manual_scroll | work_avg ms | 7.06 (6.52～7.14) | 7.04 (6.27～7.36) |
| ar_pr_paused_manual_scroll | gpu_total_avg ms | 2.11 (1.76～2.15) | 1.79 (1.64～1.95) |
| ar_pr_paused_manual_scroll | tex_updates/s / full | 121.9 / 30 | 122.2 / 30 |

结论：GPU 工作量不变量完全一致（`full_redraws`、`partial`、`tex_updates`、preview age
与 clamp 指标相同或处于同一测量分布），工作耗时和 GPU 时间差在测量波动内；没有新增
重绘、取消、预算或调度行为。原始输出保存于临时对照目录并在验证后删除。

## 行为与像素回归对照

release 下同一组 headless GPU 回归在基线与当前均通过：

| 过滤组 | 基线 f31de446 | 当前 44374faf |
|---|---|---|
| `piano_view::progressive` | 76 passed / 0 failed（1.62s） | 76 passed / 0 failed（1.58s） |
| `arrange::scheduler` | 15 passed / 0 failed（0.30s） | 16 passed / 0 failed（0.30s，新增浮动 AR 独立实例） |
| `automation_panel::render::tests` | 3 passed / 0 failed（0.07s） | 3 passed / 0 failed（0.07s） |
| `gpu_upload::tests` | 16 passed / 0 failed（0.49s） | 16 passed / 0 failed（0.48s） |

当前版本额外通过：
- `cargo test -p yinhe-egui --bin yinhe-egui -- --test-threads=1`：全量 crate 回归通过（含 Raw、Ghost、Undo/Redo、缩放、切页、晚到结果、普通/浮动 AR、多 AM 面板）。
- `gpu_view::tests`、`paint_budget::tests`、`render_context::tests` 公共机制核心回归。
- `cargo fmt --check`、`cargo clippy -p yinhe-wgpu -p yinhe-egui --all-targets -- -D warnings`。
- `cargo xtask bench quick --no-history --rounds 3`：所有用例 `correctness=true`、`workload_ok=true`。
- `cargo xtask app`：Build 4346。

## 未覆盖项

- 真实桌面前台呈现/交互手感与 Tracy 采集：未测（需要前台交互会话）。
- 1 亿音符完整工程端到端：未测（本轮样本为 44M）。
- Windows / Linux / Android / iOS：未测（只修改桌面端）。
- `cargo xtask guard`：工具当前未实现，无法执行。
- 已知独立问题见 [审计基线](gpu-decoupling-audit-baseline.md#记录的既有问题本轮只记录不修)。
