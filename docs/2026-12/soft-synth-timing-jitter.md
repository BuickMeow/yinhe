# 软音源实时 MIDI 时序/抖动基准与固定延迟补偿

日期：2026-12-28  
环境：Apple M5（4P+6E），macOS 27.3，release 构建，48 kHz，软音源 256 帧渲染块（5.333 ms 截止）。  
代码：`crates/yinhe-audio/examples/soft_synth_timing.rs`、`crates/yinhe-audio/src/soft_synth_probe.rs`、`crates/yinhe-audio/src/live_timeline.rs`、`crates/yinhe-audio/src/soft_synth.rs`。

## 1. 结论

1. **旧调度器存在独立的跨批量化误差**：渲染块在输出时间轴上提前预渲染了 ring，事件时间戳却按当前播放时间轴映射，导致几乎所有实时事件都落入“迟到”分支，被整批平移到当前渲染块首。输出因此对齐到 256 帧（5.333 ms）网格；在 10 ms 固定间隔下，PCM 起音相对理论时间的相位抖动 p50 约 1.6 ms、p95 约 3.0 ms、累计漂移约 4.6 ms。
2. **修复后 Yinhe 自身调度抖动降到亚 0.1 ms**：固定延迟补偿 + 稳定输出时钟映射后，A 模式 10/17/50 ms 固定间隔（null 输出，2 s）的 PCM 相对理论相位抖动 p95 为 0.021 ms、最大 0.042 ms（5 轮中位数；最差轮次单点 0.771 ms 异常值），累计漂移中位数 0.02–0.04 ms，late=0、丢包=0、欠载=0；真实 CoreAudio 设备输出 p95 0.021 ms、最大 0.042 ms，late=0、欠载=0。
3. **B 模式（模拟 Prelude 20 ms 批量发送）的高抖动在发送端**：B 模式下输出相对理论时间 p50 5.0 ms、p95 5.0–9.0 ms、累计漂移约 10–11 ms；但输出相对**发送端实际发送时间**的相位抖动 p95 仅 0.02–0.03 ms、最大 0.06 ms。也就是说 Yinhe 忠实还原了发送端已经量化的到达时间，没有恢复（也不应恢复）Prelude 在一个 20 ms tick 内丢失的相对间隔。
4. **真实黑乐谱窗口**：cyber-night 1 s 窗口（17,655 个 NoteOn）A 模式调度相位抖动 p95 0.018 ms、最大 0.052 ms，late=0、队列峰值 616/65,536、0 丢弃/0 欠载；tau2.5.9 0.5 s 窗口（179,697 个 NoteOn，约 38 万条通道消息）在安静复跑的 3 轮中 late=0、0 丢弃/0 欠载、调度相位抖动 p95 0.022 ms、p99 0.038 ms，渲染 p95 约 3.4 ms；高密度下若主机后台竞争导致渲染超时会重新出现 late/欠载（见 §5 异常样本），这属于吞吐不足，不是时钟映射问题。
5. **C 层实际 Prelude 到达间隔采集被本机权限阻塞**：监听器已实现并用独立 raw CoreMIDI 发送端验证（10 ms 间隔到达 p50 9.999 ms / p95 10.015 ms / max 10.036 ms）；但本机 `AXIsProcessTrusted()==false`，`osascript` 无辅助访问权限，无法在 Prelude 的 Port Settings 里选择虚拟监听端口，也无法自动点击打开测试 MIDI。未修改 Prelude；实际 Prelude 到达间隔需要用户按 §6 命令在 Prelude 里选择 `Yinhe Timing Probe` 后补测。
6. **固定延迟换取稳定节奏**：修复引入固定输入延迟补偿，而非每批重置时间原点；代价是固定延迟增加。null 输出输入补偿 1536 帧（32.0 ms）+ 限幅器 3.04 ms = 实测输入到 PCM 固定延迟约 35.04 ms；真实 CoreAudio 设备输入补偿 1947 帧（40.56 ms，回调观测播放提前量 667 帧、回调消费 256 帧）+ 限幅器 3.04 ms = 约 43.60 ms（算法时间轴口径，不是声学回环实测）。换来的是跨批节奏抖动降低约两个数量级。

## 2. Prelude v0.2.1 发送端事实（只读分析，未修改）

从 `/Applications/Prelude.app`（v0.2.1）及对应源码确认：

