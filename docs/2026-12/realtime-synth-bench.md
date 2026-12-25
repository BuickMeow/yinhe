# CpuSynth 实时合成流基准（48 kHz / 256 帧）

日期：2026-12-25
环境：Apple M5，macOS 27.3，rustc 1.100.1，`--release`
代码：`crates/yinhe-audio/examples/realtime_synth_bench.rs`

## 测什么

在内存中按真实时间线投递**显式 NoteOn/NoteOff**（`end_sample = u64::MAX`，走与实时
MIDI 输入一致的 `CpuSynth` 路径）到 `CpuSynth::render_range`，每块 256 帧、48 kHz
（截止时间 5.333 ms）。暂不接 CoreMIDI/CoreAudio、不经过工程的混音台/限幅器，
用于先回答「合成内核自身能撑多少」。默认全局复音上限 14336、每键上限 4、线性插值。

指标：

- `missed_blocks`：单块事件派发 + `render_range` 耗时 > 5.333 ms 的块数；
- `block_ms p50/p99/p99.9/max`：逐块耗时；
- `realtime_x`：音频时长 / 总墙钟耗时（>1 才跟得上实时）；
- `voices peak` / `evicted_per_key` / `evicted_global`：声部与淘汰；
- `rss_mb`：进程峰值 RSS；`audio_peak`：输出峰值（无 limiter，只看是否非静音）。

运行方式：

```sh
cargo build --release -p yinhe-audio --example realtime_synth_bench
BIN=target/release/examples/realtime_synth_bench

$BIN --scenario short --sf starry --rate 5000 --duration 1 --block 256
$BIN --scenario midi --sf starry --midi "/Users/jieneng/Music/MIDIs/tau2.5.9.mid" --start-sec 321 --duration 1 --block 256
$BIN --scenario burst --sf starry --count 100000 --duration 1 --block 256
```

音色：`simple`（合成 440Hz 单采样 SFZ，全键映射，隔离引擎开销）、`gm`
（GeneralUser-GS.sf2）、`starry`（Starry Studio Grand v2.7，No Hammer SFZ）。

## 关键结果（48 kHz / 256 帧；不同轮次受系统负载影响有波动）

### 1. 短音符流（`short`，1ms gate，key/channel 轮转；持续 1 s）

| 音色 | 音符速率（音符/s） | 消息/s | realtime_x | 峰值 voice | missed_blocks | p50 / p99 / max (ms) |
|---|---:|---:|---:|---:|---:|---|
| simple SFZ | 1,000,000 | 2,000,000 | 2.36 | 73 | 0 | 2.19 / 3.44 / 3.72 |
| simple SFZ | 250,000 | 500,000 | 3.08 | 28 | 0 | 1.71 / 2.04 / 2.21 |
| GM SF2 | 1,000 | 2,000 | 6.97 | 658 | 1（孤立尖峰 6.59ms） | 0.81 / 1.29 / 6.59 |
| GM SF2 | 2,000 | 4,000 | 3.22 | 1327 | 3（孤立尖峰 15.6ms） | 1.65 / 7.16 / 15.63 |
| GM SF2 | 5,000 | 10,000 | 1.56 | 3091 | 19（10.1%） | 3.44 / 6.38 / 6.71 |
| GM SF2 | 7,500 | 15,000 | 0.62 | 3858 | 152（80.9%） | 9.16 / 12.85 / 18.57 |
| Starry SFZ | 500 | 1,000 | 22.46 | 350 | 0 | 0.23 / 0.39 / 0.41 |
| Starry SFZ | 1,000 | 2,000 | 13.48 | 700 | 0 | 0.41 / 0.68 / 1.78 |
| Starry SFZ | 2,000 | 4,000 | 6.90 | 1400 | 0 | 0.82 / 1.29 / 1.32 |
| Starry SFZ | 5,000 | 10,000 | 2.08 | 3136 | 0 | 2.86 / 4.05 / 4.34 |
| Starry SFZ | 7,500 | 15,000 | 0.75 | 3908 | 136（72.3%） | 8.20 / 11.23 / 11.54 |
| Starry SFZ | 10,000 | 20,000 | 0.57–1.17（两轮） | 3910 | 160/188 或 61/188 | 10.19 / 13.51 / 14.12（差轮） |

结论：短音符的瓶颈不是 note-on 速率本身，而是**释放尾音叠加后的活跃 voice 数**
（默认每键 4 组 × 16 通道 × 61 键 ≈ 3904 的理论上限）。Starry 在约 5k 音符/s 内
可零欠载；再往上瞬间填满每键复音上限与大量 `evicted_per_key`，耗时涨到 8–10ms/块。
GM SF2 在 1–2k 音符/s 偶发孤立块尖峰，5k 起明显超时。`simple` 单层音色在 1M
音符/s（2M 消息/s）仍有 2.36x 余量，说明内核事件循环/采样渲染本身有余量。

### 2. 其他合成压力场景（Starry SFZ，持续 1 s）

| 场景 | 参数 | 结果 |
|---|---|---|
| retrigger（同键重音） | 100,000 音符/s，1ms gate | 0 missed，2.52x，voices 峰值 24（每键上限截断），p99 3.46ms |
| sustain（长音） | 2048 个持续 1s 长音 | 0 missed，6.53x，峰值 2048 voices，p99 1.53ms；输出峰值 15.9（无 limiter） |
| pedal（持续踏板） | rate=5000 音符/s，CC64 全程踩下 | 0 missed，8.69x，峰值 248 voices |
| cc（密集 CC/PB） | 64 长音 + 100,000 msg/s CC/PB | 0 missed，1.93x，峰值 64 voices，p99 3.24ms |
| burst（同采样爆发） | 100,000 个 NoteOn 同采样 | 1 missed（首块 34.4ms），其后 0 missed，2.40x，峰值 3904 voices |

