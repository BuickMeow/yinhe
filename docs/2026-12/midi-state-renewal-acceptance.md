# Yinhe MIDI 状态与轨道保真改造验收（R0–R6）

任务书：[midi-state-renewal.md](midi-state-renewal.md)。开工 BASE：`2e37e2bf12a285fccc609a825af097d52f36dc3c`（branch `master`）。工作树初始保留其他会话的 `M TODOS.md` 与未跟踪 `docs/2026-12/spec-mirinae-vision*.md`，本任务未暂存、未覆盖、未清理。

## 统一证据口径

- 状态只使用：通过 / 失败 / 受阻 / 未测 / 不适用。
- 阶段提交后：相关 crate 的 `cargo fmt --all -- --check`、`cargo clippy -p <crate> --all-targets`、`cargo test -p <crate>`、`cargo xtask bench quick`、`cargo xtask bench edit`；提交后在隔离 worktree 执行 `cargo xtask guard --plan --base <基点>`、`cargo xtask guard --base <基点>`、`cargo xtask quality --base <基点>`。
- 真实作品/音色只作本地副本测试，未提交素材、录音、私有路径日志或修改用户配置。单项测试保持 <120s。
- 音源：本机 MSGS.sf2 与 Starry Studio Grand v2.7 Standard (No Hammer).sfz；BASSMIDI 版本沿用 M4 记录（BASS 2.4.12.3 + BASSMIDI 2.4.10.0）。

## R0 基线与失败样例

状态：通过（基线证据已保存；未复现项在未测列明）。

### 开工状态

- BASE：`2e37e2bf12a285fccc609a825af097d52f36dc3c`。实际代码与 M6 收尾提交 `55f277d56` 相同，仅多任务书提交 `2e37e2bf1`。
- 基线 release CLI 副本：`/private/var/folders/gs/_prs479j56bdvpc9ggv9c9880000gn/T/opencode/yinhe-renewal-baseline/yinhe-cli-2e37e2b`（sha256 `95b1460fc9ae9505a1d3e448be6a148b02a464b37cd6089ffccbffada1e060a8`）。
- 基线 `.app`：`target/release/bundle/osx/Yinhe.app`（`Yinhe 0.1.0 Build 4449 (55f277d56)`）。
- Cyberhexad 基线摘要：同一 baseline 目录 `cyberhexad-summary.json`：源 SMF 41 轨、403,762 notes、550 automation lanes、32 PC；源 T00 纯指挥（名称/版权/速度/拍号/调号），T01 Setup（端口 0 三条初始化 SysEx），T23 Setup（端口 1 三条 SysEx），源轨 11/15 在 tick 0 有 PC→CC→CC74/CC72→NoteOn；源顺序 Setup 在通道控制之前。
- 波隙漂浮 A07 源路径核对（本地只读副本）：源轨 10，端口 0、源通道 7（global 7），首音 tick 251520；tick 0 控制顺序为 PC7=0、CC1/7/10/11/91/93/94/71/72/73/74/75/76/77/78、PB 中位、RPN 选择器 CC101/100/CC6=12；首音 tick 251520 同 tick 顺序为 CC91=127、CC74=127、CC73=72、CC93=127、PB 最大、CC11=56，然后 NoteOn 71/83/95。已按文件顺序核对，未以曲名特判。

### 最小失败样例

| 编号 | 问题 | 最小复现 | 首次失败证据 | 修复提交 |
| --- | --- | --- | --- | --- |
| R0-1 | 空轨/纯名称/纯 Meta 轨丢失，默认导出 strip | 自造含空轨、仅名称、歌词、纯 SysEx、仅 CC/PC 的 SMF | `track_fidelity` 初始 6 轨 vs 8 轨；writer 默认 `strip_empty_tracks=true`；空名被写成 `Track N` | `7174b66b3` |
| R0-2 | 同一混音通道多轨共用 post-fader 表，纯 CC/休止轨也亮 | 三轨同通道仅一轨发声；旧 `track_meter_reads_post_fader_channel_meter` | 旧断言要求轨道表读通道缓冲/推子后值；R2 改为来源峰值后旧断言失败并替换为 `track_meter_does_not_read_mix_channel_buffer_or_fader` | `a016c68c8` |
| R0-3 | 同 tick SysEx/CC/音符顺序受别轨稀疏秩序影响 | Setup SysEx 与 CC74/72 同 tick；别轨加音符-PC-音符交错 | 旧 `dispatch_ordered_interleave_tick` 把整 tick 切到特殊路径、SysEx 拖到最后；`m2_pc_order` 反序 Bank 第一次失败输出 `CC0 → CC32 → PC5` | `4b775a3bf` |
| R0-4 | 独奏改他轨 muted、旁通状态缺少 Reset/别名语义 | A07 独奏恢复；CC74 vs NRPN 1:32；GS Reset 边界；双端口 | M1–M6 验收记录 A07 报告；R4 旧源码 `solo_track_overrides` 批量改 muted、chase 只按 lane 末值不重放 SysEx Reset/别名；修复前日志未单独保留（源码与 M1–M6 记录为据），修后最小回归全部通过 | `c2c5e34ee`、`cef53053b` |
| R0-5 | 通道默认鼓开关与当前设备 Map 不可区分 | 无时间线 vs GS Reset/Map1/Map2/Off；轨内未来 Bank | R5 旧 `AudioModel::percussion_declarations` 把全曲 Bank 展平为 tick0 声明；旧界面只有单一鼓开关/is_drum；修前未保留独立失败日志，现有 `channel_drum`/`r5_drum` 回归通过 | `b4958a9cb`、`cf92441d6`、`f395e44b0` |

