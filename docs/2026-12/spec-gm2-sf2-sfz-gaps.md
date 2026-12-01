# GM2 控制器 / SF2 / SFZ 参数覆盖盘点

> 日期：2026-12-01
> 范围：MIDI 导入 → 通道状态 → `yinhe-synth` 音源 → `yinhe-dsp` 通道处理 → 每轨效果。
> 方法：源码静态审计 + 本机 MIDI/SFZ 语料抽样，不包含新的听感测试。
> 关联旧文档：`spec-sf2-gaps.md`、`spec-sfz-coverage.md`、`spec-sfz-gaps-and-sfy.md`、
> `spec-yinhe-dsp.md`。旧文档中“SF2 仍用 xsynth 解析”“SFZ 只认 39 个 opcode”
> 等描述已经过期，以本文为准。

本文按“**最终能不能听到**”分状态：

| 状态 | 含义 |
|---|---|
| 已实现 | MIDI/文件 → 状态 → 发声或效果，端到端生效 |
| 部分 | 只覆盖一部分路径（例如只在 SF2 生效、只在混音台生效、只解析未发声） |
| 未实现 | 有定义，但当前没有语义或没有接入 |
| 不适用 | 规范未定义，或在单端口合成器里没有可观察语义 |
| 非发声项 | 名称、标签、元数据等，不影响声音 |

---

## 零、先澄清四个容易误解的点

1. **SF2 的 52 个有效 generator 已经全部实现**，不是“还差很多 generator”。
   本轮剩余的是默认 modulator、效果参数、采样格式和 MIDI 导入边界。
2. **CC1 不是完全没实现**：SF2 路径已经把 `CC1 → VibLFO → pitch` 作为默认
   modulator 接上了（`sf2_raw.rs::default_modulators`）。但 SFZ 路径没有 CC1
   颤音；GM2 的“Controller Destination”也没有实现，所以不能把 CC1 当成
   通用、可分配的 GM2 调制轮。
3. **CC7/10/11 不是音源层实现的**：它们由混音台通道处理段
   （`yinhe-audio/src/channel_dsp.rs`）消费。副作用是这些 CC 不会进入音源层，
   SF2 文件里显式写出的 `CC7/10/11 → 某 generator` modulator 读不到实时值。
4. **SFZ 已经不是“xsynth 只认 39 个 opcode”的状态**：现在是自有解析器
   （`crates/yinhe-synth/src/sfz/`）。本机 6254 个 `.sfz` 文件（展开 include
   后 6400 个）实际只出现 67 个不同 opcode，真正落到“未识别”分支的只有
   `amplfo_delay`、`fillfo_delay`、`note_polyphony`、`note_selfmask` 四个。
   更大的缺口是“**解析了但没发声**”和“**整类语义没做**”。

---

## 一、GM2 控制器

### 1.1 通道 CC 总表

只列 GM2/MIDI 1.0 有定义或实际被使用的 CC；未列出的 CC 号规范未定义，
当前只会作为通用 CC 事件存储/导出，不产生音源语义。

| CC | GM2 名称 | 当前行为 | 状态 |
|---:|---|---|---|
| 0 | Bank Select MSB | 音源层选择 bank；鼓通道默认锁 128，GS/XG 的 120..127 可选 | 已实现 |
| 1 | Modulation Wheel MSB | SF2 默认 modulator：`CC1 → VibLFO → pitch`，amount 50；SFZ 只能作为 `xfin/on` 门控来源，没有内建颤音 | 部分 |
| 2 | Breath Controller MSB | 只存档，无音源语义 | 未实现 |
| 4 | Foot Controller MSB | 只存档 | 未实现 |
| 5 | Portamento Time MSB | 只存档；无滑音 | 未实现 |
| 6 | Data Entry MSB | RPN/NRPN 数据入口；RPN 0/1/2 生效 | 部分 |
| 7 | Channel Volume MSB | 混音台通道 `(v/127)^2` 增益；不进音源层 | 部分 |
| 8 | Balance MSB | 只有 Pan，没有 Balance | 未实现 |
| 10 | Pan MSB | 混音台等功率声像；不进音源层 | 部分 |
| 11 | Expression MSB | 混音台通道增益；不进音源层 | 部分 |
| 12/13 | Effect Control 1/2 | 只存档 | 未实现 |
| 16–19 | General Purpose 1–4 | 只存档 | 未实现 |
| 32 | Bank Select LSB | 与 MSB 组合成 14-bit bank 候选 | 已实现 |
| 33 | Modulation Wheel LSB | 只存档；14-bit CC1 未合并 | 未实现 |
| 34 | Breath LSB | 只存档 | 未实现 |
| 36 | Foot LSB | 只存档 | 未实现 |
| 37 | Portamento Time LSB | 只存档 | 未实现 |
| 38 | Data Entry LSB | RPN/NRPN 低 7 位 | 部分 |
| 39/40 | Volume/Balance LSB | 只存档 | 未实现 |
| 42/43 | Pan/Expression LSB | 只存档 | 未实现 |
| 44/45 | Effect Control 1/2 LSB | 只存档 | 未实现 |
| 48–51 | GP 1–4 LSB | 只存档 | 未实现 |
| 64 | Damper (Hold 1) | 音源层踏板，`>=64` 为踩下 | 已实现 |
| 65 | Portamento On/Off | 只存档 | 未实现 |
| 66 | Sostenuto | 只存档 | 未实现 |
| 67 | Soft Pedal | 只存档 | 未实现 |
| 68 | Legato Footswitch | 只存档 | 未实现 |
| 69 | Hold 2 | 只存档 | 未实现 |
| 70 | Sound Variation | 只存档 | 未实现 |
| 71 | Resonance / Timbre | per-voice Q 偏移，64 中性；库无滤波器时无效 | 已实现 |
| 72 | Release Time | per-voice release 时长缩放 | 已实现 |
| 73 | Attack Time | per-voice attack 时长缩放 | 已实现 |
| 74 | Brightness / Cutoff | per-voice cutoff 偏移，64 中性 | 已实现 |
| 75 | Decay Time | 只存档 | 未实现 |
| 76 | Vibrato Rate | 只存档；SF2 只有 CC1 的固定 VibLFO | 未实现 |
| 77 | Vibrato Depth | 只存档；不能改 CC1 深度 | 未实现 |
| 78 | Vibrato Delay | 只存档 | 未实现 |
| 79 | Sound Controller 10 | 只存档 | 未实现 |
| 80–83 | General Purpose 5–8 | 只存档 | 未实现 |
| 84 | Portamento Control | 只存档 | 未实现 |
| 88 | High Resolution Velocity Prefix | 作为通用 CC 存档，没有高分辨率力度前缀语义 | 未实现 |
| 91 | Reverb Send | SF2 路径接到每轨 Freeverb；SFZ 无；不是混音台 bus | 部分 |
| 92 | Tremolo Depth | 只存档 | 未实现 |
| 93 | Chorus Send | SF2 路径接到每轨 chorus；SFZ 无 | 部分 |
| 94 | Celeste / Detune Depth | 只存档 | 未实现 |
| 95 | Phaser Depth | 只存档 | 未实现 |
| 96 | Data Increment | 只存档 | 未实现 |
| 97 | Data Decrement | 只存档 | 未实现 |
| 98 | NRPN LSB | 解析成原生 NRPN 事件；音源层不解释 | 部分 |
| 99 | NRPN MSB | 同上 | 部分 |
| 100 | RPN LSB | RPN 0/1/2 生效；其余保留为低层 RPN | 部分 |
| 101 | RPN MSB | 同上 | 部分 |
| 120 | All Sound Off | 该通道 voice 1ms 淡出 | 已实现 |
| 121 | Reset All Controllers | 音源层通道状态复位；混音台 DSP 不复位 | 部分 |
| 122 | Local Control | 单端口合成器里无意义 | 不适用 |
| 123 | All Notes Off | 释放未踏板保持的 voice | 已实现 |
| 124/125 | Omni Off/On | 单端口合成器里无意义 | 不适用 |
| 126/127 | Mono/Poly Mode | 没有 per-channel mono/poly 分配器 | 未实现 |

