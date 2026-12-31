# yinhe-synth 合成正确性与 GS/MSGS 兼容性审计报告（阶段 1 基线）

后续进度与产品决定见 [DAW 前的 MIDI 基础里程碑](synth-compat-roadmap.md)。

- 审计日期：2026-12-31
- 基线提交：`91bcb88a2`（Chase 跳转状态与连续播放一致性修复后）
- 被测对象：Yinhe 自研 `yinhe-synth`（`CpuSynth`）与完整 `AudioEngine` 播放链路
- 参照对象：本地 FluidSynth 2.6.2（离线渲染）+ 同一份 `MSGS.sf2`；另结合 SpessaSynth / TiMidity++ / BASSMIDI 公开行为约定与 Roland GS 地址规范分析
- 验收样本：
  - 真实作品：`BotB 60184 Kot and A64 - ~ GENERAL SERUM ~.mid`（MSGS 目标，17,397 音符，PPQ 480，全长 244.3s）
  - 音色库：`/Users/jieneng/Music/Soundfonts/MSGS.sf2`（3,262,696 字节，236 个 preset，bank 列表 `[0,1,2,3,4,5,6,7,8,9,16,24,32,128]`）
- 约束：不 vendor、不复制 FluidSynth（LGPL）或 SpessaSynth（GPL）源码；不为特定 MIDI 写特判。

## 一、审计方法与基线口径

本阶段不只读源码猜测，而是搭建了两类客观测量：

1. **受控测试序列 A/B 渲染**
   - 生成 13 组参数化小 MIDI（CC7/CC11 阶梯、velocity 阶梯、CC10 pan 阶梯、PB+RPN 联合调音与 CC121 边界、CC1 调制轮、CC120 停音、CC123 踏板保持、同 tick PC/NoteOn 字节顺序、Bank 变奏音色切换）。
   - FluidSynth 命令行参数：`-ni -T wav -O s16 -r 48000 -g 1.0 -R 0 -C 0`（关闭混响与合唱，增益固定）。
   - Yinhe 侧用完整 `AudioEngine`（`dispatch` + `CpuSynth` + `channel_dsp` 通道音量声像段 + mixer）渲染同一份 MIDI，不绕过引擎通道处理段。
   - 绝对输出电平基准：FluidSynth（`-g 1.0`）比 Yinhe 引擎默认总线输出高约 11.9 dB（固定增益基准差，非动态曲线差异）；因此所有音量/声像指标均按各自基准段做**相对 dB / 归一化比较**。
2. **原 MIDI 原始字节流核查**
   - 直接解析 SMF 的 tick、状态字节、SysEx 内容、PC/NoteOn 同 tick 先后顺序，统计问题在本曲中的实际出现频次，区分“通用语义差异”与“本曲实际听感差异”。

复现材料：
- `docs/2026-12/synth-audit/gen_cases.py`：生成测试 MIDI 并调用 FluidSynth 渲染参照 WAV。
- `docs/2026-12/synth-audit/analyze.py`：计算相对 dB、音分、残留电平、波形互相关并输出 JSON。
- Rust 侧完整链路渲染 harness：`crates/yinhe-audio/src/engine_tests/synth_audit.rs`（`synth_audit_render_cases`，`#[ignore]`，通过环境变量 `YINHE_AUDIT_DIR`、`YINHE_AUDIT_SF2` 指定输入，不写死特定曲名）。

复跑方式：

```bash
python3 docs/2026-12/synth-audit/gen_cases.py
YINHE_AUDIT_DIR=/tmp/yinhe-synth-audit cargo test --release -p yinhe-audio --lib synth_audit_render_cases -- --ignored
python3 docs/2026-12/synth-audit/analyze.py
```

## 二、核心实测数据摘要

### 2.1 已验证正确（排除外部报告猜测，不建议改动）

