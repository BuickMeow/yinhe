# SF2 功能缺口与实现状态

> 状态：2026-11-30 审计稿。范围：`yinhe-synth` 当前 CPU 音源 + `xsynth-soundfonts 0.4` 的 SF2 解析路径。
> 相关代码：`crates/yinhe-synth/src/sf_parser/sf2.rs`、`crates/yinhe-synth/src/sf_parser/sf2_raw.rs`、
> `crates/yinhe-synth/src/cpu_synth/voice/render.rs`、`crates/yinhe-synth/src/voice_params.rs`。
>
> 本文只列**实际影响听感**的缺口，不把 Unused/Reserved 字段算作“未实现功能”。

## 一、结论

SF2 2.04 共有 61 个 generator 编号。去掉 9 个 Unused/Reserved/EndOper 后，
**52 个有效 generator 中 32 个有实际消费，20 个未实现**。

本 MIDI（program 39/89/49/98/81）的短循环 mono 音色已走源采样率回放；
逐音单音对照 FluidSynth，MSGS/Roland、GeneralUser、Timbres Of Heaven 均无
超过 10 音分的偏差。和弦里仍可能听到的轻微拍频来自音色库自身的双层 detune
（FluidSynth 同样存在），不是引擎的音准偏移。

最影响听感的未实现项集中在四类：

1. **ModEnv（第二包络）**：`Delay/Attack/Hold/Decay/Sustain/ReleaseModEnv`、
   `KeynumToModEnvHold/Decay`、`ModEnvToPitch`、`ModEnvToFilterFc`。
   铜管、弦乐、人声的“咬字/渐强”主要靠它。
2. **ModLFO / VibLFO**：两个 LFO 的 delay/frequency 以及到 pitch/filter/volume 的调制。
   弦乐、管乐、人声的颤音/呼吸感。
3. **运行期 modulator**：目前只支持 note-on velocity/key 作为调制源；
   CC、channel pressure、poly pressure、pitch wheel、LFO/ModEnv 作为源的 modulator 全部丢弃。
4. **Chorus/Reverb send**：`ChorusEffectsSend`、`ReverbEffectsSend` 未接入，
   SF2 自带的发送量不生效。

## 二、Generator 清单

### 2.1 已实现（32 个）

| 类别 | Generator |
|---|---|
| 采样定位 | `StartAddrsOffset`、`EndAddrsOffset`、`StartAddrsCoarseOffset`、`EndAddrsCoarseOffset`、`StartloopAddrsOffset`、`EndloopAddrsOffset`、`StartloopAddrsCoarseOffset`、`EndloopAddrsCoarseOffset`、`SampleModes` |
| 音高 | `OverridingRootKey`、`CoarseTune`、`FineTune`、`ScaleTuning` |
| 音量/声像 | `InitialAttenuation`、`Pan` |
| 滤波 | `InitialFilterFc`、`InitialFilterQ` |
| 音量包络 | `DelayVolEnv`、`AttackVolEnv`、`HoldVolEnv`、`DecayVolEnv`、`SustainVolEnv`、`ReleaseVolEnv`、`KeynumToVolEnvHold`、`KeynumToVolEnvDecay` |
| 区域/选择 | `KeyRange`、`VelRange`、`Keynum`、`Velocity`、`Instrument`、`SampleID` |
| 互斥 | `ExclusiveClass` |

补充说明：

- `ExclusiveClass` 已接入 `cut_exclusive`（鼓组闭镲/开镲互斥）。
- `KeynumToVolEnvHold/Decay` 已在 `note_params` 展开时按 key 计算。
- `InitialFilterQ` 支持；但中性 CC71/74 的路径仍需保持 Q 安全上限，防止极端库自激。
- `SampleModes` 支持 no-loop / continuous / loop-until-release；`2`（规范未使用）忽略。
- `dwEndloop` 按**闭区间最后一帧**处理（`idx > loop_end` 回绕）；少一帧在 42 帧
  短循环上会高约 42 音分，源采样率路径已按此语义实现。
- 短循环（目标长度 < 4096 帧）的 mono 采样会走 `sf2_raw.rs` 的**源采样率回放**：
  保留源循环点，播放倍率乘 `源采样率 / 目标采样率`，避免目标率取整造成
  短循环 1 帧十几音分的误差。长循环和 stereo 采样仍走 xsynth 的目标率数据。

### 2.2 未实现（20 个）

| 类别 | Generator | 影响 |
|---|---|---|
| ModLFO / VibLFO 到目标 | `ModLfoToPitch`、`VibLfoToPitch`、`ModLfoToFilterFc`、`ModLfoToVolume` | 颤音、滤波呼吸、音量起伏 |
| ModLFO / VibLFO 参数 | `DelayModLFO`、`FreqModLFO`、`DelayVibLFO`、`FreqVibLFO` | 上述 LFO 的延迟/频率 |
| ModEnv 参数 | `DelayModEnv`、`AttackModEnv`、`HoldModEnv`、`DecayModEnv`、`SustainModEnv`、`ReleaseModEnv` | 第二包络本身 |
| ModEnv 到目标 | `ModEnvToPitch`、`ModEnvToFilterFc` | 铜管/弦乐咬字、滤波扫频 |
| ModEnv 键位跟踪 | `KeynumToModEnvHold`、`KeynumToModEnvDecay` | 不同音区的 ModEnv 时长 |
| 效果发送 | `ChorusEffectsSend`、`ReverbEffectsSend` | SF2 自带合唱/混响发送量 |

