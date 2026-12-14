# ReptilianDarkRitual 复音策略分析

日期：2026-12-01
文件：`/Users/jieneng/Music/MIDIs/ReptilianDarkRitual.mid`（305MB）
机器：Apple M5，48 kHz，512 帧块，Starry Studio Grand
构建：`--release`

## 结构画像

`bench_midi_profile`：

- 4000 万音符，132 轨，ppq 768，180 BPM
- 峰值第 660 拍：单拍 **3,043,797** 个音符
- 峰值窗口 ±2 拍：359 万音符
- **97.4% 力度 1–8，96.6% 门长 0–1 tick**
- Top2 轨（67/68）占 49.6%，平均力度 6、门长 1 tick
- 完全重复：跨通道 88.0%，同通道 77.9%，**同轨同通道 77.2%**（最大组 27）
- 峰值瞬间活跃音符 1339，其中 94.0% 力度 1–8、89.8% 门长 0–1 tick
- 峰值瞬间同轨同通道完全重复 58.7%

结论：这不是“少量长音 + 大量尾音”，而是**海量 1 tick 低力度音符**。
它们的单音能量很低，但数量把 note-on 和 voice 表压满了。

## 性能基线

修复前（`7881808c` 之前）：

| 配置 | 峰值 voice | 实时倍率 | p95 块 |
|---|---:|---:|---:|
| 默认 | 8123 | 0.28x | 125 ms |
| ignore_velocity=4 | 6358 | 0.68x | 63 ms |
| ignore_velocity=6 | 1947 | 3.73x | 4.9 ms |
| ignore_velocity=8 | 1947 | 3.80x | 5.5 ms |
| layers=1 | 2705 | 0.64x | 60 ms |
| max_voices=1024 | 2165 | 0.82x | 39 ms |

修复后（`7881808c`）：

| 配置 | 峰值 voice | 实时倍率 | p95 块 | 与默认的音频差 |
|---|---:|---:|---:|---:|
| 默认 | 8123 | 0.50–0.63x | 46–56 ms | 0 dB |
| ignore_velocity=2/4 | 6358 | 1.17x | 30 ms | -23.5 dB |
| ignore_velocity=6 | 1947 | 3.98x | 4.3 ms | -20.9 dB |
| ignore_velocity=8 | 1947 | 4.12x | 4.4 ms | -20.9 dB |
| layers=1 | 2705 | — | — | -3.8 dB |
| max_voices=1024 | 2165 | — | — | -4.7 dB |

`ignore_velocity=8` 比 6 只多丢 7–8 层，但该层与默认的差只有 -76 dB，
基本听不见；6 和 8 的实时倍率接近，说明真正的大头是 5–6 层。

## 关键修复：释放层 O(due×V)

`spawn_due_release_layers` 旧实现对每个到期组再全表扫一遍标
`release_spawned`。这个文件每个 tick 有上千个到期组、峰值 8123 voice，
单块可达数亿次访问；prof 显示 `par`（真正的 voice DSP）只占 render 的 13%。

改成“同组 voice 相邻 + 组号单调，用 last_group 去重，到期 voice 自己置位”
之后：

- 默认配置 0.28x → 0.50–0.63x，p95 125ms → 46–56ms
- tau2.5.9 约 1.0x → 1.38x
- synth/cyber/bw/Reptilian 的 WAV checksum 与修改前完全一致（`max_abs_diff=0`）

## 最优策略

按目标分三条路：

1. **无损导出**：保留 `7881808c` 的修复，不额外丢音。这个文件的精确合批
   已经在工作（同轨同通道重复 77.2%，`dup_low` 10000→1 voice），剩余
   22.8% 是不同力度/门长/轨道的音符，继续扩合批收益很小。
   预期 0.5–0.6x；3 分钟歌约 5–6 分钟。
2. **实时播放 / 预览**：`ignore_velocity=8`。4.1x，最坏块 5.5ms（512 帧
   预算 10.67ms），可以稳定播放；代价是 -20.9 dB 的次要层变薄。
   这是这个文件目前性价比最高的一档。
3. **高质量快速导出**：为“力度 ≤6 + 门长 ≤1 tick”的 texture 层做保能量
   代理（按块聚合总能量/谱心，用一个 voice 渲染）。免费代理的上限是
   6.9x（默认 0.6x → 4.1x）；代理本身若是原层的 1/100 成本，约 3.9x。
   目标误差 ≤ -35 dB。不要用 layers=1 / max_voices=1024，它们的 3x
   代价是 -4 dB，远差于丢 texture 层的 4x / -21 dB。

## 不建议

- **继续扩精确合批到跨轨/多层**：这个文件同轨同通道已经 77.2%，跨轨只多
  0.7 个百分点；为 0.7% 增加 voice 路由复杂度不值得。
- **降 layer_count / max_voices**：音质差 -4 dB，且对 1 tick 音符只是
  截尾，听起来是“丢音”而不是“变薄”。
- **把 ignore_velocity 设成全局默认 8**：BW 上同样的阈值不省性能，
  不同素材必须按“成本/可听度”自适应。

## 复现