| 项目 | FluidSynth 实测 | Yinhe 实测 | 结论 |
|---|---|---|---|
| CC7 音量曲线（127/100/64/40/20 相对 127 的 dB） | 0 / -4.10 / -11.90 / -20.00 / -32.10 | 0 / -4.15 / -11.90 / -20.07 / -32.11 | 最大差 0.07 dB，基本一致 |
| CC11 表情曲线（同上） | 0 / -4.20 / -11.90 / -20.11 / -32.10 | 0 / -4.15 / -11.90 / -20.07 / -32.11 | 最大差 0.05 dB；**不存在双重衰减**（`default_modulators` 明确排除了 CC7/10/11，MSGS.sf2 也无自定义 CC11 调制器） |
| Velocity 响度曲线（vel 127→20 相对 dB） | 0 / -4.21 / -11.91 / -20.11 / -32.12 | 0 / -4.11 / -11.77 / -19.77 / -31.39 | 基本吻合（最大差 0.73 dB） |
| Velocity→音色亮度响应 | 亮度指标 -23.72~-23.62 dB（基本不变） | -19.31~-19.27 dB（同样不随 vel 变） | MSGS.sf2 下两边都不启用速度滤波亮度变化，响应一致；固定明亮度基线有约 4.4 dB 代理指标差 |
| RPN0 + Pitch Bend | RPN0=12、PB 满偏约 +1189.7c（基准音本身 441.04Hz） | 对应 +1200.5c（基准 439.91Hz） | PB 与 RPN0 联合调音准确 |
| RPN1 微调 / RPN2 粗调 | RPN1 叠加 +50.0c、RPN2+RPN1 共 +1251.6c | RPN1 叠加 +50.0c、RPN2+RPN1 共 +1251.8c | 误差 <1 音分 |
| CC121 Reset Controllers | 重置弯音/RPN，保留 Bank/Program，活跃 voice 弯音归零回中心 | 行为一致（`0x79` 分支触发 `changed_cc=0x79` 的 `reset` 循环重算全部活跃 voice 速度） | 与 FluidSynth 一致；且正确保留 SFZ `set_cc` 默认门控 |
| CC120 All Sound Off（音符闭合正确时） | CC120 后 30/80/150ms 电平 -110.6 dB | CC120 后 30/80/150ms 电平 -101.8 dB（1ms 淡出后静音） | 完整链路 CC120 有效（原曲 1,734 条 CC120 能送达音源） |
| 鼓组 Bank 128 preset 查找首选 | MSGS.sf2 含 bank=128 prog=0/16/25/56 | `select_layers_inner` 首选 `(bank, preset)`，命中 `(128, 16)` 等 | 只要通道鼓组状态正确，Power/TR-808/SFX 能被正确选中 |
| MSGS.sf2 自定义 `amt=0` 关闭默认颤音 | CC1 / ChPres → `vibLfoToPitch amt=0` | `same_identity`（Linear curve 一致）按身份替换默认项 | 默认颤音被文件正确关闭，无重复叠加 |
| Chase 跳转状态一致性 | 连续播放基准 | 参数化边界、队列压缩、静音恢复、真实文件关键 tick 全过 | 上一轮已修复并有回归锁定 |

### 2.2 确认的兼容性问题与差异表

