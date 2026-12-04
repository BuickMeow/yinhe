# AM 力度显示改成 Live 风格：调研、现状与实施方案

> 日期：2026-12-04
> 范围：PR 下方 AM 面板的 Velocity 模式，桌面与移动端一起改。不改 PR 音符本身的力度填充（`velocity_fill_mode`），不改 AR 自动化 lane。
> 结论先行：把“每个音符一个空心矩形”改成“每个音符一个圆点手柄 + 一条 gate 横线”，交互从“按 tick 窗口扫过”改成“命中 marker 后直接拖动”，并让力度 marker 与 PR 音符共享同一套选择与 hover 状态。移动端使用同一套语义，圆圈更大。
>
> 实现状态（2026-12-05）：
> - 已落地：LOD 每块保留最长 + 最响两个代表、AM 块宽 2px；桌面圆点（4px）+ gate 横线、选中 marker wgpu 置顶层、Select 点选/拖动 marker、AM 与 PR 共享 Selection、AM hover 高亮 PR 音符。
> - 已落地：移动端 GPU shader 共用圆点 + 横线（12px 圆点）、Flutter CPU fallback 同步绘制、选框工具下单点拖动 marker。
> - 未完成：PR 音符 hover 反向高亮 AM marker、多选/框选拖动、键盘输入、移动端跨轨精确编辑（需要新 FFI）、移动端 Dart analyze/真机验证。
>
> 2026-12-04 已拍板：
> - “一个圆圈一个横”= 圆点 + 该音符的 gate 横线。
> - AM 选择等同 PR 音符选择。
> - Select 工具只做选择，笔划只留给 Pencil / Draw Mode。
> - 移动端同步跟进，移动端圆圈比桌面更大。
> - LOD 需要重做：现有“每块只留一个 gate 最长音符”会让主要音符全员消失。

## 0. 一句话方案

- 视觉：圆点表示力度值，横线表示音符 gate；不再用矩形框包住整条力度。
- 交互：点/拖圆点或横线改力度；选中音符时对应 marker 变色；悬停任一侧，另一侧同步高亮。
- 技术：`VelocityBarInstance` 补上 key；复用 PR 已有的 `SelectionUniform` / 排除表 / 筛选器做选中着色；hover 用 egui overlay 即时画；LOD 继续用现有 `VelocitySummary`。

## 1. 先对齐：Ableton 到底是什么样

Ableton Live 12 的 Velocity Editor 在 MIDI Note Editor 下方，几个关键事实（来自官方手册 10.5.12）：

- 每个音符在力度区有一个 marker，拖动 marker 改力度。
- 悬停上方音符时，Live 会高亮它对应的力度 marker；这是“定位被堆叠音符”的主要手段。
- 支持 Shift 点选多个 marker，然后一起拖动；先把一组 marker 拖到最大或最小，再拖回目标值，可以让一组音符变成同一力度。
- 选中 marker 后可以直接键盘输入数值；Ctrl/Cmd + 上下箭头 ±10，Shift 做微调。
- Draw Mode 下可以在力度区画线，悬停时受影响的音符会以蓝色高亮。
- 音符本身的颜色饱和度也会表示力度，但这是音符编辑器的显示，不是力度区的形状。

截图里 Ableton 的 marker 是一个实心圆点，选中时圆点变成高亮色并出现一个灰色选框。力度区本身没有“每个音符一条 gate 横线”，gate 是在上方音符编辑器里用横条表示的。

已确认采用“圆圈 + gate 横线”：每个音符画“圆点 + 该音符 gate 长度的横线”。

- AM 面板没有 key 轴，圆点只能表达“力度”和“起点”，无法表达音符长度；gate 横线补上“这个音符多长”。
- 圆点固定屏幕尺寸，不会被长音符的矩形框拉得很宽；重叠时也比空心矩形轻。
- 横线本身就是很好的点击区域，长音符不需要精确点中那个小圆点。
- 同一 tick 上不同力度的音符会落在不同 y，圆点和横线不会像矩形框那样互相遮挡。

移动端的圆点要比桌面更大，保证手指能点中；桌面最终定为直径 4px，移动端直径 12px（按 `pixels_per_point`/DPR 缩放）。

## 2. 成熟 DAW 的共同做法

| DAW | 力度区形态 | 选择联动 | 拖动方式 | 批量/绘制 |
|---|---|---|---|---|
| Ableton Live | 圆点 marker | 音符与 marker 共享选择；悬停音符高亮 marker | 拖 marker | Shift 多选、相对偏移、Draw Mode 画线、键盘输入 |
| Logic Pro | 竖条柱状 | 选中音符与力度条联动 | 拖条顶 | 画笔工具画力度、多选 |
| FL Studio | 竖条柱状 | 选中音符与力度条联动 | 拖条顶 | 框选多个、随机化 |
| Cubase | 竖条柱状（常按力度着色） | 选中音符与力度条联动 | 拖条顶 | 框选、线工具画曲线 |

共同点比差异更重要：

- 没有 DAW 用“空心矩形框”表示力度。矩形框会同时表达 gate 和力度，但两个维度互相干扰，重叠时非常难看清。
- 力度区与音符选择是同一套选择，不是两套。
- 悬停有双向反馈：悬停音符，力度 marker 高亮；悬停 marker，音符高亮。
- 拖拽是“直接改值”，不是“先扫一个 tick 窗口，把窗口里所有音符一起改”。
- 多选拖动默认是相对偏移，而不是把所有音符设成同一个值。
- 批量绘制是独立模式（Draw Mode / 画笔），不和普通选择拖动混在一起。