- `src/application.rs`：`TICK_INTERVAL_MS = 20`，`glib::timeout_add_local(20ms, ...)` 周期回调；`State::Playing` 时调用 `engine.tick()`，随后对返回的每条事件调用 `send_event`。
- `src/engine.rs::tick()`：以 `start`（`play()` 时的 `Instant::now() - elapsed`）为时间原点，收集所有 `event_time <= now` 的事件并返回；`send_event` 通过 midir 逐条发送。
- 因而一个 tick 内到期的所有事件都在同一时刻发往端口；tick 间隔内的理论先后关系在发送端已丢失。间隔小于 20 ms 的事件会被合并到同一批，20 ms 定时器自身的唤醒抖动也会进入到达时间。计时基准只对 NoteOn 做测量，不尝试从到达时间反推丢失信息。

## 3. 根因与修复

### 3.1 旧实现的两个问题

1. **渲染提前量与事件时间轴错位**：`LiveClockProducer::begin_block` 给渲染块的 `block_frame` 是尚未渲染的 ring 未来帧（SoftSynth 预渲染目标 1024 帧）；事件到达时间按输出回调锚点映射到“当前播放时间轴”的帧。因此普通到达时刻映射出的目标帧总是早于待渲染块起点，`LiveEventScheduler::schedule_block` 判定为 late，把整批平移使最早一条落到当前块首。10 ms 间隔的事件每次落入哪个 256 帧块随到达相位变化，输出间隔在 5.33/10.67 ms 间抖动。
2. **输出时钟锚点不稳定**：
   - 旧 `AudioRingPlayer` 用 `Instant::now() + timing.playback_delay` 发布锚点，把回调线程唤醒/调度抖动带入主机时间↔输出帧映射。
   - `null` 输出线程旧实现每块 `sleep(block_duration)` 后处理，睡眠粒度误差逐块累计，输出时间轴比墙钟慢（实测 30 个 10 ms 事件只跨约 250 ms 输出帧时间，产生 -39 ms 累计漂移），污染离线时序测试。
   - cpal 桌面后端只传 `playback - callback` 延迟，未利用流的稳定播放时间戳；CoreAudio 的 `mHostTime` 到实际回调调用有调度偏移。
   - `poll_block` drain 入队时使用上一块的 `last_anchor` 映射新事件，再在当前块重新映射/判定。

### 3.2 修复方案

- **固定输入→输出延迟补偿**（`LiveEventScheduler::set_input_latency_frames`）：事件目标帧统一映射为 `anchor.frame_at(at) + input_latency_frames`，pending 中的未来事件保留绝对输出帧；补偿值每次变化时只重映射 pending，不按 drain 批次重建时间原点。
  - SoftSynth：`input_latency = TARGET_FRAMES(1024) + max(max_callback_frames, 256) + max_playback_delay_frames`；`max_playback_delay_frames` 记录回调观测到的“播放时刻相对当前墙钟”的历史最大提前量（向上取整，单调不减），回调帧数取历史最大消费帧数。
  - 工程 `AudioRenderer`：用当前 ring 目标（播放 4096 / 预览 512–1024）、渲染块长 512、回调帧数与同一播放延迟记录计算固定延迟并下发；`LiveSynth`/`AudioEngine` 共享同一调度器实现。
- **稳定输出时钟**：
  - `audio_out::OutputTiming` 增加 `playback_instant: Option<Instant>`。cpal 后端在流创建后用 `StreamTrait::now()` 与 `Instant::now()` 校准一次 `StreamInstant ↔ Instant`，回调直接用硬件播放时间戳 `ts.playback` 换算 `playback_instant`（不再每次取 `Instant::now()`）。
  - `AudioRingPlayer`/工程流回调优先使用 `playback_instant` 发布输出锚点；播放延迟记录改为 `playback_instant - now`，覆盖 cpal 硬件回调时间戳与回调墙钟之间的偏移。
  - `null` 输出线程改为绝对 deadline 推进，并显式按固定块步进逻辑 `playback_instant`；不再用 `sleep(block_duration)` 累计误差。
  - `LiveInputPipeline::poll_block` 在 drain 新事件前先把当前块锚点写入调度器，事件立即用当前块锚点映射。
- **回归保护**：`live_timeline` 新增 `fixed_latency_maps_events_before_render_block_boundary`（0/10/17/50 ms 事件在 1536 帧补偿下不被平移、late=0）与 `playback_delay_and_callback_frames_track_monotonic_max`。

### 3.3 基准工具（A/B/C/D）

`crates/yinhe-audio/examples/soft_synth_timing.rs`：

