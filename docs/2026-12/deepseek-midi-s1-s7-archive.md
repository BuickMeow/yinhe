# Yinhe MIDI 合成器兼容性第二期 · 原始任务书存档

> **已暂缓，非当前执行指令。** RC 阶段只执行 [OpenCode RC Goal](opencode-rc-goal.md)。以下保留当时的完整提示词，包含旧的优先级、连续执行要求和历史基线。未来重新立项时再逐项选取。

---

请开展 Yinhe MIDI 合成器兼容性第二期工程（S0–S7）。

本轮是此前 M1–M6、R0–R6 的延续，目标是全面提升 MIDI 控制器兼容性、合成正确性、GS/XG 设备支持以及实际音乐还原能力。

请尽量一口气连续完成所有阶段。每阶段独立提交和验收，完成一个阶段后直接进入下一个阶段，不需要反复询问我是否继续。遇到某个具体问题受阻时，记录原因并继续其他独立任务。

允许修改生产代码、测试、文档及必要的验证工具。

本轮最终需要交付可测试的 release .app。

# 一、首先阅读这些文档

必须先理解仓库现状、历史决策以及此前已经解决的问题，避免重复建设、恢复已删除的旧路径或破坏已有语义。

最高优先级：

1. AGENTS.md
2. TODOS.md（刚刚更新，请先阅读最新工作树版本）
3. docs/2026-12/midi-state-renewal.md
4. docs/2026-12/midi-state-renewal-acceptance.md
5. docs/2026-12/deepseek-midi-m1-m6.md
6. docs/2026-12/midi-m1-m6-acceptance.md
7. docs/2026-12/synth-compat-roadmap.md
8. docs/2026-12/synth-compat-audit.md
9. docs/2026-12/synth-audit/m4-result.json

工程质量及验收相关：

10. docs/2026-12/engineering-quality-roadmap.md
11. docs/2026-12/architecture-checks.md
12. docs/2026-12/guard-usage.md
13. docs/2026-12/yinhe-edit-contracts.md
14. docs/2026-12/yinhe-desktop-reliability.md
15. docs/2026-12/yinhe-workflow-qa.md
16. docs/2026-12/desktop-ui-decisions.md
17. docs/2026-12/desktop-ui-acceptance.md
18. docs/2026-12/desktop-gallery-qa.md

其他文档按需阅读。

如果文档与当前代码不一致，以实际代码、Git 历史和可复现证据为准，记录差异。

开工前检查 git status、当前 HEAD、近期提交以及现有并行会话改动。

此前 R0–R6 完成版本为：

Yinhe 0.1.0 Build 4471
e5cc300b1

我现在对这个版本的整体听感比较满意，请把它作为重要的听感回归基线。如果实际开工 HEAD 已经变化，还需区分开工基线与上述历史基线。

TODOS.md 有我自己刚刚整理的内容，必须保留。其他会话的 MIRINAE 文档和无关改动也不要覆盖、回滚或意外提交。

# 二、本轮长期目标

我希望 Yinhe 逐步成为优秀的专业 MIDI 编辑器与软音源。

在进一步发展 DAW 功能之前，必须尽量将 MIDI 基础能力做好，包括：

- CC、RPN、NRPN、PC、Bank、PB、压力消息等标准表达。
- 可逆、可编辑的高层工程数据。
- 正确的 MIDI 文件导入导出。
- 正确的实时播放、Chase、循环、试听和离线渲染。
- 高质量 SF2、SFZ 音源播放。
- 尽量达到 BASSMIDI 的合成正确性和听感。
- 在有明确标准、参考设备和验证证据的前提下超越 BASSMIDI 的功能覆盖。
- 逐渐完善 GM、GM2、GS、XG 兼容性。
- 保持一亿音符工程下的工作量与内存可控。

MIDI 兼容的目标是尽可能正确地交换和解释事件。

不能承诺不同音色库、不同硬件设备、不同合成器之间完全相同的听感。

