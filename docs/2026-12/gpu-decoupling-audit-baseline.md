# 桌面 GPU 解耦审计与重构前基线（2026-12-29）

## 基线

- 提交：`f31de446`（Build 4339）
- 机器：Apple M5，32 GB，macOS，release 构建（性能对照见
  [GPU 解耦验证记录](gpu-decoupling-validation.md)）
- 统计范围：`crates/yinhe-egui/src` 与 `crates/yinhe-wgpu/src` 的 `.rs` 文件；
  去除内联 `#[cfg(test)] mod` 后的行数记为生产行，独立测试目录、
  `tests.rs`、`*_tests.rs`、`broken_world_bench`、`perf_audit_bench`、
  `test_support`、`gpu_upload/test_util` 记为测试行。
- 重构前生产/测试行数：**142,742 / 70,585**。
- 重构前聚焦回归：`piano_view::progressive` 76 passed，
  `arrange::scheduler` 15 passed，`automation_panel::render::tests` 3 passed，
  `gpu_upload::tests` 16 passed。

## 渲染链路审计

### PR（钢琴卷帘）

`piano_view::show` → `piano_view::gpu::upload_and_prepare`（模型/隐藏/选区/
样式 → `build_render_job` → GPU cull 上传 → `ProgressiveState::frame`）→
`PaintPlan` → `overlay::draw_overlays` → `RenderContext` 纹理呈现。
另有 CPU `render_thread` 路径只显示最新纹理；AM 在 PR 下方逐面板独立渲染。

### AR（普通与浮动）

`arrange::show` → `view_ui::show`（轨道布局、音频片段与自动化准备）→
`ArrScheduler::frame`（前纹理有效性、窗口覆盖、后台音符 worker、整帧提交）→
`PaintPlan` → `view_ui` 呈现。普通 AR 与浮动 AR 各自持有
`InstanceRenderer`、`RenderContext`、`ArrScheduler`。

### AM（多个面板）

`automation_panel::show_panels` → `layout::sync_renderer_count` 为每个面板维护
独立 `InstanceRenderer` 与 `RenderContext` → `render::render_panel_content`
（力度摘要/自动化曲线准备 → `RenderContext::paint` 同步底图 → 可选即时力度
预览回调）。多面板共享帧预算观测槽但实例、纹理和上传缓冲互相独立。

## 职责与重复实现清单

| 职责 | 重构前归属 | 判定 |
|---|---|---|
| 离屏纹理、retired 交接、后缓冲、device lost、背压轮询 | `render_context.rs` | 已有共用，但构造/UV 换算多处重复 |
| 纹理重投影与内容指纹 | `piano_view::progressive::placement` | 应由公共层持有，AR 反向依赖 PR |
| 循环纹理合成 | `piano_view::progressive::horizontal::display` | 纯呈现机制，应从 PR 业务模块移出 |
| `PaintPlan` 分派与立即纹理呈现 | PR `overlay.rs` 与 AR `view_ui.rs` 各自 match | 应统一入口 |
| 即时叠加回调与 DPI/视口原点 | `piano_view/immediate_overlay.rs` | 应由公共层提供 |
| 即时 uniforms/视口缩放与 LayerSlot 上传 | `renderer.rs` 两个 prepare 方法各自实现 | PR/AM 应共用同一资源路径 |
| 提交完成回调与 UI 唤醒 | PR 内联 `InFlight`、AR 内联 `ArrInFlight`、各 closure | 应统一完成信号与唤醒句柄 |
| GPU 计时轮询 | PR/AR/AM 各自 poll 后记账 | 公共记账入口应统一 |
| 幽灵松手交接 | `ProgressiveState::retained_ghost` | 渐进调度器不应管理 Ghost 生命周期 |
| 数据版本/样式指纹 | PR 多处重复遍历，AR 手写布尔/浮点哈希，AM 手写 FNV | 应复用公共签名与哈希原语 |
| 文档/内容失效、窗口覆盖、预取、LOD | 各视图独立 | 语义不同，必须独立 |
| 环形画布、局部矩形刷新 | PR | 必须独立 |
| AR 窗口构建、轨道聚合、异步音符 worker | AR | 必须独立 |
| 力度摘要、曲线/锚点/力度交互 | AM | 必须独立 |
| AR Ghost 整帧层 | AR | 语义不同（随整帧刷新），保留 |
| 测试读回与测试访问器 | 各测试自建或放在生产文件 | 应统一并移到测试侧 |

## 记录的既有问题（本轮只记录，不修）

- #16 首次修改 MIDI 后加载/跟手退化，切页返回可能恢复。
- #25 展开收起尺寸切换存在空白帧风险。
- #24 力度条底图/预览历史问题（本轮未复现具体桌面场景）。
- PR Ghost 真实桌面前台可见性与跟手性需要前台复验。
- debug 全量运行中 GPU 时间戳计时敏感测试偶发超限（单独重跑通过）。