| 编号 | 层级 | 问题 | 证据（源码 / 实测 / 原曲频次） | 对本曲听感影响 | 优先级与归属阶段 |
|---|---|---|---|---|---|
| D1 | MIDI 解释层 | **SysEx 导入全部丢弃** | `crates/yinhe-midi/src/smf.rs` 的 `0xF0 \| 0xF7` 分支只 `read_varlen_slice` 丢弃；`TrackSink` 只有 `meta`/`channel`。原曲 19 条 SysEx 全丢：tick 0 GM System On、tick 60 GS Reset、tick 120 XG System On、tick 124~184 共 16 条 GS `40 1x 15` Rhythm Part 配置 | 直接引发 D2 鼓组错误，且 GS Reset 的清通道状态与 GM/XG 模式切换语义全部丢失 | **P0（阶段 3/4）** |
| D2 | 鼓组映射 | **GS Rhythm Part 未实现，CH11 被当旋律音色播放** | Roland GS 地址 `40 1x` 声部映射为 `x=0→CH10`、`x=1..9→CH1..9`、`x=A..F→CH11..16`；`15` 参数 `0=Off, 1=Map 1, 2=Map 2`。原曲先把 16 声部全写 0，再把 `40 10 15=01`（CH10 Map 1）、`40 1a 15=02`（CH11 Map 2）。当前 `percussion_declarations` 只认每 port CH10、界面手动鼓开关或 CC0>=120。实测 CH11 有 1,321 个音符，CC0=0，首 PC=16（tick 189）、后续 PC=25/56 | **严重**。CH11 本应是 Power 鼓组（bank 128 prog 16）/ TR-808 鼓组（128/25）/ SFX（128/56），实际按 Bank 0 播放 Organ 1 / Steel-str.Gt / Trumpet；显式写 0 的 14 个声部“非鼓组”语义也未参与仲裁 | **P0（阶段 4）** |
| D3 | 音色层 / 通道 DSP 职责重叠 | **CC10 声像双重应用** | `voice.rs` 的 `apply_sf2_modulation` 将 `GEN_PAN` 调制量应用到 voice 的 `pan_l/pan_r`（MSGS.sf2 自带 `biCC10→pan amt=1000` 调制器）；同时 `dispatch.rs` 将 CC10 交给 DSP `ChannelPan`（等功率曲线）再算一遍。实测 pan=[0,32,64,96,127] 的 L/R 差：Yinhe 为 `[+107.3, +31.0, +1.64, -27.0, -106.5] dB`（单级等功率理论为 `[∞, +7.57, -0.04, -11.7, -∞]`） | 中心 CC10=64 偏左 1.64 dB，pan=32 声像偏移达 31 dB（应约 7.6 dB）。本曲有 431 条 CC10，声像位置失真 | **P1（阶段 5）** |
| D4 | 离线导出一致性 | **`yinhe-cli render` 忽略 CC7 / CC11 音量** | `crates/yinhe-cli/src/render.rs` 的 `render_capture` 直接驱动裸 `CpuSynth` 并将各通道 buffer 原样相加，完全绕过 `AudioEngine` 的 `channel_dsp`（CC7/11/10 增益声像所在层）。实测 `cc7_curve` 用 CLI 渲染各档差异全为 **-0.01 dB**（完全不随 CC7 变化），但 CLI JSON 报告却输出 `unsupported_automation_events: 0` | 若用户用 `yinhe-cli render` 导出本曲（43,339 条 CC11），所有表情/音量自动化失效且无任何警告。GUI 的 `ExportJob` 走 `engine.render`，两条离线路径语义分裂 | **P1（阶段 5）** |
| D5 | 事件顺序 / 数据模型 | **同 tick 同 target 多 CC 未去重，实时播放取 max 而 chase/UI 取最后值** | `parser.rs` 的 `group_automation_events` 不去重，lane 内保留同 tick 多条值；`value_at` 取同 tick 最后一条（`tick <= target` 的 partition_point），而播放 `aggregate_max_reps` 对非 PB/RPN1/2 取 `max`。本曲 lane 同 tick 不同值 CC11 共 63 处，其中 `max != last` 有 **3 处**：CH2 tick 14700 `[62,0]`、14840 `[118,0]`、14900 `[124,0]`（MIDI 后写应为 0，播放却取 62/118/124） | 3 个位置的表情没有压到 0，幅度偏差大但时间短；lane 内同 tick 多点也干扰编辑语义与曲线插值 | **P1/P2（阶段 2/5）** |
| D6 | 控制器语义 | **CC123 在延音踏板下提前释放** | `process_control_channel` 处理 `all_notes_off` 只检查 `!v.held_by_damper`，而 `held_by_damper` 只在 NoteOff 时才置位。实测踏板踩着发 CC123：FluidSynth 踏板期间维持响度（-36.7 dB）、松踏板后 release（-55.6 dB）；Yinhe CC123 后立即 release（同窗口 -54.2 dB）、松踏板前已静音（-150 dB） | 本曲 CC123 为 **0 条**，对本曲听感无影响；通用 GM 兼容缺陷 | **P2（阶段 5）** |
| D7 | 事件顺序 | **同 tick 事件按类型分批 dispatch（CC/PC 先于 NoteOn），不完全遵循文件字节顺序** | `dispatch` 先跑 CC 循环再跑 NoteOn；测试中同 tick 把 NoteOn 放在 PC 前时，FluidSynth 用旧音色起音（波形与 piano_ref 相关系数 1.0），Yinhe 强制用新 PC（与 organ_ref 相关系数 1.0）。跨轨同通道同 tick 多 PC 的顺序由聚合与轨道顺序决定，不完全等于原始跨轨交错顺序 | 原曲同轨同 tick 全是 PC 在 NoteOn 前（5,548 处），且 NoteOn 后紧跟另一 PC 的交错为 **0 处**，故对本曲音色基本无影响；属于通用 MIDI 语义差异 | **P2（记录，谨慎评估改动）** |
| D8 | 鼓组 bank 映射细节 | **鼓 bank 120..127 回退丢 preset 号 / PercussionMode 锁死 CC0** | `channel_state.rs` 中 `PercussionMode(true)` 强写 `bank=128`，之后 CC0 只在 `120..=127` 时允许改 bank；一旦 CC0=120..127，`sf_parser.rs` 的 `(120..128)` 回退分支回退到 `(128, 0)` 而非 `(128, preset)` | 本曲 CH10 的 CC0 全为 0（被忽略保持 bank 128），鼓组 bank 120..127 未触发，故本曲暂不受影响；属于 GS 变奏鼓组/音色映射隐患 | **P2（阶段 4 顺带梳理）** |
| D9 | 表达链路 | **Aftertouch（0xA0/0xD0）在工程模型与回放事件流中断链** | `smf.rs` 其实已解析 `0xA0`/`0xD0` 并回调 `sink.channel`（外部报告说导入层丢弃不准确）；但 `parser.rs` 未转成 lane/回放事件，回放 `AudioEvent`/`SynthEvent` 分发链无 pressure 类型（只有 `live_synth`/`midi_live` 实时直通支持 `ChannelPressure`/`KeyPressure`） | 本曲 Aftertouch 为 **0 条**，对本曲听感无影响 | **P2（后续阶段路线）** |
| D10 | 系统复位 | **GM System On / GS Reset / XG System On 缺失的通道复位副作用** | 即使实现了 D1 的 SysEx 存储与传输，当前解释链没有 GM Reset（重置 bank/pan/volume/modulation/RPN 等 GM 通道状态并设鼓组为仅 CH10）和 GS Reset（GS 模式复位、清除 XG 鼓组设置、重置乐器映射）以及 XG System On（XG 参数与 bank 规则切换）的状态机 | 本曲 tick 0 GM On → tick 60 GS Reset → tick 120 XG System On 混发；在 MSGS 中 GM On 与 GS Reset 后的复位范围影响初始音色/bank 状态 | **P0（阶段 4）** |