补充：

- **GM2 音色集约定**：GM2 用 `CC0=121` + `CC32=variation bank` 访问 256 个音色。
  当前没有“GM2 模式”状态，但显式发 CC0/32 会按 14-bit bank 查库；库没有
  bank 121 时会回退到 bank 0 的同 program（`select_key_infos_multi` 的兜底）。
- **14-bit CC**：除 Bank Select、RPN、NRPN 外，其他 CC 的 LSB（33–37、39/40、
  42–45、48–51）没有与 MSB 合并。`CC1=64 + CC33=127` 不会得到 14-bit 精度。
- **CC121 的复位范围**：`yinhe-synth` 会复位自己的 `ChannelState`，但
  `ChannelDspChain`（CC7/10/11）不会收到 CC121，因此音量/声像/表情保持在
  复位前的值。MIDI 规范里 CC121 也不复位 CC7，但会复位 CC10/CC11，所以
  这里至少 CC10/CC11 的复位是缺的。
- **CC7/10/11 的路由**：`crates/yinhe-audio/src/synth_events.rs` 在转发给
  `yinhe-synth` 前把 `DSP_CHANNEL_CCS`（7/10/11）过滤掉了。因此：
  - 混音台正常；
  - SF2/SFZ 的 `xfin_cc7`、`xfin_cc10`、`xfin_cc11` 以及文件显式
    `CC7/10/11` modulator 只能读到默认值/旧值，不能跟随实时 CC。
  这是当前最值得先修的“路由 bug 级”缺口之一。

### 1.2 GM2 NRPN

GM2 的 NRPN 参数当前**全部没有语义**：MIDI 导入会保留成
`AutomationTarget::Nrpn`，播放时转成 `ControlEvent::Nrpn`，但
`yinhe-synth/src/channel_state.rs` 里是空分支。

| NRPN MSB/LSB | 参数 | 状态 | 备注 |
|---|---|---|---|
| 01 08 | Vibrato Rate | 未实现 | 可映射到 VibLFO 频率 |
| 01 09 | Vibrato Depth | 未实现 | 可映射到 VibLFO 深度 |
| 01 0A | Vibrato Delay | 未实现 | 可映射到 VibLFO delay |
| 01 20 | Filter Cutoff | 未实现 | CC74 已实现，NRPN 别名没接 |
| 01 21 | Filter Resonance | 未实现 | CC71 已实现，NRPN 别名没接 |
| 01 63 | EG Attack Time | 未实现 | CC73 已实现，NRPN 别名没接 |
| 01 64 | EG Decay Time | 未实现 | 没有 CC75 对应实现 |
| 01 66 | EG Release Time | 未实现 | CC72 已实现，NRPN 别名没接 |
| 14rr | Drum Filter Cutoff | 未实现 | rr = 鼓键号 |
| 15rr | Drum Filter Resonance | 未实现 |  |
| 18rr | Drum Pitch Coarse | 未实现 |  |
| 19rr | Drum Pitch Fine | 未实现 |  |
| 1Arr | Drum Level | 未实现 |  |
| 1Crr | Drum Pan | 未实现 |  |
| 1Drr | Drum Reverb Send | 未实现 |  |
| 1Err | Drum Chorus Send | 未实现 |  |
| 1Frr | Drum User Effect Send | 未实现 | BASSMIDI 扩展；GM2 核心之外 |

### 1.3 RPN