`burst` 证实瞬时同采样十万 NoteOn 会单块超时一次（34.4ms），但不能只看 max：
其余块仍可稳态；需要限声/自适应预算或接受该尖峰。当前 benchmark 不启用工程的
自适应复音预算（`AdaptiveVoiceBudget`），后者会把尖峰转成弱音筛选/声部淘汰。

### 3. 真实黑乐谱窗口（Starry SFZ，256 帧）

| 文件 / 起点 / 时长 | 消息数 | realtime_x | 峰值 voice | missed_blocks | p50 / p99 / max (ms) |
|---|---:|---:|---:|---:|---|
| tau2.5.9 321s / 1s | 761,015 | 1.55 | 4018 | 0 | 3.43 / 4.64 / 5.03 |
| tau2.5.9 321s / 3s | 2,456,380 | 0.96 | 5030 | 272/563（48.3%） | 5.27 / 10.71 / 28.83 |
| cyber-night 177.65s / 1s | 36,848 | 6.10 | 1615 | 0 | 0.86 / 1.61 / 1.79 |

关键结论：**同一段 tau 的 1 秒窗口（761k 消息/s）能零欠载地勉强过线
（p99 4.64ms，max 5.03ms < 5.33ms），拉长到 3 秒就降到 0.96x 并出现 48% 超时块。**
短时窗口不能外推为持续实时能力；最坏块（max 28.8ms）远大于平均/p99。
tau 1s 窗口的 RSS 约 757MB（含 MIDI 解析缓存），Star 首次加载约 478MB，加载约
0.6–1.3s（命中 keymap 缓存后第二次 0.2ms）。

## 观察与边界

1. **默认配置下的实际瓶颈是复音/释放堆积，不是 note-on 队列。** Starry 上 5k
   短音/s 就能零超时，但更容易的黑乐谱峰值（tau 3s 窗口 2.46M 消息/3s）会掉到
   0.96x；需要依赖自适应复音预算/每键层数/voice stealing 策略，或优化高复音
   渲染成本。
2. **块耗时尾部长。** 3s tau 的 p99 为 10.7ms、max 28.8ms；实时系统仅看平均/中位
   数会误判。必须按块计算 deadline miss 并保留 p99.9/max。
3. **`simple` 与 `starry` 差距主要来自采样层数/释放长度/滤波器**，不是事件处理。
4. 本基准不含工程通道 DSP/混音台/limiter、插件、CoreMIDI 往返、CoreAudio 回调
   欠载；也不含 `AdaptiveVoiceBudget`/力度忽略。下一步（路线第 3/4 步）应把这套
   压力负载接到 CoreMIDI 队列与真实 CoreAudio 256 帧流上，并加：
   队列峰值/溢出、事件迟到数量与迟到时间、实际设备欠载。
5. 数值存在运行间波动（系统负载/线程调度）；测试用 `--duration 1`，单项均 <120s。

## 2026-12-25 优化后复测（LFO 网格缓存 + Note 块整块渲染）

归因过程、对照实验与逐项证据见
[`synth-performance-attribution.md`](synth-performance-attribution.md)。基准新增
`--breakdown`（PROF_* 耗时分解）、`--threads`、`--gate-ms`、`--keys`、`--key-mode`、
`--rounds`、`--force-segmented`（强制逐段路径作对照）。

安静负载下同机 release 复测（48 kHz / 256 帧，默认 per-key 4）：

| 场景 | 优化前 realtime_x / 超时 | 优化后 realtime_x / 超时 | 优化后 p50 / p99 / max (ms) |
|---|---:|---:|---|
| Starry 短音 5k，1s | 2.08x / 0 | 6.76x / 0 | 0.93 / 1.17 / 1.60 |
| Starry 短音 7.5k，1s | 0.75x / 136 | 5.17–5.61x / 0 | 1.18 / 1.39–1.56 / 1.45–1.84 |
| Starry 短音 10k，1s | 0.57–1.17x / 61–160 | 4.94x / 0 | 1.25 / 1.50 / 1.50 |
| tau 1s 窗口 | 1.55x / 0 | 2.37x / 0 | 2.21 / 2.97 / 3.19 |
| tau 3s 窗口 | 0.96x / 272 | 2.25x / 0 | 2.19 / 5.06 / 5.23 |
| cyber-night 1s | 6.10x / 0 | 9.85x / 0 | 0.56 / 0.79 / 0.85 |
| GM SF2 5k 音符/s | 1.56x / 10.1% | 6.01x / 0 | 1.03 / 1.29 / 4.71 |
| simple 1M 音符/s | 2.36x / 0 | 9.35x / 0 | 0.56 / 0.59 / 0.63 |
| 100k 同采样爆发 | 2.40x / 首块 34.4ms | 3.65x / 首块 34.56ms（2/188） | 1.31 / 1.44 / 34.56 |

注意：`p99.9/max` 会受后台负载、当前随机键分布产生孤立尖峰；上表是安静时段结果，
不代表 CoreAudio 设备端到端欠载（见 C/D 实验结果）。优化后仍有两个已知边界：
含控制事件的块沿逐段路径（tau 3s 约 6.5 段/块），以及 100k 同采样爆发的首块尖峰。
