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
| M2 可逆 Yinhe PC 与通道默认乐器 | - | - | - | - | 进行中 | - | - | 实施中 |
| M3 原始数值与可解释单位 | - | - | - | - | 未开始 | - | - | - |
| M4 BASSMIDI 对照与 Attack | - | - | - | - | 未开始 | - | - | - |
| M5 控制器编辑、设备状态与往返 | - | - | - | - | 未开始 | - | - | - |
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

（实施后补齐）