.yin 保存完整的编辑上下文，标准 MIDI 尽可能保留所有能够表达的设备消息。未知消息也必须能够无损往返。

不要引入 Yinhe 私有 NRPN 冒充标准 GS/XG 效果。

# 三、必须继续遵守的历史设计

1. MIDI 输入、可编辑工程数据、乐器输入三者分层。

CC → 可编辑 RPN/NRPN → CC
CC0/32 + PC → Yinhe PC → 对应普通 MIDI 事件

保留原始表达、事件顺序与独立 Bank 操作能力。

2. 不得把 PB Range 限制为 24 半音。

保持已有大范围弯音能力，覆盖 36、48、96、127 等场景。

3. 所有源 MIDI 轨道都应保留。

空轨道、纯 Meta、纯名称、纯歌词、Setup、纯控制器轨、纯 SysEx 轨均不能默认丢弃。

4. 事件顺序与状态抽象同时存在。

原始事件顺序决定状态如何产生。
Chase 应当恢复目标位置应有的状态。
同轨同 tick 保留有意义的实际顺序。
跨轨使用稳定、可解释的合并规则。
不同 tick 即使量化到同一采样点也必须保持时间因果。

5. 保留 R4 的 Solo、Mute、自动化旁通区分。

独奏隔离音符与音频。
控制器自动化继续遵守独立控制掩码。
显式手动静音优先。
旁通某个控制来源时应立即恢复其他有效来源或适用默认值。

6. AR 来源轨电平与 MIX 混音输出电平保持独立。

7. 通道默认鼓属性与设备运行时实际鼓组状态保持分离。

禁止 SysEx 播放时直接篡改用户工程默认设置。

8. 不允许为实现新参数而无必要地给每个音符增加字段。

禁止以一亿音符工程性能、内存或音频稳定性作为兼容性提升的代价。

# 四、建立本轮文档

请建立以下长期可维护文档，名称可以按仓库已有习惯微调：

docs/2026-12/midi-synth-s1-s7.md
本轮任务、架构决策、实施顺序及风险。

docs/2026-12/midi-controller-compatibility.md
MIDI 参数兼容性矩阵。

docs/2026-12/gs-xg-compatibility.md
GS/XG 设备兼容路线、参数来源、实现情况和长期规划。

docs/2026-12/midi-synth-s1-s7-acceptance.md
每阶段提交、验证结果、实际样本证据、差异与剩余问题。

对照测试机器可读结果可以放在现有 synth-audit 目录下。

不要提交本地 MIDI、音色、受版权保护的音乐、音频渲染产物、第三方二进制或大型临时文件。

尽量从实际参数定义或测试产物生成兼容性信息，避免人工维护与代码重复的第二套参数事实。

# S0：修复现有编辑器回归

## S0.1 Track X 显示回归

R1 提交 7174b66b3 删除了以下旧代码：

if td.name.is_empty() {
    td.name = format!("Track {}", tracks.len());
}

保留原始空轨名是正确的，但显示层未完整提供回退。

请实现统一的轨道显示名称规则。

要求：

- 原始 MIDI 空轨名继续保存为空。
- 未命名普通轨道显示 Track X。
- 尽可能沿用历史编号与现有产品编号规则。
- 真实轨名始终优先。
- 不破坏 Master、文件夹、音频轨及其他特殊轨道语义。
- AR、PR、AM、右栏、图层、轨道选择器、混音相关引用等适用入口共用显示规则。
- 双击重命名时编辑真实名称。
- 用户清空名称后重新显示自动名称。
- 导出 MIDI 时不写入虚构的 Track X。
- 保存 .yin、重开、撤销重做保持真实名称。
- 用户真实命名为 Track X 时不得误判为空名称。

不要在解析器中恢复旧的虚构名称。

## S0.2 点击添加音轨卡死

检查 TODOS.md 中该问题。

先复现，定位实际卡死或长耗时位置，检查锁、消息循环、音频模型重建、工程复制、轨道插入和 UI 刷新。