```sh
# A：独立发送子进程高精度按理论时间发送
target/release/examples/soft_synth_timing \
  --sender-kind a --scenario fixed --interval-ms 10 --duration 2 --output null

# B：模拟 Prelude 20ms tick 批量发送
target/release/examples/soft_synth_timing \
  --sender-kind b --scenario fixed --interval-ms 17 --duration 2 --prelude-tick-ms 20

# 密度（同时发声的音符数）与真实设备输出
target/release/examples/soft_synth_timing \
  --sender-kind a --scenario fixed --interval-ms 10 --notes-per-event 32 --duration 2
target/release/examples/soft_synth_timing \
  --sender-kind a --scenario fixed --interval-ms 10 --duration 2 --output device

# 真实黑乐谱片段
target/release/examples/soft_synth_timing \
  --sender-kind a --scenario midi \
  --midi /Users/jieneng/Music/MIDIs/cyber-night.mid --start-sec 177.65 --duration 1 \
  --sf /Users/jieneng/Music/Soundfonts/GeneralUser-GS.sf2 --output null

# D：引擎内部播放参考（LiveSynth 直接按输出块时钟调度，不经 CoreMIDI/线程调度）
target/release/examples/soft_synth_timing --internal-ref --interval-ms 10 --duration 2

# C：独立监听 CoreMIDI 到达间隔（在 Prelude Port Settings 中选择该虚拟端口）
target/release/examples/soft_synth_timing --listen --listen-duration 10 --port "Yinhe Timing Probe"
```

- 固定间隔使用程序内置 `click.sfz`（5 ms 一次性采样、128 个固定音高 region、`loop_mode=no_loop`）；避免采样重叠和音高拉伸影响 PCM 起音检测。PCM 起音检测为阈值上升沿 + 1 ms 静音保持；同时发声的多个音符按调度帧（48 帧容差）合组对应一个 PCM 冲激。
- 每条到达记录由生产 `SoftSynthService` 的探针 API（`SoftSynthService::start_with_output_and_probe`）记录：CoreMIDI 原始时间戳/映射 `Instant`、调度器 requested/scheduled frame 与 late frames、渲染块实际输出 PCM、每块渲染耗时/ring 占用；探针仅基准启用，生产路径为 `None`。SoundFont 采样与首块延迟不参与生产探针开销。
- 指标定义：`interval_err_ms` 为相邻观测间隔减理论间隔；`phase_residual_ms` 为每个观测时刻减参考时刻后去掉固定偏移（中位数）的绝对残差，用于节奏抖动；`cumulative_drift_ms` 为首末观测跨度减首末理论跨度；`fixed_latency` 为补偿 + PCM 相对调度固定延迟（限幅器 3 ms 前瞻）；`queue/dropped/underrun/render/missed` 来自服务状态与逐块记录。
- D 参考模式使用 `LiveSynth` + 直接时间戳队列 + 显式 `LiveBlockClock`，不经过 CoreMIDI，也不含 `VolumeLimiter`（所以 PCM 起音相对调度仅约 0.042 ms = 2 帧包络起音）。

## 4. 修复前基线（同一基准、同一主机，null 输出，10 ms / 0.5 s）

| 指标 | 修复前 |
|---|---:|
| 事件数 / late | 50 / 100 条（Late batch 平移） |
| 调度 late_max_frames | 约 1390–1540 帧 |
| 调度 vs 理论 phase p50 / p95 / max | 1.667 / 3.000 / 3.000 ms |
| PCM vs 理论 phase p50 / p95 / max | 1.635 / 2.970 / 3.031 ms |
| PCM vs 理论累计漂移 | -4.625 ms |
| 渲染 p50 / p95 / max | 0.014 / 0.121 / 0.187 ms |
| 欠载 / 丢弃 / 溢出 | 0 / 0 / 0 |

注：该基线采集时 `null` 输出睡眠漂移已修正但固定延迟补偿与稳定锚点尚未启用；它已包含旧调度器的块首平移与锚点抖动两项问题。修复后同条件和 2 s / 5 轮结果见下。

## 5. 修复后实测

### 5.1 A 模式：固定间隔（null 输出，2 s，每项 1 轮；另对 10 ms 做了 5 轮）

