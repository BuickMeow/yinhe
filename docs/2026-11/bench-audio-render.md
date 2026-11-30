# 音频渲染基准

日期：2026-11-30
机器：Apple M5（Mac17,3），rayon 使用 4 个 P 核
采样率：48 kHz，块长 512 帧
音色：Starry Studio Grand v2.7（Studio Grand - Standard (No Hammer).sfz）
构建：`--release`

当前记录：优化前基线 + A（导出 1ms sleep）前后对比。B（dry-only 写）实测
无收益，已回滚。

## 目的

把"高音符数 / 高密度音符画 / 高密度漏斗"拆成可复现的两层测量：

- 内核层：排除 MIDI 解析、引擎派发、WAV 写盘，只看 voice 渲染成本。
- 端到端层：走真实 `ExportJob::step`，把限幅、WAV 写盘、进度锁都算进去；
  另设 `export_sleep` 变体模拟旧主循环的 1ms sleep。

所有基准都是 `#[ignore]` 测试，沿用仓库现有画像测试的风格，不引入 criterion。

## 运行

```sh
# 内核：sustain / short / funnel / dup
cargo test --release -p yinhe-synth --test bench_voice_kernel -- --ignored --nocapture

# 端到端：默认 synth,tau,cyber；bw 需要显式指定
cargo test --release -p yinhe-audio bench_export_matrix -- --ignored --nocapture
YINHE_BENCH_FIXTURES=synth,tau,cyber,bw \
  cargo test --release -p yinhe-audio bench_export_matrix -- --ignored --nocapture

# A/B 正确性闸门（两份 32f WAV）
YINHE_BENCH_REF=/tmp/old.wav YINHE_BENCH_NEW=/tmp/new.wav \
  YINHE_BENCH_TOL=0 \
  cargo test --release -p yinhe-audio bench_compare_wav -- --ignored --nocapture
```

常用旋钮：`YINHE_BENCH_SECS`（默认 1 秒）、`YINHE_BENCH_ROUNDS`（默认 3，取最快）、
`YINHE_BENCH_SFZ`、`YINHE_BENCH_START_SECS`、`YINHE_BENCH_DUMP`。

## 内核基线

| 场景 | 峰值 voice | p50 ms | p95 ms | max ms | 实时倍率 | ns/voice-sample | note_on 占比 | par 占 render |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| sustain（88 键 × 4 层长音） | 352 | 0.263 | 0.278 | 0.313 | 41.30x | 1.4 | 0.3% | 93.3% |
| short（88 键 × 4 层逐 tick 重触发） | 704 | 2.594 | 2.725 | 2.760 | 4.12x | 9.3 | 33.6% | 57.0% |
| funnel（128 键 × 500 压同一采样） | 512 | 0.355 | 0.380 | 59.521 | 10.90x | 3.8 | 58.3% | 36.5% |
| dup（同一音符 × 10000） | 1 | 0.021 | 0.023 | 1.139 | 300.35x | 70.1 | 25.9% | 25.9% |

读法：

- `short` 的每 voice-sample 成本是 `sustain` 的 **6.6 倍**。常数包络快路径在
  音符画场景几乎不命中，Attack/Decay/Release 的逐帧包络才是主成本。
- `funnel` 的 p50 只有 0.36ms，但首块 **59.5ms**：64k 个 note-on 压在同一采样，
  note_on 占总墙钟 58.3%，单块超过实时预算 10.67ms 近 6 倍。漏斗的痛点是
  note_on 尖峰，不是稳态 voice。
- `dup` 证明完全重复合批有效（10000 → 1 voice），但它只覆盖同通道、单层、参数全同。
- B（无 send 时只写 dry 两声道）在 `sustain` 上没有可测收益，checksum 不变，
  说明内核不是写带宽瓶颈，已回滚。

## 端到端基线

