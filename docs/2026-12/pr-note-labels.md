# PR 音符音名标签

> 日期：2026-12-19
> 范围：桌面端 PR 钢琴卷帘横向视图；纵向瀑布流与移动端暂未跟进。

## 0. 结论

- 只在**没有 LOD 摘要的原始层**显示音名标签：`pixels_per_tick > 0.25`，或手动关闭 LOD 摘要设置。默认 `ppu = 0.15` 走 16 tick 摘要，不显示。
- 不新增逐音符字段、实例、buffer 或 draw call：标签在音符顶点/片元 shader 内完成；顶点做适配判断，片元在标签区域内采样一张小 R8 图集。
- 显示条件 = 文字实际墨迹宽高 + 2px 留白能放进音符内区：小缩放时长音符先达到宽度门槛，短小密集音符不显示；放大后更多音符显示。
- 左对齐并留 2px 内边距；音符起点滚出视口左缘时，因为音符矩形本身被裁剪到可见左缘，标签自动贴可见左缘。
- 暗底白字、亮底黑字，阈值 `Y ≈ 0.1791`（WCAG 相对亮度，与 AR 轨道色带同一对比判据）；按音符实际填充色判定，整条标签统一颜色。
- 字号 `(key_height * 0.5).clamp(8, 14)` 逻辑 px，与键盘 C 标签一致。

## 1. 数据与渲染路径

- `yinhe_types::key_name(key)`：统一升号音名口径，C4 = MIDI 60；桌面键盘音阶标签已改用。
- `yinhe_wgpu::NoteLabelAtlas`：R8 覆盖率纹理 + 每 key 2 个 `vec4<f32>` 度量：
  - `[width_em, height_em, u0, v0]`
  - `[u1, v1, 0, 0]`
- 共享 render bind group 新增 binding 6（图集纹理）、7（过滤采样器）、8（度量 storage buffer）；默认 1×1 占位，移动端不启用。
- `Uniforms::layout_pad0` 复用为 `note_label_enabled`（结构仍 1168 字节，`cull.wgsl` 已同步）。
- `note_geometry` 计算标签矩形/UV 并写入 `VertexOutput` 的 flat varying；ghost/擦除预览、纵向、非 PR 模式直接禁用。`fs_main` 在返回音符颜色前调用 `apply_note_label`。
- 桌面 egui 在进入原始层需要标签时用自身字体栈按当前 DPR 栅格化 256 个音名（参考字号 14 逻辑 px），缓存到 egui `data`；目标字号 8~14 仅会缩小采样。
- 异步渲染线程拥有独立 `InstanceRenderer`：图集随 `RenderJob` 携带 `Arc<NoteLabelAtlas>`，渲染线程按 `Arc` 指针去重上传；UI 线程渲染器（GPU cull 路径）直接上传。

## 2. 显示边界

- **LOD 激活时不显示**：任何摘要档（包括 16 tick）都关闭标签；`lod_enabled=false` 时可按原始层规则显示。
- 文字放不下不显示：`inner_w < label_w + 4px` 或 `inner_h < label_h + 4px`。
- 纵向瀑布流不显示；Flutter/移动端 `note_label_enabled = 0`，不采样占位纹理。
- 选区/多轨重叠按音符 shader 的绘制顺序遮挡：后画音符会盖住先画音符的标签。
- 摘要层不显示标签；原始层按逐音符实例判定，不受摘要聚合影响。

## 3. 验证

- `render_pixel_tests::note_label_draws_when_fits_and_hides_when_too_wide`：无头 GPU 像素测试，验证暗底白字、文字过宽隐藏、`note_label_enabled=0` 不画。
- `piano_view::note_labels::tests::atlas_builds_valid_metrics_with_trimmed_ink`：验证图集合法、C4/C#4 度量与可见像素。
- `yinhe_types::tests::key_name_uses_c4_midi_60`：C4=60、C#4、边界 key。
- `cargo test -p yinhe-wgpu`：102 passed，8 ignored；`cargo clippy -p yinhe-wgpu --all-targets -- -D warnings` 通过。
- `cargo clippy -p yinhe-egui --bin yinhe-egui` 通过（仅有既有 `tracy-client` 未使用依赖告警）。
- 未覆盖：真实大工程桌面观感（需用户实机确认）与 Android/iOS 实机。