涉及多阶段性能问题时使用 release + Tracy。

覆盖空工程、普通 MIDI、多轨 MIDI、较大工程。
检查插入、撤销、重做、连续添加和播放中添加。

## S0.3 力度条消失

检查 TODOS.md 中：

力度条完全消失，只能拖动，看得见拖动的那一个。

排查 PR/AM 力度数据、渲染路径、GPU/egui 图层、裁剪、失效通知、选择状态与编辑预览。

验证静止、滚动、缩放、选择、拖动、撤销重做。
保留原始编辑语义和 GPU 性能。

如果存在其他会话已完成的修复，核实后直接复用结果，避免重复修改。

S0 每个独立问题分别提交。

# S1：建立完整 MIDI 参数兼容性矩阵

全面审计当前实现，不能因为参数能在 UI 创建，就认为合成器已经支持。

范围至少包括：

- CC 0–127 全部编号。
- 14-bit MSB/LSB 控制器组合。
- 标准 RPN。
- 已知 NRPN。
- Bank Select、Program Change。
- Pitch Bend 与 Pitch Bend Sensitivity。
- Channel Pressure。
- Polyphonic Key Pressure。
- Channel Mode。
- Universal SysEx。
- GM/GM2/GS/XG 相关基础消息。
- 已有的厂商扩展。

每个已定义参数至少说明：

- 编号、名称、标准或设备来源。
- 数据位宽、范围、默认值及适用条件。
- MIDI 导入。
- 工程保存与重开。
- UI 创建、查看、编辑。
- MIDI 导出及顺序保真。
- 实时播放。
- Seek/Chase。
- Solo/Mute/旁通恢复。
- 循环播放。
- 试听与实时输入。
- CLI/离线渲染。
- 内置 SF2 响应。
- 内置 SFZ 响应。
- 外部 MIDI 或插件透传。
- 实际单位及其公式依据。
- BASSMIDI 对照情况。
- 测试覆盖及剩余差异。

状态明确区分：

已实现且验证正确
已实现但存在差异
支持编辑与透传
仅保留原始数据
尚未实现
设备相关
标准未定义或保留
未测

不能将全部 128 个 CC 都强行赋予虚构音频效果。

检查 M1 已有参数表能否直接作为统一事实来源。
发现重复映射、重复默认值、重复公式时，确认语义一致后消除。

完成后给出按实际价值排序的缺失能力清单，并在后续阶段持续更新。

# S2：统一播放、试听、跳转与设备状态

优先核查 TODOS.md 的三个问题：

1. 开始播放没有及时使用鼓，必须暂停再播放。
2. 取消静音的音轨会直接演奏前面的音符？
3. 随机跳转会有短暂的钢琴。

其中部分可能已由 R0–R6 解决，请重新复现，不要直接假定仍然存在。

明确区分：

- 目标位置仍在持续的音符。
- 已经结束的历史音符。
- 踏板维持的音符。
- 重新触发造成的错误起音。
- 设备状态尚未恢复时使用默认钢琴音色。

R0–R6 验收文档已经指出，预览和实时 MIDI 输入仍然有扁平 cc_events 路径，未完整纳入 SysEx Reset 设备状态。

请彻底审计以下入口：

- 从曲首播放。
- 从任意位置播放。
- 连续 seek。
- 暂停与恢复。
- 循环回卷。
- 播放中 Solo/Mute。
- 自动化 lane 旁通。
- Setup 轨旁通。
- 鼠标试听。
- PR 键盘试听。
- 实时 MIDI 键盘输入。
- 音色切换。
- 音频模型替换。
- CLI 导出。
- 离线渲染。

设计统一、可复用的设备状态解释和恢复规则。

重点检查：