| RPN | 参数 | 状态 | 备注 |
|---|---|---|---|
| 0 | Pitch Bend Sensitivity | 已实现 | 默认 2 半音 |
| 1 | Channel Fine Tuning | 已实现 | 14-bit |
| 2 | Channel Coarse Tuning | 已实现 |  |
| 3 | Tuning Program Select | 未实现 |  |
| 4 | Tuning Bank Select | 未实现 |  |
| 5 | Modulation Depth Range | 未实现 | 不能改 CC1/压力的调制深度 |
| 127/127 | RPN Null | 已实现 | 选择器置 127 后不再响应 |

### 1.4 GM2 SysEx

`crates/yinhe-midi/src/parser.rs` 只处理 `TrackEventKind::Midi` 和
`TrackEventKind::Meta`；`TrackEventKind::SysEx` 落到 `_ => {}`，**所有 SysEx
在导入阶段被丢弃**，不会进入工程、不会导出、不会回放。

| 消息 | 状态 | 影响 |
|---|---|---|
| GM1 System On (`F0 7E xx 09 01`) | 未实现 | 没有 GM1 模式状态；多数库默认行为已接近 GM1 |
| GM2 System On (`F0 7E xx 09 03`) | 未实现 | 没有 GM2 模式状态；GM2 专属的默认值/行为不生效 |
| GM System Off | 未实现 | 无 |
| Master Volume (`F0 7F 7F 04 01 ll mm`) | 未实现 | **本机语料约 5.6 万条 / 156 个文件**；淡出/整体音量完全无效 |
| Master Balance (`04 02`) | 未实现 | 无 |
| Master Fine Tuning (`04 03`) | 未实现 | 无 |
| Master Coarse Tuning (`04 04`) | 未实现 | 无 |
| GM2 Reverb 参数 (`04 05 01 ...`) | 未实现 | 只能靠固定 Freeverb，不能选 Type/Time |
| GM2 Chorus 参数 (`04 05 02 ...`) | 未实现 | 只能靠固定 chorus，不能改 Rate/Depth/Feedback |
| GM2 Controller Destination (`09 03`) | 未实现 | CC 不能通过 SysEx 分配到 pitch/filter/amplitude/LFO |
| GM2 Channel Pressure Destination (`09 01`) | 未实现 | 压力不能分配到目标 |
| GM2 Key-Based Controller (`0A 01`) | 未实现 | 单键 volume/pan/reverb/chorus 不生效 |
| Scale/Octave Tuning (`7E 08 08`) | 未实现 | 微分音不生效 |
| GS Reset / XG System On | 未实现 | 只保留 CC 路径的鼓 bank 120..127 兜底 |
| MIDI Tuning Standard | 未实现 | 无 |

### 1.5 Aftertouch

`yinhe-synth` 内部其实已经支持：

- `ControlEvent::ChannelPressure(f32)`；
- `ControlEvent::KeyPressure { key, value }`；
- SF2 modulator 的 `ChannelPressure` / `PolyPressure` 来源；
- `ChannelState.channel_pressure` / `key_pressure[128]`。

但端到端没有接通：

- `midly::MidiMessage::ChannelAftertouch` / `Aftertouch` 在
  `crates/yinhe-midi/src/parser.rs` 的 `match` 里落到 `_ => {}`；
- `AudioEvent`（`crates/yinhe-audio/src/audio_model/event.rs`）没有压力变体；
- 因此播放事件流里永远不会出现这两个 `ControlEvent`。

结论：**synth 侧已就绪，MIDI 模型侧缺失**。本机语料里 Channel Pressure
约 1.5 万条 / 31 个文件，Poly Pressure 只有 77 条 / 4 个文件，所以
Channel Pressure 优先。

### 1.6 GM2 默认值偏差

| 项 | GM2 默认 | 当前 | 影响 |
|---|---:|---:|---|
| CC7 Channel Volume | 100 | 混音台 127 | 未写 CC7 的文件约响 2 dB |
| CC10 Pan | 64 | 64 | 一致 |
| CC11 Expression | 127 | 127 | 一致 |
| CC71 Resonance | 64 | 64 | 一致 |
| CC72 Release | 64（中性） | `None`（用库原值） | 语义等价 |
| CC73 Attack | 64（中性） | `None`（用库原值） | 语义等价 |
| CC74 Brightness | 64 | 64 | 一致 |
| CC75 Decay | 64（中性） | 无 | 未实现 |
| CC76/77/78 Vibrato | 64 | 无 | 未实现 |
| CC91 Reverb Send | 40 | 40（SF2） | 一致 |
| CC93 Chorus Send | 0 | 0（SF2） | 一致 |


### 1.7 本机语料使用情况（抽样，含重复副本）

| 类别 | 规模 | 说明 |
|---|---:|---|
| Master Volume SysEx | 约 56,654 条 / 156 文件 | 两个重复文件占 85%；仍然是最高优先级 SysEx |
| Channel Pressure | 约 15,397 条 / 31 文件 | 比 Poly Pressure 值得先做 |
| Poly Pressure | 77 条 / 4 文件 | 低频 |
| RPN 0,0 | 约 53,954 条 / 1,028 文件 | 弯音灵敏度是刚需 |
| NRPN | 约 15,154 条 / 174 文件，177 种参数 | 集中在 1,32 / 1,10 / 1,9 / 1,8 / 1,100 |
| GS SysEx | 346 文件 | 多数是 GS Reset |
| XG SysEx | 60 文件 | XG System On |
| GM2 System On | 1 文件 | 极少 |
| GM2 04 05 | 1 文件，仅 Reverb 组 | 极少 |

优先级建议：**Master Volume、Channel Pressure、NRPN 的 8 个常用参数、
CC75–78、CC7/10/11 路由**。GM2 效果参数和 KBC/Controller Destination
本机几乎没有样本，可以排后。

---

## 二、SF2

### 2.1 52 个有效 generator

全部已实现。下表按功能分组，括号内是 SF2.04 的 generator 索引。

