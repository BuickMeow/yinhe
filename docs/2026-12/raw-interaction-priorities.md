# 黑乐谱桌面交互性能优先级与验收

基点 `efd0453f1`。本文补充 [GPU 渲染路线](gpu-rendering-roadmap.md)，供下一轮开发和复核使用。启动时重查 HEAD、工作树和调用条件。优先级表示调查顺序，实测可以改变排序。

**先回答两个问题。全选之后还能不能顺畅滚动？同一段 PR 加开一个或多个 AM 后，底图和鼠标反馈会慢多少？** 主要验收关闭 LOD 的 Raw 模式。60 Hz 每帧约 16.7 ms，分别记录 UI 响应和正确内容到达时间。界面能动但音符一直不更新也算问题。

## 已有证据

以下来自上一轮开发报告，未在本文中独立复跑。Apple M5、macOS、release、合成 100 万音符、2400×240 面板、左列 80、每 tick 0.2 逻辑点，交替 5 轮。数值为每轮 12 帧场景中位数的中位数。

| AM 力度场景 | UI 阶段改前 → 改后 | 仍需关注 |
|---|---|---|
| 5 万圆点组拖 | 4.17 → 2.97 ms | 每帧仍上传 1.6 MB |
| 多轨 4 万候选、5 千圆点 | 3.41 → 0.37 ms | 提前过滤目标轨收益明显 |
| 5001 个长 gate | 0.455 → 0.316 ms | 离屏等待约 12 ms，原因待分离 |
| 2 万圆点松手交接 | 1.68 → 1.20 ms | 重投影仅约 0.03–0.04 ms，暂缓优化 |

组拖已跳过底图合并线构建。保留圆点顺序，取消排序曾造成重叠像素通道差达 150。完全重合的圆点可合并显示，编辑仍须按音符身份执行。保留非零左列宽度的松手及右边缘回归。

复跑已有局部基准时确认 ignored 测试实际执行且有场景输出。

```sh
cargo test --release -p yinhe-egui --bin yinhe-egui am_velocity_ghost_bench -- --ignored --nocapture
```

这些数字无法证明桌面稳定 60 FPS。离屏等待包含同步等成本，尚不能归因于重复覆盖。阶段和不能代替端到端墙钟时间。

## 第一轮　消除每帧重复的 CPU 工作

以下均为待验证线索。先记录每帧调用次数、实际访问元素数、分配或复制字节和 UI 耗时，再决定改动。保持可见内容相同，单独增加屏外数据，以识别全量扫描。

| 优先项 | 最小对照 | 验收重点 |
|---|---|---|
| AM 非力度面板 | CC 和 Tempo 分开测。菜单关闭、打开、指针在面板外、悬停、拖出边界 | 查 show_target_combo、panel_max_val、interaction 中锚点和控制点命中。普通悬停避免重复遍历整条事件轨。保留最近点、同 tick、跨窗曲线、控制点及捕获中拖动语义 |
| AR 大选区 | 相同视口下无选区、小选区、全选后静止、播放、滚动 | 跟踪 compute_sel_hint 在主视图和浮窗的实际调用。分开测全选当帧与之后的连续帧。选区不变时避免反复枚举成员，编辑、撤销、切页后信息准确 |
| AM 隐性复制 | 固定可见范围，逐步增加选中成员或铅笔划过数量 | 查 members_only 的 to_vec 和 VelocityStroke 临时状态读取。确认发生深拷贝后优先借用或就地访问，保留取消、松手、切文档行为 |

优先复用有序范围、已有统计与明确的状态归属。二分前确认数据有序及区间边界。不可用只检查起点的查询漏掉跨视口对象。不要给每帧扫描再加同规模哈希。若某路径实际未触发或开销无关紧要，记录证据后跳过。

## 第二轮　先测 Raw 底图与大批上传

第一轮同步采集以下基线，便于决定实际优先级。若发现明显 UI 阻塞，提前处理对应路径。

1. 同一工程、窗口、时间范围、缩放与滚动轨迹，对照 PR 单独、PR + 一个力度 AM、PR + 多个力度 AM。另测非力度 AM。区分面板尺寸变化造成的重建和稳定尺寸下的连续滚动。记录每帧查询、排序、合并、上传次数及首次正确底图。
2. AR 从局部缩到全曲再放大，记录可见实例数、单次最大写入、每帧总写入、UI 等待与峰值内存。一亿个 12B 实例约 1.2 GB，仅为理论总量。核实是否分批、跨帧以及调用线程。
3. PR 分开测首次上传、编辑触发的全量回退和稳定滚动。检查同步 poll 的触发条件、等待时长和 UI 是否停顿。不要把首次加载成本算入普通滚动。

## 后续按证据立项

- 若固定成员组拖仍受 CPU 重建和上传限制，先在 AM 试验拖起时上传语义实例、移动时只改力度偏移 uniform。验证力度夹紧、重叠顺序、滚入新成员、取消、切页、撤销和松手交接。铅笔逐音变化单独处理。
- 若长 gate 仍慢，固定实例数改变线长和重叠度，再固定覆盖面积改变实例数。分离清屏、提交、等待和 GPU 绘制时间。uniform 无法减少重复覆盖。
- AR Ghost 强制重绘、曲线失效、MIRINAE 全量扫描、音频波形和淡化计算按真实场景排期。固定数量的界面控件无需因使用 egui 而迁移。删除旧路径前确认所有调用端及平台。