| 素材 | 变体 | 音符数 | 起点 s | 峰值 voice | p50 ms | p95 ms | max ms | 实时倍率 | 输出峰值 |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| synth 漏斗 | render | 64,000 | 0 | 512 | 0.420 | 0.455 | 59.241 | 10.12x | 17.22 |
| synth 漏斗 | export | 64,000 | 0 | 512 | 0.426 | 0.562 | 64.395 | 9.56x | 0.95 |
| synth 漏斗 | export_sleep | 64,000 | 0 | 512 | 1.735 | 1.876 | 65.940 | 4.36x | 0.95 |
| tau2.5.9 | render | 6,283,185 | 321.78 | 4133 | 10.833 | 14.692 | 16.266 | 1.00x | 14.80 |
| tau2.5.9 | export | 6,283,185 | 321.78 | 4133 | 11.060 | 14.386 | 15.784 | 0.99x | 0.95 |
| tau2.5.9 | export_sleep | 6,283,185 | 321.78 | 4133 | 12.084 | 15.599 | 17.390 | 0.88x | 0.95 |
| cyber-night | render | 200,000 | 177.65 | 1548 | 1.299 | 1.977 | 2.314 | 7.93x | 1.76 |
| cyber-night | export | 200,000 | 177.65 | 1548 | 1.381 | 2.149 | 2.436 | 7.85x | 0.95 |
| cyber-night | export_sleep | 200,000 | 177.65 | 1548 | 2.810 | 3.501 | 3.698 | 3.85x | 0.95 |
| Broken World 音符画 | render | 44,444,444 | 415.38 | 2129 | 1.772 | 3.726 | 4.462 | 5.06x | 10.19 |
| Broken World 音符画 | export | 44,444,444 | 415.38 | 2129 | 1.855 | 3.767 | 4.360 | 5.02x | 0.95 |
| Broken World 音符画 | export_sleep | 44,444,444 | 415.38 | 2129 | 3.140 | 5.130 | 5.729 | 3.07x | 0.95 |

读法：

- 导出主循环的 1ms sleep 对快速工程是**主导成本**。`export` 是去掉 sleep 后的
  路径，`export_sleep` 是旧主循环的等价模拟。
- `export` 与 `render` 的差值 = 限幅 + WAV + 进度锁，约 0~8%，不是当前主要矛盾。
- tau 峰值段 1.00x 是当前复音上限下的大致天花板；要再快只能减 voice 数或减
  每 voice 成本。

## A：导出循环去掉 1ms sleep

旧代码在每渲染 512 帧后 `sleep(1ms)`，48k 下理论上限约 10.67x。去掉后：

| 素材 | 旧主循环 | 新主循环 | 提升 |
|---|---:|---:|---:|
| synth 漏斗 | 4.36x | 9.56x | 2.19x |
| tau2.5.9 | 0.88x | 0.99x | 1.13x |
| cyber-night | 3.85x | 7.85x | 2.04x |
| Broken World | 3.07x | 5.02x | 1.64x |

边界：导出/冻结会占满一个核心（预期行为），命令轮询仍在每轮进行；暂停分支
仍保留 1ms sleep。输出 checksum 与旧路径完全一致。

## 基准自身的坑（已修）

第一版端到端基准的 checksum 全是同一个值，输出峰值 0：方案 C 之后每个源通道必须
有 AP 节点和默认 Master send，否则混音台按"空闲通道跳过"直接静音。bench 现在按
真实 App 路径补 `ensure_ap` + `set_mixer_params`，并输出 `peak` 列，静音会立刻暴露。

同一原因导致既有 ignored 测试 `yinhe_cpu_engine_render_smoke` 在当前 HEAD 失败
（peak=0）。这是既有测试缺口，与本次基准改动无关，已在 `d256cf6f` 单独修复。

## 力度分层：便宜的“微弱声音”到底有多少

在 tau 峰值段做 `ignore_velocity` 扫描（同一 1s 窗口、48k、Starry），并和
`ignore_velocity=1` 的 WAV 做差：