| 类别 | generator | 状态 | 实现位置 |
|---|---|---|---|
| 采样定位 | startAddrsOffset(0)、endAddrsOffset(1)、startloopAddrsOffset(2)、endloopAddrsOffset(3)、startAddrsCoarseOffset(4)、endAddrsCoarseOffset(12)、startloopAddrsCoarseOffset(45)、endloopAddrsCoarseOffset(50) | 已实现 | `sf2.rs::sample_layout` |
| 音高 | coarseTune(51)、fineTune(52)、scaleTuning(56)、overridingRootKey(58) | 已实现 | `sf2.rs::make_key_info` |
| 音高调制 | modLfoToPitch(5)、vibLfoToPitch(6)、modEnvToPitch(7) | 已实现 | `voice.rs::refresh_lfo` |
| 滤波 | initialFilterFc(8)、initialFilterQ(9)、modLfoToFilterFc(10)、modEnvToFilterFc(11) | 已实现 | `voice_params.rs` + `voice.rs` |
| 音量/声像 | initialAttenuation(48)、pan(17)、modLfoToVolume(13) | 已实现 | `sf2.rs` + `voice.rs` |
| ModEnv | delay/attack/hold/decay/sustain/releaseModEnv(25–30)、keynumToModEnvHold/Decay(31/32) | 已实现 | `sf2_runtime.rs` + `voice.rs::advance_mod_env` |
| VolEnv | delay/attack/hold/decay/sustain/releaseVolEnv(33–38)、keynumToVolEnvHold/Decay(39/40) | 已实现 | `sf2.rs::make_key_info` |
| LFO | delay/freqModLFO(21/22)、delay/freqVibLFO(23/24) | 已实现 | `sf2_runtime.rs` |
| 效果发送 | chorusEffectsSend(15)、reverbEffectsSend(16) | 已实现 | `effects.rs` |
| 区域/选择 | instrument(41)、keyRange(43)、velRange(44)、keynum(46)、velocity(47)、sampleID(53)、sampleModes(54)、exclusiveClass(57) | 已实现 | `sf2_raw.rs` + `sf2.rs` |

说明：

- `sampleModes` 支持 0（不循环）、1（连续循环）、3（Sustain 循环）；
  2 在 SF2.04 里未定义，当前按不循环处理，不算缺口。
- `endOper`、`reserved1..3`、`unused1..5` 不是功能参数，忽略。
- `initialAttenuation` **没有**乘 FluidSynth 的 EMU 0.4 系数。这是有意的：
  本工程输出增益按 xsynth/BASSMIDI 量级标定，乘 0.4 会让多数音色响
  8–12 dB。与 FluidSynth 做 A/B 时不要把这当成 bug。

### 2.2 SF2 默认 modulator

SF2.04 8.4 定义了 10 条默认 modulator。当前端到端生效 6 条（其中 #10 由
`ChannelState` 统一施加，不在 `default_modulators()` 表里），3 条由混音台
近似替代，1 条有意关闭：

| # | 默认 modulator | 当前 | 说明 |
|---:|---|---|---|
| 1 | Velocity → initialAttenuation，amount 960，concave/negative/unipolar | 已实现 | `sf2_raw.rs::default_modulators` |
| 2 | Velocity → initialFilterFc，amount -2400 | 未实现（有意） | BASSMIDI 实测不应用；文件显式写出的 velocity→filter 仍生效 |
| 3 | ChannelPressure → vibLfoToPitch，amount 50 | 已实现 | 但 MIDI 导入还不会产生 ChannelPressure |
| 4 | CC1 → vibLfoToPitch，amount 50 | 已实现 | 这是“CC1 没实现”误解的来源 |
| 5 | CC7 → initialAttenuation，amount 960 | 未在音源层 | 混音台 `(v/127)^2` 近似；CC7 事件被过滤，显式 modulator 读不到实时值 |
| 6 | CC10 → pan，amount 500，bipolar | 未在音源层 | 混音台等功率声像近似；同上 |
| 7 | CC11 → initialAttenuation，amount 960 | 未在音源层 | 混音台增益近似；同上 |
| 8 | CC91 → reverbEffectsSend，amount 200 | 已实现 | 每轨 Freeverb |
| 9 | CC93 → chorusEffectsSend，amount 200 | 已实现 | 每轨 chorus |
| 10 | PitchWheel → initial pitch，amount 12700，受 PitchWheelSensitivity 控制 | 已实现 | 由 `ChannelState::pitch_multiplier` 统一施加，不在 modulator 表里 |

因此，只数 `default_modulators()` 表，表内缺 #2、#5、#6、#7；#10 虽不在
表里，但由 `ChannelState` 实现了。按“最终听感”统计，#5/#6/#7 有混音台
近似，#2 是有意关闭。

### 2.3 Modulator 系统

已实现：

- 来源：`NoController`、`NoteOnVelocity`、`NoteOnKeyNumber`、
  `PolyPressure`、`ChannelPressure`、`PitchWheel`、
  `PitchWheelSensitivity`、CC 0..127；
- 副来源（amount source）；
- 方向 Positive/Negative；
- 极性 Unipolar/Bipolar；
- 曲线 Linear/Concave/Convex/Switch；
- 变换 Linear/Absolute；
- instrument 层覆盖同 identity 的默认 modulator；
- preset 层叠加同 identity 的 modulator；
- 运行期 CC/压力/弯音变化时重算活跃 voice。

未实现：

- **链接 modulator**：destination bit 15（指向另一个 modulator）在
  `sf2_raw.rs::parse_modulators` 里直接跳过；
- **链接来源**：source 的 Link（general index 127）没有被识别，
  `parse_sources` 返回 `None`，该 modulator 丢弃；
- **PitchWheel 默认弯音的重复叠加**：默认弯音由 `ChannelState` 施加，
  如果文件再显式写一条 `PitchWheel → pitch`，会双重弯音。极少见。

### 2.4 Hydra / zone / 采样结构

已实现：