- 首次 NoteOn 前 Bank、PC、CC、RPN、NRPN、PB、鼓组及设备模式是否已正确生效。
- 是否出现异步队列中的顺序竞争。
- 旧设备状态是否污染新工程。
- 是否存在多个独立状态机对同一参数作出不同解释。
- 同通道多轨控制来源移除后的回落。
- System Reset、CC121、CC120、CC123 的作用范围。
- NRPN 与 CC 同义参数。
- 多端口隔离。
- 外部设备与插件没有可信默认值时的处理。

不得靠延迟播放、sleep、重复发送固定次数、强行重启整个音频引擎掩盖错误。

验证真实引擎交接点和音频输出。
不能只测试某个辅助函数返回的值。

# S3：BASSMIDI 第二轮合成正确性对照

复用已有 M4 工具、测试、机器可读结果和本地 BASS/BASSMIDI。

本机已有参考资源：

/Users/jieneng/Documents/GitHub/mojie/bass

上一轮实际运行版本：

BASS 2.4.12.3
BASSMIDI 2.4.10.0

核实当前可用版本并记录。

不得用 FluidSynth 的结果冒充 BASSMIDI 的测量结果。

可以参考 FluidSynth、SpessaSynth、TinySoundFont、MuseScore 等开源实现的设计思路，注意许可证，不 vendor，不直接复制不兼容代码。

不要反编译闭源库。通过公开 API、标准文档、输入输出实验与合法参考实现分析行为。

先保留现有 94 个用例，扩展新的对照矩阵。

以下为重点优先级。

## S3.1 Vibrato / Modulation

- CC1 Modulation。
- CC76 Vibrato Rate。
- CC77 Vibrato Depth。
- CC78 Vibrato Delay。
- 相关 RPN/NRPN。
- SF2 默认调制器、自定义调制器和已有音色 LFO 参数。

已知上一轮 MSGS 样本中：
CC77 在 BASSMIDI 有明显响应，而 Yinhe 为 0。

确认产生差异的原因，检查音色自身 vibLfoToPitch 为 0 时的控制器解释。

测量实际音高变化、调制深度、频率、延迟、活跃 Voice 更新行为。

覆盖控制器在 NoteOn 前、持续发声期间、Release 期间发生改变。

## S3.2 Filter

- CC71 Resonance。
- CC74 Brightness。
- NRPN 同义参数。
- SF2 initialFilterFc、initialFilterQ。
- SFZ 对应参数。
- Key/Velocity/ModEnv/LFO 对滤波器的调制。
- 参数平滑、截止频率边界、滤波器稳定性。

检查映射曲线、单位、斜率、共振峰、有效频率及实际输出频谱。

使用多个音色和标准化测试信号，不要仅针对某一首歌调参。

Cyberhexad 中 CC74 对高频有巨大影响，必须保留历史证据。

R0–R6 已确认 M1 前与当前版本之间的主要差异来自事件顺序语义修正。

禁止为恢复历史错误行为而改变正确事件顺序、删除 Setup 或无依据压制高频。

本轮要进一步确认正确事件状态下的滤波算法。

## S3.3 Envelope

- CC72 Release。
- CC73 Attack。
- CC75 Decay。
- SF2 包络阶段及 timecents。
- SFZ 包络。
- NoteOff、强制结束与踏板释放。
- 活跃 Voice 上参数变化。

已有差异包括：

- Release/Decay 幅度形状。
- Halo Pad 65/72 档 t90 约 62ms 差异。
- Halo Pad 127 档约 725ms 差异。

不要推翻已经验证正确的 CC73 曲线。
先确认差异来自基础音色包络、算法、参数叠加、阶段切换还是测量口径。

## S3.4 Pedal 与 Channel Mode

- CC64 Sustain。
- CC66 Sostenuto。
- CC67 Soft Pedal。
- CC120 All Sound Off。
- CC121 Reset All Controllers。
- CC123 All Notes Off。
- CC124–127 模式相关消息。

重点复核 CC64+123 松踏板后的尾音形状。

检查同音重叠、重复 NoteOn、跨轨共享通道、延音期间换音色、停止与跳转。

## S3.5 Reverb / Chorus 现状

首先建立 CC91、CC93 的实际对照。

