# 主题系统重设计：OKLCH 连续明度、语义色分层与明暗模式拆分

记录 GPT 6.3 Astra 的提案要点、评审结论与落地约束。2026-12-18 初版，2026-12-21 按三阶段升级。

## 动机

旧主题系统的问题：

- 所有表面共用固定正负偏移，亮色下控件/卡片/悬停都挤向白色，暗色下只差 1~2 个 RGB 数值；取消控件描边后控件与背景融在一起。
- 对比度滑杆只影响文字/网格/强调色求解，不拉开背景层级间距。
- 选中底与强调填充染色比例被连续收敛到 20% / 12% / 32%，关键交互色存在感不足。
- 危险/警告色与文字档混用；电平表、Toast、设备链指示器使用为文字反解后的颜色，亮色下警告金被压成暗黄褐色。
- 明暗快捷按钮通过改主题明度实现，切换时会创建自定义主题并丢失原主题的另一模式参数；画布是否跟随界面依赖 `abs(diff) < 0.002` 猜测。

## 设计原则

1. **感知明度主轴**：OKLCH `L` 用于表面层级与明度调节；WCAG 线性化相对亮度 `Y` 用于文字可读性与极性判断。
2. **岛永远比外围亮**：工作区 < 页面 < 浮起层 < 卡片；控件不强制朝同一方向：
   - 亮色模式：卡片向白靠近，控件压暗，悬停继续压暗。
   - 暗色模式：页面保持深色，卡片逐级提亮，控件比卡片更亮，悬停继续提亮。
3. **对比度滑杆是真实的层级倍率**：`contrast`（0.75..=1.35）连续缩放全部表面偏移、悬停/按下混合比例、边框 alpha、文字对比度目标与网格强度；不引入分档阈值。
4. **语义色按用途拆分**：强调/警告/危险统一为原色、文字、浅底、悬停、实色文字五类；原色保留鲜艳度，文字档在包含选中底的全部承载面上满足 AA。
5. **明暗模式与主题身份分离**：`ThemeMode` 独立保存；每个主题配置分别记忆亮/暗两套界面明度与画布明度；切换模式永远只改显示模式，不创建或覆盖自定义主题。
6. **画布跟随显式化**：`canvas_lightness: Option<f32>`，`None` 表示跟随当前界面明度，`Some` 为独立明度。
7. **解析一次**：`ThemeConfig + ThemeMode -> ResolvedTheme` 只在设置切换时计算；`egui Theme`、`ui_kit Palette`、`GpuTheme` 只做字段投影。

## 数据结构

```rust
pub enum ThemeMode { Light, Dark }

pub struct ThemeLightness {
    pub lightness: f32,
    pub canvas_lightness: Option<f32>, // None = 跟随界面
}

pub struct ThemeConfig {
    pub tint_hue: f32,
    pub tint_chroma: f32,
    pub contrast: f32,
    pub accent_hue: f32,
    pub accent_chroma: f32,
    pub light: ThemeLightness,
    pub dark: ThemeLightness,
}
```

- 页面明度范围：暗色 `0.10..=0.36`，亮色 `0.68..=0.95`；中灰死区不再允许配置，模式内仍按最坏承载面可行性吸附。
- 画布明度范围 `0.10..=0.96`；7 个内置预设分别提供亮/暗两套明度（画布默认跟随）。
- 模式由独立 `AudioSettings.theme_mode: ThemeMode` 持久化。

## 表面阶梯（相对页面底色的 OKLCH L 偏移，按 `contrast` 缩放）

亮色偏移：

| token | 偏移 | 参考色（石墨，L=0.937） |
|---|---:|---|
| workspace_bg | -0.064 | `#D5D5D5` |
| track_bg | -0.078 | `#D0D0D0` |
| stripe_bg | -0.015 | `#E5E5E5` |
| app_bg | 0 | `#EAEAEA` |
| bg_elevated | +0.015 | `#EFEFEF` |
| surface（卡片） | +0.042 | `#F8F8F8` |
| control_bg / surface_2 / btn_bg（控件） | -0.024 | `#E2E2E2` |
| surface_3（控件强调/轨道） | -0.050 | `#DADADA` |
| surface_hover（悬停） | -0.067 | `#D4D4D4` |

暗色偏移：

