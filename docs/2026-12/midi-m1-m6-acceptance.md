# Yinhe MIDI 基础建设 M1–M6 验收记录

本文件按任务书要求持续维护，不以任务书替代实际结果。所有结论区分通过、失败、受阻、未测、不适用。

## 基线

- 全程 BASE：`253a5167acb4705f23c1b66b4f8aabf3b6e59215`（`docs(MIDI): 明确 M1 到 M6 分阶段实施与验收任务`）
- 分支：`master`
- 开工 `git status --short`：`M TODOS.md`、`?? docs/2026-12/spec-mirinae-vision-2.md`、`?? docs/2026-12/spec-mirinae-vision.md`，均属于其他工作，不清理、不覆盖、不顺带提交。
- 开工暂存区：空；未暂存差异仅 `TODOS.md`（+30/-17）。
- 环境：macOS（arm64），`fluidsynth` 2.6.2（`/opt/homebrew/bin/fluidsynth`），Python 3 + mido。
- 样本核对：GENERAL SERUM（22 轨/480 PPQ，17,397 音符、5,753 PC、19 SysEx）、波隙漂浮（36 轨/1920 PPQ，374,873 音符、219 CC73、33,701 CC74、6 SysEx）、SATELLITE-Final（28 轨/1920 PPQ，238,992 音符、85,356 PB、2 SysEx）；统一音色库 `MSGS.sf2`（3,262,696 字节，236 预设）。
- 基线：开工 release 二进制保存在临时目录 `yinhe-m1m6-baseline/`（`yinhe-cli`/`yinhe-egui`），三首样本 `summary` JSON 已留存；基线桌面图册（88 张 + 索引）保存于 `target/ui-gallery/base/`。
- BASS/BASSMIDI：本机存在用户 mojie 仓库下 `libbass.dylib`/`libbassmidi.dylib`，M4 验证版本与离线渲染入口。
- 移动端影响：本轮只改桌面与共享层；共享接口改动由 guard 下游传播检查。

## 阶段验收表

| 阶段 | 可观察行为 | 提交 | 检查命令 | 实际用例数 | 结果 | 证据路径 | 未覆盖 | 下一步 |
|---|---|---|---|---|---:|---|---|---|---|
| 基线 | 开工状态、三首样本摘要与 release 基线 | 无（BASE） | `cargo build --release -p yinhe-cli`；`yinhe-cli summary` ×3；桌面图册 | 3 样本 + 88 图 | 通过 | `target/ui-gallery/base/`、临时基线目录 | 移动端未构建 | M1 |
| M1 统一参数表与新建入口 | AM 下拉与添加自动化弹窗均可输入编号/MSB:LSB、中英文检索、创建已知/未知 CC/RPN/NRPN；Null/保留值不可创建；lane 标题可辨认；键盘确认/取消 | `99a24f668`、`9fbda7499` | 见下方 M1 记录 | 见下方 | 通过（UI 旧图对照：基线图册已生成，新版图册已复核） | `target/ui-gallery/m1/`、`target/guard/` | 其他语言名称仅英文回退；移动端 UI 未改 | M2 |
| M2 可逆 Yinhe PC 与通道默认乐器 | Bank 独立保留与稀疏顺序；通道默认乐器/时间线 PC 共用音色速查；冲突音符按真实身份归属 | `50e09100f`、`3ab528d2e`、`ee0ffd40e`、`d8a8ec2dc` | 见 M2 记录；guard `--base af41041e8` | 见 M2 记录 | 通过（真实硬件未测） | `target/guard/run-1798695139-99758/`、`target/ui-gallery/m2/` | Android/iOS、真实硬件 MIDI、条件 SFZ 样本 | M3 |
| M3 原始数值与可解释单位 | 原值旁显示同源 dB/声像/开关/音高/时间参照；无可靠映射只显示原值 | `6d81d1d17` | 见 M3 记录 | 见 M3 记录 | 通过 | 见 M3 记录 | Android/iOS、真实听感 | M4 |
| M4 BASSMIDI 对照与 Attack | 对齐 CC72/73/75 时长曲线与活跃 Voice 阶段语义；CC123+踏板；逐项给出 BASSMIDI 对照 | `248aad512`、`0c25e786d` | m4_cases / bassmidi_ref / m4_analyze；synth 回归 | 94 用例 ×3 引擎 | 通过（部分控制器确认差异） | `docs/2026-12/synth-audit/m4-result.json`、`target/m4-audit` | 真机听感、Android/iOS；Release/Decay 形状与部分调制/效果算法 | M5 |
| M5 控制器编辑、设备状态与往返 | RPN/NRPN/CC96/97/CC121 设备状态、顺序与往返、AM 编辑、复音预算交错音符、旁通同步恢复与性能验证 | `15515a334`、`9ac9b5793`、`184d6089c` | 见 M5 记录；guard `--base 5e4c4336e` | 见 M5 记录 | 通过（真实硬件/移动端未测；M4 既有差异单列） | `target/guard/run-1798700718-52862/`、`target/m5-perf/` | Android/iOS、真实硬件/插件、插件参数基值 | M6 |
| M6 SysEx 事件列表与原始编辑 | - | - | - | - | 未开始 | - | - | - |

