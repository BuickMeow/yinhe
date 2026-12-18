# 桌面 PR 音阶模式 UI 验收记录（单页）

按 `desktop-ui-acceptance.md` 的「一页怎样通过」交付。执行者为 DeepSeek 会话，**未经独立复核**；本功能没有同状态设计稿，按规则整体标为**未验收**。

## 1. 记录元数据

- 基线提交：`1d1f43a4`（`docs/2026-12/spec-pr-scale-mode.md` 规格）。
- 实装提交：`2f7aedcf`（`feat(PR): 钢琴卷帘改为三模式音阶作曲并重构折叠布局`）。
- 数据：测试自建轻量工程（C4/E4/G4 或 C4/C#4/D4 三音符、1 轨、120 BPM、4/4）；弹层测试为 `egui_kittest` 状态壳，非真实工程文件。
- 环境：macOS 27.3，arm64，Apple M5，32 GB 内存；rustc/cargo 1.100.0；egui 0.38，离屏测试无真实显示器。
- 字体/语言/缩放：kittest 仅安装 `zh-CN` 字体与语言，默认 100%；未测 en-US 及其它语言、深浅主题切换、125/150/200% 缩放。
- 设计参考：无该功能的同状态设计稿或图册基线；`docs/2026-12/ui-redesign/` 不含 PR 三模式工具栏/调式弹层/音阶键盘对应页面。

## 2. 复现命令

```sh
cargo test -p yinhe-egui chrome::pr_toolbar
cargo test -p yinhe-egui scale_mode
cargo test -p yinhe-egui
cargo test -p yinhe-types -p yinhe-core -p yinhe-editor-core --lib
cargo test -p yinhe-wgpu --lib
cargo test -p yinhe-mobile-core --lib
cargo clippy -p yinhe-types -p yinhe-core -p yinhe-editor-core -p yinhe-wgpu -p yinhe-egui --all-targets
```

本轮实测：`yinhe-egui` 653 passed / 0 failed / 6 ignored；`yinhe-types` 167 passed；`yinhe-core` 102 passed；`yinhe-editor-core` 512 passed / 1 ignored；`yinhe-wgpu` 100 passed / 8 ignored；`yinhe-mobile-core` 23 passed；上述 clippy 无警告。

## 3. 五项结论

| 检查 | 证据 | 结论 |
|---|---|---|
| 结构 | PR 工具栏保留方向/CLIP·SONG/调式名/方形锁定/AUTO/和弦，新增「全部/高亮/音阶」三段与音阶模式 ♯；调式名点击就地弹出左右两列（12 主音 + `ScaleType::ALL`）与「采用当前位置调号」；原系统调式对话框仅保留插入调号/调式事件用途，移除覆盖显示/工程事件复选框 | 代码结构已映射；无设计稿逐项对照，待复核 |
| 几何 | `right_text_groups_stay_separated` 覆盖宽度 1600/1400/1200/1000/900；弹层固定右对齐宽 `226*factor`、两列各 `54×220` / `140×220`、外框 8 内边距，窄窗按内容区右缘夹紧；`scale_popup_applies_immediately_and_esc_restores` 验证调式选择器展开后列表可见可点 | 工具栏文字分组与弹层列几何通过测试；无设计稿像素基线，待复核 |
| 视觉 | 背景/音阶键盘复用 `island_bg`/`selected_bg`/`line_fg`/`stripe_bg` 与主题键色，无新边框控件、无等宽字体、无 emoji；音阶键盘等高平键、主音着色、音名/音级按缩放降级显示 | 未做同状态设计稿/实装/叠图对照，视觉未测 |
| 交互 | 弹层选择立即应用并保持打开、Esc 还原打开前状态、选调不强制切模式；三段模式与 ♯ 锁存切换有 kittest；隐藏音删除/全选折叠/属性写入/按级移动/按级复制/跨调撤销重做有 core 回归；音阶组拖与高亮半音拖有 egui 回归 | 自动交互测试通过；真实桌面鼠标/键盘/焦点与窄窗未手工验证，待复核 |
| 适配 | 新增 i18n 文案已补入仓库全部 15 个 locale；kittest 仅 zh-CN 100% | 其它语言、深浅色、125/150/200% 缩放与窄窗未测 |

## 4. 失败项与下一步

- 失败项：缺少同状态设计稿与对照截图，按流程标**未验收**；未在真实 macOS 窗口手工操作确认弹层点击外部/回车/焦点丢失/快捷键冲突；未做 1 亿音符规模下的布局切换首帧、稳态帧、内存与组拖实测（本轮仅有轻量功能回归，未测规模如实标未测）。
- 下一步：独立复核者在真实桌面构建上按 `spec-pr-scale-mode.md` 第七节逐项复测，并补充与设计目标的视觉对照；亿级基准需使用大工程单独测量后备案。