| token | 偏移 | 参考色（石墨，L=0.2134） |
|---|---:|---|
| workspace_bg | -0.040 | `#101010` |
| track_bg | -0.048 | `#0E0E0E` |
| stripe_bg | -0.015 | `#161616` |
| app_bg | 0 | `#191919` |
| bg_elevated | +0.020 | `#1E1E1E` |
| surface（卡片） | +0.047 | `#242424` |
| surface_2 / control_bg / btn_bg（控件） | +0.120 | `#363636` |
| surface_3 | +0.145 | `#3D3D3D` |
| surface_hover | +0.177 | `#454545` |

`Theme::hovered` / `pressed` 使用由 `contrast` 推导的混合比例（暗 12%/24%，亮 6%/10%，按倍率缩放）。边框/强调边框/半透明强调底 alpha 同样按对比度缩放。

## 强调色与语义色

| 用途 | 强调色 | 警告色 | 危险色 |
|---|---|---|---|
| 原色／指示器 | `accent` | `warning`（固定 `#F0C83C`） | `danger`（固定 `#E81123`） |
| 文字 | `accent_text` | `warning_text` | `danger_text` / `danger_text_bright` |
| 浅色背景 | `accent_soft` | `warning_soft` | `danger_soft` |
| 悬停 | `accent_hover` | `warning_hover` | `danger_hover` |
| 实色上的文字 | `on_accent` | `on_warning` | `on_danger` |

- 原色/指示器至少满足非文字 3:1；文字档在全部承载面（含普通/控件选中底）满足 AA。危险/警告文字档使用原色色相与完整彩度反解，不再限制到 0.20。
- 选中底染色：普通选中底 32%、控件选中底 28%、实心强调填充 50%。
- 悬停色由原色按极性向黑/白混合（随对比度缩放）；浅底为界面底色与原色 50% OKLab 混合。
- UI Kit 主按钮与破坏性确认按钮使用原色实底 + `on_accent` / `on_danger`；错误提示文字走 `danger_text`；电平表过载、Toast 进度条、收藏星标、警告标记使用原色。

## 旧配置迁移

- `ThemeConfig` 自定义反序列化兼容旧 `lightness` / `canvas_lightness`：按旧明度的 WCAG 极性填入亮或暗槽位，另一槽位保留石墨默认；旧 `canvas_lightness` 与界面明度近似相等时迁移为 `None`（跟随界面），否则保留显式值。
- 旧配置缺少 `theme_mode` 时，`persistence::load` 从原始 JSON 的 `theme_config.lightness` 或 `theme_base.bg` 恢复明暗模式；已有 `theme_mode` 的新配置不会被覆盖。
- 自定义主题保留原 ID、名称与配置；缺失 `config` 的旧自定义主题仍由 `ThemeConfig::from_base` 迁移。
- 设置页“明暗模式”分段只切换 `theme_mode`；滑杆修改当前模式的参数，修改内置主题仍按原规则新建自定义主题，修改自定义主题就地更新并保留另一模式参数。

## 设置页

- 明暗模式切换独立成行，切换不写自定义主题。
- 界面明度滑杆只编辑当前模式的槽位，范围由模式决定；可读性吸附后回写当前槽位。
- 画布明度卡增加“画布跟随界面”开关：开启写 `None`，关闭/拖动滑杆写 `Some`。
- 7 个预设卡片预览按当前明暗模式解析；保留收藏、复制、重命名、删除流程。

## 验收

- 参数扫描（明度 × 色相 × 染色 × 对比度 × 明暗模式）：文字、强调文字、警告/危险文字在全部承载面 ≥ 4.4:1；原色 ≥ 2.85:1；岛阶梯与控件方向随模式成立；无 NaN / 越界。
- 参考色测试锁定石墨亮/暗工作区、页面、卡片、控件、悬停目标色（±2 RGB）。
- 迁移测试覆盖旧亮色/暗色配置、画布跟随/独立、自定义主题 ID 与配置往返、已有 `theme_mode` 不被覆盖。
- 设置页回归测试覆盖模式切换不创建自定义主题且保留双态参数。
- 仍待完成：桌面实机双态视觉对照截图（当前色值为源码公式推导与测试约束，尚未经人工视觉验收）；Android/iOS 未接入新设置面板。
