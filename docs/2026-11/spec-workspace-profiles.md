# 工作区配置档（DAW / 黑乐谱）设计

> 状态：实施中（2026-11-23）。
> 目标：同一份工程可以在「DAW 工作区」和「黑乐谱工作区」之间来回切换。
> 黑乐谱工作区不开放 DAW 功能，插件乐器回退到内置音源；切回 DAW 后
> 插件配置和状态原样恢复。
>
> 相关代码：
> - 多文档栈：`crates/yinhe-editor-core/src/workspace.rs`
> - 混音参数：`crates/yinhe-mixer/src/params.rs`
> - 插件机架：`crates/yinhe-egui/src/mix/session.rs`、`instrument_rack.rs`、`rack.rs`
> - 混音自动化求值：`crates/yinhe-audio/src/engine_mixer.rs`

---

## 零、结论

1. **混音链路不改。** 现有「宿主没有插件实例 → 音符走内置 CpuSynth」已经是天然
   回退（`engine_render/dispatch.rs`、`engine_mixer.rs`）。工作区只控制实例是否
   创建/激活，不控制音频图怎么搭。
2. **数据层不改。** 工程的插件配置、插件 state、音频轨、混音自动化 lane 永远
   完整保存；工作区只影响运行时和呈现层。
3. **命名不复用 `Workspace`。** 代码里叫 `Profile`，UI 文案叫「工作区」。
   现有 `Workspace` 是多文档栈，直接复用会撞语义。
4. **黑乐谱的混音参数必须中性化。** 用户看不到通道条，也改不了；如果照读 DAW
   工程里的 `-6 dB`、`pan`、`send`，会出现「声音不对但找不到控件」。
5. **黑乐谱的混音自动化必须停用。** `MixerGain/MixerPan/MixerSend/InsertParam`
   在播放时会实时求值；隐藏 lane 不会让它失效。中性化副本时清空节点
   `automation` 即可，引擎零改动。

---

## 一、术语与分层

| 层 | 是否受工作区影响 | 说明 |
|---|---|---|
| 数据层 | 否 | `.yin` 里的 `MixerParams`、`InsertRef.state`、音频轨、AM lane |
| 运行时层 | 是 | 插件实例是否创建/激活、插件是否扫描、混音参数是否中性化 |
| 呈现层 | 是 | 菜单、面板、视图、快捷键、设置页 |

工作区是**全局应用设置**，存 `yinhe_settings.json`，不写进工程。
同一工程在不同工作区打开必须无损。

代码命名：

```rust
pub enum Profile { Daw, BlackMidi }
```

UI 文案：

- `Profile::Daw` → 「DAW 工作区」
- `Profile::BlackMidi` → 「黑乐谱工作区」

---

## 二、混音链路

### 2.1 为什么一行都不用改

1. 加载工程时 `restore_mixer_rack` / `restore_instrument_rack` 只创建实例、
   不激活；真正下发 `SetInstrumentSlot` 的是 `ensure_all_sent`。
2. 音频线程只看宿主 dense 上有没有成功安装的处理器：
   有 → `PluginEvent`，没有 → `CpuSynth`。
3. insert 链为空就是直通；send 没配就是 0；Master 限幅和内置通道 DSP
   （CC7/10/11）与插件无关。

所以黑乐谱工作区只需要「不创建 / 不激活插件实例」，回退是自然发生的。

### 2.2 不能做的两件事

- **不做第二套简化混音链路。** 双链路会让以后每个混音 bug 修两遍。
- **不让音频引擎认识 `Profile`。** 引擎只认「有没有实例」「参数是什么」。

### 2.3 混音参数中性化

黑乐谱下发给引擎的 `MixerParams` 是一份**只读副本**，不改 `Document.mixer`：