| 间隔 | 单元 | PCM detected | 输出 vs 理论 phase p50 / p95 / max (ms) | 累计漂移 (ms) | 输出 vs 发送 phase p95 / max (ms) | 发送 vs 理论 p95 / max (ms) | late | 欠载 |
|---:|---:|---:|---|---:|---|---|---:|---:|
| 10 ms | 200 | 200 | 0.000 / 0.021 / 0.042 | -0.021 | 0.021 / 0.042 | 0.000 / 0.002 | 0 | 0 |
| 17 ms | 118 | 118 | 0.000 / 0.021 / 0.021 | -0.042 | 0.021 / 0.021 | 0.001 / 0.014 | 0 | 0 |
| 50 ms | 40 | 40 | 0.000 / 0.021 / 0.021 | 0.000 | 0.021 / 0.021 | 0.004 / 0.007 | 0 | 0 |

10 ms 5 轮复测（同条件）：输出 vs 理论 phase p50 中位 0.000 ms / 最差 0.021；p95 中位 0.021 / 最差 0.021；max 中位 0.042 / 最差 0.771（一次孤立主机尖峰）；累计漂移中位 0.021 / 最差 0.062 ms；所有轮次 late=0、drop=0、underrun=0。

### 5.2 B 模式：模拟 Prelude 20 ms 批量（null 输出，2 s）

| 间隔 | 单元 / PCM 冲激 | 输出 vs 理论 phase p50 / p95 / max (ms) | 输出 vs 发送 phase p50 / p95 / max (ms) | 发送 vs 理论 phase p50 / p95 / max (ms) | 累计漂移 (ms) | late / 欠载 |
|---:|---:|---|---|---|---:|---|
| 10 ms | 200 / 101 | 5.010 / 5.073 / 5.073 | 0.009 / 0.030 / 0.058 | 4.981 / 5.050 / 5.059 | 10.000 | 0 / 0 |
| 17 ms | 118 / 101 | 5.000 / 9.042 / 9.958 | 0.020 / 0.032 / 0.049 | 5.000 / 9.001 / 10.000 | 10.979 | 0 / 0 |
| 50 ms | 40 / 40 | 5.000 / 5.021 / 5.063 | 0.001 / 0.021 / 0.062 | 4.994 / 5.009 / 5.009 | 9.979 | 0 / 0 |

10 ms 5 轮复测中位：输出 vs 理论 p50 5.010 / p95 5.031 / max 5.052 ms，累计漂移 10.000 ms，late=0、欠载=0、drop=0；其中 1 轮受后台负载影响出现 late=6、欠载 2304 帧、漂移 30.021 ms（异常样本，不作为常态结论；环境为共享开发机）。**输出 vs 发送始终约 0.02–0.06 ms p95**，证明抖动来自发送端 20 ms 批量量化，而不是 Yinhe 的跨批调度。

### 5.3 同时发声密度（A/B，10 ms 间隔，2 s，null）

| 模式 | 每拍音符数 | PCM detected / 单元 | 输出 vs 理论 phase p50 / p95 / max (ms) | 输出 vs 发送 phase p95 / max (ms) | 渲染 p95 (ms) | late / 欠载 |
|---|---:|---:|---|---|---:|---|
| A | 1 | 200 / 200 | 0.000 / 0.021 / 0.042 | 0.021 / 0.042 | 0.071 | 0 / 0 |
| A | 8 | 200 / 200 | 0.000 / 0.021 / 0.062 | 0.021 / 0.060 | 0.114 | 0 / 0 |
| A | 32 | 200 / 200 | 0.000 / 0.021 / 0.042 | 0.021 / 0.042 | 0.135 | 0 / 0 |
| B | 1 | 101 / 200 | 5.010 / 5.073 / 5.073 | 0.030 / 0.058 | 0.127 | 0 / 0 |
| B | 8 | 101 / 200 | 5.010 / 5.010 / 5.031 | 0.028 / 0.042 | 0.248 | 0 / 0 |
| B | 32 | 101 / 200 | 5.219 / 5.281 / 5.281 | 0.030 / 0.544 | 0.520 | 0 / 0 |

B 模式下 10 ms 间隔的两拍被合并进同一 20 ms tick，因此 200 个理论起音产生 101 个 PCM 冲激；`output vs sender` 仍保持亚毫秒说明合并是发送端造成的。

### 5.4 真实 CoreAudio 设备输出（2 s，null 对比用同一 click 音色）

