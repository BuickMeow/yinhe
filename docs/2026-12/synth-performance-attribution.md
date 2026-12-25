# CpuSynth 高复音性能归因（Starry Studio Grand，M5）

日期：2026-12-25
环境：Apple M5，macOS 27.3，`--release`，48 kHz，256 帧块（截止 5.333 ms）
代码：`crates/yinhe-audio/examples/realtime_synth_bench.rs`（本轮扩展了 `--breakdown`、
`--threads`、`--gate-ms`、`--keys`、`--key-mode`、`--rounds`、`--force-segmented`）
音色：Starry Studio Grand v2.7（No Hammer SFZ），默认 16 通道、全局上限 14336、每键 4。
所有数据来自 `cpu_synth` 的 opt-in 诊断计时（`set_prof_timing(true)`），生产默认关闭。
主机为共享开发机，后台编译/应用负载会引入孤立长尾；表中同时给出 p50/p99/max 与
重复轮次，不把单次结果当绝对值。

## 1. 现象与基线

优化前（提交 `e6373d47` 的实时合成基准）：

| 场景 | realtime_x | 峰值 voice | 超时块 | p50 / p99 / max (ms) |
|---|---:|---:|---:|---|
| Starry 短音 5k 音符/s，1s | 2.08x | 3136 | 0/188 | 2.86 / 4.05 / 4.34 |
| Starry 短音 7.5k 音符/s，1s | 0.75x | 3908 | 136/188（72.3%） | 8.20 / 11.23 / 11.54 |
| Starry 短音 10k 音符/s，1s | 0.57–1.17x | 3910 | 61–160/188 | 10.19 / 13.51 / 14.12 |
| tau2.5.9 @321s 1s 窗口 | 1.55x | 4018 | 0/188 | 3.43 / 4.64 / 5.03 |
| tau2.5.9 @321s 3s 窗口 | 0.96x | 5030 | 272/563（48.3%） | 5.27 / 10.71 / 28.83 |
| 2048 长音持续 1s | 6.53x | 2048 | 0/188 | 0.80 / 1.53 / 3.89 |

疑问：5000→7500 音符/s 只增加 50% 事件、25% 活跃 voice，耗时却涨 3–4 倍；
2048 长音 0.8 ms/块，3908 短音相关 voice 却 8–10 ms/块。

## 2. 逐项实验（优化前的归因证据）

做法：固定 Starry / 48 kHz / 256 帧，逐项只改一个条件，打开 `--breakdown` 记录
`render_ms`、`par_ms`（voice 并行渲染墙钟）、`reduce_ms`、`note_on_ms`、`note_off_ms`、
`segments`（每块按事件切出的渲染段数）、`voice_calls`（段数 × voice）、`voice_frames`
（段帧数 × voice）与每块分位。

### 2.1 事件切段 × 活跃 voice（核心变量）

| 实验（1 s） | segments | voice_calls | render/par (ms) | realtime_x | 超时块 |
|---|---:|---:|---:|---:|---:|
| 短音 5k | 5,130 | 10.8M | 424 / 390 | 2.36x | 2/188 |
| 短音 7.5k | 15,000 | 43.5M | 1460 / 1332 | 0.69x | 123/188 |
| 短音 10k | 10,135 | 31.2M | 818 / 726 | 1.23x | 48/188 |
| 短音 7.5k，gate 1000 ms（长按不释放） | 7,520 | 21.8M | 1349 / 1239 | 0.74x | 137/188 |
| 短音 7.5k，仅 1 组键（活跃 voice≈64） | 15,000 | 1.32M | 220 / 185 | 4.56x | 1/188 |
| 长音 3904（整块无事件切段） | 189 | 0.74M | 297 / 286 | 3.35x | 0/188 |
| 长音 2048 | 189 | 0.39M | ~80–130 | 6.5–7.8x | 0/188 |

结论：

