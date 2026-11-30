# SF2 功能覆盖与实现状态

> 状态：2026-11-30。范围：`yinhe-synth` 的 SF2 2.04 解析 / CPU 音源。
> 相关代码：`crates/yinhe-synth/src/sf_parser/sf2_raw.rs`（RIFF/hydra 解析）、
> `sf2.rs`（zone 合并与 KeyInfo 展开）、`sf2_runtime.rs`（modulator/ModEnv/LFO）、
> `cpu_synth/voice.rs`（运行期求值）、`effects.rs`（chorus/reverb）。
>
> 本文按“SF2 规范定义的 generator / modulator”统计，不把 Unused/Reserved 算作功能。

## 一、结论

SF2 2.04 的 52 个有效 generator **全部实现**（上一版遗留的 20 个也已补齐）：

| 功能块 | generator | 状态 |
|---|---|---|
| ModEnv 包络 | `Delay/Attack/Hold/Decay/Sustain/ReleaseModEnv`、`KeynumToModEnvHold/Decay` | 已实现 |
| ModEnv 到目标 | `ModEnvToPitch`、`ModEnvToFilterFc` | 已实现 |
| ModLFO | `Delay/FreqModLFO`、`ModLfoToPitch/FilterFc/Volume` | 已实现 |
| VibLFO | `Delay/FreqVibLFO`、`VibLfoToPitch` | 已实现 |
| 效果发送 | `ChorusEffectsSend`、`ReverbEffectsSend` | 已实现（每轨 chorus/reverb） |
| 其余 32 个 | 采样定位、音高、声像、滤波、音量包络、区域/互斥 | 已实现 |

Modulator 系统也已补齐到 SF2 规范范围：

- 来源：`NoController`、`NoteOnVelocity`、`NoteOnKeyNumber`、`PolyPressure`、
  `ChannelPressure`、`PitchWheel`、`PitchWheelSensitivity`、CC 0..127；
- 副来源、方向（Positive/Negative）、极性（Unipolar/Bipolar）、
  曲线（Linear/Concave/Convex/Switch）、变换（Linear/Absolute）全部支持；
- 静态来源在 note-on 求值；CC/压力/弯音来源在 note-on **以及事件变化时**
  更新仍在发声的 voice（衰减/声像/滤波/音高/包络/LFO 深度/发送量）。

## 二、加载路径

SF2 不再委托 xsynth 解析（SFZ 仍用 xsynth）：

- `sf2_raw.rs` 直接解析 `phdr/pbag/pgen/pmod/inst/ibag/igen/imod/shdr/smpl/sm24`；
- 采样保留**源采样率**，播放倍率乘 `源采样率 / 目标采样率`；
  `dwEndloop` 按闭区间最后一帧处理，短循环不再有目标率取整误差；
- 立体声按 `sample_link` 在加载期交错；mono/stereo 都走同一路径；
- zone 合并语义按 SF2.04 9.4：
  - instrument 局部 zone 覆盖 global zone；
  - preset zone 的合法 generator 叠加到 instrument；非法项按规范忽略；
  - instrument modulator 覆盖同 identity 的默认 modulator；
  - preset modulator 叠加到同 identity 的现有 modulator；
- 每个 key 按所有 region 的 velocity 边界切成互不重叠区间，每个区间只生成
  一份 `KeyInfo`，避免按 0..127 力度逐份复制（大音色库内存从十几 GB 降到
  百 MB 级）；
- `sm24` 24-bit、`keynum`/`velocity` 固定值、`scaleTuning`、
  `overridingRootKey`、`exclusiveClass` 均已覆盖。

## 三、Modulator 细节

### 3.1 默认 modulator

实现了实际影响听感且混音台不负责的部分：

| 默认 modulator | 目标 | amount |
|---|---|---:|
| NoteOnVelocity | InitialAttenuation | 960 |
| ChannelPressure | VibLfoToPitch | 50 |
| CC1 | VibLfoToPitch | 50 |
| CC91 | ReverbEffectsSend | 200 |
| CC93 | ChorusEffectsSend | 200 |

**有意不放进 voice 层**：

- CC7/CC10/CC11：混音台通道条已经处理，放进 voice 会双重衰减/声像；
- PitchWheel：`ChannelState` 已按 RPN0 灵敏度施加弯音，voice 再乘会翻倍；
- 默认 velocity→FilterFc：BASSMIDI 实测不应用（旧实现已按此标定）；
  文件里显式写出的 velocity→filter modulator 仍然生效。

### 3.2 运行期更新

