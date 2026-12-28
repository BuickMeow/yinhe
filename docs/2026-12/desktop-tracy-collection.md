# 真实桌面 UI 手势 / 快捷键 Tracy 采集流程

本文件用于补齐 headless 生产调度基准无法覆盖的**真实前台桌面 UI**验收。
当前环境无法代替用户做真实触控板/鼠标/快捷键交互，因此以下步骤需要在本机
桌面会话中人工执行一次，并把 `.tracy`/CSV 与操作记录发回分析。

## 1. 构建普通 release 与 Tracy release

```sh
# 普通 release（无 Tracy，用于与历史版本交替测真实桌面手感）
cargo xtask app
cp -R target/release/bundle/osx/Yinhe.app /tmp/Yinhe-release.app

# Tracy release（本地测试用 .app，不签名/不打 dmg）
cargo xtask app --tracy
cp -R target/release/bundle/osx/Yinhe.app /tmp/Yinhe-tracy.app
```

Tracy 版启动时已由 `src/main.rs` 自动调用 `tracy_client::Client::start()`，
只监听本机 `127.0.0.1:8086`（`only-localhost` + `ondemand`）。确认版本：

```sh
/tmp/Yinhe-tracy.app/Contents/MacOS/yinhe-egui --version
```

## 2. 采集命令

**顺序必须是应用先启动并监听 8086，capture 后连接。** `tracy-capture` 在应用
监听前连接会直接退出并报 initial handshake disconnected；这不是版本不兼容。

```sh
mkdir -p ~/yinhe-tracy

# 1) 先启动带 Tracy 与现有帧诊断的应用，stdout/stderr 分开保存
YIN_PERF=1 YIN_PERF_LATENCY=1 /tmp/Yinhe-tracy.app/Contents/MacOS/yinhe-egui \
  > ~/yinhe-tracy/app.out 2> ~/yinhe-tracy/perf.log &

# 2) 打开要对照的两个工程，按第 3 节固定视口与设置，等画面停稳 2 秒
# 3) 确认客户端已监听 8086
for i in $(seq 1 400); do nc -z 127.0.0.1 8086 2>/dev/null && break; sleep 0.025; done

# 4) 此时再启动 capture；操作完成后回终端按 Ctrl-C，或等 -s 秒自动结束
tracy-capture -o ~/yinhe-tracy/edit_repro.tracy -s 90
```

采集期间按第 4 节顺序完成 A → B → 等时不切页 → C → D。结束后正常退出应用，
保存录屏（含操作时刻）和 `perf.log`。若需要 Tracy GUI 交互查看，可用同版本
Tracy Profiler 连接 `127.0.0.1:8086`，但验收以 `tracy-capture` 生成的
`.tracy` 文件及 `tracy-csvexport` 导出为准。

导出 CSV：

```sh
tracy-csvexport ~/yinhe-tracy/edit_repro.tracy > ~/yinhe-tracy/edit_repro.csv
tracy-csvexport -u -p ~/yinhe-tracy/edit_repro.tracy > ~/yinhe-tracy/edit_repro.events.csv
tracy-csvexport -F -S ~/yinhe-tracy/edit_repro.tracy > ~/yinhe-tracy/edit_repro.frames.csv
```

`-u -p` 同时导出逐事件与 plot（含 `PR upload action`、`PR gpu_ms_per_chunk`、`PR Budget Chunks` 等），便于直接对齐 B/C 时间轴。

> 如果只想先看应用内时序不连 Tracy，直接运行 `/tmp/Yinhe-release.app/Contents/MacOS/yinhe-egui` 并重定向 `perf.log` 即可；`YIN_PERF=1` 是节流汇总，Tracy 是逐区间时间线，二者都保存。

## 3. 统一工程与视口设置

使用同一个真实大工程（建议 `[LC] (Original) Broken World 44,444,444 Notes =).yin`
或同规模工程），保证每类场景开始前：

1. PR 视图为横向，**关闭 LOD**，Raw 原始层；固定窗口大小与显示缩放（DPI）。
2. 视口停在同一个可复现位置（例如第 253 小节附近，`ppu ≈ 0.0694`，
   可见约 69 万音符）；不要改变主题/轨道颜色/音色库。
3. 关闭音频播放（或全程保持同一停止状态），避免音源差异。
4. 预开两个工程标签；记录两个工程名/规模。若只复现“切页恢复”，第二页可先
   打开任一工程作为切换目标；全程不要保存被编辑工程。
5. 先等待画面停稳 2 秒再开始操作；每类场景操作序列保持一致。

## 4. 必测场景（每项独立采集）

对以下每项分别在**普通 release**和**Tracy release**执行，并记录操作时刻：

