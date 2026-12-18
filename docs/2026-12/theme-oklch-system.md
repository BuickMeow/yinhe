# 主题系统重设计：OKLCH 连续明度与对比度求解

记录 GPT 6.3 Astra 的提案要点、评审结论与落地约束。2026-12-18。

## 动机

现状（主题预设由 `BaseColors` 的 5 个手调色号 + `inverted()` 对调底色/文字而来）：

- `BaseColors::inverted()` 交换 `bg`/`text`，暗色的冷暖倾向在翻到亮色时丢失，颜色像换了一套色系。
- 明暗判定至少两套：`egui_colors::derive_theme` 用 Rec.601 加权亮度 `<= 0.5`，
  `GpuTheme::from_base` 用 RGB 三通道均值 `/3 <= 0.5`。`#709070` 均值 0.481（判暗）、
  Rec.601 0.513（判亮），导致钢琴卷帘力度淡化/选中方向与界面相反。
- 三处并行派生：`egui_colors::derive_theme`、`ui_kit::tokens::Palette::from_theme`、
  `GpuTheme::from_base`，外加 `workspace_bg()` 的亮减 28/暗减 6。
- 100 个预设不符合真实需求：用户要的是“可调的亮度”，护眼、纸张、粉色等只是色相/染色/明度组合。
- 层级与可读性靠手调系数，中灰底上文字对比度不稳定；强调色/语义色前景色没有统一对比度门禁。

## 设计原则

1. **感知明度主轴**：以 OKLCH 的 `L`（0..1）连续调节页面底色；不设深/浅两套硬编码 token。
2. **两个量分工**：OKLCH `L` 用于层级间距与明度调节；文字可读性门禁用线性化 sRGB 的
   WCAG 相对亮度（`Y`）计算对比度。极性只判一次并写入 `ResolvedTheme`，各子系统不再从颜色反推。
3. **岛永远比外围亮**：`workspace_bg < app_bg < bg_elevated < surface < surface_2 < surface_3`，
   亮暗主题同一方向。亮端预留顶部空间（页面底色上限 OKLCH L 0.93），否则卡片无处“更白”。
4. **中灰吸附**：在中灰区间里，即使纯黑/纯白文字也无法让所有承载面达到 AA 4.5:1，
   解析时把 `lightness` 吸附到最近的可通过边界（不设任意 0.5 阈值，边界由对比度可行性搜索得出）。
5. **文字按实际承载面求解**：取所有文字承载面中离墨色最近的一个（暗基底取最亮面、亮基底取最暗面）
   作为最坏情况，按目标对比度（12 / 10.5 / 8.5 / 6.5 / 4.5 / 2.5 / 1.6）反解 OKLCH L。
6. **强调色/语义色同样过门禁**：强调色、danger 文字、warning 文字按色相/彩度反解 L 达到对比度下限；
   `on_accent` 用 WCAG 对比度选黑/白。
7. **黑乐谱三分**：界面主题 / 编辑画布（独立 `canvas_lightness`）/ 音乐数据（工程内音符颜色、
   `TRACK_PALETTE` 16 色身份色不动）。不按音符密度动态改背景。
8. **解析一次**：`ThemeConfig -> ResolvedTheme` 只在设置切换时计算并存入主题状态，非逐帧、非缓存表。
9. **合并派生**：`egui Theme`、`ui_kit Palette`、`GpuTheme` 都只是 `ResolvedTheme` 的字段投影，
   不再包含任何颜色算术；旧的 `derive_theme` 签名保留并委托到新引擎，供旧配置迁移。

## ThemeConfig

```rust
pub struct ThemeConfig {
    pub lightness: f32,         // 页面底色 OKLCH L，0.10..=0.93
    pub tint_hue: f32,          // 环境色相 0..360
    pub tint_chroma: f32,       // 染色强度 0..=0.08（中性灰为 0）
    pub contrast: f32,          // 界面对比度倍率 0.75..=1.35，默认 1.0
    pub accent_hue: f32,        // 强调色色相 0..360
    pub accent_chroma: f32,     // 强调色彩度 0..=0.24
    pub canvas_lightness: f32,  // 编辑画布底色 OKLCH L，独立可调
}
```

内置预设收缩为 7 个环境族（石墨 / 月光 / 纸张 / 森林 / 樱花 / 薰衣草 / 咖啡）；
旧 `BaseColors` 通过 `ThemeConfig::from_base` 迁移：取 bg 的 OKLCH L/色相/彩度作环境色，
accent 的色相/彩度作强调色，其余字段使用默认值，旧 `text`/`selection`/`border` 不再参与派生。