## R1 轨道保真

状态：通过；提交 `7174b66b3`（`feat(MIDI): 无损保留全部源 MIDI 轨`）。

- 导入保留空轨、连续空轨、首尾空轨、空名/重名、仅名称/文本/歌词/端口/速度拍号/纯 SysEx/纯 CC/纯 PC；源轨 0 无通道事件时由 Master 承载 `source_index=Some(0)` 与 `source_end_tick`，有通道事件时保留为内容轨并由 writer 并入该源轨，避免额外合成指挥轨。
- `TrackData.source_index/source_end_tick` 进 `.yin` mapping（旧工程缺省 None）；默认导出 `strip_empty_tracks=false`；`--strip-empty-tracks` 才显式精简；旧配置 `midi_export_strip_empty_tracks` 需 `midi_export_strip_empty_tracks_explicit=true` 才算主动选择，旧默认 true 不再偷偷生效；CLI/桌面设置同步。
- 验证：`cargo test -p yinhe-midi`（23 lib + 5 m5 + 10/1 diff + 12 pc_bank + 47 roundtrip 通过；`track_fidelity` 3 通过含三轮 SMF 往返、源轨 0 嵌入、默认无损）；`cargo test -p yinhe-editor-core`（655 lib + 16 集成，`track_fidelity` 5 通过：三轮 SMF→.yin→SMF、追加导入+undo、删中间空轨+undo、只读目录保存失败保护、旧配置 opt-in）；`cargo test -p yinhe-cli`（12 集成）。
- 边界：旧工程已丢失的轨不能凭空还原；显式精简仍是有损导出；未验证真实作品保存重开（仅在 guard 条件样本跑真实 MIDI 保存重开通过）；Android/iOS 未覆盖。

## R2 AR 独立来源轨电平

状态：通过（自动化/合成测试通过；前台截图与回调开销未测）；提交 `a016c68c8`（`feat(audio): AR 轨道电平改为来源轨独立信号`）。

- AR 轨道表 = 来源轨在共享通道混合前信号峰值（`CpuSynth::track_peak`，音频轨取本轨片段含增益/淡入淡出）；不含混音台推子/声像；MIX 通道表保持 post-fader/post-pan。纯 CC/休止轨 0；插件轨只有混合返回不伪造逐轨峰值。
- 验证：`cargo test -p yinhe-audio --lib track_meter` 3 通过（三轨同通道仅发声轨亮、纯 CC/休止 0、推子只改 MIX、seek 切换、插件不伪造峰值）；`audio_track_peaks_follow_own_clip_signal_and_skip`、`track_meter_does_not_read_mix_channel_buffer_or_fader` 通过；`cargo test -p yinhe-audio --lib` 299 通过/32 ignored；无音频输出路径改动；`bench quick`/`edit` 通过。
- 边界：未做前台电平表截图/像素证据与音频回调耗时专项（未测）；M4 既有听感差异保留，不在本轮扩大 DSP 算法范围。

## R3 顺序与设备解释

状态：通过；提交 `4b775a3bf`（`fix(audio): 统一同 tick 事件顺序与端口设备解释`）。