| 模式 | 输出 vs 理论 phase p50 / p95 / max (ms) | 输出 vs 发送 phase p95 / max (ms) | 输入补偿帧 / ms | 限幅固定延迟 ms | 总输入→PCM ms | late | 欠载帧 / 回调 |
|---|---|---:|---:|---:|---:|---:|---|
| A 10 ms | 0.000 / 0.021 / 0.042 | 0.021 / 0.042 | 1947 / 40.56 | 3.042 | 43.60 | 0 | 0 / 0 |
| B 10 ms | 5.167 / 5.208 / 5.208 | 0.030 / 0.052 | 1947 / 40.56 | 3.042 | 43.60 | 0 | 0 / 0 |

设备回调观测 `output_callback_frames=256`、`output_playback_delay_frames=667`（13.9 ms，含 CoreAudio 回调时间戳相对墙钟的偏移）；服务按公式得到 `input_latency_frames=1024+256+667=1947`。若沿用旧逻辑只加 cpal 的 `playback - callback`（约 7.5 ms）会少 256 帧左右，仍会出现 200 余帧迟到（实测已复现并修正）。

### 5.5 D 模式：引擎内部参考（LiveSynth，2 s）

| 间隔 | 单元 / PCM | 输出 vs 理论 phase p50 / p95 / max (ms) | 累计漂移 (ms) | PCM 相对调度固定延迟 (ms) | 渲染 p95 (ms) |
|---:|---:|---|---:|---:|---:|
| 10 ms | 200 / 200 | 0.000 / 0.000 / 0.000 | 0.000 | 0.042 | 0.038 |
| 17 ms | 118 / 118 | 0.000 / 0.000 / 0.000 | 0.000 | 0.042 | 0.069 |
| 50 ms | 40 / 40 | 0.000 / 0.000 / 0.000 | 0.000 | 0.042 | 0.029 |

D 不含 CoreMIDI 与 limiter，起音相对调度固定偏移为 2 帧（约 0.042 ms）包络起音；它验证调度器本身可以做到逐样本准确，进一步佐证 A/B 的剩余抖动来自发送端/回调时钟与固定延迟口径，而非调度算法。

### 5.6 真实黑乐谱（GeneralUser-GS.sf2，默认 per-key=4、max_voices=14336，null）

| 场景 | 模式 | NoteOn 单元 | 调度 vs 理论 phase p50 / p95 / max (ms) | 调度 vs 发送 phase p95 / max (ms) | 发送 vs 理论 p95 (ms) | late | 队列峰值 / 容量 | 丢弃 / 溢出 / panic | 欠载 | 渲染 p50 / p95 / max (ms) | missed |
|---|---|---:|---|---|---:|---:|---|---|---|---:|---:|---:|
| cyber-night @177.65s / 1s | A | 17,655 | 0.008 / 0.018 / 0.052 | 0.018 / 0.052 | 0.018 | 0 | 616 / 65,536 | 0 / 0 / 0 | 0 | 0.803 / 1.358 / 11.089 | 1 / 249 |
| cyber-night @177.65s / 1s | B | 17,655 | 4.835 / 9.375 / 10.039 | 0.071 / 0.171 | 9.430 | 0 | 1,517 / 65,536 | 0 / 0 / 0 | 0 | — / 3.328 / 4.080 | 0 / 246 |
| tau2.5.9 @321s / 0.5s（安静 3 轮代表轮） | A | 179,697 | 0.007 / 0.022 / 0.067 | 0.022 / 0.067 | 0.000 | 0 | 5,657–5,759 / 65,536 | 0 / 0 / 0 | 0 | 1.98 / 3.41 / 4.05（一轮 max 11.6） | 0–1 / 171–175 |
| tau2.5.9 @321s / 0.5s | B | 179,697 | 4.802 / 9.219 / 9.956 | 0.190 / 0.428 | 9.412 | 0 | 18,531 / 65,536 | 0 / 0 / 0 | 0 | — / 4.426 / 7.550 | 1 / 177 |

异常样本：tau 同一命令在一次后台负载时段出现 late 20,203、队列峰值 18,531（对应 B 场景为 18,531；A 异常轮 11,083）、欠载 1024 帧、19 个 missed block，渲染 p95 6.711 ms；随后安静复跑 3 轮全部 late=0/欠载=0，p95 3.4 ms。该现象符合“吞吐不足”分类（渲染超时→ring 欠载→迟到），不是固定延迟映射错误。GM 音色下真实 MIDI 的连续重叠输出无法像 click 采样那样逐个识别 PCM 起音，因此只对调度帧/吞吐做统计；PCM 起音表均来自一次性 click 音色。

### 5.7 C 层监听器