## M1 详细记录

阶段起点（STAGE_BASE）：`253a5167acb4705f23c1b66b4f8aabf3b6e59215`。

### 完成行为

- `yinhe-types::param_table` 是一份唯一参数定义：类别、十进制编号、名称键、中英文名称、值域/数据位宽、默认值/中性点、中心线/默认形状、单位、适用设备。未知参数按需构造，不预建 14 位组合；`Null`（16383）与设备保留值（16256–16382）识别且不可创建。
- 十进制与 `MSB:LSB` 双向解析（MSB×128+LSB），支持可选 `CC/RPN/NRPN` 前缀；越界 16384 拒绝；RPN 160 为未知可创建、NRPN 160 为 GM2 Filter Cutoff；RPN2 值域为 7-bit。
- `yinhe-egui::widgets::param_picker` 由 AM 目标下拉和「添加自动化」弹窗共用：类别切换清空编号/选中项、中英文检索、空结果、越界/Null 提示、已有目标定位、禁用（Conductor 仅 Tempo）、键盘 Enter 确认/Esc 取消。
- lane 标题与显示名（`yinhe-theme::AutomationTargetLabel`）走同一参数表；>=128 的 RPN/NRPN 追加 MSB/LSB。
- 删除两个入口各自的自定义 CC/RPN 步进器及对应旧 i18n key；15 个 locale 同步新增文案。

### 检查结果

- `cargo test -p yinhe-types --lib`：239 通过（含 param_table 6 项：解析、Null/保留、已知列表、中英文检索、显示名）。
- `cargo test -p yinhe-theme --lib`：36 通过。
- `cargo test -p yinhe-editor-core --lib typed_param_lanes_keep_identity_and_roundtrip_undo_redo`：1 通过（CC7/RPN7/NRPN7/RPN160/NRPN160/NRPN12345 并存、undo/redo）。
- `cargo test -p yinhe-yin --test roundtrip unknown_midi_param_lanes_roundtrip_with_typed_identity`：1 通过（未知/同号不同类型 target 保存重开）。
- `cargo test -p yinhe-egui --bin yinhe-egui param_picker`：5 通过（含键盘确认/取消/禁用、输入越界与 Null 不确认）。
- `cargo test -p yinhe-egui --bin yinhe-egui i18n_tests`：6 通过（15 语言 key 一致、占位符一致、hint 引用无孤立）。
- `cargo test -p yinhe-egui --bin yinhe-egui dialog_and_am_picker_resolve_same_unknown_param_and_refuse_null`：1 通过。
- 桌面图册 `YINHE_GALLERY_OUT=target/ui-gallery/m1`：1 个图册用例通过，输出 93 文件；已复核 `Light-Dialog-AutomationPicker.png`（Master/Tempo 下参数选择器禁用，Tempo 选中，底部添加可用）。
- Clippy：`yinhe-types`、`yinhe-theme`、`yinhe-egui --bin yinhe-egui --tests` 无 warning。
- 阶段 guard/quality：见下方执行记录。

### 未覆盖

- Android/iOS UI 未改动、未实机测试（共享层 `cc_name/rpn_name` 语义保持兼容，下游由 guard 检查）。
- 非中英文 locale 的新增 UI 文案使用英文回退。
- 真机手动输入法与缩放矩阵（125/150/200%）仅由图册默认矩阵覆盖，未实机逐档验收。
- 取消写入的完整 App 级“切换文档/目标消失”回归由现有 `dialog_state`/`doc_id` 校验和状态断言覆盖，未做真实窗口手动操作。

## M2 详细记录

阶段起点（STAGE_BASE）：`af41041e8`（M1 文档提交）。

### 完成行为

