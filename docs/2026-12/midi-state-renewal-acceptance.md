# Yinhe MIDI 状态与轨道保真改造验收（R0–R6）

任务书：[midi-state-renewal.md](midi-state-renewal.md)。开工 BASE：`2e37e2bf12a285fccc609a825af097d52f36dc3c`（branch `master`）。工作树初始保留其他会话的 `M TODOS.md` 与未跟踪 `docs/2026-12/spec-mirinae-vision*.md`，本任务未暂存、未覆盖、未清理。

## 统一证据口径

- 状态只使用：通过 / 失败 / 受阻 / 未测 / 不适用。
- 阶段提交后：相关 crate 的 `cargo fmt --all -- --check`、`cargo clippy -p <crate> --all-targets`、`cargo test -p <crate>`、`cargo xtask bench quick`、`cargo xtask bench edit`；提交后在隔离 worktree 执行 `cargo xtask guard --plan --base <基点>`、`cargo xtask guard --base <基点>`、`cargo xtask quality --base <基点>`。
- 真实作品/音色只作本地副本测试，未提交素材、录音、私有路径日志或修改用户配置。单项测试保持 <120s。本地样本用例缺文件时明确失败，不再 `return` 当作通过。
- 音源：本机 MSGS.sf2 与 Starry Studio Grand v2.7 Standard (No Hammer).sfz；BASSMIDI 版本沿用 M4 记录（BASS 2.4.12.3 + BASSMIDI 2.4.10.0）。
- 历史基线：M1 前 release CLI（`253a5167a`）保存在 `/private/var/folders/gs/_prs479j56bdvpc9ggv9c9880000gn/T/opencode/yinhe-m1m6-baseline/yinhe-cli`；其父提交 `af41041e8` 的 release CLI 重建后 WAV 与该二进制逐字节一致。

## R0 基线与失败样例

状态：通过（基线证据已保存；未复现项在未测列明）。

### 开工状态

- BASE：`2e37e2bf12a285fccc609a825af097d52f36dc3c`。实际代码与 M6 收尾提交 `55f277d56` 相同，仅多任务书提交 `2e37e2bf1`。
- 基线 release CLI 副本：`/private/var/folders/gs/_prs479j56bdvpc9ggv9c9880000gn/T/opencode/yinhe-renewal-baseline/yinhe-cli-2e37e2b`（sha256 `95b1460fc9ae9505a1d3e448be6a148b02a464b37cd6089ffccbffada1e060a8`）。
- 基线 `.app`：`target/release/bundle/osx/Yinhe.app`（`Yinhe 0.1.0 Build 4449 (55f277d56)`）。
- Cyberhexad 基线摘要：同一 baseline 目录 `cyberhexad-summary.json`：源 SMF 41 轨、403,762 notes、550 automation lanes、32 PC；源 T00 纯指挥（名称/版权/速度/拍号/调号），T01 Setup（端口 0 三条初始化 SysEx），T23 Setup（端口 1 三条 SysEx），源轨 11/15 在 tick 0 有 PC 及完整 CC 序列（含 CC74=80、CC72=0、RPN0=12）；源顺序 Setup 在通道控制之前。
- 波隙漂浮通道核对修正（Codex 复查）：界面 A07 = 源轨索引 9、global channel 6（port 0 / ch 6）；界面 A08 = 源轨索引 10、global channel 7。两轨首音同为 tick 251520；A07 tick0 同首音顺序同为 CC91=127→CC74=127→CC73=72→CC93=127→PB 中位→CC11=56→NoteOn 71/83/95，A08 对应 PB 为最大。此前用例误用 `Some(7)` 测到 A08，已保留 A08 测试并新增真正的 A07 测试。

### 最小失败样例