| 字段 | 黑乐谱取值 |
|---|---|
| `node.strip` | `StripParams::default()`（0 dB / 居中 / 非 mute / 非 solo） |
| `node.inserts` | 空 |
| `node.output` | `None`（全部直连 Master） |
| `node.automation` | 空（停用混音自动化） |
| `node.freeze` | `None`（回退实时输出） |
| `master.strip` | `StripParams::default()` |
| `master.inserts` | 空 |
| `master.automation` | 空 |
| `channel_sends` | 每个节点一条到 Master、`amount = 1.0`、`pre_fader = false` |
| `racks[].instruments` | **保留**（配置，不参与渲染） |
| `racks[].output_mode` | **保留**（驱动轨的 AP/OwnLc 身份） |
| `aps` / `nodes` 结构 | **保留** |

注意：`channel_sends` 不能简单清空。序列化后的 `MixerParams` 依赖每个节点到
Master 的发送来出声（`ensure_master_send`），清空会静音。必须重建为
「每个节点 → Master，1.0」。

以下行为不是「中性化」，要保留：

- Master 限幅器（防止黑乐谱削波，是保护不是 DAW 功能）。
- 轨道 mute/solo（`compute_skip_mask`，属于编辑功能）。
- 内置通道 DSP：CC7 音量、CC10 声像、CC11 表情、CC71/74 滤波。

### 2.4 切换时的实例往返

切出 DAW 工作区：

```text
Stop 播放
→ 关闭插件原生窗口
→ sync_states_to(doc.mixer)        // 乐器 + 效果器两条都要
→ 发 SetInstrumentSlot{None} / 移除 insert
→ 等 on_returns 收回处理器
→ drop
```

切回 DAW 工作区：

```text
restore_mixer_rack / restore_instrument_rack
→ ensure_all_sent
```

硬要求：

- **不能依赖保存来兜底。** 自动保存跳过插件 state 同步
  （`app/actions/save.rs`），切工作区前必须主动同步。
- **切换不 mark_dirty。** 工作区是视图状态，不应该让工程变脏。
- **所有打开的文档都要处理。** 非活动文档的 rack 实例是「活着但不发声」的，
  不释放会白占内存。
- 黑乐谱下加载工程时直接在 `restore_*` 入口 gate 掉，不要加载完再释放。

### 2.5 统一激活状态机

三个事件都会改变「应该存在哪些插件实例」：切工作区、切文档、加载工程。
不要在这三个地方各写一遍，收敛成一个入口：

```text
期望实例 = f(当前 Profile, 活动文档)
sync_profile_instances():
    for 每个文档:
        需要 = profile 需要插件 && 文档是活动文档
        多余实例 → sync_state → deactivate → on_returns → drop
        缺失实例 → restore_*（活动文档）/ 标记待恢复（非活动文档）
```

---

## 三、能力表

### 3.1 原则

- 按**能力**标记，不按控件标记。一个能力会同时影响菜单、快捷键、面板、
  动作 dispatch、实例激活五个地方。
- 能力查询集中在 `yinhe-editor-core/src/profile.rs`，禁止散落
  `if profile == ...`。
- 新增能力必须声明归属（核心 / DAW），否则编译不过。
- `Profile::has` 只做一件事：

```rust
match self {
    Profile::Daw => true,
    Profile::BlackMidi => !cap.is_daw(),
}
```

### 3.2 能力清单

核心（黑乐谱保留）：

| Cap | 覆盖 |
|---|---|
| `MidiEdit` | 音符/事件编辑、量化、导入导出、走带 |
| `SoundFont` | 通道默认乐器、SF 音色库、试听 |
| `MidiAutomation` | CC / PitchBend / RPN / NRPN / Tempo lane |
| `TrackMuteSolo` | 轨道 mute/solo（skip mask） |
| `AudioDevice` | 输出设备、采样率、缓冲区、复音数 |

DAW 专属（黑乐谱禁用）：

| Cap | 覆盖 |
|---|---|
| `PluginInstrument` | VST3 / CLAP 乐器、乐器机架、更换乐器 |
| `PluginEffect` | insert 效果器机架、插件参数面板 |
| `PluginScan` | 启动扫描、扫描按钮、插件选择器 |
| `PluginGui` | 插件原生窗口 |
| `AudioTrack` | 新建/导入/编辑音频轨、录音 |
| `Freeze` | 冻结 LC、bounce |
| `MixerView` | MIX 视图、混音台、设备链、主输出表 |
| `MixerStrip` | 通道条音量/声像/mute/solo UI |
| `MixerRouting` | AP/LC 输出路由、Rack 输出模式 |
| `MixerSend` | 任意通道 send |
| `MixerMastering` | Master insert 链 |
| `MixerAutomation` | `MixerGain/MixerPan/MixerSend/InsertParam` lane |
| `MeterPanel` | 电平表、频谱、响度、示波器 |
| `Clip` | Clip 块与 CLIP 模式 |
| `StemExport` | 分轨导出、插件渲染选项 |

