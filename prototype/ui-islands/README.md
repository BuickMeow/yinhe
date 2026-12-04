# 工作区岛屿化原型

这是一个纯 HTML/CSS/JS 的设计原型，用来快速调整：

- Mode Bar 高度、ARRANGE/EDIT 折叠头；
- 岛屿之间的间距、圆角、背景层级；
- 右侧属性栏、力度区、状态栏的相对位置；
- 暗色/亮色主题下的分区效果。

它不是产品代码，不会进 Rust 构建；确认视觉后再把 token 和布局规则搬进 `crates/yinhe-egui`。

## 打开

直接双击 `index.html`，或者起一个本地静态服务：

```bash
python3 -m http.server 8080 -d prototype/ui-islands
# http://localhost:8080
```

## 可以改什么

- 底部左侧“设计参数”面板：主题、岛间距、圆角、力度区/属性栏显隐。
- 顶部 Mode Bar：点 ARRANGE / EDIT 切换；点分段左侧箭头折叠/展开。
- “分屏 / 仅 ARRANGE / 仅 EDIT”三个预设。
- 点力度圈：对应 PR 音符会高亮，力度圈会置顶显示；右侧“选区”会更新。
- 点 PR 音符：对应力度圈会高亮。
- 点顶部力度区“收起”：在 PR 内收起/展开 AM 子岛。

## 文件

- `index.html`：结构。新增区域时先在这里加一个 `.island`。
- `style.css`：所有颜色、间距、圆角都在顶部变量里；岛的基础样式是 `.island`。
- `app.js`：折叠状态、主题、滑块、假数据（音符/力度圈）。
- `MaterialIcons-Regular.woff2`：本地 Material Icons 字体，离线也能显示图标；对应 `egui_material_icons` 的图标体系。

## 原版基线

默认页面按当前 Yinhe 的实际尺寸复刻，不是概念稿：

- 标题栏 32、走带栏 44、PR 工具栏 30、标尺 20、Mode Bar 32；
- 走带按钮 32、间距 8、圆角 4；
- PR 工具按钮 28、间距 4；
- 右侧属性栏 320、键盘列 60、力度区默认 80；
- 工具是横向一排，不是左侧竖栏；原版没有独立的底部状态岛。

勾选“岛屿化预览”后才会加 4px 间距和 6px 圆角，用同一套结构做对照。

## 下一步

1. 先确认 Mode Bar 放顶部还是底部、ARRANGE/EDIT 是否常驻分屏。
2. 确认岛间距 4px、圆角 6px、暗色层级是否合适。
3. 确认后再把 token 映射到 `crates/yinhe-theme` 与 `crates/yinhe-egui/src/theme/layout.rs`。