- Bank Select 仅折叠紧邻 PC 前、同轨/通道/tick、至多各一次且顺序 CC0→CC32 的块；跨 tick、CC32 只有/显式零、反序、重复、PC 之后与交错 Bank 保留独立 CC lane 与原位置。
- 新增 `yinhe-core::tick_order` 稀疏同 tick 秩序：默认规范不写记录；仅控制事件偏离默认顺序的 tick 记录 `aux`，当控制事件夹在多个 NoteOn 之间时再稀疏记录该 tick 的全局 note id 顺序（不增加逐音符字段）。
- `.yin` 可选第 9 段按轨道 UUID 持久化 `tick_orders`，无记录不写段；旧 `.yin` 无第 9 段可打开。`parser → writer / audio / CLI` 共用 `resolve_tick_order`，删除/移走音符保留原槽位，后续 PC 不前移。
- 通道默认乐器与时间线 PC 共用 `widgets::pc_selector`（Bank MSB/LSB/Program 直接输入 + 名称/编号搜索），默认乐器按端口/通道共享，修改默认值不写 tick 0 事件、不改已有 PC；保留鼓组开关与跟随 MIDI。
- 预设目录后台只读 SF2 `phdr` 枚举（MSGS.sf2 236 预设），GM 表明确标为参考；缺音源/未知 Bank/同名预设/插件保留数字，切换音源只刷新展示不改数据。
- 事件浏览器 PC 行显示 Bank，双击按 `(track, tick, occurrence)` 身份编辑并接入 undo/redo；插入 PC 支持 Bank 缺省（0xFF）与显式零区分；编辑 PC 同步维护秩序 token。
- 追加修复（用户报告的 M2 音符身份错误）：同 track/tick 降序音高、同键不同力度、重复音符及删除/移动/撤销重做/保存重开/MIDI 导出/实际播放均按 note id 保留归属；播放稀疏路径复用 `OrderedTickScratch`，避免音频线程逐冲突 tick 分配 Vec。

### 检查结果

- `cargo test -p yinhe-midi --test pc_bank_order`：12 通过（跨 tick、CC32/显式零/缺省、反序、重复 Bank、双 PC 夹 Note、降序/同键不同力度/重复音符删除、未配对 NoteOn、端口隔离）。
- `cargo test -p yinhe-midi`：全部通过（含 `rpn_nrpn_selector_mutual_exclusion_and_null_clear` 回归修复）；`cargo test -p yinhe-yin`：全部通过（37 集成 + 28 单元，含 tick_orders 保存重开与旧布局截断）。
- `cargo test -p yinhe-audio --lib m2_pc_order`：10 通过（跨 tick Bank、反序、插件桥消息顺序、实际 NoteOn→Program 归属、删除重复音符、共享通道/端口隔离、chase 状态、默认乐器不写模型、scratch 复用）。
- `cargo test -p yinhe-editor-core --test order_note_identity`：2 通过（删除、时间/音高移动、撤销重做、.yin 保存重开、MIDI 导出归属）；`cargo test -p yinhe-editor-core --lib` 与 `cargo test -p yinhe-cli` 全部通过。
- `cargo test -p yinhe-egui --bin yinhe-egui pc_selector / soundfont_presets / info_panel::channels / i18n_tests`：均通过；`YINHE_TEST_SF2=本机 MSGS.sf2` 真实枚举用例通过。
- 桌面图册 `YINHE_GALLERY_OUT=target/ui-gallery/m2`：图册用例通过；已复核 `Light-Panel-Channel.png` 与 `Light-Dialog-InsertPc.png`。
- `cargo xtask bench quick`：100 万音符全绿（导出中位 9.3ms / 解析 7.2ms）。
- 阶段 guard：`cargo xtask guard --base af41041e8`（隔离 worktree，报告复制至 `target/guard/run-1798695139-99758/`）总体通过；`synth-sfz-samples` 条件项未测（缺 `YINHE_TEST_SFZ`）；此前 `architecture-audit` 的 `widgets→right_panel` 禁用边已修复并复测通过。
- `cargo xtask quality --base 253a5167...`（隔离 worktree，覆盖 M1–M3 提交，日志 `/private/var/folders/.../m1m3-quality.log`）：退出码 0，核心字段与长文件扫描通过。

### 未覆盖

- 真实硬件 MIDI 设备、Android/iOS UI 未测试。
- 同 tick 重复同号 CC 的播放聚合仍沿用既有策略，归 M5 处理。

## M3 详细记录

阶段起点（STAGE_BASE）：`af41041e8`（含 M2 提交）。

### 完成行为

- 新增 `yinhe-types::midi_value`：增益 `channel_gain((vol/127)*(expr/127))^2`、`pan_gains_norm`、包络 `env_curve_seconds/frames` 与全部显示格式化；`yinhe-dsp::ChannelGain/ChannelPan` 与 `yinhe-synth::env_curve_frames` 改为直接复用同源纯函数。
- 显示先按消息位宽量化到原始整数：CC7/11 显示单控制器 dB（零值 −∞ dB），组合增益函数单独提供；CC10 显示左右位置；CC64 显示 ON/OFF；RPN0 半音+音分、RPN1 音分、RPN2 半音；CC72/73/75 显示当前曲线可证明增量或倍率，已知原始时长时可给总时长（M3 当时公式 CC73=80 增量 234.375ms；M4 按 BASSMIDI 实测更新为 +245.714ms、原始 100ms→345.714ms，见 M4 记录）。
- 拖动/悬浮浮层、锚点 popup、锚点信息面板与事件浏览器共用 `format_target_value`；未知参数与 CC91 等只显示原值；原值始终保留在拖动/输入框，单位只作显示，不反算写回。

### 检查结果