### 3.3 UI 策略

- **隐藏，不灰显。** 黑乐谱下不构造菜单项/面板，不显示一排不可用按钮。
- 菜单：egui 与 macOS 原生菜单共用同一张能力表。切工作区时整棵重建原生
  菜单，不逐项动态 enable。
- 动作 dispatch 入口做一次兜底校验：防止快捷键、旧布局、恢复状态绕过 UI。
- 快捷键：黑乐谱下相关动作要么不注册，要么在 dispatch 拦截。
- 通道属性面板是黑乐谱唯一保留的混音相关面板：只显示内置音色、通道信息；
  insert 摘要和插件乐器信息隐藏。含插件乐器的通道在乐器名后 inline 标
  「插件已禁用」，不加说明小字。

---

## 四、切换流程

1. `Stop` 播放，关闭插件原生窗口。
2. 对所有文档 `sync_states_to`。
3. 释放所有文档的插件实例（deactivate → 等退回 → drop）。
4. 写 `AudioSettings.profile`。
5. 恢复该 Profile 的 `LayoutSettings`。
6. clamp 不可用视图：`view_mode == Mix`、`show_mixer_panel`、浮动混音台、
   参数面板、插件选择器、扫描提示、设备链、主输出表。
7. 按新 Profile 决定是否 `restore_*`，重建引擎/菜单。
8. 给进度提示（插件多的工程切回 DAW 可能要几秒）。

布局：每个 Profile 各存一份 `LayoutSettings`，切回来布局原样。
这不算缓存，是用户偏好持久化。

---

## 五、数据兼容与测试

### 5.1 硬约束

- 黑乐谱保存工程时，绝不能清空：
  - `MixerParams.racks[].instruments`
  - `MixerNode.inserts` / `master.inserts`
  - `InsertRef.state`
  - 音频轨 / 音频片段
  - `MixerNode.automation` 里的混音 lane
- 工作区不写进工程。
- 切工作区不进 undo、不 mark_dirty。

### 5.2 测试清单

1. **往返无损**：DAW 挂插件改参数/加音频轨/写混音自动化 → 切黑乐谱 →
   保存 → 切回 DAW 打开 → 配置、state、音频轨、lane 全在。
2. **中性化生效**：工程 strip 为 -6 dB、pan 偏移、send = 0.4，黑乐谱输出
   与全默认混音一致。
3. **混音自动化不生效**：带 `MixerGain` lane 的工程在黑乐谱播放，推子值不变。
4. **切换不标脏**：来回切工作区后 `history.is_dirty()` 不变。
5. **黑乐谱启动不扫描插件**：启动耗时不产生扫描子进程。

### 5.3 已知风险

- 插件 state 只在手动保存时落盘；切工作区必须主动同步。
- 切回 DAW 时插件可能已卸载/路径变化，`activate_failed` 要允许重试。
- 插件原生窗口不关会留下野窗口（macOS）。
- 已有音频轨在 AR 中显示但只读、照常播放；隐藏的是新建/导入/录音入口。
- 音频导出：保留整曲离线渲染，隐藏分轨/插件渲染。
- 移动端不跟进，commit 写「未覆盖：Android/iOS」。

---

## 六、实施阶段

| 阶段 | 内容 | 状态 |
|---|---|---|
| P1 | `Profile` + `Cap` + `is_daw` + `AudioSettings.profile` + 混音中性化 + 单测 | 完成 |
| P2 | UI gate：MIX 视图、菜单、设备链、主输出表、插件入口、快捷键 dispatch | 大部分完成 |
| P3 | 统一激活状态机：切工作区/切文档/加载工程收敛到一个入口 | 完成（不拆引擎 + 实例 parked + 懒恢复） |
| P4 | 每 Profile 的 `LayoutSettings`、切换入口与进度提示 | 完成（视图菜单/欢迎页入口 + 独立布局） |
| P5 | 启动跳过插件扫描、往返无损回归测试、release 验证 | 完成（扫描跳过 + 混音段插件配置往返测试） |