| 编号 | 问题 | 最小复现 | 首次失败证据 | 修复提交 |
| --- | --- | --- | --- | --- |
| R0-1 | 空轨/纯名称/纯 Meta 轨丢失，默认导出 strip | 自造含空轨、仅名称、歌词、纯 SysEx、仅 CC/PC 的 SMF | `track_fidelity` 初始 6 轨 vs 8 轨；writer 默认 `strip_empty_tracks=true`；空名被写成 `Track N` | `7174b66b3` |
| R0-2 | 同一混音通道多轨共用 post-fader 表，纯 CC/休止轨也亮 | 三轨同通道仅一轨发声；旧 `track_meter_reads_post_fader_channel_meter` | 旧断言要求轨道表读通道缓冲/推子后值；R2 改为来源峰值后旧断言失败并替换为 `track_meter_does_not_read_mix_channel_buffer_or_fader` | `a016c68c8` |
| R0-3 | 同 tick SysEx/CC/音符顺序受别轨稀疏秩序影响 | Setup SysEx 与 CC74/72 同 tick；别轨加音符-PC-音符交错 | 旧 `dispatch_ordered_interleave_tick` 把整 tick 切到特殊路径、SysEx 拖到最后；`m2_pc_order` 反序 Bank 第一次失败输出 `CC0 → CC32 → PC5` | `4b775a3bf` |
| R0-4 | 独奏改他轨 muted、旁通状态缺少 Reset/别名语义 | A07/A08 独奏恢复；CC74 vs NRPN 1:32；GS Reset 边界；双端口 | M1–M6 验收记录 A07 报告；R4 旧源码 `solo_track_overrides` 批量改 muted、chase 只按 lane 末值不重放 SysEx Reset/别名 | `c2c5e34ee`、`cef53053b`；后续复查修正 `2f9bcb138`、`a691a9be9` |
| R0-5 | 通道默认鼓开关与当前设备 Map 不可区分 | 无时间线 vs GS Reset/Map1/Map2/Off；轨内未来 Bank | R5 旧 `AudioModel::percussion_declarations` 把全曲 Bank 展平为 tick0 声明；旧界面只有单一鼓开关/is_drum | `b4958a9cb`、`cf92441d6`、`f395e44b0` |

## R1 轨道保真

状态：通过；提交 `7174b66b3`（`feat(MIDI): 无损保留全部源 MIDI 轨`）。

- 导入保留空轨、连续空轨、首尾空轨、空名/重名、仅名称/文本/歌词/端口/速度拍号/纯 SysEx/纯 CC/纯 PC；源轨 0 无通道事件时由 Master 承载 `source_index=Some(0)` 与 `source_end_tick`，有通道事件时保留为内容轨并由 writer 并入该源轨，避免额外合成指挥轨。
- `TrackData.source_index/source_end_tick` 进 `.yin` mapping（旧工程缺省 None）；默认导出 `strip_empty_tracks=false`；`--strip-empty-tracks` 才显式精简；旧配置 `midi_export_strip_empty_tracks` 需 `midi_export_strip_empty_tracks_explicit=true` 才算主动选择，旧默认 true 不再偷偷生效；CLI/桌面设置同步。
- 验证：`cargo test -p yinhe-midi`（23 lib + 5 m5 + 10/1 diff + 12 pc_bank + 47 roundtrip 通过；`track_fidelity` 3 通过含三轮 SMF 往返、源轨 0 嵌入、默认无损）；`cargo test -p yinhe-editor-core`（655 lib + 16 集成，`track_fidelity` 5 通过：三轮 SMF→.yin→SMF、追加导入+undo、删中间空轨+undo、只读目录保存失败保护、旧配置 opt-in）；`cargo test -p yinhe-cli`（12 集成）。
- 边界：旧工程已丢失的轨不能凭空还原；显式精简仍是有损导出；未验证真实作品保存重开（仅在 guard 条件样本跑真实 MIDI 保存重开通过）；Android/iOS 未覆盖。

## R2 AR 独立来源轨电平

状态：通过（自动化/合成测试、前台截图与回调/内存实测均完成）；提交 `a016c68c8`（`feat(audio): AR 轨道电平改为来源轨独立信号`），性能探针与 Tracy 分段见 `5d998327f`，前台截图见 `67033e314`。