| 过滤 | 峰值 voice | 实时倍率 | 该层相对混音电平 |
|---|---:|---:|---:|
| ≤1（基准） | 4133 | 1.00x | 0 |
| ≤16 | 2731 | 3.76x | -24.5 dB |
| 17–32 增量 | 1466 | 8.66x | **-37.1 dB** |
| 33–64 增量 | 1459 | 12.38x | -16.7 dB |
| 65–96 增量 | 782 | 14.09x | 约 -15 dB（累计） |

Broken World 同一测点：

| 过滤 | 峰值 voice | 实时倍率 | 该层相对混音电平 |
|---|---:|---:|---:|
| ≤1 | 2129 | 5.04x | 0 |
| 17–32 增量 | 2129 | 5.04x | -50.9 dB |
| 33–64 增量 | 2129 | 5.16x | -41.6 dB |

结论：

- tau 的 **velocity 17–32 层**确实是“几乎听不见但极耗性能”：只贡献 -37.1 dB，
  却占约 56% 的渲染时间。用代理替换这一层，理论上限 **2.3x**。
- 把 ≤32 全部换成免费代理，上限是 **8.66x**（剩下的 1466 个 voice 是可听主体）。
- BW 的低力度层也很安静（-50.9 dB），但**不耗性能**（5.04x→5.04x）。同一套
  阈值在不同素材上收益完全不同，不能拍脑袋定。
- 1000x 需要 99.9% 的时间都落在可代理层；这里可听主体至少占 1/8.66 ≈ 12%，
  所以 Amdahl 上限就是 8.66x。再往上就必须代理可听主体，那不是“近似”，
  是换了一版编曲。

另一个容易忽略的事实：tau 有 628 万音符、峰值 4133 voice，**音符→voice 已经
压缩了约 1520 倍**。用户想要的 1000x 在这一层已经发生了；剩下的是 4133 个
同时发声的 voice，不可能再压 1000 倍还不改变声音。

## 下一步的判断（基于数据）

- **漏斗**：note_on 占 58.3% 墙钟，首块 59.5ms。要救实时播放，得做 note_on
  快路径（`select_layers_multi` / `CpuVoice::new` / `enforce_key_layers`），
  而不是继续压每采样内核。
- **低力度层代理**：tau 的 velocity 17–32 层只贡献 -37.1 dB，却占 56% 时间。
  用“能量/谱代理”替换它，上限 2.3x；直接丢弃就是现在的 8.66x（但差 -24 dB）。
  BW 的低力度层不耗时，所以这个优化必须按素材自适应，不能全局一刀切。
- **音符画**：`short` 每 voice-sample 9.3ns，是 `sustain` 的 6.6 倍。E（包络
  增量求值）是这里最直接的杠杆，但会引入浮点差异，需要 `bench_compare_wav`
  的容差而不是逐位相等。
- **C（跨通道同参数广播）**：`analyze_blackmidi_duplicates` 显示 tau 峰值**瞬间**
  跨通道冗余 27.7%、同通道 3.9%；5K 和 cyber 峰值都是 0%。窗口级 57.9% 是
  ±8 拍累计，不代表同时发声。C 的上限约 1.4x，且只对 tau 这类素材有效，
  优先级低于预期。

## A/B 方法

- 同一台机器、同一线程数，交错跑 A/B（A、B、A、B……），每轮取最快值。仓库历史
  记录过 30% 的热节流漂移，顺序跑"旧版 5 次、新版 5 次"不可比。
- `block_max_ms` 比平均值重要：实时欠载看最坏块。
- 声称"无损"的改动必须过 `bench_compare_wav`：float 输出 `max_abs_diff == 0`；
  改了求和顺序才用 `YINHE_BENCH_TOL`（默认 1e-6）。
- 分片数取决于线程数，跨机器不可能逐位一致；golden 只做同机对比。

## 已知警告（与本基准无关）

`cargo clippy -p yinhe-audio --tests` 有 3 条既有警告：
`engine_state/notes.rs:256`、`engine_state/model.rs:65`（needless_range_loop）、
`export.rs:216`（needless_bool）。`cargo clippy -p yinhe-synth --tests` 另有
`yinhe-core/src/selection.rs:205` 的既有警告。