已完成的具体门控：

- 底部模式栏：黑乐谱隐藏 MIX 按钮、设备链/主输出表/混音台开关。
- `main_loop`：设备链、主输出表、插件扫描按能力跳过。
- 浮动窗口：混音台/设备链/主输出表按能力跳过。
- 插件选择器、参数面板、全局浮层按能力关闭。
- 新建轨道对话框：黑乐谱只允许 MIDI 轨、不提供插件乐器下拉。
- 通道属性面板：黑乐谱隐藏通道条、输出路由、发送、insert、插件乐器摘要；
  保留默认乐器，并新增内置音源音色库配置入口。

第一版已完成：

- 切工作区不拆引擎，插件实例 parked；切回直接重新激活。
- AR 自动化只显示纯 MIDI target，行布局/渲染/命中映射一致。
- 添加自动化窗口忽略残留插件乐器，并过滤非 MIDI target。
- 黑乐谱导出 MIDI 只写纯 MIDI target（`MidiExportOptions::midi_only_automation`）。
- 文件菜单导入音频在非 DAW 工作区直接拦截并提示。
- 音频片段编辑命令在非 DAW 工作区丢弃，波形仍只读显示。
- 每 Profile 独立 `LayoutSettings`：切出时快照，切入时恢复。
- 运行时 `flatten_automation_to_cc_events_filtered` 按 profile 跳过
  `Param` / `Mixer*` / `InsertParam`；`SetMidiOnlyAutomation` 在载入模型前送达。
- 事件浏览器 lane 列表按 `is_midi_native` 过滤。
- 文件菜单在非 DAW 工作区隐藏「导入音频」；macOS 原生菜单同步禁用。
- 混音段插件配置/state/insert 链往返测试。

第一版未覆盖（有意或后续）：

- Clip 暂缓：`clip_enabled=true` 时黑乐谱仍能进入 CLIP / 看到 AR Clip 块。
- 冻结不保留，后续用独立播放渲染缓存替代。
- 切换进度提示（当前切换已快，插件 activate 慢时仍可能卡一下）。
- 快捷键/脚本路径的 dispatch 兜底未全量审计。
- Android / iOS 未跟进。

---

## 八、定位与跨点音符

用户在中途定位/播放时，当前行为是**重触发跨点音符**：

- `engine_state/notes.rs::crossing_notes` 扫描 `start < tick < end` 的可听音符；
- `restart_note` 在 seek 位置发一个全新的 NoteOn，`end_sample` 仍是原音符结束点。

所以长音会从音头（attack）重新弹一次，而不是从采样/包络的中间继续。
这是显式实现，不是 bug。

成熟 DAW 的常见做法：

- MIDI 音符是事件，不是音频片段。多数传统 MIDI DAW（Logic、Cubase、
  Reaper 的 note chase）在定位到音符中间时会补发 NoteOn，音源从自己的
  音头开始；部分以 Clip/Loop 为中心的 DAW 默认不 chase，或把它做成选项。
  插件没有标准的「从 note offset 继续」事件。
- 音频 Clip 才会从中间继续，因为 DAW 知道采样位置。
- 少数采样器支持 sample offset / envelope offset chase，但需要音源配合，
  且遇到 round-robin / random layer 时无法保证复现原 voice。
- 因此「重触发」是跨 MIDI 设备最一致的行为；「无缝续播」只对内置采样器
  可做，会和插件行为分叉。

建议：

- 默认保持重触发。
- 如果要做「无缝」，只在 `CpuSynth` 增加可选的 `start_offset_samples` /
  包络偏移；插件仍重触发，并在 UI 上说明差异。
- 循环回绕当前不重启跨点音符（在小节线处切断），与用户 seek 语义不同；
  这是为了循环边界去咔哒，暂不改。