## 三、对原报告结论的核对结论

1. “CC11 存在双重衰减或曲线不对”的猜测：**实测不成立**（完整链路下与 FluidSynth 差 <0.1 dB）。真正存在双重应用的是 **CC10 声像**（D3）。
2. “Aftertouch 导入层跳过丢失”的猜测：**定位不准**。底层解析器已回调，断点在 `parser.rs` 与回放模型/事件流（D9）。
3. “鼓组可能因为 CH11 没有 Rhythm Map 声明而播成 Bank 0 风琴/吉他”的判断：**成立且已证实为最大 P0 听感来源**（D2），并补充了 GS Reset / GM On / XG On 与全部 16 声部显式配置（D10）。
4. 原报告建议拆掉 `CC-RPN-CC` 并立即全仓重构：**不采纳对 CC-RPN-CC 的删除**。工程层保留 RPN 语义 lane 是人类编辑与可编辑性的刻意设计；架构整理的目标改为消除**重复的通道/RPN 状态解释**与 **SysEx 系统状态的散落**，把 GS/GM/XG 语义集中在独立的 MIDI 语义解释模块中。
5. 外部开源项目参考价值与许可边界：FluidSynth（LGPL-2.1+）、SpessaSynth（GPL-3.0）仅用于行为对照与测试方法参考；不引入其源码、不 vendor。