## 复测与交付

- 真实样本优先 Broken World，核对文件及实际音符量。另用可复现合成样本，记录总量 N、候选 V、编辑量 K 和最终实例数。缺实曲、设备或前台条件标未测。单项测试上限 120 秒。
- release 基线先于生产改动。Tracy 按阶段归因，避免逐音符埋点。关闭 Tracy 同条件交替复测至少 5 轮，记录构建、机器、负载、窗口、DPI、缓存条件、样本数、中位与最差。连续场景采足帧再报告 P50/P95/P99 和最长帧。
- 分列 UI、后台 CPU、GPU 执行、等待、端到端首次正确反馈、最终收敛、峰值内存和上传量。不可得项明确标注。前台观察空白、闪烁、旧帧停滞。小组选移动后立即撤销、重做、连续滚动，与无历史操作的同状态对照。
- 每项留下改前证据、改后结果、行为断言、剩余风险和提交。无可复现收益则撤掉该项试验改动。禁止以降精度、少画成员、长期旧帧或放宽断言换取结果。
- 按 AGENTS.md 和 [guard 使用说明](guard-usage.md) 校验完整提交范围。区分通过、失败、受阻、未测和不适用。保护其他会话工作树。

## 本轮实测与交付（2026-12-31 ～ 2027-01-01）

代码提交区间 `3cefed186..1cf70a2d5`（9 个提交）。测量环境：Apple M5 / 32GB / macOS / release；GPU 为无头 Apple M5，离屏基准不是桌面前台触摸板/窗口系统实测。真实样本先核对：Broken World MIDI 解析 364ms，`notes=44,444,444 tracks=193 tick_length=2,029,440 lanes=280`；合成样本为 100 万音符、2400×240 面板、左列 80、PPU=0.2 Raw。单项测试均低于 120 秒。所有“优化前”数字由独立 worktree 在基点 `3cefed186` 上以相同基准代码测得；本文件原有历史表格未改动。

### 第一轮：已消除的每帧重复工作

| 项 | 提交 | 优化前（基点） | 优化后 | 边界/说明 |
|---|---|---|---|---|
| AM 形状下拉 ticks | `72d04341e` | 菜单关闭 2.624ms（每帧构造 100 万事件 Vec）；有选区 2.741ms | 关闭 0.269ms；有选区 2.075ms | 选中时仍需扫描整条 lane 统计选中数与首形状；真实工程最大 lane 14,444 事件，代价约 0.02ms 级 |
| AM Tempo 最大值 | `a79422f90` | 交互分发 0.818ms（内外部各扫一次） | 0.400ms（每帧只算一次并透传 AR/渲染/折叠） | `panel_max_val` 单次 0.396→0.374ms 属噪声 |
| AM 锚点/控制点命中 | `3d196b30c` | 锚点悬停 0.553ms；控制点悬停 4.099ms | 0.002ms / 0.002ms | 锚点二分前后邻点保持等距取靠前；控制点按水平窗口二分候选段，跨视口长段仍命中，有回归测试 |
| AR 选框提示 | `644761429` | 44M 全选静止每帧 209.647ms（max 215.247）；全选滚动帧 0.415ms | 0.027ms（max 0.051）；滚动帧 0.005ms | 显式成员读位图计数；全 tick 矩形按轨道段与键限制读每键每轨统计；普通矩形仍扫描（100 万合成半曲 3.28ms）；主视图与浮动 AR 共用一次计算 |
| AM members_only 选中层 | `655540ca8` | 20 万可见实例命中帧 0.112ms（每帧 `to_vec` 3.2MB） | 0.087ms | 缓存命中直接返回不读基础层；真正重传时单次拷贝 |
| AM 铅笔 `VelocityStroke` | `abc9b482d` | 4 万成员移动帧中位 0.172ms | 0.148ms | 8 千成员时在噪声范围；去掉每帧 HashMap 克隆，取消/松手/切文档语义不变 |

另核实：`panel.dirty` 仅在滚动/缩放/左列变化时置位；`sel_hint` 此前主视图与浮动视图各算一次，已合并。真实工程无 MM/AM 等超百万事件 lane，故形状下拉的选中统计保留精确扫描。

### 第二轮：Raw 底图、大批上传与多视图

**1. AM Raw 力度底图（提交 `314281c61`）**

世界坐标窗口按可见跨度对齐、固定覆盖 2 个可见跨度；滚动/缩放在窗口覆盖范围内只改 uniforms，选中层与基础层共用同一窗口，成员态复制基础层。合成基准：