- AR 轨道表 = 来源轨在共享通道混合前信号峰值（`CpuSynth::track_peak`，音频轨取本轨片段含增益/淡入淡出）；不含混音台推子/声像；MIX 通道表保持 post-fader/post-pan。纯 CC/休止轨 0；插件轨只有混合返回不伪造逐轨峰值。
- 验证：`cargo test -p yinhe-audio --lib track_meter` 3 通过（三轨同通道仅发声轨亮、纯 CC/休止 0、推子只改 MIX、seek 切换、插件不伪造峰值）；`audio_track_peaks_follow_own_clip_signal_and_skip`、`track_meter_does_not_read_mix_channel_buffer_or_fader` 通过；`cargo test -p yinhe-audio --lib` 全通过；无音频输出路径改动。
- 前台画面证据：`app::gallery::desktop_ar_meter_capture`（ignored）用真实 eframe/wgpu 渲染 AR 轨道面板，三轨共享 A01 仅 Lead 来源峰值 (0.2352,0.2370)（取自真实音频回归 `source_track_meters_isolate_shared_channel_tracks_and_mix_fader`），CC Only/Rest 为 0，Conductor 行 MIX post-fader 为 (0.0181,0.0185)。产物：
  - `/private/var/folders/gs/_prs479j56bdvpc9ggv9c9880000gn/T/opencode/yinhe-renewal-capture/Dark-AR-Meters.png`
  - `/private/var/folders/gs/_prs479j56bdvpc9ggv9c9880000gn/T/opencode/yinhe-renewal-capture/Light-AR-Meters.png`
- 性能（release，5 轮 BASE/当前交替，`renewal_perf_ar_meter_probe`，64 轨/1200 块，4 通道真实 Starry 96 voice）：发布电平 p50 0.0003→0.0001 ms、p99 0.0005→0.0003 ms；回调（render+publish）p50 0.2856→0.2830 ms、p95 0.4099→0.3953 ms、p99 0.4813→0.4659 ms，最差 max 4.1961→2.4433 ms；超 10.667 ms 块预算 0 次；RSS 中位 530.69→526.05 MB（噪声级，`track_peaks` 结构化增量仅 64×8B=512B）；非零槽 64（BASE 同通道全亮误报）→48（当前仅实际有活跃 voice 的轨）。Tracy 证据 `/private/var/folders/gs/_prs479j56bdvpc9ggv9c9880000gn/T/opencode/yinhe-renewal-perf/tracy/ar_meter/capture.csv`：`Audio::TrackMeters` 1157 次，mean 108 ns、max 10.75 µs，占 span 总耗时 0.017%，无逐轨/逐音符 Tracy 埋点。
- 新旧音频输出：R2 未改渲染/合成输出路径；当前 HEAD 与 M6 的 Cyberhexad 0–8s 离线渲染差 RMS 3.3e-10（覆盖 R1–R5 聚合验证）。
- 边界：前台证据为离屏 eframe/wgpu 真实窗口回调，不是实体屏幕/扬声器；真实显示器多屏与 FPS 未测；M4 既有听感差异保留，不在本轮扩大 DSP 算法范围。

## R3 顺序与设备解释

状态：通过（含历史基线结论纠正）；提交 `4b775a3bf`（`fix(audio): 统一同 tick 事件顺序与端口设备解释`），高 PPQ CLI 排序修正 `12d9a31f1`、实时/Chase 同采样跨 tick 回归 `2f851d76f`。