## 3. 现状盘点

### 3.1 数据流

交互链路：

```text
show_panels
  -> dispatch_edit_interaction
  -> velocity::handle_velocity_interaction
  -> Vec<VelocityEdit>
  -> App::handle_velocity_edits
  -> Document::set_notes_velocity
  -> push_undo
```

渲染链路：

```text
AutomationPanelView { show_velocity: true }
  -> prepare_automation
  -> build_velocity_bars（缩小时走 VelocitySummary）
  -> VelocityBarInstance
  -> vs_main_velocity / fs_main_velocity
  -> 面板纹理
```

关键文件：

- `crates/yinhe-egui/src/piano_view/automation_panel/velocity.rs`
- `crates/yinhe-egui/src/piano_view/automation_panel/dispatch.rs`
- `crates/yinhe-egui/src/piano_view/automation_panel.rs`
- `crates/yinhe-egui/src/app/layout/content/interaction.rs`
- `crates/yinhe-wgpu/src/automation/velocity_bars.rs`
- `crates/yinhe-wgpu/src/automation/velocity_summary.rs`
- `crates/yinhe-wgpu/src/automation/prepare.rs`
- `crates/yinhe-wgpu/src/shader.wgsl`

### 3.2 为什么现在会觉得乱

问题不在“文件太长”，而在几件事叠在一起：

1. **渲染和命中不是同一套规则。**
   渲染按“音符 gate 宽度 + velocity 高度”画矩形；命中却只按 tick 窗口（±2px）扫描，完全不看 y，也不看 bar 的实际范围。单击一个 y 值，会把该 tick 上同轨的所有音符都改成这个值。用户看到的是“点了一个框”，实际改的是一列音符。

2. **Select 工具也在改力度。**
   `dispatch.rs` 对 `Pencil | Select | SelectVertical` 都调用 `handle_velocity_interaction`。也就是说，在“选择”工具下按住拖动，会画力度笔划，而不是选择。选择工具在力度区的语义被笔划吞掉了。

3. **两套选择模型并存。**
   PR 已经迁到 `yinhe_core::Selection`（矩形 + 成员位图 + 属性筛选 + 排除表），但 AM 面板仍然接收 `SelRectState` 和 `track_selected`。`SelRectState` 是旧的几何选框状态，没有成员位图，也没有和 `Selection` 同步。结果是：PR 选中一个音符，AM 看不到；AM 用选框过滤，和 PR 的精确成员选择可能不一致。

4. **力度实例没有身份信息。**
   `VelocityBarInstance` 只有 `(tick, length, track, velocity)`，没有 key，也没有 note id。即使拿到了 `Selection`，也无法在 shader 里判断“这条 bar 对应的音符是否被选中”。所以现在只能按轨道着色。

5. **hover 没有统一状态。**
   PR 里只有命中后的光标变化，没有“当前悬停音符”的共享状态；AM 也没有 marker hover。要实现双向高亮，必须先定义一份共享的 hover 数据。

6. **过滤逻辑重复。**
   `velocity.rs` 的 `collect_segment` 里已经按 `pr_sel_rect` 和 `pr_track_selected` 过滤一遍；提交后 `App::handle_velocity_edits` 又按 `sel_rect` 和 `track_selected` 过滤一遍。两处规则一旦不同步就会出 bug。

7. **预览还是矩形框。**
   `VelocityPreview` 画的是 `rect_stroke`，即使主渲染改了圆点，拖动预览仍会闪出一堆矩形。

8. **多轨、重叠、LOD 的边界没有定义。**
   当前笔划只作用于 `active_track`；AM 面板却可以显示所有可见轨道的力度。缩小时走 `VelocitySummary`，每个块只保留一个代表音符，但交互仍然按 tick 扫描，命中的不一定是画出来的那个音符。

### 3.3 哪些地方其实不烂

- `velocity_summary.rs` 的 LOD 设计是合理的：缩小时把数据量压到块数，每块一个代表音符，保留真实 gate。这个思路继续用。
- `velocity_bars.rs` 的排序、过滤、并行构建、栈增长保护都考虑过 1 亿音符场景，不需要推倒。
- `dispatch.rs` 的“velocity / tempo / 普通 lane”三分支是清晰的；问题在 velocity 分支内部。
- `automation_panel.rs` 的 `PanelsState / PanelsData / PanelsLayout / PanelsCfg / PanelsEdit` 已经做过参数分组，方向是对的；只是 velocity 相关又散回了 `dispatch` 的长参数列表。

真正需要还债的是“选择模型”和“实例身份”，不是把文件拆得更碎。

### 3.4 代码体检