| 场景（1M 音符，200k 稠密 4 屏，可见 50k，90 帧滚 3600px） | 优化前 | 优化后 |
|---|---|---|
| 连续滚动 | 90/90 帧重建，中位 2.633ms，P95 2.799，max 3.316；累计约 74MB 上传（51,354 实例/帧） | 2 次重建，中位 0.071ms，P95 0.084，max 5.688；累计 3.24MB（2×101,353 实例） |
| 连续滚动 + 矩形全选 | 90/90 帧重建，中位 7.090ms，P95 7.355，max 7.455 | 2 次重建，中位 0.071ms，P95 0.083，max 14.575 |
| 连续缩放（24 帧交替） | 24/24 帧重建，中位 3.203ms，max 4.051 | 1 次重建，中位 0.070ms，max 5.712 |

44M 真实工程（ppu=0.15，面板 1200×160，Raw，可见 601,377 条实例/面板）：PR 单独滚动帧中位 0.003ms；`PR+力度AM×1` 准备中位 15.743→0.074ms、max 16.897→33.2ms（首帧/换窗重建）；`PR+力度AM×2` 中位 35.287→0.148ms、max 37.4→67.3ms；`PR+非力度AM` 中位 0.096→0.142ms（无实质差异）。**代价**：窗口含约 2 倍可见实例，单面板 GPU 绘制比仅可见实例增加约 0.17ms（GPU 竞争表）；换窗/首帧重建仍需 UI 线程 33ms/面板，属剩余瓶颈。

**2. AR 局部→全曲与隐藏（提交 `abb732d8d`，另核对现状）**

AR 低倍率始终走自身摘要档（与 PR 的 `lod_enabled` 开关无关）。真实 44M 基准 1280×720 AR 视口：

| 阶段 | 实例/候选 | 后台构建 | UI 线程 | 上传/内存 |
|---|---|---|---|---|
| 局部视口（ppu 0.069） | 225,128 | 2.6–2.8ms | 中位 1.6ms，max 1.6–2.4ms | 写 2.70MB，max 0.4–0.48ms |
| 全曲缩放（ppu 0.000532，摘要） | 130,854（摘要候选 355,982） | 26.5–28.5ms | 中位 0.04–0.05ms，max 0.37–0.43ms | 写 1.57MB，max 0.4–0.48ms |
| 全曲 + 16 键隐藏（局部修补，Raw 受影响键） | 133,597 | —（UI 同步修补） | 优化前 max 32.6ms → **7.3ms** | 写 1.60MB |
| 全曲 + 隐藏直接整层 Raw 对照 | 149,644 | 51ms worker 墙钟 | — | 1.80MB |

结论：AR 缩小到全曲不会长时间阻塞 UI（摘要构建在 worker，UI 上传 <0.5ms）；但隐藏集合变化且 GPU 层为摘要时会在 UI 线程按键重建受影响键为 Raw，多键隐藏一次约 7.3ms（已按键并行）。混合层（受影响键 Raw、其余摘要）语义与回归测试保持。

**3. PR 首次上传、全量回退与编辑滚动**

44M（533,333,328 字节，128 key，8 次 64MB flush）：首次全量上传墙钟 **196.56ms**（等待 worker 交付 3.93ms + 主线程写入 GPU 118.81ms + 提交/同步等待 70.30ms），临时峰值 64,017,972 字节。PR 稳定滚动 CPU 帧中位 0.003ms，GPU 等待中位 1.345ms/P95 5.006ms。编辑/Undo/Redo 基准（200 音符显式选区，30 帧连续滚动，LOD 关）：常规滚动中位 0.005–0.007ms、P95 0.04–0.17ms；Undo 命令 1.98ms / Redo 1.62ms；首帧上传动作 `Incremental`（1 帧），其余 Skip，`fallback_frames=0`，增量写 2,400B + 拷贝 14.6MB。**未做优化**：首次加载 / 全量回退仍同步占用 UI；恢复/资源不足触发全量回退时成本等同首次全量（约 196ms）。正常编辑与撤销不会触发全量回退。

**4. PR/AR/AM 同帧竞争与 GPU 负载**

GPU 竞争基准（44M 真实工程，ppu=0.15，每帧提交 PR 与各力度面板完整绘制并等待 GPU 队列清空；力度面板 1200×160、625,590 实例/面板）：

| 模式 | CPU 中位（PR+AM 准备） | AM 准备 max（换窗） | GPU 等待中位 | GPU 等待 P95 / max | 首次打开 AM |
|---|---|---|---|---|---|
| PR 单独 | 0.258ms | — | 1.345ms | 5.006 / 7.736ms | — |
| PR + AM×1（仅准备不绘制） | 0.361ms（AM 0.090） | 37.8ms | 1.196ms | 4.13 / 8.95ms | 46ms |
| PR + AM×1 完整绘制 | 0.478ms（AM 0.118） | 38.3ms | 5.844ms | 14.10 / 22.65ms | 59ms |
| PR + AM×2 完整绘制 | 0.730ms（AM 0.274） | 103.0ms | 12.326ms | 15.31 / 15.45ms | 118ms |