- 共享 canonical 顺序 `SysEx → CC → RPN → NRPN → PC → PB → 备注`（解析器/实时/CLI 共用 `yinhe_core::tick_order` 常量与键）；同 tick 按源 MTrk 顺序合并，轨内有稀疏 TickOrder 按记录，支持 `OrderAux::SysEx`；`order_section` 升 v2 并兼容 v1。
- `dispatch_unified_tick` 单一路径，删除旧特殊交错/`dispatch_cc_until`/`sysex_until` 路径及 `interleave_ticks`；复音预算先全局选起音再按原时序执行；`DeviceState` 模式与 ResetControllers 按消息端口隔离（Reset 只影响消息端口 16 通道）。
- 验证：`cargo test -p yinhe-audio --lib` 全通过；`same_tick_sysex_and_cc_follow_source_track_order`、`m2_pc_order`、`onsets` 通过；`cyberhexad_real_file_setup_precedes_tick0_channel_controls --ignored` 通过且细查 ch7/ch10 控制器（见下）；CLI 新增同片多 tick 回归 `tick_causality_tests` 与 `real_file_tick_tests::cyberhexad_real_file_cli_tick0_setup_precedes_channel_controls` 通过；实时/Chase 新增 `tick_causality.rs` 3 项通过；`-p yinhe-cli` 全通过；`-p yinhe-midi`、`-p yinhe-yin order_section` 通过。

### Cyberhexad 历史基线纠正（Codex 复查）

- 旧 R3 结论“当前输出与 BASE 差异 3.3e-10，因此不再复现旧的全频/高频偏移”只证明 R3 没有相对 R0/M6 再改变输出，不能证明相对用户投诉的 M1 前无变化；R0 `2e37e2bf1` 本身已经带有该变化。已加入 M1 前 `253a5167a` release CLI 基线重新核对。
- 复测条件：Starry Studio Grand v2.7 Standard (No Hammer).sfz，48 kHz / 32f / −24 dB / 无归一化，`--from 0 --to 44800 --tail-ms 0`，0–8s 渲染；3–7.9s 按双声道 100 ms Hann 窗不重叠功率求和（任务书记录口径）。
- 结果（M6/R0 `2e37e2bf1`、R3/当前 HEAD 相对 M1 前 `253a5167a`）：全频功率 **−2.374 dB**，12 kHz 以上 **+9.432 dB**（与用户复查的约 −2.37/+9.43 一致）；M6/R0/R3/当前 HEAD 相互之间差异仅 RMS 3.3e-10。
- 首次分歧提交二分：父提交 `af41041e8` 的 release CLI 输出与 M1 前二进制 **逐字节一致**；`50e09100f`（`fix(MIDI): 保留换音色前后的独立 Bank 事件`）输出相对 M1 前全频 **−2.191 dB**、12 kHz 以上 **+9.559 dB**，已出现主体变化（余差来自后续 M4 包络/184d6089c 等提交）；根因是 `50e09100f` 给有 TickOrder 的轨内事件增加 `order_key` 后，CLI `pending.sort_by_key` 让无 `order_key` 的 SysEx 展开 Reset 排到有序轨控制之前，而 M1 前 CLI 按插入顺序先轨内 CC 后追加 SysEx Reset。
- 有效状态与合成参数（当前实时探针，ch7/ch10）：`cc7=100, cc10=64, cc11=127, cc71=64, cc72=0, cc73=64, cc74=80, cc75=64, cc91=0/40, cc93=0, cc94=0, pbs=12, pb≈0.9999, program=0`。源文件 Setup 轨 1/23 在源轨 11/15 之前，正确顺序应为先 Reset 后通道控制，因此这些由源文件晚写的值应保留：
  - CC74=80 → `cutoff_cents_offset = (80-64)×75 = +1200 cents`；M1 前因 CC121 全量重置回 CC74=64（偏移 0 cents），这是 >12 kHz 能量上升的主要来源；CC71=64 共振偏移 0 dB。
  - RPN0=12 → 弯音灵敏度 12 半音，PB=max 时约 +12 半音；M1 前 Reset 清回默认 2 半音。
  - CC72=0 → `env_curve_frames` 倍率 `2^((0-64)/8)=1/256`（release 缩短）；M1 前 Reset 回 `None`（用 region 原 release）；CC73/CC75=64 为 ×1；这些包络/音高/CC7/CC11/CC91 等差异造成全频功率下降。
  - 仅在实际诊断副本把 A11/track15 的 tick0 CC74 改为 64 重新渲染：12 kHz 以上相对 M1 前从 +9.432 dB 变为 **−2.250 dB**（+9.432 → −2.250，约 −11.68 dB），全频仍约 −2.379 dB，证明高频差由 CC74 源状态主导，剩余差异不是单一滤波/高频问题。