1. **5k→7.5k 的悬崖不是单纯的复音渲染量。** 活跃 voice 只从约 3136 涨到 3908
   （+25%），但每块事件数翻倍（27→80 段/块），`voice_calls` 涨 4 倍，耗时涨 3.4 倍。
2. **固定每段/每 voice 调用成本压过逐帧成本。** gate≈1 s 的长按实验把 NoteOff 移出
   热点（`note_off_ms=0`、`due_release_ms=0`），segments 减半、voice_frames 相同
   （≈140M），耗时几乎按 `voice_calls` 一比一减半：说明主要成本是每次切段把全部
   voice 重新调用一遍（cache/状态重扫、函数固定开销、Rayon 分段派发），不是
   release 采样或 NoteOff 处理。
3. **活跃 voice 是乘数。** 同样 7.5k 事件/s，仅 64 个 voice 时 0.22 s（4.56x），
   3900 个 voice 时 1.46 s（0.69x）：事件数 × voice 数决定成本。
4. **Rayon 不是主因。** 7.5k 时单线程 4.15 s，4 线程 1.46 s（约 2.8 倍加速）；
   并行收益正常，问题在于总工作量被事件切段放大了 40 倍。段越小，`render_block`
   的固定成本（`env_slice`、LFO 重算、借用/scratch/归约与 cache 重载）越无法摊薄。
5. **长音 3904 与短音 3900 的差距**来自事件切段后的重复调用：长音每块只有 1 段
   （188 段/s，0.74M 次 voice 调用），短音 7.5k 有 15000 段/s、43.5M 次调用。

### 2.2 其他可能因素排查

| 怀疑点 | 实验 | 结果 |
|---|---|---|
| Release Trigger 释放采样 | Starry（No Hammer）主预设仅 include `Extensions/Release/Key Default`，其中没有 `trigger=release` 区域（Pedal 扩展才声明且未 include） | `note_off_ms`+`due_release_ms` 合计 0.5–1.5 ms/s（<0.3% 渲染耗时），**不是瓶颈**；合成 SFZ 的 `trigger=release` 层另由等价性测试覆盖 |
| NoteOn / NoteOff / voice 构造 | `--breakdown` 的 `note_on_ms`（含 select/new）、`note_off_ms` | 7.5k 时 10 ms / 1.5 ms，合计约 1%，不是主因 |
| 每键淘汰 / 全局淘汰 | 7.5k：`--per-key 1 / 4 / 8` → 峰值 voice 976 / 3903 / 5266，0 超时、耗时随 voice 线性（13.6x / 5.2x / 4.6x）；`--max-voices 2048` 时 7.9x、全局淘汰 5124 次 | 淘汰本身不慢，但它决定活跃 voice 上限（默认 4/键 → ~3900） |
| 同键 / 随机键 | 7.5k `--keys 1`（64 voice）56.7x；`--key-mode same`（64 voice）51.2x；`--key-mode cycle`（3903 voice）5.2x；`--key-mode random`（3259 voice）4.9x，偶发孤立块尖峰 | 同键重音不做批处理时主要省的是活跃 voice 数；随机键与轮转键中位耗时接近 |
| 单线程 / 多线程 | 7.5k：`--threads 1` 1.79x（p50 3.77ms），2 线程 3.26x（2.06ms），4 线程 5.17x（1.18ms） | 并行扩展正常；4 线程已接近线性（受主线程/内存带宽约束） |
| 冷启动 / 预热 | 同一进程 `--rounds 2`：第 1 轮 5.17x（p99 1.47ms），第 2 轮 5.61x（p99 1.39ms）；首次 loading 解析 0.6–1.2s 属于加载期 | 块渲染本身无明显冷启动问题；首次加载/线程池启动在加载阶段完成 |
| 采样访问 / LFO / 分段固定开销 | 见下节 LFO 缓存改造 | 每个事件分段都重算每个 voice 的 `refresh_lfo`（sin+powf），贡献约 35% 耗时 |

## 3. 实施的两项算法改进

### 3.1 LFO 网格单元缓存

