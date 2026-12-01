# 音频渲染优化方案

日期：2026-12-01
范围：`yinhe-synth` CPU 合成器 + `yinhe-audio` 导出链路
目标：高音符数 / 高密度音符画 / 高密度漏斗下的渲染提速，优先无损或可控误差

## 0. 结论

优先级：

1. **Note template cache（voice 级，无 tail fallback、无 LRU、无固定内存上限）**
2. **SoA SIMD**（只做跨 voice，不再做包络预计算）
3. **Texture 代理**（暂缓，保能量代理留作最后手段）

明确不做：

- 固定力度阈值（`ignore_velocity=6` 这类魔法数）
- tail fallback（为少数长音增加混合路径）
- 128MB / 20ms 这类固定上限
- 完整自然尾音缓存（峰值 2.4GB、全曲 26GB）
- GPU 路径（维护成本）
- 包络“批量增益 + 4 lane”预计算（实测慢 13%，已回滚）

## 1. 现状

### 1.1 已落地

| 提交 | 内容 | 结果 |
|---|---|---|
| `286dc2dc` | 导出循环去掉 1ms sleep | synth 4.36x→9.56x，cyber 3.85x→7.85x，BW 3.07x→5.02x |
| `7881808c` | 释放层触发去掉 O(due×V) 全表标记 | Reptilian 0.28x→0.50–0.63x，tau 1.0x→1.38x，逐位一致 |
| `07b27695` | voice 存活时长直方图 | 可量 P95 / 淘汰率 |
| `22818220` 等 | 模板普查、结构画像、导出基准 | 见下方 |

### 1.2 当前速度（M5，48k，Starry）

| 素材 | 实时倍率 | 峰值 voice | p50 |
|---|---:|---:|---:|
| synth 漏斗 | 9.56x | 512 | 0.43ms |
| tau2.5.9 | 1.38x | 4133 | 7.85ms |
| cyber-night | 7.85x | 1548 | 1.38ms |
| Broken World | 5.02x | 2129 | 1.86ms |
| Reptilian | 0.50–0.63x | 8123 | 11–14ms |
| start.mid | 未导出基准 | — | 164M 音符，解析 10.4s |

### 1.3 成本结构（修复后）

| 素材 | note_on（墙钟） | par（render 内） | par（折合墙钟） | block_end（墙钟） | 其他 |
|---|---:|---:|---:|---:|---:|
| Reptilian | 19% | 50% | 46% | 9% | 26% |
| tau | 8% | 68% | 63% | 8% | 21% |
| BW | 1% | 81% | 75% | 5% | 19% |

- 真正的大头是 **par**，不是 note_on/段税；
- `par` 的每 voice-sample 成本：`sustain` 1.4ns，`short` 9.3ns；
- 模板拷贝 256 帧约 **163ns**，当前 `short` 内核约 **2380ns**，单看 voice 渲染便宜 **14.6x**。

## 2. 否决的路线

| 路线 | 结果 | 原因 |
|---|---|---|
| B：无 send 只写 dry 两声道 | 无收益，已回滚 | 内核不是写带宽瓶颈 |
| C：跨通道同参数广播 | 峰值瞬间 tau 27.7%、5K/cyber 0% | 上限约 1.4x，只对 tau 有效 |
| 包络批量增益 + 4 lane | `short` 4.09x→3.57x | `advance_env` 已够快，增益数组/分块开销更大 |
| 完整自然尾音模板 | 峰值 2.4–5.4GB，全曲 26GB | 不可接受 |
| 固定力度阈值 | Reptilian 4x，BW 0x | 不通用 |
| 固定 128MB LRU | 大词汇量素材 thrash | 魔法数 + 命中率下降 |
| Tail fallback | — | 为少数长音增加复杂度 |
| GPU | — | 维护成本，已放弃 |

## 3. 选定方案：voice 级模板缓存

### 3.1 为什么是 voice 级，不是 dispatch 级

dispatch 级“命中即混音、不建 voice”看起来能到 6x，但会**绕过 per-key layer
上限和全局 voice 淘汰**，改变现在的声音（密集段会被所有音符填满，而不是被
淘汰）。要保留现有听感，voice 仍要创建、参与淘汰和 retain，只是把逐采样
渲染换成模板拷贝。

因此：

- `CpuVoice` 增加模板引用；
- `render_sub` 命中模板时拷贝前缀 PCM，应用真实增益/声像/send 和 kill 淡出；
- layer cap、max_voices、retain、advance 全部不变；
- 预计整体 **约 1.7–3.3x**（par 占 render 的 50–81%，折合墙钟 46–75%，
  par 便宜 14.6x）。