结论：AM 仅准备数据几乎不拖慢 PR（GPU 等待与 PR 单独相近）；但真实工程稠密区（62.5 万可见力度圆点/面板）打开 AM 后每帧整层重绘，单面板增加约 4.5ms GPU，双面板累计中位 12.3ms/P95 15.3ms，已接近 16.7ms 预算，叠加 egui 合成有掉帧风险；换窗/首次构建双面板同帧可达 67–118ms UI 阻塞。UI 主线程顺序调用 PR/AM，无互斥锁等待；AR 独立 worker，正常摘要上传 <0.5ms。

**5. “UI 在刷新但 WGPU 内容长期不更新”核对**

60Hz 定步长场景 `ar_pr_paused_manual_scroll`（44M，PR+AR，60 帧手动滚动 24px/帧）：work_avg 10.55ms，P50 帧间隔 16.67ms、P99 33.33ms、超 16.67ms 占 3.3%；GPU 总均 3.85ms（compute 2.97 / render 0.82）；每帧纹理更新 2.00 次；`preview_age=0.00ms`、`content_age=0.00ms`（max 0.01ms）；AR 构建 2 次均在 worker（note_total 0.12ms/帧）。本轮未复现 UI 刷新但底图长期停滞；风险来自上表 GPU 预算饱和（双 AM 面板）以及同步构建尖峰造成 UI 卡顿。

### 验收与未验证项

- 自动化：`cargo test -p yinhe-egui --bin yinhe-egui automation_panel::` 65 passed / 3 ignored；`arrange::scheduler::tests` 20 passed；`app::layout::sel_hint` 4 passed；`cargo test -p yinhe-wgpu --lib automation::` 67 passed / 4 ignored；`arrangement::` 19 passed；`cargo test -p yinhe-editor-core --lib sel_hint::tests` 3 passed / 1 ignored；`cargo clippy -p yinhe-egui -p yinhe-wgpu -p yinhe-editor-core --all-targets` 无警告；`cargo fmt --check` 通过。
- 完整验收结果见下方「追加核实与最终验收」；真实桌面前台 FPS、触控板手感、Tracy GUI 人工会话、Android/iOS 未验证。
- 下一轮优先：1) AM Raw 换窗/首帧 33ms/面板重建（`emit_velocity_layers` 的 HashMap 分组/排序/合并）或语义实例+uniform 位移；2) 双 AM 面板 GPU 全层重绘（滚动仅换 uniforms 时避免整层重绘/复用纹理或按需绘制）；3) PR 首次全量 196ms 同步分段（跨帧分片上传）与隐藏后再暴露路径。Ghost uniform 架构仍建议先只做 AM 力度试点。

## 追加核实与最终验收（2026-01-01）

代码范围 `3cefed186..0b655bbe3`（9 个性能提交、1 个测试提交、1 个文档提交），随后 `380f6eed4` 仅补充本文档。以下均为 Apple M5 / release / 无头 GPU 实测或源码核对，前台桌面前提未验证。

### 1. AM Raw 世界坐标窗口跨屏重建

真实 Broken World 44M，单面板/双面板 1200×160，ppu=0.15，Raw，无摘要快照；`am_raw_boundary_bench`（`Yinhe 0.1.0 Build 4488` 同源代码）：

| 阶段 | 帧数 | 重建次数 | 帧 P50 | 帧 P95 | 帧 P99 | 最长帧 | 重建帧中位/最长 | 每面板上传 | 逐帧几何未覆盖 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 正向跨 4 屏 | 120 | 6 | 0.087ms | 39.074ms | 41.868ms | 43.425ms | 41.640 / 43.425ms | 61.6MB | 0 |
| 反向跨 4 屏 | 120 | 5 | 0.086ms | 0.155ms | 40.520ms | 42.219ms | 38.620 / 42.219ms | 51.8MB | 0 |
| 快速缩小 0.30→0.128（60 帧） | 60 | 3 | 0.088ms | 17.213ms | 33.456ms | 33.456ms | 31.494 / 33.456ms | 20.8MB | 0 |
| 缩放交替 0.14↔0.35 | 40 | 1 | 0.087ms | 0.102ms | 41.060ms | 41.060ms | 41.060 / 41.060ms | 10.2MB | 0 |
| 双力度面板同帧正向跨 4 屏 | 120 | 12（6 帧双重建） | 0.185ms | 76.077ms | 88.834ms | 95.071ms | 88.056 / 95.071ms | 每面板 61.6MB | 0 |

- **线程**：33–44ms 发生在 **UI 主线程**同步调用链 `show_panels → render_panel_content → prepare_automation_with_stats_and_wake → build_velocity_bars_in_range`。`into_par_iter` 的按 key 音符收集借用 rayon 工作线程，但随后的 `emit_velocity_layers`（HashMap 分组、区间合并、跨轨遮挡、排序）与 `LayerSlot` 上传写入均在调用线程（UI）完成；没有后台构建线程或分帧机制。
- **周期性 UI 阻塞**：每滚动约一个内容宽度（~1120px）触发一次；单面板 38–44ms，双面板同帧 76–95ms，快速缩小 3 帧 31–33ms；属于明显周期性 UI 阻塞，列为**高优先级剩余问题**（本次未发现可简单删除的冗余；记录下一轮方案：拆解 `emit_velocity_layers` 分组/排序、同参数多面板共享构建结果或相邻窗口后台预取，不启动大架构重构）。
- **首次正确内容/空白/旧帧**：因重建是同步的，换窗帧的帧耗时就是首次正确内容延迟；每帧 `velocity_layer_is_current` 均为真（`not_current_frames=0`），生产 `panel.dirty` 在同一帧重绘，无空白或旧层停滞；实际桌面呈现与帧节奏未做前台上屏验证。