- `phdr`、`pbag`、`pgen`、`pmod`、`inst`、`ibag`、`igen`、`imod`、
  `shdr`、`smpl`、`sm24`；
- preset/instrument global zone；
- SF2.04 9.4 的 preset/instrument 合并规则；
- preset 非法 generator 过滤；
- keyRange / velRange 在 preset 与 instrument 层求交；
- preset modulator 叠加、instrument modulator 覆盖；
- 16-bit PCM、24-bit `sm24`；
- 立体声 `sample_link` 左右配对，加载期交错；
- 保留源采样率，播放倍率乘 `源采样率 / 目标采样率`；
- `dwEndloop` 按闭区间最后一帧；
- 每个 key 按 velocity 边界切区间，不再逐 0..127 复制 `KeyInfo`；
- 惰性展开 preset，未选中的 preset 不生成 key map；
- `exclusiveClass` 在 note-on 时掐掉同通道同类旧 voice。

文件级/头部参数：

| 结构 | 状态 |
|---|---|
| `RIFF/sfbk`、`LIST pdta/sdta` | 已读 |
| `ifil` 版本 | 不读；只按扩展名和 `sample_type` 区分 SF3/ROM |
| `INAM/ISFT/ICRD/IENG/IPRD/ICOP/ICMT/ISBJ` | 不读（非发声） |
| preset / instrument / sample 名称 | 不读（非发声） |
| `phdr/pbag/pgen/pmod/inst/ibag/igen/imod/shdr/smpl/sm24` | 已读 |

未实现 / 边界：

| 项 | 现状 | 影响 |
|---|---|---|
| SF3 Vorbis (`sample_type 0x0010`) | 跳过该 region；`.sf3` 扩展名直接拒绝 | SF3 库不能播 |
| ROM sample (`sample_type 0x8000`) | 跳过该 region | 老式 ROM SoundFont |
| linked sample (`sample_type 0x0008`) | 只认 left/right，linked 当 mono | 极少数库的链接采样 |
| `origpitch = 255` | 没有“无音高样本”特判；若库用 255 表示无音高，会得到极低播放倍率 | 个别效果样本可能几乎静音 |
| `sampleModes = 2` | 规范未定义，按不循环 | 不算缺口 |
| `pmod`/`imod` 缺失 | 按空表处理 | 已容错 |
| preset/instrument 名称、`INAM/ISFT/ICRD/...` | 不读 | 非发声项 |
| 全采样解码常驻 | 每个 `shdr` 采样解码成 f32；大库选中大 preset 时峰值高 | 内存/加载时间 |

### 2.5 SF2 仍缺的“参数”清单

只列会改变声音或行为的：

1. 默认 modulator #2（velocity→filter）——有意关闭，可按需做成开关。
2. 默认 modulator #5/#6/#7 的音源层版本——目前由混音台近似，且
   CC7/10/11 被路由过滤，文件显式 modulator 读不到实时值。
3. 链接 modulator（dest bit 15）与链接来源（index 127）。
4. SF3 / ROM / linked sample / origpitch 255。
5. GM2 SysEx 对 SF2 效果参数的实时控制（Type/Time/Feedback 等）。
6. MIDI aftertouch 导入（synth 已支持，模型没接）。
7. 大库内存：全量 f32 解码，没有流式/按需释放。

---

## 三、SFZ

### 3.1 解析器与覆盖概况

当前 SFZ 走自有解析器：

- `crates/yinhe-synth/src/sfz/lexer.rs`：注释、标签、`#include`、`#define`；
- `sfz/opcodes.rs`：opcode → 字段；
- `sfz/region.rs`：`<control> < <global> < <master> < <group> < <region>` 继承；
- `sf_parser/sfz.rs`：region → `(key, vel)` 快照；
- `sf_parser/extra.rs`：门控/轮次/释放/LFO 侧表。

本机语料（6254 个 `.sfz` 文件，展开 `#include` 后 6400 个文件）统计：

- 67 个不同 opcode；
- 真正未识别：`amplfo_delay` 1746、`fillfo_delay` 1746、
  `note_polyphony` 1、`note_selfmask` 1；
- 识别但只计数、不发声的：`end` 1398、`sustain_sw` 162、`transpose` 90、
  `pitch_keytrack` 81、`fileg_*` 536、`pitcheg_*` 408 等；
- 解析了但完全没消费者：`effect1` 8101、`pitchlfo_freq` 5211、
  `fillfo_freq` 5206。

### 3.2 已实现并生效的 opcode

| 类别 | opcode |
|---|---|
| 文件/结构 | `#include`、`#define`、`<control>/<global>/<master>/<group>/<region>`、`default_path`、`sample` |
| 键位/力度 | `key`、`lokey`、`hikey`、`lovel`、`hivel`、`pitch_keycenter` |
| 音量/声像 | `volume`、`pan`、`amp_veltrack`、`amp_keytrack`、`amp_keycenter`、`pan_veltrack`、`pan_keytrack`、`pan_keycenter` |
| 滤波 | `cutoff`、`resonance`、`fil_type`（仅 LP/HP/BP/1-pole LP）、`fil_keytrack`、`fil_keycenter`、`fil_veltrack` |
| 包络 | `ampeg_start`、`ampeg_delay`、`ampeg_attack`、`ampeg_hold`、`ampeg_decay`、`ampeg_sustain`、`ampeg_release`、`ampeg_vel2release` |
| 循环/采样 | `offset`、`loop_start`、`loop_end`、`loop_mode`、`trigger=release`、`loop_mode=one_shot` |
| CC 门控 | `xfin_loccN`、`xfin_hiccN`、`xfout_loccN`、`xfout_hiccN`、`on_loccN`、`on_hiccN`、`set_ccN`（仅 `<control>`） |
| 选择/轮次 | `seq_length`、`seq_position`、`sw_last`、`sw_lokey`、`sw_hikey`、`lorand`、`hirand` |
| 释放/互斥 | `group`、`off_by` |
| 音高 | `tune`、`pitch_random` |
| LFO | `amplfo_depth`、`amplfo_freq`、`amplfo_phase` |