- `cargo test -p yinhe-types --lib`：243 通过（其中 `midi_value` 4 项覆盖零/中心/极值/未知只显示原值/1000 次重复无漂移/增量与倍率/原始起音 0 vs 100ms）。
- `cargo test -p yinhe-dsp --lib`：18 通过；`cargo test -p yinhe-synth --lib`：119 通过（DSP/合成器与显示共用公式）。
- `cargo test -p yinhe-egui --bin yinhe-egui tooltip_lines`：2 通过（含 CC7/CC73/CC91 浮层文案）；`anchor_popup`：4 通过（输入/取消/Esc/旁观看护/单位显示）；`automation_panel`：60 通过；`event_browser`：12 通过；`track_panel_routes_automation_anchor_to_anchor_editor`：1 通过。
- `cargo clippy -p yinhe-types -p yinhe-dsp -p yinhe-synth -p yinhe-egui --all-targets`：无 warning。

### 未覆盖

- 切换音源不改数据由 M2 预设目录回归与纯函数无状态设计保证，未另建真实多音源切换手动录屏。
- Android/iOS 未验证；实际听感在 M4 统一对照。

## M4 详细记录

阶段起点（STAGE_BASE）：`535dd5f97`（M1–M3 验收文档提交）。

### 参照配置与复跑

- BASS/BASSMIDI：本机 `/Users/jieneng/Documents/GitHub/mojie/bass/libbass.dylib`（BASS `0x2041203` = 2.4.12.3）与 `libbassmidi.dylib`（BASSMIDI `0x2041000` = 2.4.10.0），`Bass::init` 无声设备、48kHz 立体声 f32 解码流、1024 复音、`BASS_STREAM_DECODE`，默认 `BASS_MIDI_NOFX`（CC91/93 用例单独关闭 NOFX）；不 vendor 库。
- FluidSynth 2.6.2 辅助对照：`-ni -q -T wav -O s16 -r 48000 -g 1.0`（默认 `-R 0 -C 0`，发送用例打开效果）。
- Yinhe：`synth_audit_render_cases`（release，完整 AudioEngine 链路），同一份合成 SF2 / MSGS.sf2；输出 48kHz/512 块/linear 插值。
- 复跑命令：
  - `YINHE_AUDIT_DIR=target/m4-audit/cases python3 docs/2026-12/synth-audit/m4_cases.py --fluidsynth`
  - `BASS_DIR=/Users/jieneng/Documents/GitHub/mojie/bass python3 docs/2026-12/synth-audit/bassmidi_ref.py --manifest target/m4-audit/cases/meta.json --out-dir target/m4-audit/cases/bass_wav`
  - `YINHE_AUDIT_DIR=target/m4-audit/cases YINHE_AUDIT_SF2=/Users/jieneng/Music/Soundfonts/MSGS.sf2 cargo test --release -p yinhe-audio --lib synth_audit_render_cases -- --ignored`
  - `python3 docs/2026-12/synth-audit/m4_analyze.py --dir target/m4-audit/cases`
- 本次实际输出保留在 `/private/var/folders/gs/_prs479j56bdvpc9ggv9c9880000gn/T/opencode/yinhe-m4-audit/`（94 用例；结果摘要已复制到 `docs/2026-12/synth-audit/m4-result.json`）。
- 误差口径固定：时间差异 ≤max(5ms, 8%)，相对 dB ≤0.5dB，活跃 Voice 归一化包络最大差 ≤0.03；各档固定增益独立记录，未逐档归一化。

### 结论与修复

