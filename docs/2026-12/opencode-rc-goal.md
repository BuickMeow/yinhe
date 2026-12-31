# Yinhe 桌面 RC 收尾

只执行下方 Goal。可将代码块内的文字直接粘贴到 OpenCode。旧版 [S0–S7 全文](deepseek-midi-s1-s7-archive.md) 仅供存档。

```text
目标是交付一个可供本地试用的桌面 RC 候选包。冻结新增功能，按以下顺序连续完成，分问题提交。只修已复现的回归，某项受阻就记录并继续独立项。不要发布、打标签、改版本号或改我的 TODOS.md。

先读 AGENTS.md、当前工作树 TODOS.md、docs/2026-12/opencode-rc-goal.md。参考同目录 midi-state-renewal-acceptance.md、midi-m1-m6-acceptance.md、yinhe-workflow-qa.md 和 guard-usage.md。记录开工 HEAD，保护其他会话改动。e5cc300b1 是满意的听感参考。旧 S0–S7 任务书已暂缓，不执行其中的扩展计划。

1. 优先复现并修复点击添加音轨卡死、力度条只在拖动时可见、PR 右键失效。覆盖空工程和已有 MIDI、播放中添加、滚动缩放、编辑及撤销重做。左右翻转后翻不回来只在能证明目标身份或撤销有误时修，不擅自改变选框语义。

2. 修复空轨名显示。所有适用界面共用 Track X 回退，保留真实空名；重命名、清空、撤销重做、保存重开和 MIDI 往返均不写入虚构名称，保留空轨、Setup 轨及用户真实命名的 Track X。

3. 对首次播放鼓组错误、随机跳转短暂钢琴、取消静音误触历史音符做定向回归。区分仍持续的音符、踏板保持和早已结束的音符。使用 GENERAL SERUM 检查双鼓组，波隙漂浮检查 A07（端口 0、内部通道 6、源轨 9）的独奏恢复，Cyberhexad + Starry 检查原有听感。仅修证实的状态错误，保留现有事件顺序、双掩码和独立轨道电平。

4. 用工程副本走通导入、编辑、撤销重做、保存 .yin、重开、导出 MIDI、重新导入和播放。核对轨道归属、音符、控制事件及 SysEx。复核现有 CC 单位显示，原值始终可见，只纠正明确错误，无可靠换算时保留原值。不扩展 GS/XG、全 CC、DSP、SIMD 或工程格式，不做大重构。

按 AGENTS.md 做最小失败回归、相关测试、fmt、clippy、bench 和必要的桌面及音频验证。单项测试不超过 120 秒。最终从开工基点执行 cargo xtask guard --plan --base <BASE>、guard --base <BASE>、quality --base <BASE> 和 cargo xtask app。报告实际版本、提交、包路径、通过/失败/受阻/未测、最短人工复核步骤和 RC 阻塞项。缺样本不得算通过。出现卡死、数据丢失、保存损坏或关键播放回归时明确标记暂缓发布。完成后停止，不自行扩项。
```