---

## 七、已确认决策

- 黑乐谱工作区只留通道属性面板，不保留通道条、混音台、设备链、主输出表。
- SoundFont / 自定义音色库算基础功能，保留。
- 音频轨隐藏入口，已有数据保留。
- 工作区存全局应用设置。
- 代码名 `Profile::Daw` / `Profile::BlackMidi`，UI 文案「工作区」。

---

## 九、切换性能：不拆引擎、保留插件实例

当前切换会 teardown 引擎并清空机架，导致双向都要重开音频流、重传采样、
重新实例化插件。音色库本身有进程级缓存，不是主要耗时；大头是
**插件实例的销毁/重建 + 引擎 teardown/spawn**。

改为：

1. 只同步活动文档的插件 state（非活动文档的实例是 parked 状态）；
2. 关闭插件原生窗口；
3. 对已安装的乐器/insert 发 `SetInstrumentSlot{None}` / `InsertRemove`，
   等处理器退回后 `sent=false`，**实例保留在内存**；
4. 设置 `AudioSettings.profile`，推中性化/原始 `MixerParams`；
5. 不 teardown、不 drop 机架、不重开音频流。

切回 DAW 时只做第 4 步的反向参数推送 + `ensure_all_sent` 重新激活。
引擎、ChannelLayout、音色库 key map、采样上传、管线全部复用。

配套调整：

- `try_adopt_engine` 的「机架无插件」判断改为「没有已安装处理器」
  （parked 实例不算），否则黑乐谱下跨文档复用引擎会被阻止。
- 保留实例会占内存；后续可加「切换时释放插件内存」选项，默认不释放。
- 插件重新 activate 仍有成本，但不再有文件 IO、构造/析构、设备重开。

## 十、自动化边界：只保留可导出 MIDI 的事件

黑乐谱工作区严格只允许：

- `CC`
- `PitchBend`
- `Rpn`
- `Nrpn`
- `Tempo`（conductor tempo，SMF meta）
- 轨道事件里的 `ProgramChange` / Bank Select（不是 lane，但保留）

禁用：

- `MixerGain` / `MixerPan` / `MixerSend` / `InsertParam`
- 所有 `Param`（包括内置音源的 MidiBinding 参数）
- `Clip`（暂缓，见下）

理由：`Param` 是 DAW 的友好封装，即使部分内置参数能映射到 CC/RPN，
也会和同义的 CC lane 重复；黑乐谱要的是可直接导出、可直接对照 MIDI
文件的纯事件集。

三层一致：

1. UI：AM lane 列表、添加自动化选择器、事件浏览器、图层/统计过滤；
2. 运行时：`flatten_automation_to_cc_events` 在黑乐谱下跳过非 MIDI target，
   避免内置 `Param` 仍被转成 CC 影响声音；
3. 导出：黑乐谱导出 MIDI 只写 MIDI 专有 target。

数据层不删除：切回 DAW 原样恢复，保存 `.yin` 完整保留。

## 十一、冻结：黑乐谱第一版不保留

冻结对 1 亿音符场景有性能价值，但它依赖 LC/混音图/内嵌音频源/失效重渲染，
入口也在 DAW 面板里。黑乐谱保留会带出半套音频/混音语义，且插件源冻结
与黑乐谱内置音源回退的听感不一致。

第一版不保留 `Cap::Freeze` 的消费。若后续确认黑乐谱性能是瓶颈，做独立的
「播放渲染缓存」：按轨道/通道离线渲染 PCM、编辑后局部失效、不暴露音频轨
和混音台，不复用 DAW 冻结语义。

## 十二、移动端与 Clip

- Android / iOS 不跟进：移动端没有工作区功能，`yinhe-mobile-core` 不依赖
  `Profile`。文档与 commit 统一写「未覆盖：Android/iOS」。
- Clip 暂缓：`Cap::Clip` 保留声明但暂不消费。已知缺口是 `clip_enabled=true`
  时黑乐谱仍能进入 CLIP / 看到 AR Clip 块；等恢复时必须同时 gate
  PR 工具条、AR 渲染、拖动/进入 dispatch，并保留数据。