### 2. 双 AM 的 GPU 等待与 PR+1/2/3/4 AM 对照

`gpu_contention_bench`（44M，ppu=0.15，面板 1200×160，625,590 实例/面板）每帧顺序执行：PR 帧（含上传检查/渐进编码提交）→ 各面板 `prepare`（CPU/上传）→ 各面板编码 `renderer.draw` 并 `queue.submit` → 测试对共享设备调用 `device.poll(wait_indefinitely)`。计时范围：

- `am_prep_med/max`：AM CPU 准备（含 GPU buffer 写入），不含 draw 编码；
- `am_encode_med/max`：AM `create_command_encoder + draw(全层 625,590 实例) + queue.submit` CPU 时间；
- `gpu_wait_*`：**离屏测试的队列清空等待**，包含 PR 渐进/剔除/绘制 GPU 执行 + 所有 AM 面板离屏整层绘制 + 当帧 AM 层 GPU 拷贝；**不含** CPU 准备/编码，**不含** egui 最终合成与窗口呈现。生产 `RenderContext::submit_commands` 只 `queue.submit` 异步提交，`poll_device` 使用非阻塞 `Poll`；因此该等待不是生产 UI 线程的 CPU 同步阻塞，而是 GPU 工作量度量。若每帧 GPU 总量超过 16.7ms，UI 仍会响应，但画面延迟/掉帧。

两次重复运行范围（含重建帧；此前 12.3ms 中位/15.3ms P95 落在 am2 范围）：

| 模式 | CPU 帧中位（PR+AM） | AM 准备中位/换窗 max | AM 编码中位 | GPU 等待中位 | GPU 等待 P95 | 首帧打开 |
|---|---:|---:|---:|---:|---:|---:|
| PR 单独 | 0.26–0.58ms | — | — | 1.21–2.28ms | 2.99–4.86ms | — |
| PR+AM×1（仅准备不绘制） | 0.35–0.83ms（AM .08–.15） | 35–57ms | — | 1.18–1.24ms | 2.95–4.79ms | 42–46ms |
| PR+AM×1 绘制 | 0.46–0.61ms（AM .09–.12，编码 .03） | 36–49ms | 0.026–0.034ms | 5.70–7.14ms | 8.4–9.3ms | 42–63ms |
| PR+AM×2 绘制 | 0.61–0.87ms（AM .18–.25，编码 .05–.07） | 68–97ms | 0.051–0.071ms | 10.34–15.41ms | 12.2–36.4ms | 103ms |
| PR+AM×3 绘制 | 0.74–0.89ms（AM .27–.35，编码 .08） | 105–140ms | 0.075–0.085ms | 13.49–15.26ms | 15.2–31.5ms | 145ms |
| PR+AM×4 绘制 | 1.20–1.53ms（AM .49–.61，编码 .13–.17） | 204–290ms | 0.133–0.171ms | 17.70–25.35ms | 24.5–46.8ms | 177ms |

- 单 AM 面板仅准备数据几乎不增加 GPU（与 PR 单独相近）；完整绘制在稠密 62.5 万圆点场景每面板增加约 4.5–5.5ms GPU。2 面板 GPU 已接近/超过 60Hz 预算（叠加 egui 合成）；3/4 面板明确超预算。
- 未变化面板：静止 8 帧阶段 `idle_am_rebuilds=0`、`idle_am_draws=0`、`idle_tex_updates=0`、GPU 等待 ≤0.003ms；每帧仅 CPU 0.07/0.15/0.24/0.48ms（1/2/3/4 面板）检查缓存与 uniforms，无重传/重绘。滚动时所有可见 AM 面板随 PR `scroll_x` 变化（`panel.dirty=true`），会整层重绘——这是当前 GPU 成本来源。

### 3. PR 全量上传的触发范围（源码核对 + 基准）

44M / 533,333,328B GPU cull 首次全量仍为 **约 140–197ms 同步 UI 线程**（一次实测分解 196.56ms = 等待 worker 3.93 + 写入 118.81 + 8 次 flush 同步等待 70.30）。触发条件：

