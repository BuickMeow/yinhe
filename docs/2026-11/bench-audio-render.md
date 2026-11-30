# 音频渲染基准（优化前基线）

日期：2026-11-30
机器：Apple M5（Mac17,3），rayon 使用 4 个 P 核
采样率：48 kHz，块长 512 帧
音色：Starry Studio Grand v2.7（Studio Grand - Standard (No Hammer).sfz）
构建：`--release`

## 目的

把"高音符数 / 高密度音符画 / 高密度漏斗"拆成可复现的两层测量：

- 内核层：排除 MIDI 解析、引擎派发、WAV 写盘，只看 voice 渲染成本。
- 端到端层：走真实 `ExportJob::step`，把限幅、WAV 写盘、进度锁、导出主循环的
  1ms sleep 都算进去。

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

| 场景 | 峰值 voice | p50 ms | p95 ms | max ms | 实时倍率 | ns/voice-sample |
|---|---:|---:|---:|---:|---:|---:|
| sustain（88 键 × 4 层长音） | 352 | 0.262 | 0.282 | 0.396 | 40.96x | 1.5 |
| short（88 键 × 4 层逐 tick 重触发） | 704 | 2.594 | 2.723 | 2.803 | 4.12x | 9.3 |
| funnel（128 键 × 500 压同一采样） | 512 | 0.356 | 0.420 | 62.234 | 10.47x | 3.9 |
| dup（同一音符 × 10000） | 1 | 0.022 | 0.023 | 1.193 | 289.98x | 72.6 |

读法：

- `short` 的每 voice-sample 成本是 `sustain` 的 **6.2 倍**。常数包络快路径在音符画场景
  几乎不命中，Attack/Decay/Release 的逐帧包络才是主成本。
- `funnel` 的 p50 只有 0.36ms，但首块 **62ms**：64k 个 note-on 压在同一采样，单块
  超过实时预算 10.67ms 近 6 倍。漏斗的痛点是 note_on 尖峰，不是稳态 voice。
- `dup` 证明完全重复合批有效（10000 → 1 voice），但它只覆盖同通道、单层、参数全同。

## 端到端基线

| 素材 | 变体 | 音符数 | 起点 s | 峰值 voice | p50 ms | p95 ms | max ms | 实时倍率 |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| synth 漏斗 | render | 64,000 | 0 | 512 | 0.359 | 0.390 | 58.997 | 10.59x |
| synth 漏斗 | export | 64,000 | 0 | 512 | 0.367 | 0.403 | 63.342 | 10.05x |
| synth 漏斗 | export_sleep | 64,000 | 0 | 512 | 1.695 | 1.804 | 65.033 | 4.44x |
| tau2.5.9 | render | 6,283,185 | 321.78 | 4133 | 10.581 | 14.127 | 15.763 | 1.02x |
| tau2.5.9 | export | 6,283,185 | 321.78 | 4133 | 10.539 | 14.070 | 15.778 | 1.02x |
| tau2.5.9 | export_sleep | 6,283,185 | 321.78 | 4133 | 11.878 | 15.749 | 17.064 | 0.90x |
| cyber-night | render | 200,000 | 177.65 | 1548 | 1.154 | 1.878 | 1.930 | 8.57x |
| cyber-night | export | 200,000 | 177.65 | 1548 | 1.325 | 1.854 | 2.003 | 8.44x |
| cyber-night | export_sleep | 200,000 | 177.65 | 1548 | 2.759 | 3.831 | 4.101 | 3.81x |
| Broken World 音符画 | render | 44,444,444 | 415.38 | 2129 | 1.772 | 3.501 | 3.921 | 5.12x |
| Broken World 音符画 | export | 44,444,444 | 415.38 | 2129 | 1.705 | 3.598 | 3.933 | 5.13x |
| Broken World 音符画 | export_sleep | 44,444,444 | 415.38 | 2129 | 3.259 | 5.343 | 5.757 | 2.95x |

读法：

- 导出主循环的 1ms sleep 对快速工程是**主导成本**：synth 10.05x → 4.44x，
  cyber 8.44x → 3.81x，BW 5.13x → 2.95x；tau 因为本身接近 1x，只掉到 0.90x。
- `export` 与 `render` 的差值 = 限幅 + WAV + 进度锁。32f/48k 下约 0~15%，
  不是当前主要矛盾。
- tau 峰值段 1.02x 是当前复音上限下的大致天花板；要再快只能减 voice 数或减
  每 voice 成本。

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