- **CC73 曲线与 BASSMIDI 实测修正**：合成 SF2（基础起音 2s）实测 BASSMIDI v≤64 为 `orig × 2^((v-64)/8)`、v>64 为 `orig + ((v-64)/63)^3 × 15s`（v=127 恰加 15s），原 Yinhe `(v/64)^5` 与 `/64` 偏差明显（如基础 2s、CC73=32：BASS 125ms vs 旧 Yinhe 62.5ms；CC73=127：BASS 17.0s vs 旧 Yinhe 16.31s）。已更新共享 `midi_value::env_curve_seconds`，合成 SF2 10 档（unset/0/32/63/64/65/72/80/96/127）全部 matched（t90 差 ≤2ms），MSGS Oboe 10 档全部 matched。
- **MSGS Halo Pad 结论修正（按 m4-result.json）**：并非“>64 档全部 matched”。unset/0/32/63/64 与 65、72 档的 t90 均约差 62ms（BASS 168ms vs Yinhe 230ms）且标为 diff；80/96/127 档标为 matched，但 127 档绝对差为 725ms（BASS t90=13118ms vs Yinhe t90=13843ms，t50 也差 135ms），80/96 档绝对差分别 0/0ms 而 t50 差 4/11ms。差异原因未经定位，不归因于采样层或循环包络，保留为待查差异；CC73 曲线本身在合成 SF2 与 MSGS Oboe 上已证实。
- **M3 公式同步**：CC73=80 增量由 +234.375ms 变为 +245.714ms（原起音 100ms 总时长 345.714ms）；v=32 倍率由 ×1/32 变为 ×1/16；CC72 去除旧 20ms 下限。M3 UI/单测已同步更新并通过。
- **活跃 Voice 语义**：BASSMIDI 实测按键前设置、起音中改 CC73、同值重复、起音中仅改 CC72、释放中仅改 CC73/CC72；修复前 Yinhe 在任意 CC72/73/75 变化时重置当前阶段进度并重启无关阶段。修复后保留归一化进度比例、仅缩放对应阶段时长：合成 SF2 活跃起音/同值/仅改 CC72 与 BASS 最大归一化差 0.0035 内 matched；释放中改 CC73 不再重启（单测回归），CC72 释放中改值按 16s 新时长比例推进与 BASS 一致。新建/调制重算/实时更新统一使用 `env_frames_for_cc`。
- **CC123 + 踏板**：修复前 Yinhe CC123 在踏板按住时直接释放（-52dB）；修复后保持电平（与 BASS 差 0.04dB），松踏板后释放；残余尾音差异来自 Release 曲线形状。
- **CC72/75 对照**：时长曲线公式已匹配 BASS（v≤64 每 8 档减半、v>64 /63 三次加 15s；CC72/CC75 各档时长达标），但 Yinhe 衰减/释放幅度形状仍是 `(1-t)^8`，BASS 为线性 dB（100dB/标称时长）：基础 release 1s 时 BASS -20/-40/-60dB 为 202/398/602ms，Yinhe 258/444/580ms；decay -20dB 达点在 BASS 202ms、Yinhe 486ms。属确认差异，未在本轮改写包络形状（会波及性能与听感，列为后续包络工作）。
- **CC7/11/10**：合成 SF2 扫档 BASS 与 Yinhe 相对 127 的 dB 曲线一致（CC7 127→20：0/-4.15/-11.9/-20.07/-32.1 vs 0/-4.15/-11.9/-20.07/-32.11，最大差 0.01dB）；CC10 L/R 差在 32/64/96 最大差 0.24dB；零值均为静音。
- **CC71/74**：噪声 SF2 扫档方向与幅度一致（centroid BASS 36/176/758/2635/7740Hz vs Yinhe 38/190/809/2894/8783Hz，方向一致；共振 64→127 均抬升）；未发现重复应用（SF2 自定义调制器清理由既有逻辑保留）。
- **CC1/76–78**：CC1 调制深度 BASS 19.6Hz / Yinhe 20.7Hz / FS 20.1Hz 基本一致；CC76/78 在 MSGS program0 两边均无显著效果（目标设备未实现/样本无 LFO 响应）；CC77 BASS 有 93Hz 深度响应而 Yinhe 0，确认差异（GM2 颤音深度在 MSGS `vibLfoToPitch amt=0` 下 BASS 仍生效，归后续完整调制算法）。
- **CC91/93 发送**：BASS tail +26.3dB / Yinhe +15.5dB（CC91=127 vs 0），CC93 BASS -0.8dB / Yinhe +3.1dB；效果算法与参数不同（完整效果算法按任务书留 M7 后），仅确认发送事件已到达且不透传丢失。
- **CC120/121/123**：CC120 后 30/80/150ms 均静音（matched）；CC121 重置弯音回中心（pitch_windows matched）；CC123+踏板保持电平 matched（尾音形状差异同 Release）。

### 检查结果

- `cargo test -p yinhe-types --lib` / `yinhe-dsp` / `yinhe-synth` / `yinhe-egui` 相关用例与 clippy 全部通过。
- BASSMIDI/FluidSynth/Yinhe 各 94 用例均渲染有效非静音音频（静音仅显式 CC7/11=0 用例），`bassmidi_ref.py` 校验 WAV 格式、有限样本与非静音。
- 对照结果：35 项 case 级 matched；22 项 diff 全部归入上述确认差异（Release/Decay 形状、Halo Pad 基线、CC77、FX 发送、CC64 尾音形状），无未解释的 Attack 曲线差异。
- 阶段 guard（隔离 worktree，M4 STAGE_BASE `535dd5f97`）：`cargo xtask guard --base 535dd5f97` 通过，报告在隔离 target `guard/run-1798697054-17626`（已随阶段收尾复制至 `target/guard/`）。

### M4 后续可执行任务（未在 M5/M6 遗忘）