- CC：按 `cc_mask` 位图只扫描声明了该来源的 voice；
- ChannelPressure / PolyPressure：更新对应通道/按键的 voice；
- PitchWheel：更新声明了 PitchWheel/PitchWheelSens 来源的 voice；
- CC121 Reset All Controllers：按 GM 默认值重算所有 SF2 voice；
- CC71/74：与 SF2 自身的 filter 调制叠加（不替换）。

### 3.3 已知边界

- **MIDI aftertouch 导入**：synth 的 `ControlEvent::ChannelPressure/KeyPressure`
  与 modulator 求值已支持，但当前 MIDI 模型/播放事件流还没有把
  `MidiMessage::Aftertouch/ChannelAftertouch` 导入内存模型；带 aftertouch 的
  文件暂时听不到这部分调制。这是 MIDI 模型缺口，不是 synth 缺口。
- **链接 modulator**（modulator 的 dest bit 15，指向另一个 modulator）未实现；
  规范里极少使用，遇到时忽略该条 modulator。
- 文件显式写出的 CC7/CC10/CC11→目标 modulator 会与混音台通道条同时生效；
  这是“忠实 SF2”和“通道条统一处理”的取舍，普通 GM 文件不会同时使用。

## 四、ModEnv / LFO 实现

- ModEnv：Delay/Attack/Hold/Decay/Sustain/Release 线性分段，支持
  `KeynumToModEnvHold/Decay`；
- ModLFO / VibLFO：正弦波、delay、频率（absolute cents）；
- 调制目标：Pitch（音分）、FilterFc（音分）、ModLfoToVolume（cB）；
- 网格：每 64 帧重算一次 LFO/ModEnv 与滤波系数，锚定在 voice 起音；
  与块长、CPU/GPU 分片无关；
- ModEnv/LFO 即使暂时没有可听目标也会推进时间轴，之后 CC 打开颤音时
  相位/包络仍然正确。

## 五、Chorus / Reverb

- `ChorusEffectsSend` / `ReverbEffectsSend` 进入每轨独立的 chorus（调制延迟）
  与 reverb（Freeverb 8 comb + 4 allpass）；
- 发送为 0 时不创建状态、不消耗 CPU；
- 发送停止后效果尾音继续处理 4 秒；
- 参数取 FluidSynth 默认量级（合唱 wet 0.5、混响 wet 0.9、room 0.756）。
- 不做全局单总线：yinhe 的混音台按通道条路由，全局效果返回无法正确回到
  各通道，因此按轨处理，听感等价且路由正确。

## 六、剩余非 generator 缺口

| 项 | 现状 | 影响 |
|---|---|---|
| SF3 Vorbis samples | 跳过（sample_type 0x0010） | 只支持 SF2 的 PCM；SF3 需 Vorbis 解码器 |
| ROM samples | 跳过（sample_type 0x8000） | 老式 ROM SoundFont |
| 链接 modulator | 忽略 dest bit 15 | 极少数库的串联调制 |
| `sampleModes = 2` | 忽略 | SF2 规范未定义 |
| MIDI aftertouch 导入 | 未接入 MIDI 模型 | 文件里的 aftertouch 不生效 |
| 全采样解码内存 | 每个 `shdr` 采样解码为 f32 常驻 | 400MB 级大库选中大 preset 时峰值高 |

## 七、验证

- `cargo test -p yinhe-synth`：80 + 9 + 1 + 1 passed；
- 短循环/音准：MSGS、GeneralUser、Timbres Of Heaven 单音对照 FluidSynth，
  测试音色均在 ±1 音分内，Program 39 合成贝斯为 0.0 音分；
- 力度/衰减：同一 MIDI 的单轨峰值与旧 xsynth 路径基本一致
  （MSGS ch1 0.120→0.120、ch4 0.931→0.939、ch9 0.645→0.635，关闭效果时）；
- Modulator：CC1=127 时 440Hz 单音的频谱峰值展宽从 ±1.6Hz 增至 ±8.2Hz，
  与 VibLFO→Pitch 50 音分深度一致；
- ModEnv：GeneralUser Harpsichord（instrument 2，ModEnvToFilterFc -3600）
  的滤波随时间变化与 FluidSynth 同趋势；
- `cargo clippy -p yinhe-synth --all-targets`：yinhe-synth 无 warning。

## 八、相关提交

- `8ba9b6eb fix(synth): 短循环 SF2 按源采样率回放消除音准取整`
- `33fd080c docs(synth): 整理 SF2 未实现功能清单`
- 本轮：完整 SF2 解析 + 全部 generator/modulator + ModEnv/LFO + 效果发送