原实现每个事件分段在 `render_block` 里都调用 `refresh_lfo`，同一 64 帧 LFO 网格
内的多个分段重复做 `sin` + `powf`（Starry 带 `amplfo_depth/freq`），同时网格值随
分段起点漂移（违反文件注释里"块长与分段边界都不影响结果"的不变量）。

改为按 `lfo_frames / 64` 单元缓存：只有当 voice 进入新单元时在单元起点重算一次，
同单元的后续分段/跨块调用复用 `lfo_gain`。对 SFZ 生效（SF2 ModEnv/LFO 保持原路径，
避免影响其逐段推进语义）。回归：`lfo_grid_output_is_independent_of_block_size`
断言同一音符在 64 / 100 / 256 帧块长下输出逐样本一致（含非 64 倍数分段）。

效果（7.5k 短音，`--force-segmented` 固定走切段路径，保证对照口径一致）：

| | render_ms | par_ms | p50 / p99 (ms) | realtime_x |
|---|---:|---:|---|---:|
| 优化前（e6373d47 附近，未缓存 LFO） | 1458 | 1332 | 6.84 / 22.44（含系统负载） | 0.69x |
| 仅 LFO 缓存、仍切段 | 953 | 869 | 5.88 / 7.19 | 1.05x |

### 3.2 仅 NoteOn/NoteOff 块的整块 voice 渲染

分析表明切段的主要成本是"每个事件把所有历史 voice 重调一遍"，于是对**不含控制
事件**的块走整块路径：

- 块首按时间顺序一次性派发本块全部 NoteOn/NoteOff（有 Control/CC/弯音时仍走原
  逐段路径，保持控制事件语义不变）；
- 新 voice 用 `start_offset` 在块内起音；
- NoteOff 释放改为 voice 上的延迟释放帧（`deferred_release_frame`），块末整块
  `render_block` 在到达该帧时 `signal_release`，之前正常发声；
- 每键上限/`off_by`/`exclusiveClass` 触发的淘汰改为延迟 kill 帧
  （`deferred_kill_frame`），此前正常发声、到帧后 1ms 淡出；
- 合批 voice（`dup`）的 NoteOff 降幅按帧记录 `dup_steps`，到对应帧才改变增益；
- 有限 `end_sample`、`trigger=release` 释放层、每键限制、同帧合批与原来共用同一套
  `render_block`/`spawn_release_layers` 逻辑；
- SF2/CC/踏板控制事件块继续走逐段路径，避免改变控制语义。

代价：`CpuVoice` 新增 2 个 `u32`/偏移字段与 `lfo_cell`、`dup_steps`（约 +40B/voice；
14336 声部上限约 +0.6 MB/实例，远小于 Starry 采样 474 MB）。`dup_steps` 只在
合批 voice 收到延迟 NoteOff 时写入，正常路径为空 Vec。

回归：`note_only_fast_path_matches_segmented_path` 用同一组事件（含 LFO、有限
`end_sample`、trigger=release 层、同键重音、同帧合批、每键上限淘汰、跨块 NoteOff）
分别走整块路径与"每块注入无害 CC20 强制切段"路径，逐块比对输出，**max_diff = 0
（逐样本一致）**。

## 4. 优化后结果（同一台 M5，安静负载时段）

### 4.1 短音流（Starry，1s，整块路径）