| 场景 | 是否触发全量 | 发生在 | 依据 |
|---|---|---|---|
| 首次打开/导入/替换加载 | 是 | 加载阶段（cull 未就绪） | `plan_upload` `!cull_was_ready`；`poll.rs` 加载替换 `invalidate_cull_state` |
| 切换文档 / 关闭当前文档 / 激活其它标签 | 是（整层重建新文档） | 用户已可编辑之后 | `document_switch.rs` / `app.rs` `invalidate_cull_state`→`clear_cull`+重置 `upload_sync` |
| PPQ 重缩放 | 是 | 编辑之后 | `rescale_state.rs` `invalidate_cull_state` |
| 渲染设置 LOD 由关→开 | 是 | 编辑之后 | `InstanceRenderer::set_lod_enabled(true)` 注释“关闭期间没有维护摘要；重新开启时强制全量上传重建”，调用 `clear_cull()` |
| 渲染设置 LOD 开→关 | 否（释放摘要显存，不重传） | — | `clear_summaries()` |
| 主题/颜色/灰化/USE_GPU_CULL/普通显隐 | 否 | — | 仅更新样式/mask/局部 key 或摘要；注：关闭 GPU cull 期间编辑会清空增量日志，再开启后回退 `DirtyKeys` 按键重建（非 Full，但多键时同步耗时可能接近全量） |
| PR⇄AR 切换 / 重新显示 PR | 否 | — | 渲染器与 cull/sync 状态保留；同文档同版本命中 Skip 或增量 |
| 正常编辑 / Undo / Redo（含 200 音符与 15,000 音符/±7 力度） | 否 | — | 实测首帧 `action=Incremental(4)`、`fallback=false`；15k 编辑命令 4.2ms、首帧 3.2ms、undo/redo 命令 5.7ms，均无全量 |
| GPU 上传失败（显存预算/摘要调用失败等） | 是（回退） | 编辑之后（罕见） | `gpu_upload.rs` `full_fallback()`/`full_upload` |

默认设置 `use_gpu_cull=false` 走 CPU `render_thread` 路径，不走上述 GPU cull 全量上传；本节 140–197ms 数字针对开启 GPU cull 的路径。

### 4. AR 摘要路径、LOD 开关与 Raw 对照

- 本轮 PR 基准明确 `lod_enabled=false`（关闭 LOD，Raw）。**AR 不读取该设置**：`settings.lod_enabled` 只传入 PR `piano_view/gpu.rs`；AR `arr_note_build_params` 在隐藏集合为空时无条件按 `select_summary_level(ppu)` 选择摘要档，隐藏集合非空时 `summary_block=0` 强制 Raw。因此前述 AR“正常路径”数据是 AR 自动摘要路径，不能冒充 LOD 关时的 Raw；本轮补充了强制 Raw 基准 `ar_forced_raw_bench`：

| AR 视角（44M） | 正常摘要路径（已实测） | 强制 Raw（`summary_block=None`，实测） |
|---|---|---|
| 局部 ppu 0.069，预取窗 (1680796,1727485) | 225,128 实例；worker 2.6–2.8ms，UI 1.6–2.4ms；写 2.70MB/0.4–0.48ms | `merge_gap=15`：225,128 实例；构建 2.29ms；写 2.70MB，上传 0.294ms |
| 全曲 ppu 0.000532，窗 (0,4058880) | 130,854 实例；worker 26.5–28.5ms，UI 0.04–0.43ms；写 1.57MB | `merge_gap=1880`：149,641 实例；构建 34.72ms；写 1.80MB，上传 0.250ms；GPU 等待 0.005ms（已空闲） |

- **精度关系**：摘要路径按 `(key, track, block_ticks)`（块宽使 `block_ticks*ppu ≤ 2px`，16–4096 tick，极低 ppu 自动放大有效块保证上界）输出块内 `[min_start, max_end]` 与最大力度的包络段 → 是有损像素级聚合 LOD，不是无损几何合并。Raw 路径按同 key/track 合并间隙 ≤ `ceil(1/ppu)`（约 ≤1px）的相邻音符并取最大力度 → 也是像素级几何合并，非严格逐音符无损，但比摘要细（≤1px vs ≤2px 块聚合）。两者均无“自动降级到旧帧/降分辨率纹理”；AR 即使在设置中关闭 LOD 仍自动使用摘要，属于当前实现的开关覆盖缺口，建议下一轮把 LOD 设置传入 AR 或将 AR 摘要开关与 PR 统一；本次未擅自修改行为。

### 新增机制复核