| 文件 | 规模 | 评价 | 建议 |
|---|---:|---|---|
| `automation_panel.rs` | 524 行 | `show_panels` 参数多，velocity 与锚点/面板布局混在一起 | 引入 `VelocityModeCtx`，把 velocity 相关参数收拢；不要继续加形参 |
| `automation_panel/render.rs` | 305 行 | `draw_panel_overlay` 同时画 velocity 预览、锚点选框、marquee | 拆 `draw_velocity_overlay` |
| `automation_panel/velocity.rs` | 391 行 | 命中、笔划状态、预览、测试混在一个文件 | 按 marker/hit/drag/stroke/preview 拆 |
| `automation_panel/interaction.rs` | 378 行 | `InteractionCtx` 字段多，但只服务自动化 lane，职责还算单一 | velocity 不要并入；保持独立状态机 |
| `automation_panel/dispatch.rs` | 172 行 | 三分支清晰 | velocity 分支内部改，不分派结构 |
| `automation_panel.rs` 的 `Panels*` 分组 | — | 方向正确 | 继续用结构体收参数，不要退回长参数列表 |
| `yinhe-wgpu/automation/velocity_bars.rs` | 347 行（含测试） | LOD、排序、并行、栈保护都合理 | 保留，只补 key |
| `yinhe-wgpu/automation/velocity_summary.rs` | 252 行（含测试） | 摘要设计合理 | 保留，补 key/block |
| `yinhe-core/src/selection.rs` + `edit_state/sel_rect.rs` | — | 两套选择并存，是当前最大的耦合/重复源 | 本次先让 AM 改用 `Selection`，`SelRectState` 另案清理 |

重复点：

- `collect_segment` 的选框/轨道过滤与 `App::handle_velocity_edits` 的二次过滤重复。
- `build_render_job` 里构建 `SelectionUniform` 的逻辑，AM 也要用；应抽成公共函数，不要复制。
- `VelocityPreview` 自己算一遍像素位置，和 GPU 的 `vs_main_velocity` 是两套几何；新方案应抽共享的 marker 几何函数。
- velocity 数值格式化（`format!("{}", value.round())`）在面板 hover、tooltip、左侧刻度里出现了不止一次，可以收一个 `format_velocity`。

## 4. 目标交互规格

### 4.1 视觉

```text
力度
127 ┤        ●━━━━━━━━━━●
 96 ┤  ●━━━●
 64 ┤●━━━━━━━━●
  1 ┼──────────────────── 时间
```

每个可见音符在力度区画两个元素：

- **圆点**：圆心 `(x(start_tick), y(velocity))`，屏幕空间直径桌面 4px、移动端 12px（HiDPI 按 `pixels_per_point` 缩放）。填充轨道色，外圈 1px 深色描边，保证在浅色/深色主题下都能看清。
- **gate 横线**：从圆点中心到 `x(end_tick)`，1px 粗，轨道色约 55% 不透明度。短音符横线长度为 0，只剩圆点；长音符横线可以延伸出视口，由 GPU 裁剪。

y 映射沿用现有规则：`velocity <= 1` 不显示，vel 2..127 映射到 126 级（`y = (vel - 1) / 126`）。这样保留“vel=1 是静音/画图音符”的现有语义。

选中态：

- 圆点外圈改成高亮色，2px；填充保持轨道色或略微提亮。
- 横线改成高亮色，2px。
- 高亮色与 PR 音符选中使用同一个目标色（暗色主题偏白，亮色主题偏黑），不另造一套主题色。
- 选中的 marker 会额外画进一个 wgpu 置顶层（同一批实例、`reserved` 置位，shader 只让 selected 通过），保证它压在所有未选中 marker 之上；选区变化只更新 uniform，不重建基础层。

所有圆点与 gate 横线都由 wgpu 的 `vs_main_velocity` / `fs_main_velocity` 绘制；egui 只画拖动预览的少量 marker 和 hover 描边，不承担全量圆圈。

hover 态：

- 圆点外圈加 1px 白色光晕，半径 +1px。
- 横线加亮到高亮色，1.5px。
- 如果同时选中和 hover，hover 优先显示外圈，选中色保留在填充/横线上。

不画：

- 不画从圆点到面板底部的竖线（Ableton 也不画；竖线会让密集区域变成一片）。
- 不画填充矩形。
- 不在每个 marker 上写数值；数值放 tooltip 或左侧 lane header。

缩小时的退化：

- 走 `VelocitySummary` 时，每块只画一个代表音符的圆点；建议此时只画圆点，不画 gate 横线，避免长音符横线在缩小的视图里变成一条贯穿屏幕的线。
- 放大回原始路径后恢复“圆点 + 横线”。

### 4.2 命中

命中优先级从高到低：

1. 圆点：距离圆心 ≤ 半径 + 3px。
2. gate 横线：鼠标到线段的垂直距离 ≤ 3px，且 x 在线段范围内。
3. 空白：进入框选/画笔逻辑。

命中结果至少包含：

```text
track, key, start_tick, end_tick, velocity, note_id(可选)
```

同一 tick / 同一力度可能有多个音符，圆点完全重叠。命中时取“当前绘制顺序最上面”的那个；tooltip 显示它的 key 和 velocity。若后续需要严格区分重叠音符，再引入 note id（见 5.3）。

作用域：

- 只命中 `track_visible` 为 true、未锁定、且在当前编辑范围内的音符。
- “当前编辑范围”沿用 PR 的规则：`track_selected` 非空时限定在这些轨道，否则全部可见轨；`active_track` 不再是唯一可编辑轨。
- AM 面板的 combo 列、滚动条、分割条不参与命中。

### 4.3 选择

已确认：力度 marker 的选择直接复用 PR 的 `Selection`。