- Release/Decay 幅度形状：当前 `(1-t)^8` 与 BASSMIDI 线性 dB（100dB/标称时长）差异，需在后续包络工作单独基准/修复。
- CC77（GM2 颤音深度）在 MSGS 下 BASS 有 93Hz 深度响应、Yinhe 为 0；CC76/78 目标样本无显著响应。
- CC71/74 滤波器：方向一致但绝对 centroid 存在差异（BASS 36/176/758/2635/7740Hz vs Yinhe 38/190/809/2894/8783Hz），后续完整调制/滤波算法处理。
- CC91/93 效果发送：事件已到达音源，但效果算法尾音/幅度与 BASS/FluidSynth 不同，留待 M7 之后完整效果算法。
- MSGS Halo Pad 65/72 档 62ms 与 127 档 725ms 差异待定位（不预先归因采样层）。
- CC64+123 松踏板尾音形状随 Release 形状问题一并处理。

## M5 详细记录

阶段起点（STAGE_BASE）：`5e4c4336e`（M4 验收文档提交）。

### P0 播放中轨道与自动化旁通状态恢复

现象：

- 播放中旁通后落入的轨道或单条 AM lane 后，通道控制保持被旁通来源的最后值：A 轨 CC11=100、B 轨 CC11=20 时旁通 B 仍为 20；仅 B 有 CC11=0 时旁通后未恢复默认 127；A 轨显式 CC1=0 因旧出口 `val != 0` 过滤无法恢复。
- PB/RPN/PC/Bank/踏板/未知 NRPN 及插件 MIDI 桥同样不随旁通或取消旁通立即恢复；暂停中切换无效；循环回绕仍使用旧 `loop_chase`；旧异步 chase 结果可能覆盖切换后的新状态。修复前探针已确认 A/B CC11、显式零与 skip 阻塞失败。

根因：

- 音频 `ChannelState` 不区分“未触碰”与“显式写入 0/默认值”，`events_to_send` 无法重放显式零值/默认值。
- `apply_skip_mask` / `apply_set_am_ms` 只更新掩码并异步请求 chase；chase 按新掩码重算时受旧 `dispatched_skip` 阻塞，且没有基于当前 tick 的旧/新有效状态差量同步恢复。
- 旁通切换没有统一推进 chase 代次与修补 `loop_chase`；`ChaseSkip` 未记录已派发的 NRPN 参数。

修复：

- 音频 `ChannelState` 增加 `cc_set`、`program_set`、`pitch_bend_set`、`rpn_set` 与 NRPN 最后值；`events_to_send` 支持显式零值/默认值，越过 `skipped` 标记；`sanitize_for_preview` 保留显式 CC64=0。
- 新增 `ChannelState::bypass_restore_events`：按旧/新 chase 状态差量生成最小恢复事件，移除来源恢复有效初始值（CC7/11=127、CC10/CC71..78=64、CC91=40、其余 0；PB 回中、PB Range 默认 2、RPN1 中心、RPN2 中心、PC/Bank 归零），两侧均未知的参数不触碰。
- `compute_chase_states_masked` 只重算受影响全局通道（端口位+通道位）；`restore_after_bypass` 统一同步恢复并只清理受影响通道的 `dispatched_skip`，保留其他通道保护；`apply_skip_mask` 先停 mute 轨音符、恢复控制后再重启 unmute 轨跨点音符。`apply_chase_result` / 实时 dispatch / 旁通恢复共用 `apply_control_events_to_channel` 路由（插件 MIDI 桥、内置 DSP CC7/10/11、CPU 音源）。
- `apply_skip_mask` 与 `set_am_ms` 统一推进 `chase_generation` 并同步修补 `loop_chase.generation` / 受影响通道状态；renderer 与 `handle_command` 不再重复维护代次。`ChaseSkip` 改为 `Clone` 并稀疏记录已派发 NRPN 参数，`clear_channel` 只清对应通道。

验证：

- `cargo test -p yinhe-audio --lib m5_bypass_state`：10 通过，覆盖 A/B 顺序来源、显式零与默认值、整轨/单 lane 旁通、取消旁通与快速切换、PB/RPN0/1/2/PC/Bank/踏板、插件桥与 NRPN、暂停/循环回绕、双端口隔离、无关 CC 不被重置、在响音符不重触发、其他通道 skip 保留、旧代次与晚到 chase 不覆盖新事件。
- `cargo test -p yinhe-audio --lib nrpn_chase_skip_granularity_and_clear_channel`：1 通过。
- `cargo test -p yinhe-audio --lib`：281 通过、0 失败、28 ignored（需要本地 MIDI 的既有 ignored 用例）。
- `cargo clippy -p yinhe-audio --all-targets`：无 warning。
- `cargo xtask bench quick`：100 万音符全部 `ok=true`/`workload_ok=true`（导出中位 8.96ms、解析 6.93ms）。

未覆盖：

- Android/iOS 未实机验证（共享音频引擎已改变，移动端未改 UI）。
- 第三方插件参数自动化 lane 在无剩余来源时的宿主侧基值回落没有可用的音频侧默认值来源，本次仅完整恢复 MIDI 通道控制状态与插件 MIDI 桥；插件参数 chase 的既有 seek/loop 行为未改动。

### M5 控制器编辑、设备状态与往返（本次完成）