区分发送量映射、效果器本身、干湿声比例、声像、反馈、延迟、尾音时长和设备默认效果参数。

后续在 S7 进一步处理。

所有音频实验：

- 尽量多档控制值，重点包含 0、1、32、63、64、65、96、126、127。
- 有必要时完整扫描 0–127。
- 感知差异与数值差异分开记录。
- 检查采样率、块大小、音量、增益、归一化、音色版本、音符速度、音高、声道。
- 检查 NaN、Inf、爆音、削波、异常反馈。
- 使用 SF2 和 SFZ 各自合理的参考。
- 如果 BASSMIDI 不支持某种音源格式，不得宣称完成了对应格式的直接 BASSMIDI 对照。
- 不允许仅提高音量或改变全局增益来获得表面听感提升。

参数值到实际单位的 UI 显示必须与最终合成算法共用可信公式。

# S4：补全通用 MIDI 控制能力

依据 S1 审计结果，尽量补齐高价值的标准功能。

至少检查：

1. Channel Pressure。
2. Polyphonic Key Pressure。
3. Portamento Time、Portamento Switch、Portamento Control。
4. Modulation Depth Range。
5. 14-bit CC。
6. RPN Fine Tuning、Coarse Tuning。
7. Data Entry MSB/LSB、Increment/Decrement、Null Selection。
8. Sostenuto、Soft Pedal。
9. Mono/Poly 模式。
10. 已知 GM2 和 GS NRPN 音色参数。

已经实现的项目补证据即可。

对每个新增功能，确保数据层、工程层、编辑入口、播放、Chase、导出形成完整闭环。

特别注意：

- Poly Pressure 必须保留按键维度。
- Channel Pressure 与 Poly Pressure 不得混用。
- 14-bit CC 不能错误吞掉两个原本独立存在的控制事件。
- 数据选择器和 Data Entry 必须按端口、通道、顺序解释。
- 未知 NRPN 不得丢弃或错误重置为 0。
- 外部 MIDI 或插件支持透传时，不得因内置合成器不响应就删除事件。
- 模式参数、触发事件、持续状态必须区分。
- 高层工程表示仍须保有可编辑性与必要的原始表达信息。

如果某个功能影响工程格式，必须遵守 AGENTS 的兼容性、历史、保存、加载与迁移要求。

# S5：GS/XG 设备兼容架构

正式启动 GS/XG 长期建设。

开始实现前，应查阅真实公开设备手册与 MIDI Implementation 文档。

优先参考：

Roland SC-55 / SC-88 / SC-8850 系列 GS MIDI Implementation。
Yamaha MU 系列、XG Specifications、XG MIDI Data Format。
MIDI Association 的 MIDI 1.0、GM、GM2 公开资料。

已有 synth-compat-roadmap.md 提供部分官方参考链接，请继续利用。

首轮明确选择具体的 GS 和 XG 参考设备/规格版本，记录差异，不要把所有设备型号视作完全一致。

建立统一的设备参数描述和解释体系。

每个已知参数考虑：

- 参数身份。
- 厂商、型号或兼容配置。
- 消息格式。
- SysEx 地址和有效载荷长度。
- Device ID。
- 参数取值范围、单位、枚举。
- 默认值与初始化条件。
- 端口、Part、通道、鼓件或效果器作用域。
- 校验和。
- Reset 行为。
- 设备切换行为。
- 合成器支持程度。
- 原始消息编码与反向编辑。
- 官方资料出处和页码。

优先复用现有参数注册表、DeviceState、SysEx 存储、事件顺序和 Chase 机制。

避免重新制造一套完全独立的 CC/RPN/NRPN/SysEx 系统。

建议架构方向：

原始 MIDI 消息
→ 设备与协议解释
→ 有明确身份、作用域和顺序的参数状态
→ 合成器乐器响应
→ DSP 处理

这是职责划分，不要求为每一级新增对象或中间数据结构。

需要允许：