- 单击 marker：替换选区，只选中这个音符。
- Shift + 单击 marker：加选/减选。
- 在空白处拖动：框选，映射为 `Selection` 的矩形（tick 范围 + velocity 范围 → 该范围内的音符）。是否需要按 key 过滤，见“待拍板”。
- Esc / 点击空白：清空选择。
- PR 里选中音符：AM 里对应 marker 高亮。
- AM 里选中 marker：PR 里对应音符高亮（同一 `Selection` 的自然结果）。

这样“选中一个音符，相应的力度条变色”不需要额外的同步逻辑，因为两边读的是同一份选择。

### 4.4 拖动

- 按下圆点或横线后，记录起始鼠标 y、起始力度、以及当前选中的所有音符。
- 向上/向下拖动，`delta_velocity = round((start_y - current_y) / panel_height * visible_range)`。
- 新力度 = `clamp(原力度 + delta, 1, 127)`。
- 多选时所有音符加同一个 delta（相对偏移），不做“全部设成同一个值”。这与 Ableton 的行为一致；需要统一值时，用户可以把整组拖到顶/底再拖回目标值。
- 拖动未选中的 marker：先把它设为唯一选中，再开始拖动。
- 拖动过程中不写 Document；用 egui overlay 画新的圆点/横线位置，tooltip 显示当前力度。
- 松开时一次性提交 `Vec<VelocityEdit>`，一个拖动 = 一个 undo entry。
- Esc 取消拖动，恢复原值。
- 拖动中鼠标越出面板时把 y clamp 到面板内，避免力度突然跳到 1 或 127。

### 4.5 画笔 / Draw Mode

已确认：Select 工具只做选择，笔划只留给 Pencil / Draw Mode。

- `Pencil` 工具（或明确的 Draw Mode）下，按住拖动才画笔划；扫过的音符按线段插值改力度。
- `Select` / `SelectVertical` 工具下，拖动是选择/拖动 marker，不画笔划。
- 画笔拖动时，悬停位置命中的音符要高亮（Ableton Draw Mode 的蓝色高亮），让用户知道这一笔会影响谁。
- 画笔仍然只在松开时提交一个 undo。

### 4.6 其他输入（可后置）

- 选中 marker 后键盘输入数字 + Enter：设置精确力度。
- Ctrl/Cmd + ↑/↓：选中 marker ±10；Shift 微调 ±1。
- 双击 marker：恢复默认力度 100（需确认，Ableton 的双击是重置 deviation，不是 velocity）。
- Alt + 拖动：复制力度曲线/直线约束，暂不做。

### 4.7 LOD 重做（已确认）

现有 `VelocitySummary` 的规则是：每个 tick 块只保留一个代表音符，优先 gate 最长，gate 相同取 velocity 大者，全局不分 key/track。这个规则在缩小时会把“主要音符”整块吞掉：

- 短而响的主旋律会被长而轻的伴奏吞掉。
- 同一个块里所有不同音高、不同轨道的音符只竞争一个代表。
- 块越粗，吞得越狠；全曲视图只剩零星长音。

用 `/Users/jieneng/Music/MIDIs/1+2+3.mid`（1227 个 `velocity > 1` 音符）做了一次临时统计：

| 档位 block | 非空块数 | 被吞的 `vel >= 100` 音符 | 代表就是最响音符的块数 |
|---:|---:|---:|---:|
| 4096 | 7 | 24 | 0 |
| 256 | 108 | 22 | 41 |
| 16 | 729 | 12 | 623 |

连 16 tick 的细档都有 12 个响音符被吞；粗档更严重，而且代表大量不是最响的音符。对 1.64 亿音符、tick 长度约 309 万的工程，1376px 全曲视图的 `ppu` 约 0.000445，按 4px 块宽会选到 block=4096（约 1.8px/块），全曲只有约 755 个代表，平均每块 21 万音符。主要音符几乎必然被吞。

改进方案：

1. **每块保留两个代表**：`gate 最长` + `velocity 最大`，如果两个是同一音符则只输出一个。这样长音保留 gate 信息，短而响的主音符也不会消失。
2. **AM 单独用更小的块宽阈值**：`SUMMARY_MAX_PX` 从 4px 降到 2px（只对力度摘要生效，不影响 PR/AR）。块数翻倍，点的密度更接近力度区的需求。
3. **摘要代表补 key**：`VelocityBlock` 增加 key，用于选中判定、命中和 tooltip。
4. **输出稳定排序**：按 `start_tick` 升序；同 tick 时最长代表在前、最响代表在后，保证逐帧确定性。
5. P1 如果仍然觉得稀，再考虑按 track 分组（每块每轨保留代表）。这会增加段数和构建复杂度，先不做。

注意：缩小时不可能显示所有音符；目标是“不要整块只剩一个长音”，不是“缩小时也能逐个编辑”。放大到原始路径后恢复逐音符精度。

### 4.8 边界

- **LOD**：缩小时每块最多保留“最长 + 最响”两个代表 marker；不承诺选中块内所有音符。放大到原始路径后恢复逐音符精度。
- **重叠音符**：同 track / key / start_tick 的重叠音符在 `(key, track, tick)` 身份下无法区分；选中着色和命中都会退化为“同位置一起处理”。这是现有排除表模型的固有限制，见 5.3。
- **多个 AM 面板同时显示 velocity**：共享同一 `Selection`；每个面板只处理自己可见的时间范围和轨道。是否限制“全局只允许一个 velocity 面板”见“待拍板”。
- **移动端**：同步跟进样式与交互；移动端圆圈更大，触摸命中半径也更大。触摸没有 hover，桌面 hover 联动在移动端用“点选高亮”替代。