- 结论：属于 **R3 源顺序契约要求的正确语义变化**（源轨 Setup 先于通道控制、同 tick 保留原始次序），不是应当回退的实现缺陷；保留证据与取舍，不压高频、不改原曲、不删 Setup、不盲目恢复 M1 前倒置行为。M4 既有包络/听感差异继续单列保留。
- 证据路径：`/private/var/folders/gs/_prs479j56bdvpc9ggv9c9880000gn/T/opencode/yinhe-cyber-verify/{m1pre-0-8.wav,m6-0-8.wav,head-0-8.wav,parent-0-8.wav,50e-0-8.wav,head-cc74-64.wav,*.json}`；`/private/var/folders/gs/_prs479j56bdvpc9ggv9c9880000gn/T/opencode/yinhe-renewal-r3/{base-0-8.wav,cur2-0-8.wav,cur-cc74-64.wav}`；M1 前二进制在 `yinhe-m1m6-baseline/yinhe-cli`，`50e09100f`/`af41041e8` 重建二进制在 `yinhe-bisect-50e-target/release/yinhe-cli`、`yinhe-bisect-parent-target/release/yinhe-cli`。
- 高 PPQ 同采样跨 tick：CLI `Pending` 保存原始 tick，排序键 `(sample, tick, sort_track, phase, inner, order)`；新增 CLI 单测覆盖跨轨/同轨 tick5 Reset→tick6 CC74→tick7 NoteOn、实时/Chase 覆盖同轨/跨轨和 block 边界 sample 512（tick 2048/2049/2050）均为 `Reset→CC→NoteOn`；Cyberhexad 真实 CLI 与实时均确认 Setup 先于轨内控制。
- 边界：未知/非官方 SysEx 只保真不执行；旧工程无 TickOrder 采用文档化的稳定规范顺序；真实硬件/其他音源未测。

## R4 位置重建与 Solo

状态：通过（自动化/headless 与桌面交互级通过；真实人工鼠标与扬声器听感未测）；提交 `c2c5e34ee`（solo/掩码）、`cef53053b`（状态重建），后续复查修正 `a691a9be9`、`2f9bcb138`、`12d9a31f1`。

- `TrackOverride` 增加独立 `solo`，不再改写其他轨 `muted`；控制时间线只按手动静音排除，独奏仅隔离其他轨音符/音频，退出恢复手动静音组合；Note-only 掩码切换不失效控制状态，其他轨写给目标通道的控制/Setup/设备状态继续执行。`SetTrackMasks` + latest-wins 槽贯穿 UI→renderer→engine；音符派发/跨点恢复/音频轨/来源电平使用 note mask，CC/PC/SysEx 使用 control mask。
- 状态重建（chase/旁通）按主时间线同一排序键纳入 SysEx 端口 Reset 与 GS Part Bank/Program；GM2 NRPN 别名归并到实际 CC 目标，未知 NRPN 消失不盲发 0；CC121 单通道与设备 Reset 端口全通道作用域分开；Setup 轨静音/恢复按端口重算 DeviceState/Rhythm Map 并即时重设鼓组。
- 验证：`cargo test -p yinhe-audio --lib` 全通过；`r4_state_solo` 6 项通过（solo 控制不变/退出恢复、手动静音组合、GS Reset 与 CC121 边界旁通、CC74/NRPN 1:32 两种顺序、端口隔离与旁通重算、chase 对连续播放含 GS Program）；`tick_causality` 3 项通过；ignored 真实文件：波隙漂浮 A07/A08、GENERAL SERUM CH11、Cyberhexad tick0、GENERAL SERUM bar124 chase 全部通过。
- 波隙漂浮 A07 复查：A07 对应源轨 9/global ch6（UI 标签 A07），A08 对应源轨 10/global ch7（UI 标签 A08）。`r4_state_solo.rs` 保留 A08 回归并新增 A07：
  - `boxi_floating_a07_solo_restore_keeps_automation_state` / `boxi_floating_a07_play_solo_seek_loop_modes_agree` 参数化核对源轨/通道/首音 tick/PB（A07 PB=center，A08 PB=max），覆盖开头即独奏、首音前后、持续发声、取消独奏、seek+chase、手动静音+独奏组合、循环回绕中独奏恢复、离线导出模式；`boxi_floating_a07_ui_document_masks_handoff_to_engine` 用真实 Document 的 `solo_track_overrides` + `compute_*_skip_mask` 产出 TrackMasks 送入 AudioEngine。
  - egui `layers::tests::boxi_floating_a07_layers_click_handoff_and_label`（ignored）真实渲染 A07 Document，核对 A07 标签与 actual route，注入右键独奏/取消与另一轨手动静音点击并检查掩码。
  - 缺样本处理：以上用例及 Cyberhexad/GENERAL SERUM/随机 seek 样本用例缺文件时 panic 明确失败，不再静默 return 通过。