- **缓存/独立状态**：世界坐标窗口没有新增缓存容器或索引；复用既有 `VelocityGeometry {data_identity,tick_start,tick_end}` 增加 `raw_window` 布尔，窗口每帧由可见 tick 跨度确定性计算并在满足覆盖时沿用；实例仍在既有 `LayerSlot` CPU/GPU 缓冲内。选框提示不引入缓存，纯函数读取既有 `Selection` 位图计数与模型 `bucket_track_stats`/`track_note_count`。
- **失效**：Raw 窗口复用要求 `raw_window && data_identity == velocity_data_identity && geometry.covers(可见区间)`；`velocity_data_key` 含 doc_id、音符修订签名（含区域）与轨道显隐，`bars_key` 另含轨道色、选中轨、选区 hash、摘要世代等；任何编辑/撤销（音符修订变化）或检查/换窗都会重建。选中层 key 再混入 `selection_hash` 与视口几何键。
- **同选框成员变化**：`Selection::state_hash` 覆盖 rects/key_filter/filter/materialized_rects/members 位图 hash/member_scan_rect/region_members；新增测试 `raw_velocity_selection_members_change_invalidates_with_same_rect` 证明同一矩形仅换成员会重传新选中层且再次命中缓存。
- **Undo/Redo**：撤销/重做恢复音符与区域修订，`velocity_data_key` 改变 → 旧 Raw 窗口 `data_identity` 不匹配，不命中缓存；选区随快照恢复，`selection_hash` 改变重建选中层。现有 undo/redo 连续性与本轮的 15k 编辑 Undo/Redo 基准均无旧内容残留或全量回退。
- **切换文档**：`render_panel_content` 每帧 `sync_document(doc_id)`，文档变化时清空力度摘要/层与几何身份；`velocity_data_key` 含 doc_id，旧窗口不会跨文档命中。既有 `velocity_panel_document_switch_clears_old_doc_preview` 回归覆盖。
- **多面板重复持有**：每 AM 面板仍各自持有独立 `InstanceRenderer` 与纹理（既有架构），实例数组按面板重复；Raw 窗口使每面板基础层实例约为可见量 2 倍：单面板基准峰值 625,590–703,011 实例 = 10.0–11.2MB 实例数组（CPU scratch + GPU buffer 各一份，另有选中层时为选中成员量）；4 面板实测层实例合计 40MB（不含 GPU 副本/临时构建数组）。未新增跨面板共享缓存；共享底层实例可作为下一轮优化。
- **旧实现清理**：删除成员态 `fallback_markers` 每帧 `to_vec` 路径；Raw/Summary 分别使用 `build_velocity_bars_in_range`/`build_velocity_bars` 与 `build_selected_velocity_bars_in_range`/`build_selected_velocity_bars`，无重复旧路径残留；`summarize_selected` 仍为通用选框统计回退与其它调用方保留；`visit_selected_velocity_notes` 仍服务拖动 Ghost，不保留无用分支。

### 最终验收结果

- `cargo xtask guard --base 3cefed186`（独立干净 worktree，代码提交 `0b655bbe3`）：**通过**；含 fmt、clippy、architecture、editor-history、egui-automation 65 通过、wgpu-am 68 通过、egui-arrange 56、egui-progressive 115、bench-quick 16 用例全部通过（12 个 Undo/Redo 用例 `stats_rescan_notes=0`）；报告 `target/guard/run-1798738603-14156`。
- `cargo xtask quality --base 3cefed186`：通过（核心 App/Document/InstanceRenderer/ProgressiveState 字段数不变；源码行数 +3336 主要来自新增 ignored 基准与回归测试）。
- `cargo xtask app`：生成 `target/release/bundle/osx/Yinhe.app`，**Yinhe 0.1.0 Build 4488 (0b655bbe3)**。
- 定向单测：`automation_panel::` 65 passed/3 ignored；`arrange::scheduler::tests` 20 passed；`wgpu automation::` 68 passed/4 ignored；`arrangement::` 19 passed；`sel_hint::tests` 3 passed/1 ignored；`raw_velocity_*` 3 passed。未覆盖：真实桌面前台 FPS/触控板、Tracy GUI 人工会话、Android/iOS。

## 第二轮收尾优化（2026-01-01 续）

在上一节核实基础上继续落地了三项可独立验证的优化；测量环境同前（Apple M5 / release / 无头 GPU，44M 真实工程）。

### 1. 力度条构建压缩分组与排序成本（提交 `fac2e1328`）

改动：圆点就地改 `reserved` 不再复制整份 Vec；横线区间按 `(overlay, velocity, 选中优先轨道序, start)` 打包 u64 后用 rayon 并行排序，再线性同轨合并与跨轨遮挡，删除 `HashMap<组, Vec>` 和嵌套分组；`subtract_intervals` 改单指针线性扫描，`union_sorted` 改双指针归并；选中轨道用 1024×u64 位图替代比较器内 HashSet 哈希；圆点/横线分别并行排序后按未选中/选中分组拼接，去掉合并大 Vec 二次排序。

| 场景（44M，同前基准） | 优化前 | 优化后 |
|---|---:|---:|
| 正向跨 4 屏单面板重建帧 | 中位 41.64ms / 最长 43.43ms | 中位 13.05ms / 最长 13.96ms（-68%） |
| 反向跨 4 屏单面板重建帧 | 中位 38.62ms / 最长 42.22ms | 中位 12.73ms / 最长 14.47ms |
| 快速缩小 0.30→0.128 重建帧 | 中位 31.49ms / 最长 33.46ms | 中位 10.34ms / 最长 10.53ms |
| 双面板同帧跨 4 屏重建帧 | 中位 88.06ms / 最长 95.07ms | 中位 25.38ms / 最长 27.34ms（-71%） |
| 合成 1M Raw 滚动重建帧 | 5.69ms | 2.54ms（带选区 14.58→8.73ms） |

实例数与上传字节不变，逐帧几何覆盖 `not_current_frames=0`；单面板换窗 13ms 已回落到 16.7ms 预算内，双面板同帧 25ms 及 3–4 面板仍会超出预算（见下节方案）。

### 2. PR 全量上传跨批重叠 GPU 拷贝（提交 `25aac5d1e`）