上述 20 个在 `Sf2Zone::parse`（xsynth）里根本没有对应字段；不是“解析了没生效”，
而是解析层直接丢弃。

## 三、Modulator 系统

### 3.1 已支持

- 主源：`NoteOnVelocity`、`NoteOnKeyNumber`。
- 副源（amount source）：同上，或 `NoController`。
- 曲线：Linear / Concave / Convex / Switch。
- 方向：Positive / Negative；极性：Unipolar / Bipolar。
- 变换：Linear / Absolute。
- 目标：`InitialAttenuation`、`InitialFilterFc`、`InitialFilterQ`、`Pan`、
  `Delay/Attack/Hold/Decay/Sustain/ReleaseVolEnv`、`FineTune`、`CoarseTune`。
- 默认 modulator 只烘焙两个：velocity→attenuation、velocity→filter cutoff
  （后者按 BASSMIDI 实测行为做了补偿）。

### 3.2 未支持

- 源：CC（CC1/7/10/11/91/93 等）、Channel Pressure、Poly Pressure、Pitch Wheel、
  LFO 输出、ModEnv 输出。
- 目标：Chorus/Reverb send、LFO 参数、ModEnv 参数、其他未列 generator。
- 运行期更新：所有已解析 modulator 只在 note-on 时求值一次；CC/压力/LFO
  驱动的实时变化不会作用到已经发声的 voice。
- 默认 modulator 缺项：CC1→VibLFO、Channel Pressure→VibLFO、CC91→Reverb、
  CC93→Chorus 等。CC7/10/11 目前由通道层近似处理，不是 per-region modulator。

## 四、其他缺口

| 项 | 现状 | 影响/边界 |
|---|---|---|
| `sm24` 24-bit | 自有原始采样路径支持 16/24-bit；xsynth 路径对奇数帧可能解析失败 | 24-bit 库的动态余量 |
| ROM samples | 不支持 | 老式 ROM SoundFont |
| SF3 Vorbis samples | 不支持 | SF3 不是 SF2 规范，但部分库使用 |
| GS/XG 鼓 bank 120/127 | `PercussionMode` 固定成 bank 128 | 使用 GS/XG 鼓 bank 的库会找不到鼓组 |
| stereo 短循环 | 短循环原生路径只覆盖 mono；stereo 仍走目标率 + 尾部补偿 | stereo 短循环仍可能有 1 帧级音准误差/循环相位变化 |
| 长循环 | 走 xsynth 目标率 | 1 帧误差 < 0.4 音分，听感可忽略 |
| 循环 crossfade | 未实现 | SF2 规范本身没有；长循环接缝可能有轻微点击 |
| `sampleModes = 2` | 忽略 | 规范未定义 |
| 原生采样率流式 | 没有 | 所有长循环/非短循环采样加载期转 f32，内存占用高 |
| 逐 region 效果发送 | 没有 | 见 Chorus/Reverb send |

## 五、优先级建议

### P0：决定“像不像真乐器”

1. **ModEnv + ModLfo/VibLFO**：每条 voice 增加第二包络和两个 LFO，
   并接到 pitch/filter/volume。工作量中等偏大，但收益最高。
2. **运行期 CC modulator**：需要 per-region modulator 表 + 通道 CC 状态，
   note-on 只做初始求值，CC 变化时更新活跃 voice。工作量大。
3. **Chorus/Reverb send**：先确认 `yinhe-dsp` 是否已有可复用的 chorus/reverb；
   目前没有，需先做效果器再接 SF2 send。
4. **自研 SF2 加载/重采样**：彻底摆脱 xsynth 的尾部截断和 LGPL 依赖；
   短循环源采样率路径是过渡方案。

### P1：专业音色常用

- `KeynumToModEnvHold/Decay`
- `ModEnvToPitch`、`ModEnvToFilterFc`
- GS/XG 鼓 bank 120/127 保留
- stereo 短循环原生路径
- `sm24` 奇数帧边界

### P2：边缘/兼容

- ROM samples、SF3 Vorbis
- `sampleModes = 2`
- 循环 crossfade
- 原生采样率流式/磁盘流（与 `.sfy` 一起做）

## 六、验证现状

- `cargo test -p yinhe-synth`：全部通过。
- 短循环原生路径对照 FluidSynth 的测试（MSGS/Roland、GeneralUser、Timbres Of Heaven）：
  - MSGS `Synth Bass 2` 全部测试键从 +89/+870 音分回到 **0.0 音分**；
  - GeneralUser 测试音色在 **±0.1 音分**内；
  - Timbres Of Heaven 在 **±0.6 音分**内。
- 长循环/无循环音色仍由 xsynth 目标率路径处理；短循环 mono 以外的 fallback
  仍有 1 帧级取整误差，属于本文第四节列出的边界。

## 七、相关提交

- `5307101d fix(synth): 循环采样在 Sustain 段被插值放大成爆音`
- `7ed7698d fix(synth): SF2 循环点按播放起点换算并补偿重采样尾部`
- 后续短循环源采样率路径见 `sf2_raw.rs` 与 `native_sample_layout`。