提交：`15515a334`（P0 旁通即时恢复）、`9ac9b5793`（M4 结论修正）、`184d6089c`（设备状态/顺序/往返/性能），以及本验收记录提交。M5 STAGE_BASE=`5e4c4336e`。

#### 完成行为

- **RPN/NRPN 设备状态**：复用 `yinhe-types::midi_interpret::RpnDecoder`，按 `(端口<<4)|通道` 全局通道隔离、跨轨共享选择器并保留事件来源轨；未知 NRPN 保留为语义 `Nrpn` lane（可编辑/保存/导出），音源层不虚构未知参数效果。
- **CC96/97 步进依据**：RPN0/1 按 Data Entry 14-bit 原始整数 `(MSB<<7)|LSB` ±1 并钳位（不环绕）；RPN2 与已知 GM2 NRPN 别名按 7-bit MSB ±1、LSB 归零；未知/未选择参数保留原始 CC96/97 事件（导出/插件出口/合成器入口前补 RPN Null 防护，原始文件内容不被改写为伪选择器）。
- **重置**：CC121 清空 RPN/NRPN 选择器与数据暂存；合成器/音频 chase 状态重置控制器并保留 Volume（CC7）、Bank（CC0/CC32）与 Program；通道 DSP 的 Pan/Expression 复位默认、保留 Volume；裸 CC121 后裸 CC6 落回普通 CC lane。
- **控制器顺序**：删除 `aggregate_max_reps` 同 tick 取 max/去重，改为 `ordered_reps` 逐条顺序派发；flatten 不再去重；worker chase 使用与 flatten 相同的稀疏秩序排序键，插件参数同 tick 最后写入生效；`AutomationLane::value_at` 同 tick 取最后一条（不再取 max）；AM 编辑（Add/upsert/move/batch/NodeAdd/AR merge）统一后写覆盖、缺失源整批拒绝、恒等或同值/同形状无变化不 bump revision/不写历史，覆盖保留原 shape/id。
- **旁通与瞬时命令**：chase 快照纳入 `channel_instruments` 基础 Bank/PC（旁通最后时间线 PC 恢复默认乐器）；CC96/97/120/121/123 不进入持续 chase/旁通恢复（非零数据字节也不会重放）；旁通同步恢复插件参数并修补 `loop_chase`（含插件参数）；renderer `SkipTracks`/`SetAmMs` 移除旁通后的重复全量异步 chase 请求。
- **复音预算与交错音符**：`onset_limit` 生效时，有序 tick 先按预算全局选出保留 Onset，再按原遍历顺序把选中的 NoteOn 插回对应 PC/CC 之间；不再等全部 PC 后统一起音导致所有音符用最终 Program。
- **往返**：SMF 导入 → 编辑 → `.yin` 保存重开 → SMF 导出重读；覆盖 PB Range 24/36/48/96/127 与 127+非零 LSB、RPN1/2、未知 NRPN、相邻参数、双端口同通道、跨轨共享状态、同 tick 多次写入、Null 后裸 CC6、CC121、CC96/97、同 tick Bank/PC/NoteOn 交错顺序。
- **AM 编辑入口**：插入/拖动移动/数值修改/复制/剪切/粘贴/重复/删除/取消/撤销重做沿用既有快捷键、菜单、工具条与共享目标判定；锚点 popup 取消/空目标/切文档不写历史，拖拽预览不写历史、松手一次移动/一次历史；`apply_automation_edits(Add/NodeAdd)` 走 upsert 防止同 tick 重复锚点。

#### 用户补充核查（M5 收尾前）