- 多端口拥有不同设备模式。
- 同一条工程中同时存在不同设备的消息。
- 未知消息保留。
- 已知但未实现的参数可以显示并透传。
- 原始消息与高层参数编辑之间可逆。
- 不同设备参数映射到共享合成能力。
- 不同来源写入同一目标参数时按实际设备规则和顺序生效。
- 不同设备型号存在明确差异。

不要为了实现 GS/XG 立刻引入庞大的 Domino 风格强制音源定义文件系统。

内置标准参数定义优先。
记录未来可选设备扩展的设计边界。

# S6：实现第一批真实 GS/XG 功能

在 S5 架构完成后，继续实现实际可听、可编辑、可验证的功能。

不能只写架构文档就结束本阶段。

优先级如下。

## 第一组：设备与 Part

- GM/GM2/GS/XG Reset 复核。
- Master Volume。
- Master Tune。
- Master Pan。
- Part 音量、声像。
- Part Bank、Program。
- Part 粗调音、微调音。
- Part 节奏模式和鼓组映射。
- 模式切换后的默认值。
- Part 接收通道与实际 MIDI 通道路由关系。

只有目标设备规格实际存在的参数才实现。

必须区分 MIDI Channel、Device Part、工程轨道、MIX Channel 四种身份。
不要假设所有设备始终是一对一映射。

## 第二组：单鼓件控制

重点支持目标设备定义的：

- Drum Instrument Pitch。
- Drum Instrument Level。
- Drum Instrument Pan。
- Drum Reverb Send。
- Drum Chorus Send。
- 其他明确有价值且已有音频能力的单鼓参数。

参考真实 GS NRPN 与 XG Drum Setup 参数。

特别检查：

- 单鼓件参数按具体鼓键生效。
- 不污染其他鼓件及其他通道。
- 不同 Rhythm Map / Drum Setup 的作用域。
- 换鼓组、Program Change、Reset 后的保留与重置规则。
- 同键重叠音符。
- 活跃 Voice 参数更新。
- Seek、Loop、Solo、旁通、导出和重新导入。

不要把所有单鼓件状态直接扩展到所有普通旋律通道或每个音符。
按实际工作量设计必要的数据结构。

## 第三组：用户可见编辑

在现有 SysEx 事件编辑器上逐渐增加已知参数的结构化编辑体验。

例如识别并显示：

Roland GS → Rhythm Part
Yamaha XG → Part Volume
Roland GS → Drum Instrument Pan

已知参数可以提供符合范围的数字、枚举、开关、实际单位等控件。

同时始终允许查看原始十六进制数据。

要求：

- 未知消息仍可原始编辑。
- 未修改事件保留原字节。
- 修改已知参数只改变所需内容。
- 必要的校验和更新行为必须明确。
- 不静默修正原本错误的文件。
- 支持撤销重做、复制粘贴、移动、保存重开、MIDI 往返。
- 同 tick 顺序及端口归属不可丢失。
- 不加入未经允许的边框、说明小字或等宽字体。
- 遵循岛式 UI、Material Icons、中文英文、深浅色和缩放验收要求。

基础 GS/XG 参数编辑做出可扩展的完整样例，并尽量覆盖已实现的首批参数。

# S7：效果器与 yinhe-synth / yinhe-dsp 职责治理

审计目前的：

- yinhe-synth
- yinhe-dsp
- yinhe-audio
- yinhe-types
- yinhe-core
- yinhe-midi
- yinhe-editor-core
- yinhe-cli

重点检查：

1. MIDI 设备协议解释是否散落在 DSP 技术实现中。
2. 合成器是否维护了与音频引擎重复的状态。
3. CLI 与实时播放是否仍有重复的参数解释。
4. UI 是否自己维护听感参数公式。
5. 相同的 CC、RPN、NRPN、SysEx 参数是否有重复默认值或映射。
6. 是否存在多次不必要的数据转换。
7. 是否存在过大的对象、过长职责链以及反向依赖。
8. 是否存在同一参数在不同采样率、不同块大小下不一致的行为。