- 独奏/静音灯交互复查（`2f9bcb138`）：明确手动静音优先于独奏（`compute_note_skip_mask = muted || (any_solo && !solo)`），独奏期间点击被独奏轨听感圆点会立即熄灭、音符停止且控制同步旁通；`track_panel::show` 每帧只算一次 `any_solo`，去掉逐轨 O(N²) 扫描；文档与 AR 行点击回归通过。被手动静音的轨独奏时保持静音，需先取消手动静音才发声；退出独奏仍保留原手动静音组合。
- 边界：真实桌面 A07 鼠标交互/扬声器听感未做人工验收（已做真实 egui 事件 + Document→AudioEngine 交接和真实样本 headless 模式对照）；预览/实时 MIDI 输入 chase 仍走扁平 cc_events，未纳入 SysEx Reset 设备效果（保留风险）；未知插件无基值限制保留；iOS/Android 未覆盖。

## R5 通道默认鼓 / 当前映射 / 来源

状态：通过（自动测试、真实文件与桌面图册矩阵通过；窄英文标签省略号属既有 300px 宽度表现）；提交 `b4958a9cb`，后续 `cf92441d6`、`f395e44b0`、`5c62ee886`（去重当前字段标题）、`67033e314`（修正亮色图册模式）、`873c4b0c1`（窄槽位文本控件宽度收口，修复 150% 缩放 ProjectSettings 越界）。