1. **通道默认乐器恢复**：`compute_chase_states_masked` 将 `channel_instruments` 作为 tick 0 基础来源纳入快照；测试 `bypass_last_timeline_pc_restores_channel_default_instrument` 验证默认 Bank 3/2 Program 40、时间线 PC 56 Bank 5/1 在旁通后恢复 40/3/2、取消旁通恢复 56/5/1。
2. **瞬时命令不重放**：`is_persistent_channel_cc` 排除 CC96/97/120/121/123；`bypass_with_nonzero_historical_channel_mode_cc_does_not_kill_sustained_note`（非零 CC120=5/CC123=7 历史事件 + 持续音符）与 `historical_all_notes_or_sound_off_do_not_kill_sustained_note_on_chase`（seek + 延迟 chase）验证不误杀；`transient_channel_commands_never_become_chase_or_bypass_state` 验证显式旧位也不会恢复。
3. **同轨同 tick 跨 PC 顺序**：`same_tick_bank_pc_interleave_preserves_order_in_playback_chase_and_export` 用真实 SMF `CC0=8→PC40→NoteOn72→CC0=1→PC41→NoteOn60` 验证插件桥实际 MIDI 顺序、内置探针最终 Bank1/PC41、chase 与导出重读；`same_tick_interleaved_bank_pc_order_survives_yin_and_smf_roundtrip` 验证 `.yin` 保存重开与 SMF 导出重读仍保持 6 条消息顺序；不再跨 PC 吞掉 Bank1。
4. **复音预算交错预设**：`onset_budget_interleaved_notes_use_their_own_program_from_real_presets` 用自构造双 preset SF2（program40 近静音、program41 375Hz 正弦）在 `onset_limit=64` 下实际渲染 2 个交错音符：仅 program41 的 key60 出声，RMS 与单音参考一致（旧缺陷两者都用 PC41 时约 ×√2）；`pitch_bend_range_values_produce_actual_expected_pitch_without_24_clamp` 以固定 +6 半音小比例实际渲染验证 24/36/48/96/127/127+50/127+127 的频率均符合预期，无 24 半音截断。
5. **旁通性能（release + Tracy）**：
   - 场景：128 轨 × 8 lane（1024 lane，524,288 个自动化事件），开启循环，反复整轨 M/S 与单 lane M/S。
   - release 同步耗时（Apple M5，48kHz，探针 `m5_bypass_dense_automation_perf_probe`）：修改前 200 次 track_m_s p50 0.338ms/p99 0.518ms；修改后 5000 次 track_m_s p50 0.263ms/p95 0.314ms/p99 0.378ms/max 1.979ms，lane_m_s p50 0.282ms/p95 0.332ms/p99 0.380ms/max 2.326ms；低于 10.67ms 音频块预算，未观察到持续音频线程卡顿（个别 ~2ms 峰为系统调度；Tracy 记录均值 ≈267µs）。
   - 计算量：每次旁通音频线程仍需 old/new 或 old/new/loop 共 3 次受影响通道状态计算（Tracy `Audio::ComputeChaseStates` counts=23737 / 7912 toggles ≈3，mean≈89µs；`Audio::BypassRestore` mean≈267µs）；原 renderer 另外每次请求当前 tick + 循环两次全量异步 chase（每次整 256 通道计算约 0.09–0.10ms），已消除重复计算，同步差量覆盖 MIDI/插件参数/loop_chase。
   - 证据：`target/m5-perf/m5-bypass-baseline.{tracy,csv}`、`m5-bypass-final.{tracy,csv}` 及对应 perf 日志。

#### 检查结果

- `cargo test -p yinhe-types --lib`：246 通过；`yinhe-dsp --lib`：18 通过；`yinhe-synth --lib`：126 通过。
- `cargo test -p yinhe-midi`：98 通过/1 ignored（其中新增 `m5_controllers` 5 项）；`cargo test -p yinhe-yin`：65 通过；`cargo test -p yinhe-editor-core`：659 通过/1 ignored（新增 `m5_controller_roundtrip` 2 项）；`cargo test -p yinhe-audio --lib`：288 通过/29 ignored（`m5_bypass_state` 12、`m5_midi_state` 4，含 ignored 性能探针）。
- `cargo test -p yinhe-egui --bin yinhe-egui automation`：75 通过；`anchor_popup`：4 通过；`actions::`：35 通过。
- `cargo clippy -p yinhe-types -p yinhe-dsp -p yinhe-synth -p yinhe-midi -p yinhe-audio -p yinhe-editor-core --all-targets`：无 warning。
- `cargo xtask bench quick` / `cargo xtask bench edit`：全部 `ok=true`/`workload_ok=true`（1M 音符解析 5.5ms、导出 8.8ms）。
- M5 阶段 guard：`cargo xtask guard --plan --base 5e4c4336e` 后执行；首次运行 `egui-progressive` 条件项 `queued_gpu_work_before_batch_does_not_contaminate_budget` 在并发负载下 GPU 时间戳读回 0 失败（单测重跑通过，属既有 GPU 时序抖动，非本轮改动）；完整重跑通过，报告 `target/guard/run-1798700718-52862/`（条件 `synth-sfz-samples` 缺 `YINHE_TEST_SFZ` 记未测；其余通过）。
- M5 quality：`cargo xtask quality --base 5e4c4336e` 通过，日志 `/private/var/folders/.../m5-quality.log`；生产代码净变化详见 quality 表（新增测试为主，核心 App/Document/InstanceRenderer/ProgressiveState 直接字段未增加）。

#### 边界与未覆盖

- Android/iOS 未实机验证（共享层变化已通过移动端单测/集成测试，未改移动 UI）；真实外接 MIDI 硬件、第三方插件未测。
- 最后一个插件参数自动化来源被旁通时，音频引擎没有宿主基值来源，保持插件当前值（与修改前异步 chase 一致）；有剩余插件参数来源时同步恢复。
- M4 已确认差异（Halo Pad 65/72 约 62ms 与 127 约 725ms、Release/Decay 形状、CC77、CC71/74 绝对差异、CC91/93 效果发送、CC64+123 尾音形状）继续保留为后续可执行任务。