### 3.2 模板内容与 key

模板 = 一个 voice 在**单位增益、中性声像、无 send**下的前 `prefix` 帧 PCM：

- 包含：采样播放、loop、插值、包络、per-voice 滤波、LFO；
- 不包含：音轨/通道增益、声像、SF2 chorus/reverb send（混音时应用）；
- 存储 2 声道干声；send 在混音时按 `sf2_send_levels` 展开为 6 float。

key = **有效 VoiceParams 指纹**，不是原始 MIDI 值：

- sample 身份（Arc 指针/offset/stop）、speed、loop 点/模式、插值；
- 包络各段帧数/电平（已含力度/CC 调制后的结果）；
- cutoff/resonance/filter type；
- LFO 参数（相位从音符起点开始，因此可复用）；
- gate（采样数）；
- 状态哈希：program/bank、CC71/74、pitch bend/tuning、SF2 modulator 结果。

**不要把 channel id 或 track 放进 key。** Drawing notes 的按通道普查炸到
188k 模板 / 702MB，就是因为 channel id 被当成状态；真实 CC 状态多数通道
相同，用状态哈希后回到全局的 11k / 43MB。

失效：换音色库、program/bank、CC71/74、pitch bend/tuning 变化时**清空缓存**，
不做 LRU。清空比错误复用安全，也避免复杂淘汰。

### 3.3 前缀选择：P95，不是 20ms

用现有的 `voice_lifetime_stats`：

1. 导出：先在峰值段预跑固定窗口（如 1–2s），缓存关闭，收集寿命直方图；
2. `prefix = 寿命的 P95`（默认；可配 P90/P99）；
3. `required = unique 模板数 × prefix_frames × 2 声道 × 4B + 头开销`；
4. `budget = 可用内存 − 安全余量`（auto）或用户显式设置；
5. `required <= budget` → 整工程开缓存；否则**不开**，走精确路径。

没有固定 20ms/128MB：

- Reptilian：P95 约 20ms，unique 4,262，required 约 32MB；
- start.mid：P95 约 20ms，unique 5,188，required 约 38MB；
- TQP2：unique 24,425，required 约 180MB；
- BW：P95 约 1s，且 unique 63k，required 远超预算 → **自动不开**。

### 3.4 截断与 kill

- 模板长度 = `min(prefix_frames, gate + release)`；
- voice 在模板结束前被淘汰：拷贝到淘汰帧，按现有 1ms fade 做线性淡出；
- voice 活过模板：在模板末尾结束（截断）。P95 准入保证只有尾部少数被截；
- 离群素材（BW 等）因准入不通过，根本不走缓存，不会被截断。

### 3.5 预览 / 导出

| | 预览 | 导出 |
|---|---|---|
| 准入 | 懒加载，超过预算就关闭并清空 | 固定窗口预跑，P95/required 决策 |
| 预算 | auto / 用户设置 | 固定预算，可复现 |
| 失效 | CC/音色变化清空 | 同左，预跑后不再变 |
| 首段 | 可能先走精确，热起来后启用 | 预跑后从头启用 |

导出必须确定性：预跑窗口固定、样本数固定，决策不依赖墙钟。

### 3.6 内存口径

- 以 10ms 前缀实测：Reptilian 16MB、start 19MB、Ouranos 32MB、
  Drawing notes 43MB、tau2 51MB、tau 79MB、TQP2 91MB、BW 235MB；
- 20ms 约翻倍；
- 全曲 unique 是累计值，但当前方案是**整工程准入**，不是分段/LRU；
  如果工程太大，直接不开，不做部分缓存。

## 4. 第二优先级：SoA SIMD

- 只做**跨 voice 的 SoA**，4 lane、mask 分支；
- 不再做包络预计算（负结果，`docs/2026-12/simd-envelope-negative.md`）；
- 全量 AoS→SoA：`voice.rs + render.rs + events.rs + cpu_synth.rs` 共
  3103 行、94 个字段、449 处 `self.` 访问，预计 **2000–3500 行改动**，
  高风险，整体 **1.3–1.6x**；
- 折中的热字段 gather/scatter：**500–800 行**，1.2–1.4x；
- 只在模板缓存落地后，用于精确/离群路径；不要先做。

## 5. 暂缓：texture 代理

- Reptilian 的 velocity 17–32 层只贡献 -37.1 dB，却占约 56% 时间；
- 免费代理上限 2.3x，全部 ≤32 层上限 8.66x；
- 需要保能量/谱心代理，属于产品级有损功能；
- 等缓存 + SIMD 之后，如果仍不够再考虑。

