# 内部模态弹窗迁移验收记录（2026-12）

## 基线与范围

- 基线提交：`0b6a545f`（已有统一内部模态外壳与首轮 confirm/error/ppq/midi_import 迁移）
- 相关实装提交：`406ff6a0`（业务弹窗迁移到窗口内模态并绑定窗口与文档）；状态/翻译提交 `1bedaa07`
- 相关未提交文件：`TODOS.md` 为并行会话内容，未纳入本批提交
- 覆盖弹窗：关于、插入 BPM、插入拍号、插入音色（PC）、插入调号参数、新建音轨、添加自动化、内存占用详情、导出设置、压缩包文件选择、压缩包密码、工程设置、插件选择器
- 不在本批验收范围：按计划保留的独立窗口（全局设置、未保存确认、自动保存恢复、音频设备故障、GPU 设备丢失、筛选、批处理、Tap Tempo、浮动工作面板、插件编辑器、系统文件选择器、欢迎窗口、独立调式窗口、内置合成器配置窗口）

## 数据与环境

- 系统：macOS；Rust toolchain（`rustc 1.100.0`）；debug kittest 渲染
- 图册数据：`app::gallery` 生成的临时工程（4 个示例音符、真实音轨/选区/设备列表状态）
- 主题：Dark / Light；语言：`zh-CN`、`en-US`；缩放：100%；布局：单栏默认
- 图册产物：
  - 中文默认组：`target/ui-gallery-modal-check/`（88 张 PNG + `index.html`）
  - 英文默认组：`target/ui-gallery-modal-check-en/`（88 张 PNG + `index.html`）
- 复现命令：

```sh
YINHE_GALLERY_OUT=$PWD/target/ui-gallery-modal-check \
  timeout 119 cargo test -p yinhe-egui --bin yinhe-egui \
  app::gallery::desktop_gallery -- --ignored --exact --nocapture

YINHE_GALLERY_LOCALE=en-US \
  YINHE_GALLERY_OUT=$PWD/target/ui-gallery-modal-check-en \
  timeout 119 cargo test -p yinhe-egui --bin yinhe-egui \
  app::gallery::desktop_gallery -- --ignored --exact --nocapture
```

## 五项结论

| 检查 | 结论 | 证据 / 缺口 |
|---|---|---|
| 结构 | 待复核 | 13 个目标弹窗均使用 `chrome::modal::show`；独立 viewport 创建/唤起路径已删除；截图见上述图册 |
| 几何 | 未测 | 未与设计稿在浏览器同坐标系做逐边对照；内部模态宽度由外壳统一夹紧并对标题做截断 |
| 视觉 | 待复核 | 已产出中英文、深浅色 100% 同状态截图；尚未由人工/独立复核与设计参考叠图 |
| 交互 | 待复核 | 自动化测试覆盖：背景/Esc/取消不改工程、单窗口单模态、应用级错误抢占与草稿恢复、文档/窗口绑定与失效取消、导出设置取消不启动导出；实机原生焦点/多屏未测 |
| 适配 | 未测 | 未跑 125%/150%/200% 缩放、窄窗矩阵及全部 15 语言截图；占位符一致、功能键非英文占位、CJK 字体与通知语言切换有自动化测试 |

## 失败项与下一步

- 物理像素级设计与实装叠图尚未执行，整批按流程标记为 **未验收**。
- 下一步：使用相同图册矩阵补跑 `YINHE_GALLERY_NARROW=1` 与 125%/150% 缩放，并与设计参考做人工/独立复核；实机检查多屏定位、原生焦点与长翻译截断。