1. **#16 首次编辑后慢、切页恢复（最高优先级，先做这一项）**：
   - **A 原始**：不编辑，重放一次固定轨迹（短平移左右往返，再做一次大幅连续
     缩放回到同一视口，最后停稳 1 秒）；记录输入到可见新内容的延迟、最长停滞
     和逐帧进度。
   - **B 首次小改不撤销**：移动一个或几十个音符并松手，不按 Undo；确认修改
     生效后，立即重放与 A 完全相同的轨迹（可再等 1 秒重复一次）。
   - **等时不切页对照**：在 B 之后留在本标签，等待与“切去另一标签再切回”
     相同的时间，不切页，再重放同一轨迹；排除后台任务自然完成。
   - **C 保留修改切页返回**：切到另一个工程标签，等待约 1–2 秒，再切回本标签
     （保留同一次修改，不重开工程），确认修改仍在且视口一致；记录切回首屏
     及稳定后各重放一次同一轨迹。B/C 是核心配对。
   - **D 再次修改**：再做一次小的 MIDI 修改（不撤销），重放同一轨迹；若怀疑
     累积，再连续修改 2~3 次各重放一次。
   - 先测**单轨**，再测**全轨**；另用一次仅改非音符事件做对照。所有阶段核对
     内容版本、选区、置顶轨、可见范围和画面是否正确；记录真实前台可见证据，
     不要只报命令耗时、上传字节或 UI FPS。
2. **Undo/Redo 交叉验证（严格同状态配对）**：
   - 无编辑轨迹 → 单音符改 gate → Undo → 立即重复同一轨迹；
   - Undo 后等待停稳、清选区、Redo、连续 Undo/Redo 2 次后重复同一轨迹；
   - 保留“切页返回”对照，确认 Undo 后切页是否同样恢复性能。
3. **3000 音符选区**：框选约 3000 音符，改力度/移动，Undo/Redo 后按上面轨迹滚动。
4. **复杂显式成员选区**：先框选大矩形再排除部分成员（成员态），重复编辑/Undo/滚动。
5. **跨键移动**：拖动一个音符跨键，Undo/Redo 后滚动。
6. **删除/恢复**：删除单音符，Undo 恢复，滚动。
7. **缩放对照（#23）**：对同一选区缩放视图（只改 ppu），再 Undo 后重复相同缩放/滚动轨迹。
8. **单轨场景**：只显示一条有密集音符的轨道，打开该工程，记录首次可见/可编辑；
   按第 1 项执行 A→B→等时→C→D；改 gate、Undo/Redo、捏隐藏/恢复、隐藏该轨再显示；再与全轨对照。
9. **斜向/纵向滚动**：触控板同时横向+纵向移动，以及纯纵向移动，观察是否仍整帧重绘。
10. **隐藏音符手势**：框选数千音符拖动（隐藏/恢复），观察提交帧上传量和卡顿。
11. **Raw 高负载翻页**：Page Down/Up 跨越整屏，连续滚轮/播放跟随。

## 5. 需要记录的指标与日志

请同时保存：

- 普通 release：录屏或逐帧时间（至少记录每个阶段的操作时刻、输入到画面正确的肉眼延迟、最长停滞和卡顿次数）。
- Tracy release：`.tracy` 文件 + `tracy-csvexport` CSV；重点看：
  `PR::Frame`、`PR::Upload`、`PR::PartialRefresh`、`PR::PlanHorizontal`、
  `PR::DrawRects`、`PR::DrawDetail`、`PR::DrawFull`、`PR::VisibleWork`、
  `PR::DevicePoll`、`GPU::Submit`、`Pump::Work`、`Pump::WaitLock`、
  `Pump::WaitGpu`、`UI::Frame`、`UI::MainContent`、`UI::Overlay`、
  `Edit::PushUndo`、`Edit::Undo`、`Edit::Redo`。
- `YIN_PERF=1` 输出（`perf.log`）：
  - `[yin_perf][pr_sched]` 每 60 帧或 2 秒汇总：`budget_avg/min`、`submitted_chunks`、
    `total_chunks`、`remaining_chunks`、`observed_ms`、`gpu_ms`、`waited_frames`、
    `layer`、`phase`、`full_redraws`、`starts`、`partial`、`preview_age`、
    `active_canvas_mask`、`gpu_submit_interval_ms` 等；
  - `[yin_perf]` 行：`real_fps`、`cpu/frame`、`ui_total`、`piano`、`gap_max/global`、
    `commit_*`、`i2c/c2p/i2p/ui2p` 等；
  - 加 `YIN_PERF_LATENCY=1` 时每次编辑另打印 `[yin_perf_latency]`。
  - 注意 `YIN_PERF=1` 有少量探针开销，最终验收需关闭 Tracy/探针再交替复核。
- 操作记录：每个阶段（A/B/等时/C/D）的开始/结束时间戳、工程名与规模、窗口
  尺寸/DPI、GPU 后端、LOD 状态、轨道显隐/选中、选区和缩放值。

> 说明：headless 基准中的 16ms 输入节拍/调度结果仅用于生产调度器回归，不能
> 当作真实桌面 FPS 或触控板手感验收；真实前台交互轨迹必须由上述桌面会话采集。