- `YinModel.channel_drum_defaults: Vec<Option<bool>>`：`None` 跟随设备，`Some(true/false)` 显式默认鼓/旋律；清除默认鼓覆盖保留默认 Bank/Program；`MappingFile` 升 v4 并兼容旧版从 `is_drum` 迁移；`Document::set_channel_drum_default` 接入撤销重做/脏状态与 mapping 持久化。
- `YinModel::channel_drum_view(channel,tick)` 只读推导初始 GM 约定+工程默认+位置前 SysEx Reset/Rhythm Part；保留 Off/Map1/Map2 原值到音源边界（内置音源共享单一鼓组库在 UI 提示能力限制）；时间线不改写工程默认。
- 音频：`AudioModel` 鼓组声明时间线按 tick 稀疏推进，不预读未来 Bank 决定开头；seek/旁通重算；GS/XG 模式由设备 Rhythm Part 表决定，轨内 Bank 不覆盖 Rhythm Part；GM 模式轨内 Bank 阈值仍按原语义。
- UI：通道属性/黑乐谱通道面板的鼓开关改为「默认鼓通道」并并列显示「当前 鼓组 Map X · GS」只读状态；默认覆盖有清除入口；当前状态点击定位 SysEx（事件浏览器聚焦轨并筛选该 tick 跳转）；补齐 15 个 locale key。
- 验证：`cargo test -p yinhe-core/-types/-yin/-editor-core` 全通过；`channel_drum` 3 项（默认/设备时间线分离、旧模型迁移、F7/未知忽略）；`yinhe-yin` mapping v3/v4 与 `.yin` 往返通过；`cargo test -p yinhe-audio --lib` 全通过，`r5_drum` 3 项通过（未来 Bank 不提前、默认覆盖 vs GS Reset/seek、GENERAL SERUM CH10/11 tick159/160/163/164 视图）；`general_serum_real_file_ch11_rhythm_part_restored --ignored` 通过；`-p yinhe-egui channels/channel/i18n` 测试通过；`bench quick`/`edit` 通过；`drum_ui` 回归确认 `current_text` 不再重复「当前」。
- 图册矩阵：由于 `desktop_gallery` 的 Light 套件此前沿用默认 `ThemeMode::Dark` 实际生成暗色图，已修正为按 base 极性解析 `ThemeMode::from_legacy_bg`；完整矩阵产物见 `/private/var/folders/gs/_prs479j56bdvpc9ggv9c9880000gn/T/opencode/yinhe-renewal-gallery/`（`base`、`narrow-en`、`scale125`、`scale150`、`three` 各 94 张，实际为 47 场景×深浅双主题；默认 zh-CN、en-US 窄窗、1.25/1.5 缩放、三分栏）。五次运行分别 38.01s / 41.16s / 45.68s / 39.30s / 45.63s，全部 `rc=0` 并产出 94 PNG。亮色套件背景实测为 (238,238,242)（不再误为暗色）；核对 `Dark/Light-Panel-Channel.png`、`narrow-en`（300×560）、`scale125`、`scale150`（510×930）与 `three`：R5「默认鼓通道 / 当前 旋律 Off · GM」字段正确、无标题重复、无横向溢出；150% 缩放 ProjectSettings 原先的 `SlotCells[1]` 越界已通过 `text_area`/`text_field` 可用宽度收口修复并重跑通过。窄窗英文因既有 300px 字段列宽显示 `Drum Chan...`、`Shared · Requires Built-in S...` 省略号（悬浮提示保留全称），无新增 R5 控件溢出。
- 边界：真实外接 GS/XG 设备/插件、移动 UI 未覆盖；旧阅读器降级读 v4 mapping 会把跟随模式读成显式旋律（保留 Bank/Program/is_drum=false，建议只在新版本打开）。

## R6 总验收

状态：通过（代码/自动化/性能/图册与最终打包；真实人工听感与外部硬件未测）。