## 四、对通用架构整理（阶段 2）的输入

结合本审计确认的重复状态与转换点，阶段 2 的边界确定为：

- **保留**：工程内 RPN lane 存储（可编辑）与面向外部乐器/插件出口的 CC 转换；上一轮统一的 `ChaseSkip` 与 chase 恢复语义。
- **集中解释**：新增一个独立的 MIDI 设备/通道语义状态机（承载 GM/GS/XG 模式、GS Rhythm Part、System Reset、RPN/NRPN 线协议选择器状态、SysEx 产生的设备控制意图）。它的职责是**把原始 MIDI 线协议事件（CC 流、RPN CC 序列、SysEx）解释成统一的通道/系统控制效果**，替代现在散落在 `parser.rs` RPN 预扫描、引擎 `ChannelState` RPN 逻辑、`yinhe-synth` `RpnSelector` 中的多套互不相同的线协议解释。
- **分层边界**：设备状态机不进入逐音符/Voice 数据结构（保持每音符 0 字节协议开销）；编辑器/播放/离线渲染共用同一份状态迁移规则。

## 7. 阶段 2–5 修复闭环与复测结果（2026-12-31）

> 上文第 3 节表格保留阶段 1 基线快照作为对照；本节记录后续各阶段的修复与复测证据。
> 修正一处基线描述：原曲 tick 120 的 `7f 7f 04...` 经核对厂商字节并非 Yamaha XG 官方帧（官方 XG System On 为 `43 1n 4C 00 00 7E 00`），本曲真实模式序列为 GM On（tick 0）→ GS Reset（tick 60）→ GS Part 配置（tick 124~184）。该条非官方帧已字节级无损保留在工程中，但不触发 XG 模式切换。