```sh
YINHE_BENCH_MIDI="/Users/jieneng/Music/MIDIs/ReptilianDarkRitual.mid" \
  cargo test --release -p yinhe-audio bench_midi_profile -- --ignored --nocapture

YINHE_BENCH_FIXTURES="/Users/jieneng/Music/MIDIs/ReptilianDarkRitual.mid" \
  YINHE_BENCH_ROUNDS=1 \
  cargo test --release -p yinhe-audio bench_export_matrix -- --ignored --nocapture
```

## 2026-12-14 实时设备与钢琴卷帘复测

基线为 `92f304ba`，复测使用 `f0425f05` 的音频代码。macOS release，CPAL 48 kHz 双声道，Studio Grand - Standard (No Hammer)，沿用默认力度过滤和复音设置。离线导出的倍率无法直接代表设备欠载。下表为回调缺失的双声道样本数除以 96，单位毫秒。基线各一次，Reptilian 改后各两次，结果不同时列范围。

| 文件与起点 | 起播约 2 秒 | 四次跳转合计 | 设循环后 4 秒（含首次跳转） |
| --- | ---: | ---: | ---: |
| Reptilian 209 秒 | 853 → 0 | 715 → 43 | 1493 → 0–11 |
| Reptilian 220 秒 | 1387 → 0 | 672 → 43 | 2752 → 21 |
| tau2.5.9 321.782 秒 | 0 → 0 | 64 → 32 | 0 → 11 |

Reptilian 的两处回绕偏移均达 192000 帧，主输出非零。tau 的循环窗口多缺一块，不能把这轮结果推广到所有工程。单独启动音频示例，没有并行运行桌面界面。中间版本在并发编译时曾显著变慢，仍要测长时间播放与整机竞争。主电平并不能证明旋律完整。

### 实时取舍

- 设备播放按耗时与剩余缓冲反馈复音预算，跳转保留已学到的预算。满缓冲时目标占用 80%，空缓冲时 40%。预算最低为 64 或用户更低的上限。
- 预算收缩时，在音色查找之前限制同批 CPU 起音。优先保留力度高的音符，再比较结束时间，平局按原顺序。选完按输入序派发。没有提高固定忽略力度。极限时弱音、同音重复叠加、轮替采样和短音细节仍会变化。这个规则不能识别旋律声部。
- 插件乐器、存在 SFZ 演奏法切换键的音源配置绕过同批筛选。离线导出和冻结使用用户复音上限。跨点重启仍单独处理。重点听测高音区弱旋律、同音连续触键、踏板释放及多个轨道同拍进入。
- 跨界查询按每块的最大结束时间跳过无关块，块内排除过期音符。209 秒和 220 秒首次定位耗时分别为 2.50 和 4.78 毫秒，跨点数为 34 和 171。

### 屏外负载

默认关闭 GPU 裁剪时，CPU 按键构建窗口。旧预取按时间跨度对齐，在屏外密集处准备远超可见数量的实例。现在用每键游标估算起音量，分别收缩左右预取。窗口仍覆盖可见区，跨界长音保留。已切换为同起点分组排序，在同一构建里仅对比预取规划，时间包含规划和实例构建，不含 UI 合成、上传或屏幕呈现。测试视口跨度 2304 tick，全部键可见。

| 左沿秒数 | 可见数 | 准备实例数 | 单次耗时 ms |
| --- | ---: | ---: | ---: |
| 209 | 1049780 | 5034029 → 2165852 | 77.86 → 30.36 |
| 217.6 | 75 | 681148 → 95 | 8.81 → 1.73 |
| 219 | 655628 | 3725060 → 1031100 | 56.46 → 13.83 |
| 220 | 3045788 | 3698393 → 3698393 | 56.39 → 56.60 |

独立 Metal 离屏测试在 220 秒仍约 44–49 ms，不能承诺密集段 60 FPS。下一步应分开测 UI 构建、实例复制、上传和片元重叠。渲染线程合并待处理帧时需继承同键未上传的实例，防止滚动帧覆盖唯一一份数据。

### 复测命令

```sh
export YINHE_TEST_MIDI="$HOME/Music/MIDIs/ReptilianDarkRitual.mid"
export YINHE_TEST_SFZ="$HOME/Music/Soundfonts/Starry Studio Grand v2.7~/Presets/A_Standard/Studio Grand - Standard (No Hammer).sfz"
cargo build --release -p yinhe-audio --example play_smoke
for start in 209 220; do
    YINHE_TEST_START_SECS="$start" timeout 65 target/release/examples/play_smoke
done
export YIN_BENCH_MIDI="$YINHE_TEST_MIDI"
export YIN_BENCH_STARTS=10,209,210,211.8,212,215,216.9,217,217.6,218,219,220
export YIN_BENCH_TICKS=2304 YIN_BENCH_FRAMES=12
cargo test --release -p yinhe-wgpu --lib --no-run
timeout 115 cargo test --release -p yinhe-wgpu --lib bench_real_prefetch -- --ignored --nocapture
timeout 115 cargo test --release -p yinhe-wgpu --lib bench_real_midi -- --ignored --nocapture
```
