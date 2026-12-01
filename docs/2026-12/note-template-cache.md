# Note template cache 可行性基准

日期：2026-12-01
文件：`ReptilianDarkRitual.mid`（4000 万音符，132 轨）
音色：Starry Studio Grand，48 kHz，Linear 插值
构建：`--release`

## 方法

`bench_note_template_census`：

1. 解析 MIDI，加载音色库；
2. 取峰值起点后 1 秒窗口（359 万音符）；
3. 每个音符用 `select_layers_multi` 选中 `KeyInfo`；
4. 把决定波形的字段哈希成模板 key：采样指针、offset/stop、播放倍率、
   插值、循环点/模式、ADSR、cutoff/resonance、声像、门长、通道状态；
5. 统计 unique 模板、命中率、每个模板的帧数，以及不同截断长度下的内存；
6. 用纯拷贝循环估算模板混合成本。

模板长度 = gate + release + 1ms；`OneShot` 取到样本尾；非循环样本截到样本尾。

## 结果

窗口内 359 万实例：

| 维度 | unique 模板 | 命中率 | 全量自然尾音内存 |
|---|---:|---:|---:|
| 全局（忽略通道状态） | 4262 | 843x | 2364 MB |
| 按通道状态 | 8889 | 404x | 5352 MB |

全量自然尾音平均 **72,686 帧（1.5 秒）**，p95 168,090 帧。原因是钢琴
`ampeg_release` 很长；1 tick 的门长只有约 20 帧，模板几乎全是释放尾音。

截断到固定前缀后的内存：

| 前缀 | 全局 | 按通道状态 |
|---|---:|---:|
| 10 ms | 15.9 MB | 33.1 MB |
| 20 ms | 31.5 MB | 65.6 MB |
| 50 ms | 78.3 MB | 163.3 MB |
| 100 ms | 156.3 MB | 326.1 MB |

拷贝成本（256 帧 × 2 声道）：

- 纯拷贝混合：约 **163 ns/音符**（0.645 ns/样本）
- 当前 `short` 内核：9.3 ns/voice-sample × 256 ≈ 2381 ns
- 单看 voice 渲染，模板拷贝便宜约 **14.6x**

## 结论

**缓存可行，但不能缓存完整自然尾音。**

- 命中率极高（843x / 404x），模板数量不是问题（4262 / 8889）；
- 内存完全由模板长度决定；完整 1.5 秒尾音要 2.4–5.4 GB，不可接受；
- 20–50 ms 前缀只要 32–81 MB（按通道 66–163 MB），是合理的工作集；
- 拷贝成本比逐采样合成低一个数量级。

## 该不该在预览和导出都实现

应该，但两者的尾音策略不同：

- **预览**：只缓存前缀（10–20 ms），尾音直接截断或用极短 fade；
  允许 LRU 淘汰，内存上限可以很小。密集段听感损失远小于丢整个
  texture 层（后者是 -20.9 dB）。
- **导出**：缓存前缀（20–50 ms）+ 精确尾音 fallback。前缀内的音符
  直接混合模板；存活超过前缀的少数长音，从第 N ms 的 voice 状态继续
  精确渲染。这样既吃到密集段的 14x voice 成本，又不会截断可听的尾音。

两者共用同一套 key 和模板生成；导出用固定预算，保证确定性；预览用
LRU/时间预算，允许随机器负载变化。

## 关键风险

1. **尾音截断误差**：自然 release 1.5 秒，前缀截断会改变长音尾巴。
   必须用“前缀 + tail fallback”或让用户显式选择质量档，不能默默截断。
2. **状态维度**：模板 key 必须包含音色库/region、门长、CC71/74、弯音、
   调音、SF2 modulator 状态。按通道普查已经让模板数翻倍；真实 CC 变化
   会更多，需要 LRU 和失效策略。
3. **内存与命中率的平衡**：前缀越短内存越小，但 fallback 越多。需要
   先量“voice 有效生命周期分布”，再定 20/50 ms。

## 下一步

1. 在引擎里记录每个 voice 的实际存活帧数（被 layer cap 杀掉/自然结束），
   得到峰值段的 lifetime 分布，确定前缀覆盖比例。
2. 做一个 prefix + tail fallback 的原型，用 `bench_export_matrix` 量
   `x_realtime`，用 `bench_compare_wav` 量尾音误差。
3. 决定预览/导出两档的默认前缀和内存上限。

## 复现

```sh
YINHE_BENCH_MIDI="/Users/jieneng/Music/MIDIs/ReptilianDarkRitual.mid" \
  cargo test --release -p yinhe-audio bench_note_template_census -- --ignored --nocapture
```