### 3.3 解析了但没有发声

| opcode | 本地用量 | 现状 |
|---|---:|---|
| `effect1` | 8101 | 解析进 `SfzRegion.effect1`，没有任何消费者；Starry Studio Grand 每个 group 写 37，当前没有混响发送 |
| `pitchlfo_depth/freq/phase` | freq 5211 | 写进 `LayerExtra.pitchlfo` 和 `CpuVoice.pitch_lfo`，但 `pitch_lfo` 从未被读取；`has_lfo` 也不看它 |
| `fillfo_depth/freq/phase` | freq 5206 | 解析进 `SfzRegion.fillfo`，`push_extra` 根本不拷贝，`LayerExtra` 没有字段 |
| `fil_type` 的 3/4/5/6 极点 | 本地少量 | 全部被压成 2 极点；`hpf_1p` 也不是 1 极点 |

### 3.4 完全没有解析/生效的 opcode（按类别）

#### 采样播放

`start`、`end`、`count`、`direction`、`loop_count`、`loop_type`、
`loop_crossfade`、`loop_tune`、`loop_startccN`、`loop_endccN`、
`loop_lengthccN`、`loop_end_offset`、`delay`、`delay_random`、`delay_ccN`、
`delay_onccN`、`delay_beats`、`delay_samples`、`sync_beats`、`sync_offset`、
`sample_fadeout`、`offset_ccN`、`offset_random`、`offset_mode`、
`reverse_loccN`、`reverse_hiccN`、`waveguide`。

影响：`end` 在本地库出现 1398 次，但当前 `stop = u32::MAX`，会播到文件末尾；
反向、延迟、循环交叉淡化都没有。

#### 键位/力度/MIDI 条件

`lochan`、`hichan`、`loccN`、`hiccN`、`lobend`、`hibend`、
`loprog`、`hiprog`、`lochanaft`、`hichanaft`、`lopolyaft`、`hipolyaft`、
`lotimer`、`hitimer`、`note_offset`、`octave_offset`、`sw_note_offset`、
`sw_octave_offset`、`xfin_lokey/hikey/lovel/hivel`、
`xfout_lokey/hikey/lovel/hivel`。

注意：`on_loccN/on_hiccN` 已实现，但 `loccN/hiccN`（region 条件）没有；
两者不是一回事。`xfin/xfout` 目前只做了 CC 版本，键位/力度交叉淡化未做。

#### 幅度/声像扩展

`width`、`position`、`amp_velcurve_N`、`amp_random`、`gain_ccN`、
`volume_onccN`、`pan_onccN`、`pan_random`、`pan_law`、`rt_decay`、
`xf_cccurve`、`xf_keycurve`、`xf_velcurve`、`phase`、`amplitude`、
`amplitude_onccN`、`position_keytrack`、`position_veltrack`、
`global_volume/master_volume/group_volume`、
`global_amplitude/master_amplitude/group_amplitude`。

其中 `amp_velcurve_N` 和 `amp_random` 对钢琴/鼓的力度手感影响最大。

#### 滤波器/EQ

`fil2_*`（第二滤波器全部）、`cutoff_ccN`、`cutoff_onccN`、
`cutoff_chanaft`、`cutoff_polyaft`、`resonance_ccN`、`resonance_onccN`、
`fil_random`、`fil_gain`、`fil_mode`、`eq1/2/3_freq`、`eq1/2/3_gain`、
`eq1/2/3_bw`、`eq1/2/3_type`、`noise_*`。

#### 包络

`fileg_*`（第二滤波包络）、`pitcheg_*`（音高包络）、`eg01..eg08`、
`ampeg_vel2attack`、`ampeg_vel2decay`、`ampeg_vel2hold`、
`ampeg_vel2sustain`、`ampeg_vel2delay`、`ampeg_*ccN`、
`ampeg_*_curveccN`、`ampeg_*_shape`、`ampeg_*_dynamic`、
`ampeg_*_zero`、`amp_attack/decay/...` 别名。

本地 `fileg_* + pitcheg_*` 约 944 次，主要来自 Starry Studio Grand；
当前只有一条振幅包络。

#### LFO

`pitchlfo_delay`、`fillfo_delay`、`amplfo_delay`、`lfoNN_*` 通用 LFO、
`lfo_phase`、`lfo_fade`、`*_onccN` 的 LFO 调制。

#### 音高扩展

`pitch_veltrack`、`tune_veltrack`、`tune_keytrack`、`bend_smooth`、
`bend_step`、`bend_stepup`、`bend_stepdown`、`pitch_onccN`。

#### 合成器/脚本

`oscillator`、`wave`、`script`、`_mod`、`sample_dyn_paramN`。

`amplfo_delay` 在本地 KSP/Steinway 库出现 1746 次，当前 tremolo 从
note-on 立即开始，而不是延迟 1 秒。

#### CC 调制/曲线

`gain_ccN`、`volume_ccN`、`pan_ccN`、`pitch_ccN`、`tune_ccN`、
`cutoff_ccN`、`resonance_ccN`、`ampeg_*ccN`、`controller_ccN`、
`varNN_*`、`*_curveccN`、`*_smoothccN`、`*_stepccN`、`<curve>` 段、
`set_hdccN`、`set_realccN`。

这是 SFZ 的“用户拧旋钮改音色”机制；当前只支持 `xfin/xfout/on` 三类门控，
不支持连续调制。

#### 开关/选择

`sw_down`、`sw_up`、`sw_previous`、`sw_vel`、`sw_default`、`sw_label`、
`sw_lolast`、`sw_hilast`、`sustain_sw`、`sostenuto_sw`、`sustain_cc`、
`sustain_lo`、`sostenuto_cc`、`sostenuto_lo`、`choke_group`、`choke_cc`。

#### 声部生命周期