## 5. 技术方案

### 5.1 实例布局：给力度条补上 key

当前 `VelocityBarInstance`：

```text
tick: u32
length: u32
packed: track(u16) | velocity(u8) | reserved(u8)
reserved: u32
```

改成：

```text
tick: u32
length: u32
packed: track(u16, bits 0..16) | velocity(u7, bits 16..23) | key(u9, bits 23..32)
reserved: u32
```

仍然是 16 字节，GPU 上传量和 cache key 不变。`reserved` 暂时留 0；如果以后要带 note id 或 flags，再用它。

改动点：

- `VelocityBarInstance::pack(track, velocity, key)`，新增 `key()`、`velocity()` 的位域测试。
- `build_velocity_bars` 在 key 循环里把 key 写进实例；摘要路径的 `VelocityBlock` 增加 key，并且每块最多输出“最长 + 最响”两个代表（见 4.7 / 5.5）。
- `vs_main_velocity` 从 packed 解出 key，供选中判定和 tooltip 使用。

### 5.2 渲染：圆点 + 横线

推荐直接改现有 `velocity_pipeline`，不新增管线：

- 顶点着色器仍然一个 quad，但几何范围改成“以 marker 中心为左上偏移、覆盖 gate 横线”的矩形：
  - 圆心 `cx = x_offset + tick * ppu`，`cy = panel_h - (vel-1)/126 * panel_h`（沿用 126 级映射）。
  - quad 左边界 `cx - r`，右边界 `max(cx + gate_px, cx + r)`，上边界 `cy - r`，下边界 `cy + r`；桌面 `r = 2px`、移动端 `r = 6px`（按 DPI 缩放）。
  - 这样短音符的 quad 是桌面 4x4 / 移动端 12x12，长音符是 4/12px 高、gate 宽的长条。
- 片元着色器用局部坐标判断：
  - 到圆心的距离 ≤ r → 画圆点（填充 + 1px 描边）。
  - 到水平线段 `(cx, cy) -> (cx + gate_px, cy)` 的距离 ≤ 0.5px → 画横线。
  - 其余 discard。
- 长音符的 quad 很宽，但片元只画 1px 线 + 一个小圆；SDF 计算很便宜，先按这个方案做性能测试。如果 overdraw 不可接受，再拆成 marker pipeline + line pipeline 两个 draw call。
- 缩小时（走摘要）可以在 vertex shader 里把 `gate_px` 置 0，只画圆点；或者由 CPU 构建时把 length 设为 0。两者选一，保持简单。

选中态：

- 不能只靠 CPU 构建时写 selected 标志，否则每次选择变化都要重建实例。
- 复用 PR 的 `SelectionUniform`：`prepare_automation` 增加 `selection: &Selection` 和 `exclude_table: &[[u32; 2]]` 参数，把 `sel_rect_count`、`filter_*`、`exclude_mask` 填进 uniforms。
- AM 的每个面板 renderer 都要像主 renderer 一样上传 selection uniform 和 exclude table；不要指望复用主 renderer 的绑定组。
- shader 里用和音符完全相同的判定：

```text
selected = in_selection_rects(start_tick, key, track)
        && !in_exclude_table(key | track << 9, start_tick)
        && selection_filter_passes(key, track, vel, gate)
```

- 选中态变化时不重建 bars 层，只更新 uniform 并重画面板纹理。需要给 AM 面板记录上一次的 `selection.state_hash()`，变化时把 `content_changed` 置 true。
- `exclude_table` 的构建复用 `yinhe_core::build_selection_exclude_set` / `build_exclude_table_gpu`，缓存策略与 PR 的 `sel_exclude_cache` 一致，不要每帧重建。

注意：`prepare` 目前被桌面 AM 和 Flutter 的 `render/automation.rs` 共用；AR 走的是 `prepare_arr_automation`，不受这个签名影响。新增参数要么全部传 `None`/默认值，要么拆一个 `prepare_velocity` 专用入口，避免把 Flutter 编译打断。

### 5.3 身份与重叠

`(key, track, start_tick)` 已经能覆盖绝大多数音符。排除表的键是 `(key | track << 9, start_tick)`，与 PR 音符选中判定完全一致；所以只要 instance 带 key，AM 的选中着色和 PR 就是同一套语义。

真正的边界是“同 key / 同 track / 同 start_tick 的重叠音符”：

- 它们的 instance 除了 velocity/length 可能不同，身份键完全相同。
- 排除表无法区分，选中一个会连带另一个。
- `Document::set_notes_velocity` 本身也是按 `(key, start_tick, track)` 查找，`range(start, start+1).find(|n| n.track == track)` 只取第一个匹配音符。所以即使 instance 带了 note id，提交路径也要改成按 id 寻址，才能真正精确处理重叠。
- 如果以后必须精确区分，需要给 `VelocityBarInstance` 加 note id（16B → 24B 或 32B），或者单独维护一张 `(instance index → note id)` 表，并把 `VelocityEdit` 扩展成按 id 寻址。1 亿音符场景下这会增加显存和构建成本，P0 不做。

命中测试同样按 `(key, track, start_tick)` 返回；如果同一位置有多个音符，取绘制顺序最上面的那个，并在 tooltip 里显示它的 velocity。