- 自测：监听 `Yinhe Timing Probe Test...`，独立 raw sender 以 10 ms 间隔发 50 个 NoteOn；到达原始间隔 p50=9.999 ms、p95=10.015 ms、max=10.036 ms，raw 与映射 `Instant` 跨度漂移约 5.7e-10 ms。
- 实际 Prelude：**受阻（未测）**。本机无法授权辅助访问（`AXIsProcessTrusted` 为 false，`osascript` 报“不允许辅助访问”），不能自动打开 Prelude 的 Port Settings 选择虚拟目的端；未修改 Prelude。补测命令：

```sh
target/release/examples/soft_synth_timing --listen --listen-duration 15 --port "Yinhe Timing Probe"
# 另一处启动 Prelude v0.2.1，打开含已知间隔音符的 MIDI（如 10/17/50ms），
# 在 Port Settings 选择 "Yinhe Timing Probe"，播放后读取 JSON 的 raw_interval_ms。
```

### 5.8 Tracy 阶段归因与埋点检查

`cargo build --release -p yinhe-audio --example soft_synth_timing --features tracy` 后按客户端先启动、等待 8086 端口、`tracy-capture -o ... -s 4` 采集 tau 0.5 s 窗口（trace 1.26 s，1,890 zones，8 个命名 zone）：

| Zone | 次数 | 总耗时 | 平均 / 最大 |
|---|---:|---:|---:|
| `SoftSynth::RenderBlock` | 236 | 326.36 ms | 1.383 / 3.866 ms |
| `LiveSynth::RenderMixed` | 206 | 317.09 ms | 1.539 / 3.772 ms |
| `Synth::RenderRange` | 151 | 315.71 ms | 2.091 / 3.760 ms |
| `Synth::VoiceFrames` | 777 | 256.09 ms | 0.330 / 2.786 ms |
| `LiveSynth::InputSchedule` | 206 | 8.11 ms | 0.039 / 0.147 ms |
| `SoftSynth::PushRing` | 236 | 0.21 ms | 0.001 / 0.007 ms |

所有埋点均为每块/每段粗粒度 Zone（`Synth::VoiceFrames` 按并行 voice 分片），没有逐音符/逐事件 Zone；关闭 feature 时零开销。该 trace 用于阶段归因，不作为关闭 Tracy 的最终基准；最终数值均来自普通 release 构建。探针模式（仅基准传入 probe）在每事件/每块记录时会有 Mutex 开销，生产服务 probe=`None` 无此路径。

## 6. 如何解读四类现象

- **固定延迟**：看 `fixed_latency.input_compensation_ms + pcm_onset_delay_ms`；固定延迟变化不应伴随 `phase_residual` / `interval_err` 恶化。
- **节奏抖动**：看 `phase_residual_ms`（去固定偏移后的 p95/p99/max）与 `interval_err_ms`；A 模式修复后 p95 低于 0.1 ms。
- **发送端丢失**：看 `coremidi.sender_vs_theory` 与 `pcm.onset_vs_sender` 的对比；B 模式理论侧 p95 约 5–9 ms，而相对发送侧 p95 仅 0.02–0.03 ms。
- **吞吐不足 / 音频欠载**：看 `late_events/late_frames`、队列峰值/丢弃/溢出/panic、渲染 p95/p99/max 与 `missed_blocks`、`underrun_frames/underrun_callbacks`。渲染 miss 可能先于设备欠载出现；真实设备欠载以输出 ring 补零统计为准。

## 7. 未覆盖与边界

- 实际 Prelude MIDI 到达采集因本机辅助访问权限受阻，未得到真实 Prelude 数据；C 监听工具本身已用 raw sender 验证。
- 真实黑乐谱使用 GeneralUser-GS.sf2、连续重叠声音，无法逐 NoteOn 测量 PCM 起音；PCM 起音/固定延迟的逐事件证据来自一次性 click 音色。
- CoreAudio 的“总输入→PCM 固定延迟”是主机时间戳/输出时间轴口径，未做声学回环或硬件 loopback 测量；设备实际声学延迟仍可能包含系统报告之外的固定量。
- 未测 Android/iOS/Windows/Linux；工程 `AudioRenderer` 已接入同一固定延迟补偿，但本轮 D 参考是 `LiveSynth` 引擎内部参考，不是桌面工程播放的端到端录音验收。
- 共享开发机存在后台负载，表中已保留异常样本；B 模式 5 轮中 1 轮出现 late/欠载与 30 ms 漂移，不能当作稳定能力上限。