- 共享 canonical 顺序 `SysEx → CC → RPN → NRPN → PC → PB → 备注`（解析器/实时/CLI 共用 `yinhe_core::tick_order` 常量与键）；同 tick 按源 MTrk 顺序合并，轨内有稀疏 TickOrder 按记录，支持 `OrderAux::SysEx`；`order_section` 升 v2 并兼容 v1。
- `dispatch_unified_tick` 单一路径，删除旧特殊交错/`dispatch_cc_until`/`sysex_until` 路径及 `interleave_ticks`；复音预算先全局选起音再按原时序执行；`DeviceState` 模式与 ResetControllers 按消息端口隔离（Reset 只影响消息端口 16 通道）。
- 验证：`cargo test -p yinhe-audio --lib` 299 通过/32 ignored；`same_tick_sysex_and_cc_follow_source_track_order` 通过（含别轨交错）；`m2_pc_order` 10 通过；`onsets` 3 通过；`cyberhexad_real_file_setup_precedes_tick0_channel_controls --ignored` 通过（ch7/ch10 tick0 保留 CC74=80、CC72=0）；`-p yinhe-cli` 4 bin + 12 集成；`-p yinhe-midi` 102 通过/1 ignored；`-p yinhe-yin order_section` v1/v2 通过；`bench quick` 通过。
- Cyberhexad 真实样本：以 BASE 保存的 release CLI 与当前 release CLI、Starry SFZ、48 kHz/32f/−24 dB/无归一化，`--from 0 --to 44800 --tail-ms 0` 渲染 0–8s；当前输出与 BASE 差异 RMS 3.3e-10，0–8s 全频/12kHz 以上均约 −0.000 dB（说明端口隔离与源顺序后不再复现旧的全频/高频偏移）；对照试验仅把 A11/track15 的 tick0 CC74 从 80 改 64，3–8s >12k 差 −11.68 dB，0–3s >12k −3.20 dB，证实滤波状态对源顺序敏感。证据文件 `/private/var/folders/gs/_prs479j56bdvpc9ggv9c9880000gn/T/opencode/yinhe-renewal-r3/{base-0-8.wav,cur2-0-8.wav,cur-cc74-64.wav}`。
- 边界：未知/非官方 SysEx 只保真不执行；旧工程无 TickOrder 采用文档化的稳定规范顺序；真实硬件/其他音源未测。

## R4 位置重建与 Solo

状态：通过（真实文件 headless 通过；真实桌面鼠标操作未测）；提交 `c2c5e34ee`（solo/掩码）与 `cef53053b`（状态重建）。

- `TrackOverride` 增加独立 `solo`，不再改写其他轨 `muted`；控制时间线只按手动静音排除，独奏仅隔离其他轨音符/音频，退出恢复手动静音组合；Note-only 掩码切换不失效控制状态，其他轨写给目标通道的控制/Setup/设备状态继续执行。`SetTrackMasks` + latest-wins 槽贯穿 UI→renderer→engine；音符派发/跨点恢复/音频轨/来源电平使用 note mask，CC/PC/SysEx 使用 control mask。
- 状态重建（chase/旁通）按主时间线同一排序键纳入 SysEx 端口 Reset 与 GS Part Bank/Program；GM2 NRPN 别名归并到实际 CC 目标，未知 NRPN 消失不盲发 0；CC121 单通道与设备 Reset 端口全通道作用域分开；Setup 轨静音/恢复按端口重算 DeviceState/Rhythm Map 并即时重设鼓组。
- 验证：`cargo test -p yinhe-audio --lib` 299 通过/32 ignored；`r4_state_solo` 6 项通过（solo 控制不变/退出恢复、手动静音组合、GS Reset 与 CC121 边界旁通、CC74/NRPN 1:32 两种顺序、端口隔离与旁通重算、chase 对连续播放含 GS Program）；ignored 真实文件：波隙漂浮 A07 独奏恢复（`boxi_floating_a07_solo_restore_keeps_automation_state`）、波隙漂浮双端口、GENERAL SERUM CH11、Cyberhexad tick0、GENERAL SERUM bar124 chase 全部通过；`cargo test -p yinhe-editor-core` 655 lib + 集成通过；`-p yinhe-egui layers` 8 通过。
- 边界：真实桌面 A07 独奏→恢复鼠标交互未做前台复现（未测）；预览/实时 MIDI 输入 chase 仍走扁平 cc_events，未纳入 SysEx Reset 设备效果（保留风险）；未知插件无基值限制保留；iOS/Android 未覆盖。

## R5 通道默认鼓 / 当前映射 / 来源

状态：通过（自动测试与真实文件通过；前台图册未测）；提交 `b4958a9cb`，后续 `cf92441d6`、`f395e44b0`。