## 表面阶梯（OKLCH L 偏移）

| token | 偏移 | 说明 |
|---|---|---|
| workspace_bg | -0.025 | 岛间间隙露出 |
| track_bg | -0.030 | 标尺/滚动条轨道 |
| stripe_bg | -0.020 | 斑马纹 |
| app_bg | 0 | 页面底色（配置值，中灰吸附后） |
| bg_elevated | +0.015 | 浮起层 |
| btn_bg | +0.018 | 按钮底 |
| control_bg | +0.025 | 控件/设置卡底 |
| surface | +0.030 | 卡片表面 |
| surface_2 | +0.042 | 嵌套控件 |
| surface_hover | +0.050 | 表面悬停 |
| surface_3 | +0.060 | 更高一层 |

强调色系：`selected_bg = mix(bg, accent, 30%)`，`control_selected_bg = mix(bg, accent, 22%)`，
`accent_soft(实心) = mix(bg, accent, 50%)`，均在 OKLab 空间插值。
`border`/`border_strong`/`accent_soft(Palette 半透明)`/`accent_border` 使用主文字/强调色 RGB +
固定 alpha（暗 17/33/36/140，亮 20/41/26/133）。

## 文字与语义色

- 文字载体最坏面：`app_bg, workspace_bg, bg_elevated, surface, surface_2, surface_3,
  surface_hover, control_bg, btn_bg, selected_bg, control_selected_bg`。
- 墨色带少量环境染色（`tint_chroma * 0.35`），在极端 L 处由色域裁剪自动去色。
- 对比度目标按 `contrast` 倍率缩放：`1 + (target - 1) * contrast`；不可达时钳到极端墨色。
- 目标：primary 12、bright 10.5、secondary 8.5、muted 6.5、label 4.5、disabled 2.5、faint 1.6、
  measure_label 7.0、tick_label 3.0、status_bar_text 6.5、line_fg 1.6（线/边框）。
- danger/warning：保留固定色相，文字档按对比度反解；`on_accent` 选 WCAG 更优的黑/白。
- `GpuTheme`：`key_white/key_black/center_line` 改由画布子主题（`canvas_lightness`）派生；
  `dark_mode` 为画布基底极性，与界面极性同源同公式（WCAG 相对亮度比较黑/白对比度）。

## 验收

- 参数扫描（L × 色相 × 染色强度 × 对比度）：所有文字承载面上 primary ≥ 4.5:1；
  岛阶梯亮度单调；`on_accent` ≥ 4.5；`dark_mode` 与黑/白对比度方向一致；无 NaN/越界。
- 回归：`#709070` 自定义底色下 egui 与 GPU 极性一致。
- 单项测试控制在 120 秒内；只跑涉及 crate 及下游。


## 实现状态

- `yinhe-theme`：`color.rs`（sRGB 线性化、WCAG 对比度、`light_ink_wins`、OKLCH/OKLab 互转与色域映射）、`config.rs`（`ThemeConfig` 与 7 预设）、`resolve.rs`（`ResolvedTheme` 表面阶梯、中灰吸附、墨色反解）。
- `yinhe-theme` egui 层：`Theme`、`Palette::from_theme`、`GpuTheme::from_resolved` 均为纯字段投影；旧 `derive_theme` / `GpuTheme::from_base` 委托新引擎。
- 持久化：`AudioSettings.theme_config` 与 `CustomTheme.config` 落盘；加载时 `migrate_legacy_theme` 补齐旧字段并把旧默认名 `ink-wash` 映射为 `graphite`。
- 设置页：`dialogs/settings/theme.rs` 提供明暗快捷、7 条连续滑杆、画布明度卡与 7 预设/自定义卡片；15 种语言已补键。

## 验收结果

- 参数扫描：`yinhe-theme` `parameter_sweep_invariants` 覆盖 360 组组合全部通过；`mid_gray_lightness_snaps_out_of_dead_band` 验证中灰死区吸附。
- 回归测试：`gray_green_borderline_matches_resolved_polarity`、`all_legacy_presets_still_derive_consistently` 通过。
- 自动化：`cargo test -p yinhe-theme` 25 passed；`cargo test -p yinhe-editor-core --lib` 515 passed / 1 ignored；`cargo test -p yinhe-egui` 654 passed / 7 ignored；`cargo clippy -p yinhe-egui -p yinhe-editor-core -p yinhe-theme --tests -- -D warnings` 零警告。
- 未覆盖：Android/iOS 仍使用旧 `BaseColors` 投影，未接入新设置面板；桌面设置页尚未完成实机双态截图视觉对照（标为未验收，待人工确认）。