推荐职责：

yinhe-types：
共享参数身份、基础类型、可信单位和定义。

yinhe-midi：
MIDI 文件编解码、协议原始数据保真。

yinhe-core：
可编辑工程模型与时间关系。

yinhe-editor-core：
编辑操作、目标判定、历史和 UI 无关的编辑逻辑。

yinhe-audio：
调度、路由、播放状态、Chase、设备状态应用。

yinhe-synth：
音色、Voice、调制、包络、音符响应、乐器行为。

yinhe-dsp：
可复用的滤波、混响、合唱、延迟、信号处理算法。

yinhe-egui：
界面显示和操作。

以实际依赖关系和现有代码为准，避免为遵循表格而机械迁移代码。

只做有证据支持的职责整理。
不允许为了减少文件行数而拆分，不新增没有实际收益的转发层。

## 效果器第一阶段

至少完成：

- CC91 Reverb Send 对照。
- CC93 Chorus Send 对照。
- 当前效果器默认参数、路由、发送、返回、干湿比例审计。
- GS/XG 已知混响、合唱基础参数与现有 DSP 的接入。
- Reset、Chase、播放中变化的状态一致性。
- 效果器尾音、跳转、暂停、停止行为验证。
- 多端口与多 Part 相互隔离。
- 音频线程成本和稳定性验证。

明确区分：

直接兼容的参数
能够近似映射的参数
算法尚不支持的参数
仅可透传的参数

不要把所有不同型号的混响类型都粗暴映射成一个默认混响并宣称完全支持。

对未来完整效果器路线建立明确计划：

Reverb
Chorus
Delay
Variation
Insertion Effects
EQ
Distortion
Phaser
Flanger
Rotary Speaker
效果器路由与发送矩阵

这一轮优先完成现有基础效果器的正确性和真实参数接入，不为了追求功能数量破坏目前已经满意的音质。

# 五、真实测试样本

以下文件优先使用本地实际存在的路径：

/Users/jieneng/Downloads/BotB 60184 Kot and A64 - ~ GENERAL SERUM ~.mid

/Users/jieneng/Downloads/波隙漂浮（MIDI）/JINGYAN&灵社幻声 - 波隙漂浮.mid

/Users/jieneng/Music/Domino Projects/Satellite/SATELLITE-Final.mid

/Users/jieneng/Music/MIDIs/Cyberhexad.mid

常用音源：

本地已有 MSGS.sf2，请按历史文档和实际目录查找。

/Users/jieneng/Music/Soundfonts/Starry Studio Grand v2.7~/Presets/A_Standard/Studio Grand - Standard (No Hammer).sfz

其中：

GENERAL SERUM：
重点验证双鼓组、GS Rhythm Part、Bank、PC、RPN、调音和设备 Reset。

波隙漂浮：
重点验证双端口、共享通道、CC74、CC73、CC91/93、独奏恢复。

特别注意：

UI A07 = port 0/channel 6，原始轨索引 9。
UI A08 = port 0/channel 7，原始轨索引 10。

两个首音均为 tick 251520，不能仅凭首音 tick 判断是否测试了正确轨道。

SATELLITE-Final：
重点验证共享通道、36 半音 PB、滤波联动、Seek、音色状态。

Cyberhexad：
重点验证 Starry、CC74=80、CC72=0、RPN0=12、Setup 与高频能量差异。

保留此前 M1 前 253a5167a、首次差异 50e09100f、R6 e5cc300b1 的历史解释。
以 R6 正确事件顺序作为本轮主要回归基线。

另外建立可重复的小型合成 MIDI 用例。

不要只依赖真实作品，因为真实作品通常不能覆盖全部控制器和设备参数。

不修改原始用户歌曲，诊断操作使用临时副本。

# 六、验证要求

严格遵循 AGENTS.md。

每阶段：