- `YinModel.channel_drum_defaults: Vec<Option<bool>>`：`None` 跟随设备，`Some(true/false)` 显式默认鼓/旋律；清除默认鼓覆盖保留默认 Bank/Program；`MappingFile` 升 v4 并兼容旧版从 `is_drum` 迁移；`Document::set_channel_drum_default` 接入撤销重做/脏状态与 mapping 持久化。
- `YinModel::channel_drum_view(channel,tick)` 只读推导初始 GM 约定+工程默认+位置前 SysEx Reset/Rhythm Part；保留 Off/Map1/Map2 原值到音源边界（内置音源共享单一鼓组库在 UI 提示能力限制）；时间线不改写工程默认。
- 音频：`AudioModel` 鼓组声明时间线按 tick 稀疏推进，不预读未来 Bank 决定开头；seek/旁通重算；GS/XG 模式由设备 Rhythm Part 表决定，轨内 Bank 不覆盖 Rhythm Part；GM 模式轨内 Bank 阈值仍按原语义。
- UI：通道属性/黑乐谱通道面板的鼓开关改为「默认鼓通道」并并列显示「当前 鼓组 Map X · GS」只读状态；默认覆盖有清除入口；当前状态点击定位 SysEx（事件浏览器聚焦轨并筛选该 tick 跳转）；补齐 15 个 locale key。
- 验证：`cargo test -p yinhe-core/-types/-yin/-editor-core` 全通过；`channel_drum` 3 项（默认/设备时间线分离、旧模型迁移、F7/未知忽略）；`yinhe-yin` mapping v3/v4 与 `.yin` 往返通过；`cargo test -p yinhe-audio --lib` 302 通过/32 ignored，`r5_drum` 3 项通过（未来 Bank 不提前、默认覆盖 vs GS Reset/seek、GENERAL SERUM CH10/11 tick159/160/163/164 视图）；`general_serum_real_file_ch11_rhythm_part_restored --ignored` 通过；`-p yinhe-egui channels/channel/i18n` 测试通过；`bench quick`/`edit` 通过。
- 边界：未做真实前台 UI 图册新鲜截图 PASS/FAIL 页（未测）；真实外接 GS/XG 设备/插件、移动 UI 未覆盖；旧阅读器降级读 v4 mapping 会把跟随模式读成显式旋律（保留 Bank/Program/is_drum=false，建议只在新版本打开）。

## R6 总验收

状态：通过（保留项/未测见下）。

- 清理：删除旧 `interleave_ticks`/旧特殊 tick 派发/旧 `dispatch_cc_until`/`dispatch_sysex_until`/旧 `take_batch`；canonical 顺序常量与键集中 `yinhe-core::tick_order`；没有新增全局事件总线、线程或逐音符字段；`cargo xtask quality --base 2e37e2bf...` 退出 0（生产代码净行数变化见日志，dispatch.rs −130 行；新增状态：`PlaybackState.skip_notes`/`percussion_cursor`、`YinModel.channel_drum_defaults`、`AudioModel.percussion_timeline`、`TrackOverride.solo`、`TrackMasks`、`DeviceState.modes/rhythm_map` 按端口，责任分别归 engine/editor-core/audio model/audio command/types）。
- 全区间检查在干净隔离 worktree 执行：
  - `cargo xtask guard --plan --base 2e37e2bf12a285fccc609a825af097d52f36dc3c` 通过（主工作树因其他会话保留的 `M TODOS.md` 与未跟踪 `spec-mirinae-vision*.md` 会被判快照污染，故按任务书在隔离 worktree 复验；主工作树首次返回受阻未冒充通过）。
  - `cargo xtask guard --base 2e37e2bf12a285fccc609a825af097d52f36dc3c` 通过：报告 `/private/var/folders/gs/_prs479j56bdvpc9ggv9c9880000gn/T/opencode/yinhe-guard-target/guard/run-1798718357-57319`；所有必需项通过，条件项 `synth-sfz-samples` 因缺 `YINHE_TEST_SFZ` 标未测，其余条件项通过；含 bench-quick/bench-edit 工作不变量通过。
  - `cargo xtask quality --base 2e37e2bf12a285fccc609a825af097d52f36dc3c` 退出 0，日志 `/private/var/folders/gs/_prs479j56bdvpc9ggv9c9880000gn/T/opencode/midi-renewal-quality.log`。
  - 另在前序本地反复执行 fmt/clippy/相关 crate test；最终验收文档提交后按任务要求以最终 HEAD 复核 guard/quality 并运行 `cargo xtask app`（报告见交付说明）。
- 本地样本未测项：真实外接 MIDI 硬件、Android/iOS 实机、真实桌面前台听感/图册（含既有非 M6 的 150%/200% 对话框溢出问题保留）、R2 回调耗时与前台电平截图、A07 真实鼠标独奏路径（headless 已通过）、预览/实时输入 SysEx 设备状态扩展。
- 保留风险：M4 既有 Release/Decay 形状、Halo Pad 65/72≈62ms vs 127≈725ms、CC77、CC71/74 绝对差异、CC91/93 效果发送、CC64+123 尾音形状继续保留；未知 NRPN 无统一默认、插件宿主无基值；v4 mapping 降级语义见 R5 边界。