| 场景 | 峰值 voice | realtime_x | 超时块 | p50 / p99 / p99.9 / max (ms) |
|---|---:|---:|---:|---|
| 5k 音符/s | 3136 | 6.76x | 0/188 | 0.93 / 1.17 / 1.60 / 1.60 |
| 7.5k 音符/s | 3903 | 5.17–5.61x | 0/188（两轮） | 1.18 / 1.39–1.56 / 1.45–1.84 / 1.45–1.84 |
| 10k 音符/s | 3910 | 4.94x | 0/188 | 1.25 / 1.50 / 1.50 / 1.50 |
| 7.5k 音符/s，`--force-segmented` 对照 | 3903 | 1.05x | 118/188（62.8%） | 5.88 / 7.19 / 7.20 / 7.20 |
| 7.5k，gate 1000ms | 3909 | 5.09x | 0/188 | 1.28 / 1.88 / 1.92 / 1.92 |
| 7.5k，仅 1 组键 / 同键模式 | 68 | 56.7x / 51.2x | 0/188 | 0.08 / 0.13 |
| 7.5k，per-key 1 / 8 | 980 / 5266 | 13.6x / 4.60x | 0/188 | 0.40 / 1.29 |
| 7.5k，max-voices 2048 | 2088 | 7.89x | 0/188 | 0.74 / 0.85 |
| 7.5k，单线程 / 2 线程 / 4 线程 | 3903 | 1.79x / 3.26x / 5.17x | 0/188 | 3.77 / 2.06 / 1.18 |

优化后 7.5k 的耗时分解（`render=192ms`）：`par=181ms`（voice 并行渲染）、
`reduce=3ms`、`block_end=4ms`、`note_on=2ms`、`note_off=0.2ms`、`residual=1.6ms`；
segments 从 15000 降到 188，voice_calls 从 43.5M 降到 0.52M，voice_frames 约 132M
（每帧约 1.3–1.4 ns/voice，不再是按事件重复重扫）。

### 4.2 长音与真实曲目

| 场景 | realtime_x | 超时块 | p50 / p99 / max (ms) |
|---|---:|---:|---|
| 2048 长音 1s | 7.77x | 0/188 | 0.69 / 0.96 / 1.46 |
| 3904 长音 1s | 4.23x | 0/188 | 1.29 / 1.59 / 2.60 |
| tau2.5.9 @321s 1s 窗口（76.1 万消息） | 2.37x | 0/188 | 2.21 / 2.97 / 3.19 |
| tau2.5.9 @321s 3s 窗口（245.6 万消息） | 2.25x | **0/563** | 2.19 / 5.06 / 5.23 |
| cyber-night @177.65s 1s | 9.85x | 0/188 | 0.56 / 0.79 / 0.85 |
| 10 万同采样 NoteOn 爆发 | 3.65x | 2/188（首块 34.56ms） | 1.31 / 1.44 / 34.56 |
| GM SF2 5k 音符/s | 6.01x | 0/188 | 1.03 / 1.29 / 4.71 |
| simple 单采样 1M 音符/s | 9.35x | 0/188 | 0.56 / 0.59 / 0.63 |

tau 1s/3s 仍有约 6.5 段/块（`segments=1221/3678`），因为窗口中混有控制事件，
含控制事件的块仍走逐段路径；这是下一步可继续优化的地方（按通道/仅受控 voice 切段，
或把 CC/Program 也做成 voice 级延迟事件），但本轮已从 272/563 超时降到 0 超时。

## 5. 未解决与边界

1. **10 万同采样 NoteOn 爆发**仍有单块 ~34ms 尖峰：同帧创建/淘汰 10 万个 voice，
   `voices` 数组一次性 push 并渲染刚被 kill 的 1ms 淡出层；这不是稳态吞吐问题，
   后续可由自适应复音预算/起音筛选、或延迟淘汰/复用 voice 池进一步吸收。
2. **含控制事件的块仍走逐段路径**：tau 3s 的 p99 5.06ms 已接近 5.33ms；随机键
   在后台负载高时会偶发孤立尖峰（p99.9 8–11ms），需要更稳定的线程调度/CPU 预留，
   以及下一步把 CC/PB/Program 调度也按 voice/通道局部化。
3. 本基准仍不含工程通道 DSP、混音台、limiter、插件、CoreMIDI 往返/CoreAudio 设备
   欠载；C/D 层端到端实验见下一份文档。
4. 性能数字对后台负载敏感；本文数字为 2026-12-25 安静时段的 release 构建结果，
   复测请用 `target/release/examples/realtime_synth_bench --breakdown`。