改动：`flush_cull_stream_writes` 提交后只标记在途，下一批提交前再等待上一批完成；主线程写下一批 64MB 与 GPU 拷贝上一批重叠，始终限制一批在途 staging；`begin_streaming_cull_upload`/`clear_cull` 清理前等待在途提交。

实测（3 次）：44M/533MB 全量上传同步 UI 时间 **149.2–205.4ms → 115.2–127.5ms**（-25%～-38%）；flush 同步等待 47.9–75.3ms → **0.8–0.9ms**；主线程写入 96–123ms → 108–121ms（剩余主体）。最后一排拷贝留在队列中与后续提交按序执行，不阻塞 UI。文档切换/PPQ/LOD 关→开仍会触发该全量重建，但阻塞从约 150–200ms 降至约 115–128ms。

### 3. AR 遵循全局 LOD 开关（提交 `a5cd29bd9`）

`ArrangeViewCfg` 增加 `lod_enabled` 并由设置透传；`arr_note_build_params` 仅在 `lod_enabled && 隐藏集合为空` 时按 ppu 选摘要档，关闭 LOD 时 `summary_block=0` 走 Raw；层键包含 `summary_block`，开关切换由 worker 重建。新增 `ar_lod_toggle_switches_summary_and_raw_request_key` 回归。开启 LOD（默认仍 true）行为不变；强制 Raw 实测见上一节（局部 225,128 实例/2.29ms，全曲 149,641 实例/34.72ms，UI 上传 0.25–0.29ms）。因此用户关闭 LOD 后 AR 不再自动使用摘要。

### 更新后的多 AM 竞争数据

同 `gpu_contention_bench`（44M，625,590 实例/面板，优化后）：

| 模式 | CPU 帧中位 | AM 准备中位 | 换窗 max | GPU 等待中位（范围） | GPU P95（范围） | 首次打开 |
|---|---:|---:|---:|---:|---:|---:|
| PR 单独 | 0.26–0.58ms | — | — | 1.2–2.3ms | 3.0–4.9ms | — |
| PR+AM×1 绘制 | 0.46–0.61ms | 0.09–0.13ms | 15–20ms | 5.7–7.1ms | 8.4–9.8ms | 27–46ms |
| PR+AM×2 绘制 | 0.61–0.87ms | 0.18–0.25ms | 30ms | 10.3–15.4ms | 12.2–36.4ms | 69–103ms |
| PR+AM×3 绘制 | 0.74–0.89ms | 0.27–0.35ms | 46ms | 13.5–15.4ms | 15.2–31.5ms | 78–145ms |
| PR+AM×4 绘制 | 1.20–1.53ms | 0.49–0.61ms | 82ms | 17.7–25.4ms | 19.6–46.8ms | 106–177ms |

GPU 等待仍是离屏队列清空等待（含 PR GPU + 各面板离屏整层绘制/拷贝，不含 CPU 与 egui 合成）；2 面板以上 GPU 仍接近或超过 60Hz 预算，属剩余瓶颈。静止 8 帧仍为 0 重建/0 绘制/0 纹理更新。

### 剩余问题下一轮方案（不在本轮启动大规模架构重构）

1. **AM 换窗双/多面板重建 25–82ms 与多面板 GPU 超预算**：
   - CPU：多个力度面板在同一文档下共享同一份世界窗口实例（数据相同，面板高度/缩放只影响 uniforms），由一个 owner 构建、其余面板复用同一 GPU/CPU 实例缓冲；预计双面板换窗 25ms→13ms、实例内存 20MB→10MB。风险：选区/轨道显隐/主题若按面板不同需分键；面板关闭/切文档要释放引用；需要改 per-panel `InstanceRenderer` 所有权。
   - GPU：当前每面板每滚动帧整层重绘 62.5 万实例（约 5ms/面板，Alpha 混合过绘为主）。下一轮评估：相同配置面板共享离屏纹理只绘一次；或借鉴 AR 单纹理重投影，平移时复用旧纹理并只补滚动露出的窄条，避免每帧整层重画。约束：不得降低精度或显示过期画面，需逐帧像素回归。
2. **PR 全量上传 115–128ms 同步**：把按 key 流式上传状态机化，跨帧预算推进（保留当前 `UploadSyncState`/文档身份/取消与“无过期画面”语义），先做局部 chunk 分帧，目标单帧 <16.7ms；风险是跨帧状态、切文档取消与首帧呈现测试。当前已通过跨批重叠减少约 30%。
3. **验证补强**：真实桌面 60Hz 前台 FPS/触控板会话、Tracy GUI 人工复测、Android/iOS 未覆盖。

### 最终验收（补充）

- `cargo xtask guard --base 3cefed186`（代码提交 `a5cd29bd9`）：**通过**；含 fmt/clippy/全部回归，wgpu-am 68 通过、egui-automation 65、wgpu-arr 19、bench-quick 16 用例全部通过；报告 `target/guard/run-1798739729-35251`。
- `cargo xtask quality --base 3cefed186`：通过（核心对象字段数不变）。
- `cargo xtask app`：提交后重新生成 `target/release/bundle/osx/Yinhe.app`（见最终交付说明版本号）。