- 清理：删除旧 `interleave_ticks`/旧特殊 tick 派发/旧 `dispatch_cc_until`/旧 `dispatch_sysex_until`/旧 `take_batch`；canonical 顺序常量与键集中 `yinhe-core::tick_order`；没有新增全局事件总线、线程或逐音符字段；`cargo xtask quality --base 2e37e2bf...` 退出 0（生产代码净行数变化见日志，dispatch.rs −130 行；新增状态：`PlaybackState.skip_notes`/`percussion_cursor`、`YinModel.channel_drum_defaults`、`AudioModel.percussion_timeline`、`TrackOverride.solo`、`TrackMasks`、`DeviceState.modes/rhythm_map` 按端口，责任分别归 engine/editor-core/audio model/audio command/types；复查新增 `pending.tick` 仅在 CLI 事件构建内部，`Document` 掩码语义与 AR 行绘制无新状态）。
- 复查修正提交：`5c62ee886` 通道当前鼓标题去重；`12d9a31f1` CLI 同采样跨 tick 排序；`2f9bcb138` 独奏静音灯优先/any_solo 缓存；`a691a9be9` A07 通道/UI 交接回归；`2f851d76f` 高 PPQ 实时/Chase 因果；`aa60c6dd3` 缺样本显式失败与 Cyberhexad tick0 探针；`5d998327f` R2–R4 性能探针/Tracy 分段；`67033e314` 图册亮色修复/R2 前台截图；`873c4b0c1` 窄槽位文本控件宽度收口；`bd6bf9065` A07 模式回归栈占用修正。
- 性能复测（release，5 轮交替，BASE 2e37e2bf1 vs 当前；探针见 `renewal_perf.rs`，Tracy CSV 在 `yinhe-renewal-perf/tracy/*/capture.csv`）：
  - R2 AR 电平：见 R2 节；回调 p99 0.4813→0.4659 ms，RSS 不增，TrackMeters 0.017% 占比。
  - R3/R4 密集 CC（32 轨×8 lane×2048 事件=524,288，10 轮共派发 5,242,880 事件）：BASE wall 中位 285.7 ms / 当前 283.7 ms；块 p50 0.0143→0.0145 ms、p95 0.0250→0.0251 ms、p99 0.0492→0.0437 ms；超预算 0 次；RSS 75.12→75.05 MB；Tracy `Audio::Dispatch` 占 span 总耗时 47.75%，`Audio::CpuSynth` 32.52%，`Audio::Mixer` 8.79%。
  - R4 快速 Solo（64 轨 2000 次切换）：旧路径 BASE 中位 0.2495 ms/op、当前 0.2385 ms/op；当前新 note-only 路径 0.2384 ms 且 Tracy 中无 `Audio::BypassRestore`（旧路径 14996 次恢复/10.4 µs mean），`ApplyTrackMasks` 占 span 总耗时 81–84%；无 O(N) 整曲扫描，64 活动音符。
  - R4 长曲随机 seek（Cyberhexad 41 轨，300 次随机 seek/轮）：wall 中位 1318.4→1385.5 ms；seek p50 0.1851→0.2112 ms、p99 0.5550→0.4264 ms；chase p50 0.0563→0.0780 ms、p99 0.0992→0.1560 ms；apply p50 0.0204→0.0208 ms；seek 后块 p99 1.1365→1.1986 ms；超块预算 0 次；RSS 598.45→604.19 MB（+5.7 MB 在 Starry SFZ 加载与随机分配噪声内；Tracy 归因 `Audio::Seek`/`Audio::ComputeChaseStates`/`Audio::ApplyChase` 分别 4.49%/1.58%/0.46% span 总和，CpuSynth 72.9% 为合成主体）。
  - 说明：R4 chase 因纳入设备 Reset/别名重建与端口状态略增（+0.1 ms 量级），所有块 P99 仍在 10.667 ms 预算内且无持续欠载；未以降低精度/丢弃来源换取速度。
- 全区间检查在干净隔离 worktree 执行（最终 HEAD 以本轮验收文档提交后实际运行结果为准，报告路径见交付说明）：
  - 既有阶段报告：`cargo xtask guard --plan --base 2e37e2bf12a285fccc609a825af097d52f36dc3c` 通过（主工作树因其他会话保留的 `M TODOS.md` 与未跟踪 `spec-mirinae-vision*.md` 会被判快照污染，故按任务书在隔离 worktree 复验）。
  - 既有 `cargo xtask guard --base 2e37e2bf...` 通过：`/private/var/folders/gs/_prs479j56bdvpc9ggv9c9880000gn/T/opencode/yinhe-guard-target/guard/run-1798718357-57319`（条件项 `synth-sfz-samples` 此前因缺 `YINHE_TEST_SFZ` 标未测；本轮将用本地 SFZ 复核）。
  - 既有 `cargo xtask quality --base 2e37e2bf...` 退出 0；最终文档提交后在最终 HEAD 复核 guard/quality 及 `cargo xtask app`，结果在交付说明。
- 本地样本未测项：真实外接 MIDI 硬件、Android/iOS 实机、真实桌面前台人工鼠标/扬声器听感（R4 已做到真实 egui 事件与 Document→AudioEngine 交接、R2/R5 已有离屏真实窗口截图与图册矩阵）、预览/实时输入 SysEx 设备状态扩展、非官方未知 SysEx 执行语义。
- 保留风险：M4 既有 Release/Decay 形状、Halo Pad 65/72≈62ms vs 127≈725ms、CC77、CC71/74 绝对差异、CC91/93 效果发送、CC64+123 尾音形状继续保留；未知 NRPN 无统一默认、插件宿主无基值；v4 mapping 降级语义见 R5 边界；R3 相对 M1 前 Cyberhexad 的 −2.37 dB/+9.43 dB 是源顺序修正（CC74=80、RPN0=12、CC72=0 等恢复）的正确结果，不视为缺陷。