### 5.4 hover：用 egui overlay，不走 GPU 重建

hover 是每帧都可能变化的状态，不能让它触发 bars 层重建。推荐：

- 定义一份共享的 `HoveredNote { track, key, start_tick, end_tick, id }`，放在 `PianoViewFeedback` 或 egui 的 temp data 中。
- PR 侧：复用 `yinhe-egui/src/piano_view/drag/hit.rs::hit_test_note`，把它扩展为返回 note id；每帧在鼠标位于 PR 网格时计算一次。
- AM 侧：新增 `hit_test_velocity_marker`，命中圆点/横线后返回同样的 `HoveredNote`。
- 渲染：
  - PR 音符 hover 高亮：因为 PR 纹理已经先画完，直接在 AM 阶段用 egui painter 在 PR 区域画一个高亮描边矩形/圆角矩形。位置用 PR 的 tick/key 映射计算，和 GPU 音符几何用同一套公式。
  - AM marker hover 高亮：在 `draw_panel_overlay` 里用 egui 画一个白色外圈，位置就是命中时算出的圆心。
- 这样不需要改 PR note shader，也不需要因为 hover 重建任何 layer；代价是 hover 高亮永远画在最上层，可能盖住别的音符，但这正是 hover 想要的效果。

如果后续发现 egui overlay 与 GPU 纹理在滚动时有 1 帧偏差，再考虑把 hover 做成 uniform（`hover_key / hover_track / hover_tick`），在 shader 里判断；但 P0 不建议，因为会牵动两个 pipeline 的 uniform 布局。

### 5.5 命中测试与可见 bar 列表

当前交互和渲染是两套数据：

- 渲染：`build_velocity_bars` 生成 `Vec<VelocityBarInstance>`，只存在上传闭包里。
- 交互：`collect_segment` 按 tick 窗口重新扫描 `NoteSource`。

新方案最终要让它们共享同一份“可见 marker”。P0 可以先用轻量查询把交互做对，P1 再把列表统一：

- P0：鼠标位于 AM 网格时，按当前 tick 窗口从 `NoteSource` 查出候选音符，计算每个 marker 的屏幕位置，取圆点/横线距离最近的那个。原始路径（ppu 大）下这是精确的；缩小时先不承诺逐音符精度。
- P1：在 `AutomationPanelView` 或一个新 `VelocityLayer` 结构里保留当前视口的 `Vec<VelocityMarker>`（tick, length, velocity, track, key）。每帧 `dispatch` 之前按当前 `scroll_x / ppu / panel_height` 构建一次；渲染直接复用，不再重新扫描。
- 构建走两条路：
  - `ppu` 足够大：按 key 并行扫描视口内的音符（沿用 `build_velocity_bars` 的逻辑），保留所有可见音符。
  - `ppu` 很小：从 `VelocitySummary` 取块，每块最多两个代表 marker（最长 + 最响）；`VelocityBlock` 增加 key 字段，用于选中判定和 tooltip。
- 命中测试只在鼠标位于 AM 网格时做，遍历当前可见 marker（通常几百到几万），按屏幕距离取最近/最上层。不要每次鼠标移动都全量扫 `NoteSource`。
- 如果不想把 marker 列表放进 `AutomationPanelView`（它属于 `yinhe-types`，不想依赖 wgpu），可以在 `yinhe-egui` 的 panel 渲染状态里放一份 `VelocityPanelCache`，只服务桌面。移动端不共享。

这个改动会同时解决“渲染画的和点击改的不是同一个音符”的问题，是这次改造里最值得做的一步。

### 5.6 提交与 undo

- 复用 `VelocityEdit { track, start_tick, key, velocity }` 和 `Document::set_notes_velocity`。
- 拖动结束时生成 edits，一次提交一个 undo entry；现有 `set_notes_velocity_batch_single_undo_entry` 测试已经覆盖批量 undo，不需要改模型。
- 过滤只保留一处：
  - 命中阶段已经按 `track_visible`、`track_locked`、`Selection` 过滤；
  - `App::handle_velocity_edits` 里的二次 `sel_rect` 过滤应删除，或者只保留“目标音符仍存在”的存在性检查。
- 保存/加载：力度只改 `Note.velocity`，不涉及工程格式；但仍要手工验证“改力度 → 保存 → 重开 → 力度不变”和“undo/redo 一次只回退一个拖动”。

### 5.7 模块与参数重构

这次改造会碰到的结构问题：

- `show_panels` / `render_panel_content` / `dispatch_edit_interaction` 的参数已经很多。建议为 velocity 引入一个 `VelocityModeCtx`（包含 selection、exclude table、visible markers、hover、track 范围），而不是继续往 `PanelsData` 里塞字段。
- `automation_panel/velocity.rs` 按职责拆：
  - `velocity/marker.rs`：`VelocityMarker`、构建与位域打包；
  - `velocity/hit.rs`：圆点/横线命中；
  - `velocity/drag.rs`：拖动状态机、相对偏移、clamp；
  - `velocity/stroke.rs`：保留现有铅笔笔划；
  - `velocity/preview.rs`：egui 预览几何。
  
  按职责拆，不要为了行数拆。
