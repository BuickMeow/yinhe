# 42 页 egui 实际界面 × Yinhe Studio 设计稿逐页核对记录

核对对象：
- 实际 egui：`target/ui-gallery/Dark-*` 与 `Light-*`（desktop_gallery 最新产物）
- 设计稿：`redesign/screens/Dark-*` 与 `Light-*`（42 页 × 2 主题）
- 并列对照图：`audit/compare-sheet-1.png` ~ `compare-sheet-6.png`

约束核对：主题关键色号保持原值、标题栏 32px、主页面 AR/PR/MIX 布局与业务逻辑未改。

## 弹窗（23）

| 页面 | 实际截图 | 设计稿 | 结果与核对点 |
| --- | --- | --- | --- |
| About | Dark-Dialog-About | Dark-Dialog-About | 已符合：居中标识/版本/链接；保留实际系统字体差异 |
| Memory | Dark-Dialog-Memory | Dark-Dialog-Memory | 已对齐：标题栏、数值行、主色说明；布局紧凑度不同但层级一致 |
| ErrorModal | Dark-Dialog-ErrorModal | Dark-Dialog-ErrorModal | 已符合：遮罩 + 居中错误卡片 + 右下按钮 |
| Unsaved | Dark-Dialog-Unsaved | Dark-Dialog-Unsaved | 已对齐：左对齐正文、危险/返回/主操作层级 |
| NewTrack | Dark-Dialog-NewTrack | Dark-hero-new-track | 已对齐：左侧标题、类型卡片、统一值列、分段、底栏主操作 |
| AutomationPicker | Dark-Dialog-AutomationPicker | Dark-Dialog-AutomationPicker | 已对齐：设备标题/搜索/单选/步进器/卡片列表；保留实际无「常用」独立标题 |
| TapTempo | Dark-Dialog-TapTempo | Dark-Dialog-TapTempo | 已对齐：大读数、主操作按钮、底部重置 |
| Filter | Dark-Dialog-Filter | Dark-Dialog-Filter | 已对齐：复选语义、左右范围同列、四按钮底栏 |
| Scale | Dark-Dialog-Scale | Dark-Dialog-Scale | **本轮修正**：窗口扩到 620×520 以完整显示名称与复选项；左侧标题、双列表、右侧预览卡片 |
| InsertBpm | Dark-Dialog-InsertBpm | Dark-Dialog-InsertBpm | 已对齐：左侧标题、位置说明、短表单、底栏 |
| InsertTimeSig | Dark-Dialog-InsertTimeSig | Dark-Dialog-InsertTimeSig | 已对齐：左侧标题、居中拍号对、共享下拉 |
| InsertPc | Dark-Dialog-InsertPc | Dark-Dialog-InsertPc | 已对齐：左侧标题、位置/目标说明、数字输入 |
| AudioSwitch | Dark-Dialog-AudioSwitch | Dark-Dialog-AudioSwitch | 已对齐：说明、设备卡片列表、危险退出与右侧主操作 |
| AutosaveRecovery | Dark-Dialog-AutosaveRecovery | Dark-Dialog-AutosaveRecovery | 已对齐：说明、恢复条目卡片、危险丢弃/恢复 |
| ArchivePicker | Dark-Dialog-ArchivePicker | Dark-Dialog-ArchivePicker | 已对齐：左侧标题与列表卡片；实际首帧为「正在扫描」状态，设计稿为打开后状态 |
| ArchivePassword | Dark-Dialog-ArchivePassword | Dark-Dialog-ArchivePassword | 已对齐：提示、共享密码框、眼睛按钮、错误说明 |
| ExportSettings | Dark-Dialog-ExportSettings | Dark-Dialog-ExportSettings | 已对齐：左侧标题、共享下拉、左列复选、右下导出 |
| Midi7z | Dark-Dialog-Midi7z | Dark-Dialog-Midi7z | 已对齐：说明、选项卡片、共享主操作 |
| ProjectSettings | Dark-Dialog-ProjectSettings | Dark-Dialog-ProjectSettings | **本轮修正**：长页按项目名称/艺术家/格式/专辑/封面/压缩描述卡片分组 |
| SynthConfig | Dark-Dialog-SynthConfig | Dark-Dialog-SynthConfig | 已对齐：模式单选列表、全局音色库信息卡；保留实际单选控件绘制 |
| InstrumentParams | Dark-Dialog-InstrumentParams | Dark-Dialog-InstrumentParams | 已对齐：左侧分类栏、参数列表与重置按钮；实际用旋钮替代设计稿静态滑块示意 |
| PluginPicker | Dark-Dialog-PluginPicker | Dark-Dialog-PluginPicker | 已对齐：左侧图标栏、搜索+列表、右侧信息与底栏 |
| Batch | Dark-Dialog-Batch | Dark-Dialog-Batch | 已对齐：字段列、变速分组、翻转按钮、右下关闭 |

## 右栏（8）

| 页面 | 结果与核对点 |
| --- | --- |
| Track | 已对齐：顶部标签条、名称/路由/颜色无边框卡片 |
| Channel | 已对齐：通道头、通道条/输出/Rack/默认乐器/发送/插入卡片 |
| EventBrowser | 已对齐：范围选择 + 事件表卡片，位置列右齐 |
| Layers | 已对齐：图层列表卡片，固定图标列 |
| History | 已对齐：撤销栈卡片，当前行选中底 |
| Summary | 已对齐：音轨统计卡片 |
| Song | 已对齐：歌曲统计卡片 |
| Selection | 已对齐：选框统计卡片，数值右齐 |

## 设置（11）

| 分类 | 结果与核对点 |
| --- | --- |
| 主题 | 已对齐：18 号页头 + 亮暗分段、配色摘要卡、无边框迷你预览卡片、标题行勾选/星标 |
| 外观 | 已对齐：设置卡片分组，滑块/步进器/开关共享规格 |
| 语言 | 已对齐：设置卡片 + 共享下拉 |
| 音频 | 已对齐：设备、录音、引擎三组卡片 |
| MIDI 导出 | 已对齐：编码与展开选项分卡片 |
| 编辑 | 已对齐：重叠与快速删除分卡片 |
| 快捷键 | **本轮修正**：键盘视图卡片 + 每个动作分组独立设置卡片，底部恢复默认右对齐 |
| 保存 | 已对齐：自动保存卡片 |
| 音色库 | 已对齐：卡片承载提示/工具栏/列表 |
| 文件 | 已对齐：单卡片连续目录行，右侧动作贴齐 |
| 恢复 | 已对齐：危险操作卡片 |

## 已知有意差异（非版式偏差）

- 设计稿使用静态示意数据（Scale 音符条、InstrumentParams 滑块、ArchivePicker 文件列表）；实际界面展示真实可用控件与真实首帧状态。
- 深/浅主题关键色号保持项目原值；设计稿的派生表面色已在 egui tokens 中只改深浅比例。