| 基线条目 | 状态 | 修复方式与复测结果 |
| --- | --- | --- |
| D1 SysEx 导入全丢 | 已修复（阶段 3，`5eda24c8f`） | 导入/工程模型/`.yin` 尾部可选第 8 段/MIDI 导出/播放游标全链路打通；未知厂商与 `F7` 续包逐字节往返一致；旧版读取器读含第 8 段工程忽略尾段仍可打开 |
| D2 GS Rhythm Part / CH11 鼓组（含 D10 Reset） | 已修复（阶段 4，`9d2a2c845`） | `DeviceState` 实现官方 GM/GS/XG Reset 与 GS `40 1x` Part（Rhythm `15H`、Bank MSB/LSB、Program）解释；GS `x` 到 MIDI 通道映射按 Roland 规范（`0→CH10`，`1..9→CH1..9`，`A..F→CH11..16`）；seek 按 SysEx 前缀重放重建。MSGS.sf2 实测 CH11 的 Program 16（Power）/25（TR-808）/56（SFX）PCM 与 CH10 标准鼓组（bank 128）逐样本一致（`max_diff < 1e-3`），与 Bank 0 旋律明显不同；原曲 19 条 SysEx 全导入且 CH11 声明后 bank=128、声明前 bank=0 |
| D8 鼓变奏 bank 120..127 回退丢 preset | 已修复（阶段 4，`9d2a2c845`） | 回退顺序改为先 `(128, preset)` 再 `(128, 0)`，附单测 |
| RPN 多套解释器与裸 CC6 选择器串扰 | 已修复（阶段 2，`c924e1828`） | `yinhe-types` 唯一 `RpnDecoder` 供导入器与音源共用；chase 快照只消费语义 RPN 事件、与裸 CC 状态解耦；裸 CC6/38 出口前补 RPN Null 防残留选择器误食；原始 CC 直播 vs lane chase 往返调音等价回归通过。注：曾加的同 tick 去重在 `791f3b06d` 回滚以保留往返计数设计 |
| D3（表中声像条目）CC10 双重声像 | 已修复（阶段 5） | `Sf2Runtime` 构建时剔除源为 CC10、目标为 `GEN_PAN` 的调制器并清理对应 `cc_mask`（音色静态 pan 与非 CC10 的 pan 调制如 LFO→pan 保留），CC10 声像唯一归 `ChannelPan`。复测 `pan_curve` L/R 差由修复前 `[+107.3, +31.0, +1.64, -27.0, -106.5] dB` 变为 `[+107.7, +9.32, +1.64, -6.14, -105.9] dB`：中心 1.64 dB 来自 MSGS 采样自身 L/R 能量不对称，pan=32 相对中心恰为单级等功率步进 +7.58 dB |
| D4 `yinhe-cli render` CC7/11/10 失效 | 已修复（阶段 5） | `ChannelDspChain` 提升至 `yinhe-dsp::cc::chain` 供主引擎与 CLI 共用；CLI 按 `DSP_CHANNEL_CCS` 把 CC7/10/11 分流到通道 Gain→Pan 链按采样点精确处理，不再混入裸 `CpuSynth` 缓冲直接求和。端到端测试验证 CC7=64 相对 127 衰减约 `-11.9 dB`（与主引擎一致）、CC10=127 左声道接近静音 |
| D5（表中同 tick CC 条目）播放取 max 与 chase 取末值不一致 | 已对齐（阶段 5） | `AutomationLane::value_at` 在目标生效 tick 的同 tick 事件组上按 `aggregate_max_reps` 同一规则选代表值（PitchBend 与 RPN1/2 取末值，CC/RPN0 等取 max），保留 lane 原始多事件以维持导入/导出往返计数。补单测验证 `[62,0]` 在 `value_at` 下返回 62 与实时聚合一致。注意：对原曲 3 处 `[大值, 0]` 而言，播放本来就取 max 发出大值，本次统一的是「chase 与连续播放一致」这一核心不变量 |
| 同 tick PC 先于 NoteOn | 保留现状（有边界说明） | 原曲 5,548 处同 tick PC+NoteOn 全部是 PC 在 NoteOn 前（0 处交错/颠倒），现有 PC 优先顺序与原曲一致；极少数 MIDI 手写在 NoteOn 后才写 PC 的字节流在导入 lane 模型后统一按 PC 先生效，作为 lane 化模型的既定语义边界保留 |
| CC123 与踏板保持的包络细节 | 未改（记录剩余差距） | CC123 期间踏板保持与非踏板 voice 释放逻辑已存在；差异在 MSGS 音色松踏板后的释放曲线衰减斜率（`after_pedal` 窗口 FluidSynth 残留 -55.6 dB、Yinhe 更低），属音源包络曲线细节而非 chase/SysEx 状态问题，本阶段不做未充分验证的包络公式改动 |

阶段 5 变更涉及依赖边：`yinhe-cli` 新增对叶子 crate `yinhe-dsp` 的依赖（`yinhe-dsp` 仅依赖 `yinhe-mixer`，不构成循环）。