- `draw_panel_overlay` 目前同时画 velocity 预览、锚点选框、marquee。拆出 `draw_velocity_overlay`，让 velocity 的绘制不依赖锚点选择逻辑。
- `InteractionCtx` 是自动化 lane 交互的上下文，字段很多但职责单一。不要把 velocity 塞进去；velocity 用独立状态机，避免这个结构体继续膨胀。
- 删除 AM 对 `SelRectState` 的依赖后，`pr_sel_rect` 参数可以从 `show_panels` / `dispatch` / `handle_velocity_interaction` 链路移除。`SelRectState` 本身是否最终删除，另开任务评估，不要在这次改动里顺手大删。

### 5.8 平台影响

- 桌面 egui + wgpu：本次主战场。
- `crates/yinhe-flutter/src/render/automation.rs` 调用了 `prepare_automation`；如果签名变化，需要同步适配，至少保证编译通过、行为不变。
- `crates/yinhe-mobile-core/src/scene/edit.rs` 的 `velocity_bars()` / `velocity_stroke()` 是移动端独立实现；P1 要跟进：
  - GPU 纹理路径共用 wgpu shader，自动获得圆点 + 横线；移动端圆点半径单独设大。
  - Flutter CPU fallback 在 `flutter/lib/painters/automation_painter.dart` 改同样的圆点 + 横线。
  - 手势在 `flutter/lib/widgets/automation_panel.dart` 从笔划改成“点选 marker / 拖动改力度”。
  - `velocity_bars()` 的数据如果要做精确选中，补 key；只做样式/轨道着色可以先不补。
- `crates/yinhe-mobile-core/src/scene/settings.rs` 的 `velocity_fill_mode` 是 PR 音符力度填充，不是 AM 力度区，别混在一起改。

## 6. 分阶段实施

### P0：桌面先落地

1. LOD 重做：每块最多“最长 + 最响”两个代表，AM 专用 `SUMMARY_MAX_PX = 2px`，`VelocityBlock` 补 key；用真实 MIDI 统计覆盖率。
2. 实例补 key，更新 `VelocityBarInstance`、`build_velocity_bars`、`vs_main_velocity`。
3. shader 改圆点 + gate 横线；选中态接 `SelectionUniform`。
4. 新命中测试（圆点 > 横线），Select 工具下单点拖动改力度；Pencil 保留笔划。命中数据先按 tick 窗口从 `NoteSource` 轻量查询，不依赖渲染层。
5. AM 单击 marker 写入 PR 的 `Selection`，PR 选中后 AM marker 自动变色；删除矩形预览。
6. hover：先做 AM marker → PR 音符高亮；PR 音符 → AM marker 高亮随后补。

P0 完成后，用户能感知到的变化：不再是矩形框；缩小时主要音符不再被长音整块吞掉；点哪个 marker 改哪个音符；选中音符时对应 marker 变色。

### P1：移动端同步（与 P0 同属一次功能交付）

7. Rust wgpu 的 velocity shader 由桌面/移动共用，移动端自动获得圆点 + 横线；圆点半径做成参数，桌面 4px、移动端 12px 直径。
8. Flutter CPU fallback 的 `AutomationPainter` 改圆点 + 横线，圆圈用移动端尺寸。
9. 移动端手势：点选 marker、拖动改力度，替换现有笔划；选中状态与 PR 音符共享。
10. 移动端 `velocity_bars()` 数据补 key（如果选中联动需要）；不需要的话先按轨道着色，key 留到 P2。

移动端没有 hover，用“点选/拖动时的 marker 高亮”替代桌面 hover。

### P2：批量与增强

11. 多选 marker、Shift 加选、空白框选映射到 `Selection`。
12. 多选拖动相对偏移；拖到顶/底后再回来保持相对关系。
13. tooltip 显示 key/velocity；键盘输入数值；Ctrl/Cmd + 上下箭头 ±10。
14. LOD 摘要路径的 hover 反查：缩小时悬停代表 block，反查块内原始音符并高亮最上面那个。
15. 处理多个 velocity 面板、跨轨选择、锁定轨道的边界。
16. 可选：Randomize / Ramp / Velocity Deviation（需要数据模型和 UI，不建议和本次混做）。
17. 可选：Alt + 垂直拖动音符直接改力度（Ableton 也有，作为 AM 之外的快捷方式）。

每一步都应该能独立提交、独立回滚。P0 的 1-3 步（LOD + 实例 + shader）可以拆成两个 commit；4-6 步分开。

## 7. 测试计划

### 自动化测试

- `VelocityBarInstance` 位域：pack/unpack 的 track/velocity/key 边界（track=0/65535、velocity=1/127、key=0/255）。
- `build_velocity_bars`：现有排序/过滤测试更新后仍通过；新增“key 不丢失”测试。
- 命中测试：
  - 圆点命中优先于横线；
  - 横线命中长音符；
  - 距离超出容差返回 None；
  - 同 tick 多音符取最上层；
  - 隐藏轨道/锁定轨道不命中。
- 拖动：单音符 clamp 1..127；多音符相对偏移；拖到顶再拖回保持差值；Esc 取消。
- 选择：单击替换、Shift 加选/减选、空白清空；PR 选中后 AM 着色判定与 PR 一致（用同一个 `Selection` 构造 shader 输入）。
- LOD：摘要块 marker 的 key/velocity/track 与代表音符一致；缩小时不画 gate 横线。
- 回归：`cargo test -p yinhe-egui`、`cargo test -p yinhe-wgpu`、`cargo test -p yinhe-editor-core`（涉及 `set_notes_velocity` 的 crate）。