`off_mode`、`off_time`、`off_curve`、`off_shape`、`polyphony`、
`note_polyphony`、`note_selfmask`、`polyphony_stealing`、`rt_dead`、
`trigger=first/legato`。

#### 输出/效果

`effect2`、`output`、`bus`、`fx`、`send1/send2`、`sample_dyn_paramN`。

#### 采样格式

当前只支持 WAV（hound）：16/24/32-bit 整数、1/2 声道（>2 取前两声道）。
不支持 FLAC、OGG、AIFF、MP3、8-bit WAV；32-bit float WAV 会按整数读取，
不能当浮点样本使用。

### 3.5 已实现 opcode 的语义差距

| 项 | 现状 | 影响 |
|---|---|---|
| `xfin/xfout` | 只在 note-on（或 release 层创建）求值 | 发声中拧 CC 不会改变已响音符的层增益；Starry 用 CC14/15/20 当 Piano/Hammers/Pedal 音量，这是可感知差异 |
| `pitch_keytrack` | 忽略，恒定 100% 键位跟踪 | Starry `<master>` 写 0，照字面实现会变单音；需要参考播放器 A/B 后再定 |
| `transpose` | 忽略 | 本地有 9 处非 0（-12/12/-5），这些 preset 音高会错 |
| `bend_up/bend_down` | 忽略 | 只用通道 RPN 弯音范围 |
| `pitch_veltrack` | 忽略 | 力度不能改音高 |
| `end` | 忽略，`stop = u32::MAX` | 本地 1398 次，采样会播过头 |
| `off_by` | 新音触发时 1ms 淡出 | `off_mode=normal`/`off_time` 未区分；本地 `off_mode` 0 次，但语义不完整 |
| `loop_crossfade` | 忽略 | 长音循环接缝可能有驻波/嗡嗡 |
| `sustain_sw` | 忽略 | 仍按标准 CC64 工作；本地 162 次全为 off，暂无可闻损失 |
| `sw_default` | 忽略 | 依赖默认 keyswitch 的库要用户先按键才发声 |
| `sw_previous` | 忽略 | 依赖上一个键的切换不生效 |
| `ampeg_start` | 已实现 | 这一点旧文档写错了，当前确实生效 |
| `ampeg_vel2release` | 已实现 | 其他 `ampeg_vel2*` 未实现 |
| `loop_mode=one_shot` | 已实现 | 忽略 note-off/踏板，播到采样末尾 |
| `trigger=release` | 已实现 | 仅 release，不含 first/legato |

### 3.6 解析器/诊断层面的问题

1. `sfz/opcodes.rs` 的“已知但不参与发声”分支和“真正未识别”分支写入同一个
   `unknown_opcodes`，`sf_diagnostics` 无法区分两者，UI 会把 `end`、
   `transpose` 这类“已知未实现”当成“未识别”。
2. `ampeg_` 前缀的未知变体走空分支，**既不生效也不计数**，
   `ampeg_vel2attack/decay/sustain` 永远不会出现在诊断里。
3. `fil_keytrack` 在精确匹配里已经处理，后面的 `name == "fil_keytrack"`
   分支不可达（小重复）。
4. `<control>` 之外的 `set_ccN` 被静默忽略，也不计数。
5. `load_dense_soundfonts_many` 把 `<control> set_ccN` 直接写进
   `ChannelState.cc`，没有调用 `set_cc_default`；因此 `set_cc0/32/71/74`
   不会同步 `bank`、`bank_lsb`、`filter_cutoff_cc`、`filter_resonance_cc`
   这些语义字段。门控读 `cc` 数组不受影响，但滤波/换 bank 会失效。
6. `channel_dsp.rs` 顶部注释说处理段消费 CC7/10/11/71/74，实际只处理
   7/10/11；71/74 已经移到音源层。注释过期。
7. `sf_parser.rs` 与 `lib.rs` 顶部还写着“SFZ 委托 xsynth-soundfonts”，
   实际已换成自有解析器。注释过期。

---

## 四、跨层问题汇总

### 4.1 MIDI 导入保留/丢弃

| MIDI 消息 | 导入 | 回放 | 导出 |
|---|---|---|---|
| NoteOn/NoteOff | 保留 | 保留 | 保留 |
| CC 0..127 | 保留为自动化 lane | 按 CC 分发；只有部分有语义 | 保留 |
| Program Change | 保留 | 保留 | 保留 |
| Pitch Bend | 保留 | 保留 | 保留 |
| RPN（CC100/101 + 6/38） | 保留为 `AutomationTarget::Rpn` | 0/1/2 生效，其余忽略 | 保留 |
| NRPN（CC98/99 + 6/38） | 保留为 `AutomationTarget::Nrpn` | 音源层全部忽略 | 保留 |
| Channel Pressure | **丢弃** | 无 | 无 |
| Poly Pressure | **丢弃** | 无 | 无 |
| SysEx | **丢弃** | 无 | 无 |
| GM1/GM2 System On、Master Volume、GS/XG | **丢弃** | 无 | 无 |

### 4.2 路由

- CC7/10/11：混音台 DSP；音源层收不到。
- CC71/74：音源层 per-voice 滤波；不进混音台 DSP。
- CC91/93：音源层每轨效果发送；不是混音台 bus send。
- CC64、CC72/73、CC0/32、CC6/38、CC100/101：音源层。
- CC120/121/123：音源层；混音台 DSP 不参与。
- CC92/94/95、CC1（SFZ）、CC75–78 等：只存档，无消费者。

### 4.3 效果

- SF2 路径有每轨 chorus/reverb，参数固定：
  - chorus：rate 0.3 Hz、base delay 12 ms、depth 4 ms、wet 0.5；
  - reverb：Freeverb 8 comb + 4 allpass、feedback 0.756、wet 0.9。
