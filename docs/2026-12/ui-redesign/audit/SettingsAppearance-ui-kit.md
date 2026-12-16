# 设置 · 外观页 Taffy + UI Kit 验证（阶段 4）

状态：**执行者完成样板原型与自测，待用户视觉复核；尚未替换生产设置窗口**（生产 `dialogs/settings` 存在并行会话未提交改动，本阶段不覆盖）。

## 实现

- 新模块 `crates/yinhe-egui/src/ui_kit/settings_page.rs`：
  - Taffy 计算完整 840×620 窗口的外层与纵向结构：
    - root 纵向：38 高标题栏 + 剩余内容区；
    - body 横向：176 固定侧栏 + 弹性内容区；
    - 内容区 padding 20/24/18，page header 46 + margin 14；
    - 卡片组 1 高 129（界面缩放/字体大小），分隔线 1 + 8+8 间距；
    - 卡片组 2 高 384（渲染 6 个属性行）。
  - 验证三个宽度 840 / 720 / 600：侧栏保持 176、内容贴右、header/两个 group 随内容区伸缩（Taffy 计算槽位测试）。
  - 行内视觉全部复用 UI Kit：
    - `components::settings_row`（新增窄宽截断与右控件保留区，防止长文案压控件）；
    - `components::nav_item_sized` 27 高侧栏导航；
    - `controls::slider`、`switch`、`combo_box`、`number_field_f32`、`search_field`；
    - 字体使用 UI Kit Regular/Medium/Semibold。
  - 状态绑定真实 `AudioSettings`：界面缩放（拖动松手才应用）、字体大小、音符描边、最小边框宽度、力度填充样式、GPU 裁剪、其他轨道、LOD；搜索框绑定 `ui_session.settings_search`。重置恢复 100% 并应用缩放。
- 把 `taffy 0.15.1` 从 dev-dependencies 移到 `[dependencies]`，供该生产模块编译。

## 验证

```sh
cargo test -p yinhe-egui --bin yinhe-egui ui_kit::settings_page -- --nocapture
cargo test -p yinhe-egui --bin yinhe-egui \
  ui_kit::settings_page::tests::render_settings_appearance_showcase -- --ignored --exact --nocapture
```

- `appearance_slots_adapt_to_width`：**passed**（840/720/600）。
- `render_settings_appearance_showcase --ignored`：**passed**，输出 `target/ui-kit-gallery/egui-settings-appearance-{dark,light}.png`。
- 与 CSS `Settings-1.html` 浏览器实测核对：
  - CSS：titlebar 38、sidebar x0..176、content x176..840、page-header x200 y58 616×46；
  - Taffy：sidebar 176、内容起点 176、内容 padding 24、header/group x=200 且宽=窗口-224；
  - 视觉对照页：`target/ui-kit-gallery/settings-appearance-review.html`。
- clippy 本模块无新增 warning。

## 边界

- 该页是独立可渲染的真实 egui 页面模块（不是仅截图假数据），但**未接到运行期设置窗口**；生产 `dialogs/settings` 仍是并行改动版本；阶段迁移待阶段 6 统一替换。
- 文案暂用现有 `settings.*` 翻译键，与静态设计稿个别文案（如“界面缩放 (DPI)” vs “界面缩放”、“LOD 摘要” vs “细节层次”）存在差异，待本地化收口。
- 原设计稿 620 高窗口底部最后一行会被窗口裁切（静态设计同样溢出）；本页按规范由父窗口裁剪。
- 未测：真实 OS 拖动缩放、动态语言切换、键盘导航、DPI 200% 下交互。