### 手工用例

- 小 MIDI：3-10 个音符，验证圆点/横线、单击、拖动、多选、undo/redo。
- 中 MIDI：`/Users/jieneng/Music/MIDIs` 里 10 万级音符的工程，验证滚动/缩放时 marker 不闪、不滞后。
- 大 MIDI：`start.mid` 一类 1 亿级音符，验证缩小时走摘要、hover 不卡、拖动只改命中的代表音符。
- 重叠：同一 tick 多个 key、同一 key 多个力度，验证 hover 高亮的是最上面那个。
- 轨道：多轨可见、轨道选择非空、锁定轨道、Conductor 轨。
- 面板：高度 40 / 80 / 200，主题亮/暗，HiDPI 1x/2x。
- 保存/加载：改力度后保存、重开、undo/redo。

### 性能

- 复用 `crates/yinhe-wgpu/src/automation/velocity_bars.rs` 的 `velocity_real_midi_stats`（`#[ignore]`，release 运行）作为基线，记录构建 + 排序时间。
- 新增一次 release 手工测量：同一视口下“矩形框”与“圆点 + 横线”的帧时间对比；如果长音符 quad 的 overdraw 明显，再拆 pipeline。
- 注意单项测试 120 秒上限；大 MIDI 用 `#[ignore]`，不要放进默认测试。

## 8. 已拍板与剩余问题

已拍板：

1. “一个圆圈一个横”= 圆点 + 该音符的 gate 横线。
2. AM 选择等同 PR 音符选择。
3. Select 工具只做选择，笔划只给 Pencil / Draw Mode。
4. 移动端同步跟进，移动端圆圈更大（桌面 4px、移动端 12px 直径）。
5. LOD 重做，优先保证缩小时主要音符不被整块吞掉。

剩余小问题（不阻塞 P0，可在实现时按默认值先做）：

1. 多个 AM 面板同时显示 velocity 是否允许？默认先允许，编辑只作用于鼠标所在面板。
2. AM 空白拖动是否 P0 就做框选？默认 P1；P0 先支持单点/Shift 多选。
3. 双击 marker 是否恢复默认力度 100？默认先不做。
4. 移动端是否 P1 就支持多选拖动？默认先支持单点拖动，多选跟随桌面 P2。

## 9. 代码索引

| 位置 | 作用 | 本次是否改 |
|---|---|---|
| `crates/yinhe-egui/src/piano_view/automation_panel.rs` | AM 面板总入口、`show_panels` | 改参数与 velocity 分派 |
| `crates/yinhe-egui/src/piano_view/automation_panel/dispatch.rs` | velocity / tempo / lane 分派 | 改 velocity 分支 |
| `crates/yinhe-egui/src/piano_view/automation_panel/velocity.rs` | 现有笔划交互、预览、测试 | 拆成 marker/hit/drag/stroke |
| `crates/yinhe-egui/src/piano_view/automation_panel/render.rs` | 面板内容与 overlay | 拆 velocity overlay；接 Selection |
| `crates/yinhe-egui/src/piano_view/automation_panel/interaction.rs` | 自动化 lane 交互 | 不改，velocity 不并入 |
| `crates/yinhe-egui/src/piano_view/drag/hit.rs` | PR 音符命中 | 扩展返回 note id |
| `crates/yinhe-egui/src/app/layout/content/interaction.rs` | 提交 velocity edits | 删二次过滤 |
| `crates/yinhe-types/src/automation_panel_view.rs` | AM 面板视图状态 | 可放可见 marker 缓存 |
| `crates/yinhe-wgpu/src/automation/velocity_bars.rs` | 力度条构建、排序 | 补 key；复用给命中 |
| `crates/yinhe-wgpu/src/automation/velocity_summary.rs` | 力度 LOD 摘要 | 补 key/block 信息 |
| `crates/yinhe-wgpu/src/automation/prepare.rs` | AM 渲染准备 | 接 Selection/exclude table |
| `crates/yinhe-wgpu/src/shader.wgsl` | velocity/note/curve shader | 改 `vs_main_velocity` / `fs_main_velocity` |
| `crates/yinhe-wgpu/src/vertex.rs` | `VelocityBarInstance` | 改位域 |
| `crates/yinhe-wgpu/src/pianoroll/prepare.rs` | PR 的 SelectionUniform 构建 | 抽出可复用逻辑，避免复制 |
| `crates/yinhe-flutter/src/render/automation.rs` | Flutter AM 渲染 | 签名适配；GPU 样式共用 |
| `flutter/lib/painters/automation_painter.dart` | 移动端 CPU fallback 力度条绘制 | P1 改圆点 + 横线 |
| `flutter/lib/widgets/automation_panel.dart` | 移动端 AM 手势/笔划 | P1 改点选/拖动 marker |
| `crates/yinhe-mobile-core/src/scene/edit.rs` | 移动端力度读写 | P1 跟进；必要时补 key |

## 10. 参考

- Ableton Live 12 Manual, Editing MIDI, 10.5.12 Editing Velocities: <https://www.ableton.com/en/live-manual/12/editing-midi/#editing-velocities>
- 现有 LOD 规则：`docs/2026-11/spec-lod-note-automation.md`
- PR 选择模型：`crates/yinhe-core/src/selection.rs`
- PR 选中高亮排除表：`crates/yinhe-core/src/selection_highlight.rs`