- 不支持 GM2 Reverb/Chorus 的 Type/Time/Rate/Depth/Feedback 参数。
- SFZ 的 `effect1` 没有接到这套效果。
- CC92/94/95 没有对应的 tremolo/detune/phaser 效果。

---

## 五、建议实施顺序

### P0：影响面最大、已有用户语料证据

1. **Master Volume SysEx 导入/回放**（本机 5.6 万条，淡出完全无效）。
2. **Channel Pressure 导入**（1.5 万条；synth 侧已就绪，只差模型和事件）。
3. **CC7/10/11 同时送音源层**（只给 SF2 modulator 读，不再重复施加增益；
   解决显式 modulator 和 SFZ CC7/10/11 门控读不到实时值）。
4. **NRPN 0108/0109/010A/0120/0121/0163/0164/0166**（对应 CC76/77/78/
   74/71/73/75/72 的别名；本机 NRPN 集中在这些参数）。
5. **CC75 Decay Time**；与 CC72/73 一样做包络时长缩放。
6. **CC76/77/78**：接到 SF2 VibLFO 的频率/深度/delay；SFZ 可先只影响
   已有 `pitchlfo`（如果后续实现）。

### P1：GM2 完整性

7. **CC65/66/67/68/69/84**：portamento、sostenuto、soft、legato、hold 2。
   其中 portamento 需要 per-voice 滑音状态，工作量最大。
8. **CC92/94/95**：tremolo/detune/phaser 深度；可以先只做参数存储和
   SF2 效果的深度缩放。
9. **CC96/97 Data Increment/Decrement**：RPN 数据增减。
10. **RPN 5 Modulation Depth Range**：CC1/压力的调制深度可调。
11. **CC121 复位混音台 CC10/CC11**（至少让 DSP 收到复位或单独处理）。
12. **GM2 Reverb/Chorus 参数 SysEx**：先把固定参数变成可调参数。
13. **GM2 Controller Destination / KBC / Scale-Octave Tuning**：
    本机语料极少，可按需求排后。

### P2：SFZ 音色表现力

14. **`effect1` 接到每轨 reverb send**（Starry 8101 次）。
15. **`fillfo` / `pitchlfo`**（先把已解析的字段接到 voice；`amplfo_delay`
    一并修）。
16. **`fileg_*` / `pitcheg_*` / 通用 `eg`**（Starry 944 次）。
17. **`amp_velcurve_N` / `amp_random` / `velocity_*`**（钢琴力度手感）。
18. **`*_cc` 连续调制**（cutoff/volume/pan/pitch/resonance）。
19. **`fil2_*` / EQ / 多极点滤波**（至少不要静默降级，lint 要报）。
20. **`end` / `start` / `count` / `direction` / `loop_crossfade`**。
21. **`sw_default` / `sw_previous` / `sw_down/up` / `sustain_sw`**。
22. **`off_mode` / `polyphony` / `note_polyphony` / `choke_*`**。
23. **`transpose` / `pitch_keytrack` / `pitch_veltrack` / `bend_up/down`**
    （先做参考播放器 A/B，避免把 Starry 钢琴变单音）。
24. **SFZ 采样格式**：FLAC/OGG/AIFF 按需；32-bit float WAV 至少不要读错。

### 不做/暂缓

- SF3 Vorbis、ROM sample：除非用户明确要播这类库。
- 链接 modulator/source：极少数库。
- CC122/124–127：单端口合成器没有可观察语义。
- `sampleModes=2`：规范未定义。

---

## 六、验证与边界

- 本文是静态审计，没有重新跑音频回归；所有“已实现”以代码路径为准。
- 本机语料统计来自脚本抽样，包含重复副本，数量用于排序而非精确验收。
- 旧文档 `spec-sf2-gaps.md` 的“52 generator 全部实现”仍然成立；
  但 `spec-sfz-gaps-and-sfy.md` 里“exclusiveClass、ModEnv、Vibrato 未接”
  等条目已经过期，以本文为准。
- 如果后续要按本文施工，建议每个 P0 项单独 commit，并补：
  - MIDI 导入 → `AudioEvent` → `ControlEvent` 的单测；
  - SF2 单音 A/B（FluidSynth/BASSMIDI）听感对比；
  - SFZ 真实库（Starry Studio Grand、KSP）回归。

---

## 七、代码索引

| 主题 | 文件 |
|---|---|
| SF2 RIFF/hydra/采样 | `crates/yinhe-synth/src/sf_parser/sf2_raw.rs` |
| SF2 zone 合并/KeyInfo | `crates/yinhe-synth/src/sf_parser/sf2.rs` |
| SF2 modulator/ModEnv/LFO | `crates/yinhe-synth/src/sf_parser/sf2_runtime.rs` |
| SF2 运行期 voice | `crates/yinhe-synth/src/cpu_synth/voice.rs` |
| SF2 效果发送 | `crates/yinhe-synth/src/effects.rs` |
| 音源层 CC/RPN/踏板 | `crates/yinhe-synth/src/channel_state.rs` |
| 音源层事件派发 | `crates/yinhe-synth/src/cpu_synth/events.rs` |
| SFZ 词法/opcode/继承 | `crates/yinhe-synth/src/sfz/` |
| SFZ → KeyInfo | `crates/yinhe-synth/src/sf_parser/sfz.rs` |
| SFZ 运行期门控/LFO | `crates/yinhe-synth/src/sf_parser/extra.rs` |
| MIDI 导入 | `crates/yinhe-midi/src/parser.rs` |
| 音频事件模型 | `crates/yinhe-audio/src/audio_model/event.rs` |
| CC 到 synth 的过滤 | `crates/yinhe-audio/src/synth_events.rs` |
| CC 到 DSP 的路由 | `crates/yinhe-audio/src/engine_render/dispatch.rs` |
| 通道 DSP（CC7/10/11） | `crates/yinhe-audio/src/channel_dsp.rs` |
| 通道 DSP 参数表 | `crates/yinhe-types/src/automation.rs` |