## 6. 分阶段实施

### 阶段 1：准入报告（不接渲染）

- 模板 key/状态哈希；
- 读 `voice_lifetime_stats` 的 P95；
- 结合 `bench_note_template_census` 的 unique/内存；
- 输出每个 MIDI 的：P95、unique、required、budget、开/关。
- 预计 200–300 行；先在 start/TQP2/Reptilian/Ouranos/BW/tau 上验证决策。

### 阶段 2：模板渲染 + voice 级拷贝

- `CpuVoice` 增加 `template: Option<Arc<TemplatePcm>>`；
- `template_mode` 构造：单位增益/中性声像/无 send；
- `render_sub` 命中时拷贝，应用真实 gain/pan/send 和 kill fade；
- 预计 400–500 行；用 `bench_voice_kernel` / `bench_export_matrix` 量
  `short` 与 Reptilian/tau/BW；目标 1.5–3x，BW 不回归。

### 阶段 3：预览/导出策略 + 诊断

- 导出预跑、预览懒加载；
- 诊断输出：cache on/off、unique、required、命中率、截断比例；
- 预计 150–200 行。

### 阶段 4（可选）：分段缓存

- 仅当整工程 required 超预算、但单段能放下时；
- 按 8 小节/固定窗口重建，换段释放；
- 不在第一版做。

## 7. 验证

### 7.1 语料

start.mid、TQP2、Reptilian、BW、Ouranos、Drawing notes、tau2、tau2.5.9；
压缩包用 `unzip`/`tar` 解；`.dms` 用 `midirenderer/nezha` 的
`dms_to_smf_bytes` 转（已验证 tau2.dms → 74MB MIDI）。

### 7.2 命令

```sh
cargo test --release -p yinhe-synth --test bench_voice_kernel -- --ignored --nocapture
YINHE_BENCH_FIXTURES=... YINHE_BENCH_ROUNDS=1 \
  cargo test --release -p yinhe-audio bench_export_matrix -- --ignored --nocapture
YINHE_BENCH_MIDI=... cargo test --release -p yinhe-audio bench_note_template_census -- --ignored --nocapture
YINHE_BENCH_MIDI=... cargo test --release -p yinhe-audio bench_midi_profile -- --ignored --nocapture
YINHE_BENCH_LIFETIME=1 ... bench_export_matrix
YINHE_BENCH_REF=... YINHE_BENCH_NEW=... cargo test --release -p yinhe-audio bench_compare_wav -- --ignored --nocapture
```

### 7.3 验收

- 高命中素材（Reptilian/start/TQP2/Ouranos）：**1.5–3x**；
- 离群素材（BW/tau）：**不回归**（缓存 off）；
- 内存：`required <= budget`，不 OOM；
- 导出确定性：同一工程两次导出一致；
- 音频差：前缀内逐位/近逐位；>P95 的截断比例与电平记录在案；
- 实时：`max_chunk` 不超过 512 帧预算（10.67ms@48k）。

## 8. 风险

1. **key 覆盖不全**：漏掉 CC/滤波器/SF2 modulator 会复用错模板。用有效
   VoiceParams 指纹，不用原始 CC；SF2 运行期 modulator 复杂时直接不缓存。
2. **模板渲染与 voice 语义不一致**：loop/插值/包络/LFO 必须用同一套代码；
   建议直接用 `CpuVoice` 的 neutral 模式渲染，不另写一份。
3. **kill 淡出**：模板拷贝要复刻 1ms fade，否则密集段会有咔哒。
4. **截断**：P95 之外的尾部会被截；离群素材准入不通过；需要用户可见的
   “缓存已关闭/截断比例”诊断。
5. **内存**：auto 预算必须留安全余量；移动端内存小，可能永远不启用。
6. **预跑成本**：导出预跑 1–2s 音频，按当前精确速度；对 3 分钟工程可忽略。

## 9. 开放问题

- 模板 PCM 是否包含 SF2 send（当前设计不含，混音时展开）；
- 整工程 vs 分段缓存的默认；
- P95 默认值（P90/P95/P99）；
- auto 预算公式（可用内存/模型大小/用户设置）；
- SF2 运行期 modulator 的缓存策略；
- 是否给用户一个“强制开启缓存”的高级选项。

## 10. 参考

- `docs/2026-11/bench-audio-render.md`：基准与 A/B 方法
- `docs/2026-12/audio-render-reptilian.md`：Reptilian 结构、O(due×V) 修复
- `docs/2026-12/note-template-cache.md`：模板普查、语料、内存
- `docs/2026-12/simd-envelope-negative.md`：包络 SIMD 负结果