1. 建立修改前基线。
2. 有缺陷优先建立旧逻辑会失败的回归用例。
3. 独立实现。
4. cargo fmt。
5. 对涉及 crate 及必要下游执行 clippy 和测试。
6. 生产代码改动执行 cargo xtask bench quick。
7. 涉及编辑行为执行 cargo xtask bench edit。
8. 适用时执行 release + Tracy 专项对照。
9. 先 cargo xtask guard --plan，再按实际范围执行 guard。
10. 核对 git diff、暂存内容和提交边界。
11. 独立提交并更新验收记录。

每个单项测试禁止超过 120 秒。
不要运行整个 workspace 的测试或 clippy。

性能对照遵循至少五轮交替、同构建条件、同样本、同采样率、同块大小。
记录 P50、P95、P99、最差值、CPU 时间、墙钟时间、RSS、超块次数及实际工作量。

重点检查：

- 音频回调预算。
- 音频线程动态分配。
- 锁竞争。
- 快速 Solo/Mute。
- 密集 CC。
- 随机 Seek。
- 密集 SysEx。
- 乐器切换。
- 多端口设备状态重算。
- 首次播放。
- 大量复音。
- 效果器运行时开销。
- UI 编辑与音频同时工作的稳定性。

禁止逐音符或逐事件创建 Tracy Zone。
使用关闭 Tracy 的 release 构建复核最终结果。

新增 GS/XG 或控制器能力不允许默认造成持续无用的逐样本开销。

音频正确性按照以下几个层次分别验证：

1. 源 MIDI 原始事件。
2. 工程可编辑表示。
3. 合并后的事件顺序。
4. 设备状态。
5. 发给合成器的实际参数。
6. Voice 内部实际参数。
7. PCM 和频谱。
8. 实际桌面播放与听感。

不能用状态正确代替声音正确。
不能用截图通过代替音频通过。
不能用 CLI 成功代替实时播放成功。

缺少样本、硬件、音源的测试必须标为未测，不能静默 return 获得绿色结果。

发现已有 warning、测试错误及偶发失败，记录并报告。

# 七、最终收尾

全部可执行任务完成后，以真实开工 BASE 到最终 HEAD 为范围：

- git diff --check
- cargo xtask guard --plan --base <BASE>
- cargo xtask guard --base <BASE>
- cargo xtask quality --base <BASE>
- cargo xtask app

按历史环境设置适用的 YINHE_TEST_SFZ、YINHE_TEST_SF2 和真实样本环境变量。

如果其他会话的工作树影响区间验收，优先使用隔离 worktree。
不要清理、覆盖或暂存其他人的改动。

核对实际 .app 的版本、Build、Commit。

最终提供：

1. S0–S7 各阶段完成情况。
2. 独立提交列表及对应行为。
3. CC/RPN/NRPN 兼容性矩阵。
4. GS/XG 已支持的实际设备参数列表。
5. 对 BASSMIDI 的新增对照结果。
6. 修正前后的真实音频指标。
7. 仍然存在的听感差异及其原因。
8. 已删除的重复路径与状态机。
9. 生产代码净变化及保留复杂性的原因。
10. 性能对照与音频稳定性结果。
11. 未测、受阻、失败和保留风险。
12. 最短手动听感验收步骤。
13. release .app 实际路径与版本。
14. 后续阶段建议。

如确实完成了 TODOS.md 中的项目，可以在保留我已有改动的前提下提出对应勾选建议，避免混入我正在编辑的文件。

# 八、最终原则

不要只完成审计或写一堆规划文档就结束。
请持续推进实际代码、音频验证和完整功能。

也不要为了声称完成 S0–S7，把没有验证过的东西标成完成。

本轮重点是正确性、真实音质、可编辑性、标准 MIDI 兼容性、清晰的职责划分和长期扩展能力。

我希望最终可以放心地在 Yinhe 里创作带有丰富控制器、鼓件参数以及 GS/XG 效果的 MIDI，并能够尽量完整地将这些信息交给其他兼容音源播放。

请开始执行。
