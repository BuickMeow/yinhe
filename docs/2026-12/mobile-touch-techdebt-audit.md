# 移动端触控交互与技术债深挖调研

2026-12-24，基线 `5d0fd0c7`。范围：移动端 Flutter Shell、主画布/自动化面板/标尺/事件列表的手势与编辑入口，以及 `yinhe-mobile-core`、`yinhe-editor-core` 的对应核心路径。三路只读调研与独立探针均在仓库外执行，未修改产品代码、未触碰用户工程。

证据口径：

- **已复现**：有独立 Rust/Flutter 探针、真实 FFI 或组件级测试输出。
- **源码确认**：代码路径确定，未单独写探针。
- **静态风险**：依赖真机引擎行为、平台回调时序或实际多点触控输入，需真机确认。

原始材料：`/private/tmp/yh-gesture-review.md`、`/private/tmp/yh-precision-review.md`、`/private/tmp/yh-shell-review.md`；本轮深挖报告：`/private/tmp/yh-gesture-deep.md`、`/private/tmp/yh-precision-deep.md`、`/private/tmp/yh-shell-deep.md`；探针目录见各报告。

## 一、结论速览

上一轮已经确认 6 项 P0、4 项 P1（铅笔轻点双入口、双指回单指重入编辑、Master 橡皮误删、同起点重音删除/力度改错、AM 取消提交、网格切割/选区身份等见下文“既有问题”）。本轮继续深挖新增：

- 触控与手势：9 项（1 P0、5 P1、3 P2）。
- 精细编辑与目标身份：12 项（2 P0、6 P1、4 P2），其中 D1 扩展既有铅笔轻点、D5 扩展既有无工具门禁问题。
- Flutter Shell 技术债：2 项 P0、6 项 P1、11 项 P2、4 项 P3。

最值得先处理的结论：

1. **Flutter 已接受的拖拽在 `PointerCancel` 时仍走 `onPanEnd/onDragEnd`**，AM 锚点、力度 marker/笔划、直线、选框和标尺 marker 都会把取消当完成提交；这解释了用户“取消仍写数据”的一整类入口，不只是单个回调漏写。
2. **目标身份仍多处以三元组 `(track, tick, key)` 或显示下标代替 id**：事件列表编辑/删除音符可改删同位置另一颗；AR 自动化移动/复制可产生同 tick 重复事件；AM 锚点选区在 Dart/Rust 两份状态且不带稳定 lane/target 身份。
3. **跨输入表面的状态没有统一失效**：第二指点顶栏/侧栏切视图、切轨、新建、撤销时，画布旧 DragState 不取消，Rust 探针已证明可在新工程/新视图写出旧音符。
4. **Shell 还有独立于触控的状态机 P0**：压缩包转圈弹窗因先清 `_archiveBusy` 再调用 `_closeArchiveBusy()` 而永远关不掉；加密压缩包 case 3 不停止轮询，每 200ms 重复弹密码框，取消后无限循环。
5. 这轮发现说明“上千项测试全过”仍不够：现有 `flutter/test` 几乎只测叶子组件/纯函数，缺 StudioShell 级手势顺序、取消、跨表面状态失效和平台回调协议测试。

## 二、触控与手势状态机

### 2.1 既有已复现问题（上一轮，作为修复起点）

| 优先级 | 问题 | 核心路径 |
|---|---|---|
| P0 | 铅笔轻点空白先 `editBegin`→`PointerUp` 落音，`TapUp` 仍 `tapTool` 再删音/生成重叠双音 | `flutter/lib/app/shell_build.dart:442-475`、`shell_input.dart:43-153`、`crates/yinhe-mobile-core/src/edit/commit.rs:587-611`、`lifecycle.rs:613-736` |
| P0 | 双指缩放松开一指后残留手指重新进入编辑（刷子等） | `shell_input.dart:55-62,165-191`、`lifecycle.rs:972-1083` |
| P0 | Master 轨使用橡皮时 `write_track` 返回 None，Rust 把限制退化为全轨 | `edit/geometry.rs:87-106`、`edit/preview.rs:180-192`、`commit.rs:684-697`、`shell_input.dart:804-819` |
| P0 | 同起点同音高重音点删/试听按三元组取第一颗，删/改错对象 | `scene/edit.rs:571-626`、`edit/lifecycle.rs:659-692`、`editor-core/src/document/note_edit/add_delete.rs:113-128` |
| P0 | AM 力度横线退回整笔 `onVelocityCommit`，同起点其他音符/跨 key 被一起改 | `widgets/automation_panel.dart:950-1013,1061-1081`、`shell_transport.dart:109-130`、`scene/edit.rs:829-888`、`note_pencil.rs:81-115` |
| P0 | AM 收到系统取消事件后仍提交力度笔划（本轮深挖扩展为所有已接受拖拽/长按，见 G1/G6） | `widgets/automation_panel.dart:1634-1668,1850-1889` |
| P1 | 长按空白弹菜单时 `up` 先提交旧编辑，或空白铅笔平移未取消 Rust 预览 | `shell_input.dart:349-355,664-675` |
| P1 | 橡皮擦自动滚动后用滚动后的坐标提交，实际删除范围偏移；框/预览/提交坐标口径不一致 | `edit/preview.rs:169-192,713-731`、`commit.rs:674-698` |
| P1 | AM 全屏时工具坞底部被裁 26px（布局） | `shell_build.dart:286-301,354,831-843`、`ruler_painter.dart:34` |
| P1 | 相同缩放倍率因触摸事件采样次数不同得到不同结果（累计倍率/采样路径依赖） | `pinch_zoom.dart`、`shell_input.dart:196-235`、`scene/view.rs` 视口手势 |

### 2.2 本轮新增发现

#### G1（P0）已接受拖拽在 `PointerCancel` 时走 `onPanEnd/onDragEnd`，取消仍提交

**状态：已实验复现 + 组件级复现。**

- 触发：AM 锚点拖动 40px→30px 后 `TestGesture.cancel()`，`onReload` 从 0 变 1，Tempo 锚点从 tick 101 移到 240 并压入 undo；力度 marker 取消仍触发 `onVelocityCommit [100,71.49]`。
- 组件探针：`HorizontalDragGestureRecognizer` 接受后 cancel 日志为 `[hStart,hUpdate,hUpdate,hEnd]`，没有 `hCancel`。
- 根因：Flutter `DragGestureRecognizer` 对手势一旦 accepted，`PointerCancelEvent` 与 Up 都走 `_giveUpPointer`→`_checkEnd`；`onPanCancel/onDragCancel` 只覆盖未 accept 阶段。AM 面板把提交放在 `onPanEnd`（`automation_panel.dart:1530-1599`），标尺 marker pill 只有 `onHorizontalDragEnd`（`ruler_markers.dart:209-231`），LOOP/resize handle 同类。
- 影响：系统返回手势、通知栏下拉、来电、切后台等取消事件会移动整批锚点、批量改力度、写直线并压历史。
- 建议：用 Raw `Listener` 跟踪 pointer 生命周期，记录 `cancelled` 标记；`onPanEnd` 只在未取消时提交，取消只恢复预览/选择。回归需对越过 slop 后再 `cancel()` 的所有拖拽入口断言模型不变、undo 不增、预览消失。

#### G2（P1）指针未移动就触发边缘自动滚动，铅笔/直线被拉长

**状态：源码确认，未整壳运行。**

- 按下立即 `editBegin` 创建 PENCIL/LINE；`tick_scroll` 只排除 `PENDING/PENDING_PASTE/PASTE_READY`，不要求越过拖动阈值（`lifecycle.rs:162-255`），每帧 `refresh_preview` 用滚动后的视口重算终点（`preview.rs:944-958,983-1018`），抬手 `commit_pencil/commit_brush` 直接提交 `d.cur_end`/`d.cells`。
- 在边缘 48px 内静止按住也会持续平移并生成异常长音符/直线；帧率越高漂移越快（与既有“自动滚动速度/坐标依赖”“刷新率固定步长”同源但新增零位移触发路径）。
- 建议：自动滚动要求已越过拖动手势阈值或已有真实 move；滚动速度按帧 dt 计算；补 `editBegin` 后不调用 `editUpdate`、直接推进 `tick_scroll` 的 FFI 测试，断言视口和 gate 不变。

#### G3（P1）`MultiFingerGestureRecognizer` 的 `_starts` 不移除已抬起指针

**状态：已实验复现（组件/WedgetTester）。**

- `down A→down B→up A(未移动)→down C→up B→up C`：`_starts` 仍保留 A/B/C 三个 pointer，`_maxPointers=3`，双指轻点被误判为三指 tap，日志 `redo3`（撤销变重做）。
- `down A→down B→B.move 10px→up A→B.move 80px→up B`：A 抬起时 `_isTap` 仍为真，MultiFinger 占用 arena，Tap/Scale 被拒绝，余指移动完全无事件。
- 源码：`multi_finger_gesture.dart:25-33,43-111,142-153`；`PointerUpEvent` 只从 `_last` 删除，不从 `_starts` 删除；active 计数与历史集合混用。
- 建议：分离 active pointers 与历史 pointer 集合；Up/Cancel 同步移除；按同时在屏手指数更新 maxPointers；已 accepted 的双指 tap 不被新落指针升级为三指；补上述两种序列及正常 pinch/pan/换指回归。

#### G4（P1）第二指点顶栏/侧栏不取消画布编辑，旧 DragState 可写进新工程/新视图/新轨

**状态：Rust 层已实验复现 + Dart 路径源码确认。**

- 第一指在 PR 铅笔按下后不抬，第二指点顶栏返回 AR/切轨/新建/撤销/切工具；顶栏不在画布 Listener 内，`_gestureEditing` 与 Rust DRAG 都未取消。第一指抬起时 `editEnd` 提交旧状态：
  - `begin→setViewMode(AR)→editEnd`：AR 视图仍新增 note。
  - `begin→newProject→editEnd`：新空工程 noteCount 从 0 变 1。
  - `begin→setActiveTrack(2)→editEnd`：音符落到切换后的轨。
  - 顶栏撤销 `_undo` 未走 `_undoFromGesture`（无 `editCancel`），与 doc job 后台替换并发。
- 源码：`shell_build.dart:984-1018`、`shell_core.dart:105-136,165-197,796-817`、`scene/file.rs:703-709,848+`、`dart_ffi/gesture.rs:141-155`、`scene/edit.rs:108-138`。
- 建议：统一 `cancelActiveGesture`（主画布 Dart 状态 + `rust.editCancel` + Fling/AM/标尺内部状态）并在切视图、切轨、切工具、新建、加载、撤销/重做、打开弹窗/抽屉前调用；或在第二指落点非画布时视为全局中断。

#### G5（P1）AM `onPanStart` 使用越过 slop 后的坐标命中

**状态：组件级实验复现（真实 Rust 数据）。**

- 力度 marker 半径 12px，但 `onPanStart` 坐标已累计越过 pan slop（widget 测试约 18-20px）：从 marker 中心向上/下/左拖全部无响应，只有向右沿 gate 且未超过 gate 端点才可能命中。
- anchor 半径 24px，首帧位移 25/40px 直接 miss；快速甩动或低采样频率下会拖不动。
- 力度 lane 空白处（选框/手形）`_handlePanStart` 在 velocity 分支直接 `return`，既不平移也不框选。
- 源码：`automation_panel.dart:1376-1436,835-848,956-1013,902-915`；`onPanStart` 使用 `d.localPosition`（Flutter DragStartBehavior.start 语义）。
- 建议：Raw Listener 记录按下点，`onPanStart` 用按下点命中并把首帧位移纳入；或 `DragStartBehavior.down` 加显式 slop 处理；力度分支无命中时回退到平移/框选。

#### G6（P1）长按取消无回调：AM 框选残留、标尺插入残留 `PASTE_READY`

**状态：AM 已实验复现；标尺源码确认（Flutter 长按 cancel 语义已组件复现）。**

- AM 长按 600ms 进入 marquee，移动后 `PointerCancel`：`onLongPressCancel` 未注册，Flutter 只发 cancel 不发 `onLongPressEnd`；`_longPressMarquee/_marqueeActive` 残留。下一次正常 anchor 拖动走旧 marquee 分支，不移动锚点。
- 标尺长按插入：`MarkerLayer` 的 GestureDetector 也没有 `onLongPressCancel`；取消后 Rust DRAG 永久停在 `PASTE_READY`，`_lpPos` 残留，顶部插入态变蓝、ticker 无法停帧，直到统一 reset。
- 源码：`automation_panel.dart:1166-1253,1850-1889`、`ruler_markers.dart:143-162`、`shell_input.dart:503-528`、`studio_shell.dart:679-791`、`edit/lifecycle.rs:561-591,815-836`。
- 建议：补 `onLongPressCancel` 并在取消时清空状态/恢复选择/调用 `rust.editCancel()`；更彻底把长按生命周期并入统一 Raw PointerCancel 管理。验收断言 `selection_state()==0`、无插入竖线/蓝字、下一次手势正常。

#### G7（P2）主画布 PointerCancel 后 ScaleEnd 带速度启动惯性

**状态：组件级探针 + 壳层源码确认。**

- 快速滑动后 cancel，事件顺序 `... move, cancel, scaleEnd v=1250`；shell `_handlePointerCancel` 先清 `_gestureEditing/_gestureZoomed/_gestureWasEdited`，随后 `_handleScaleEnd` 判定 `!zoomed && !wasEditing` 调 `rust.startFling(v)`，取消后视图继续滑行。
- 建议：`_handlePointerCancel` 置 `_gestureCancelled`，`_handleScaleEnd` 见标记只清理不启动 fling。

#### G8（P2）AR 拖轨落到“添加音轨”占位行静默失败

**状态：源码确认。**

- `_rowAt` 返回 `rows.length` 给占用行，拖轨 `_dragTo` 可到该值；`_finishTrackDrag` 调 `moveTrack(from, to)`，Rust `move_track` 因 `to >= num_tracks` 返回 0，无排序也无菜单。
- 建议：占位行落点 clamp 到 `rows.length - 1` 或明确映射末位，并与高亮一致。

#### G9（P2）AM 内部拖拽状态不在统一复位/换目标失效范围

**状态：源码确认。**

- `didUpdateWidget` 在 activeTrack/lane/undo/后台变化时只清 velocity stroke/selection；`_lineActive/_lineStartTick/_lineStartValue/_panActive/_marqueeActive` 等可残留。直线拖动中切轨/lane 后松手会把旧起点写入新目标。
- 建议：AM 暴露纯 `cancelInteraction()`，由 shell 在切轨/切 lane/撤销/后台/模态/文档替换时调用；或在 `didUpdateWidget` 比较稳定 lane/target 标识后强制取消。

## 三、精细编辑与目标身份

### 3.1 本轮新增（D1–D12）

#### D1（P0，扩展既有 P0）铅笔轻点序列还会出现“重叠双音”

**状态：已复现（Flutter 回调顺序 + Rust 序列）。**

- 既有结论是 `PointerUp` 先 `editEnd` 落音、`TapUp` 再 `tapTool` 把刚建音符删掉并弄脏文档；本轮补充：点击位置在吸附起点左侧且开启允许重叠时，`tapTool` 找不到刚建音符（它在吸附点），会再次新建一颗，得到两颗同轨同起点同终点同音高的完全重叠音符（`notes_after_tap=[(120,240,100,2),(120,240,100,1)]`）。
- 另外有旧选区时 `TapUp` 会走 `clearSelection()==1` 分支，保留新音符但清掉原选区，行为与无选区不一致。
- 建议：Touch 序列只能有一个终结入口；`PointerUp` 提交后标记本次 Tap 已消费，`TapUp` 不再调用 `tapTool`；`tapTool` 只处理明确点击空白/点删，不在 `editBegin` 已成功落音后执行。

#### D2（P0）事件列表编辑/删除音符丢失身份

**状态：已复现（移动端 FFI 探针）。**

- 同轨、同起点、同 key 两颗音符 A(id1,end230,vel10)、B(id2,end110,vel110)，桶首为 id2。编辑行 id1 力度 50、end240：
  - 力度按 `(track,tick,key)` 改到 id2（id2 vel=50）；
  - gate 按行 `id` 改到 id1（id1 end=240）。
- 删除行 id1：`event_delete` 完全忽略行 JSON 的 `id`，`delete_notes` 删桶中第一颗 id2，留下 id1。
- 源码：`crates/yinhe-mobile-core/src/scene/events.rs:639-643,692-696,751-761`；`add_delete.rs:113-128`；`note_pencil.rs:288-309,319-355`；`flutter/lib/dialogs/event_list_dialog.dart:356-371,424-440`。
- 建议：事件列表一律按 id 改力度/gate/删除，单次编辑合并为一个原子 undo；补同起点重叠音两行的编辑/删除/undo 回归。

#### D3（P1）网格切割绕过 `Selection` 成员与轨道范围

**状态：已复现（核心探针 + 移动端调用链确认）。**

- `split_selection_by_grid_in` PR 分支用可视 `sel_rect` 拼 tick/key 方框，track 范围设 `0..u16::MAX`，只用 `track_selected`（空=全部可见轨）过滤；不看 `edit.selected` 的成员位图、rect track 范围、`accepts_note`。
- 实测选中单音符（id1）时同轨未选长音与另一可见轨音符都被切；`track_selected` 残留为另一轨时该切的轨不切、去切别的轨。
- 源码：`crates/yinhe-editor-core/src/document/note_edit/tools.rs:139-175`；`flutter/lib/app/shell_build.dart:1024-1045`；`scene/edit.rs:94-105,512-519`。
- 建议：PR 网格切割直接以 `edit.selected` 为目标集合（成员态按 id、矩形态按 rect+filter），不再用 `track_selected` 空=全轨兜底；补成员/同起点长音/跨轨/陈旧 `track_selected` 回归。

#### D4（P1）人性化后选区矩形不跟随，被移动音符从后续操作漏掉

**状态：已复现（核心探针）。**

- `humanize_selected_with_seed` 改变 `start_tick` 后不更新 `edit.selected`/`sel_rect`；紧贴框左缘的音符随机向左移后 `accepts_note(after)==false`，`delete_selected` 返回 None，音符留在原位之外。
- 源码：`crates/yinhe-editor-core/src/document/note_edit/humanize.rs:20-81`；`yinhe-core/src/selection.rs:631-653`；`batch_ops.rs:35-68`；移动端 `scene/edit.rs:297-317,506-509`。
- 建议：人性化后把实际变化音符纳入/重置成员并按新位置更新矩形（或让成员态扫描真正按成员而非 rect 区间）；同步可视选框；测紧贴框、成员/矩形态、撤销删除。

#### D5（P1，扩展既有无工具门禁）橡皮/刷子/直线起手被二次分发劫持

**状态：已复现（核心序列探针 + Flutter 分发源码）。**

- `_handleScaleStart` 在检查工具前先 `beginSelectionHandle/Move`，再对 `_tool != 3` 尝试 `beginNoteResize/Move`：
  - 橡皮 + 已有选框内拖动：进入 MOVE_BOX/SEL_GATE/SEL_SCALE/RIFF，实测音符 100→120 被移动，而不是擦除；
  - 刷子压在已有音符上起手：进入移动/拉伸，实测原音 100→120，没有刷子落音；
  - 直线同理。
- 既有报告已报“手形工具仍能拖音符”，本条是数据修改工具被劫持为另一类数据修改。源码：`shell_input.dart:158-193`、`edit/lifecycle.rs:345-556`。
- 建议：按工具白名单显式分派（Select/Pencil/Pan/Eraser/Brush/Line 各自允许的起手命中），或把工具门禁下沉到 Rust `begin_*`；补各工具在空白/选框内/控制点/音符边缘中部起手矩阵测试。

#### D6（P1）AR 自动化移动/复制不合并同 tick 冲突，产生重复 tick 锚点

**状态：已复现（核心探针 + 调用链确认）。**

- `move_selected_arrange` 同轨 `remaining + events` 直接 `replace_all`；跨轨 `extend` 目标 lane；`duplicate_selected_arrange` 直接 `extend(copies)+sort_by_key`；`replace_all` 只排序不去重。
- 实测选中 tick100 value0.2 移到已有 tick300 value0.8：lane 变为 `[(300,0.8),(300,0.2)]`；随后 `delete_automation_event(tick300)` 一次删掉两颗、lane 清空。
- 源码：`crates/yinhe-editor-core/src/document/arrange_move.rs:229-298,446-511`；`yinhe-types/src/automation.rs:1147-1174`；移动端 `edit/commit.rs:366-388`、`scene/edit.rs:461-478`。
- 建议：抽唯一 lane 合并/冲突策略（同 tick 保留最大/覆盖/跳过需产品确定，但禁止重复 tick），AR move/duplicate/AM 拖动共用；补冲突、撤销重做、批量删除回归。

#### D7（P1）异步选区物化回填覆盖较新的显式单音符选区

**状态：已复现（确定性核心探针）。**

- `schedule` 深拷贝旧 model/selection 后台物化；`apply_pending` 只比较 `rects` 和 `filter`，不比较 members 是否为显式、`materialized_rects`、`key_filter` 或版本。
- 序列：`schedule`（短音矩形框住短+长同起点音）→ 用户 `select_note(短音)`（显式单 id，rect 恰好相同）→ pending 回填后成员变 short+long 两个 id；后续编辑误带长音。
- 源码：`crates/yinhe-mobile-core/src/selection_materializer.rs:40-86`；`edit/commit.rs:114-116`；`scene/view.rs:582-586`；`edit/preview.rs:280-297`。
- 建议：Selection 增加单调修订号（或把成员/key_filter/显式状态纳入待校验快照），任何显式选择/清空/筛选变化使 pending 失效；补确定性测试。

#### D8（P1）事件列表修改自动化/Tempo 值只能上调且重置形状

**状态：已复现（FFI 探针）。**

- `event_update` 对 CC/PB/RPN/Tempo 重走 `upsert_automation_event`（“同 tick 保留最大值”的插入语义）且 `shape` 填 `default_shape()`：
  - CC7 原值 100 Step：改 40 返回 0 不变；改 120 成功但 Step 变默认 Curve；
  - Tempo 140→90 返回 0。
- `event_paste` 自动化分支同样受影响（低值忽略、高值重置形状）。源码：`scene/events.rs:763-798,882-912`；`automation_edit.rs:63-106`；`event_list_dialog.dart:447-469`。
- 建议：事件列表使用按 tick/id 的“设置已有锚点值”API，保留 id/shape 并允许合法双向修改；`upsert` 最大值语义只留给插入/画线；补降值/升值/形状保留/Tempo 双向/粘贴冲突测试。

#### D9（P2）Conductor Tempo 的 AM 删除/选区作用/批量处理静默失败

**状态：已复现（FFI 探针）；与 Shell P2-3 同一缺陷。**

- `activeTrack=0`、target=Tempo 时：
  - `delete_automation_anchors` 返回 0，锚点仍在；
  - `selection_action(AM delete)`、`automation_batch_edit` 任务启动（state=2）但 Tempo 事件不变；
  - `move_automation_anchors` 正常（有 Tempo 特判）。
- 源码：`scene/automation.rs:526-555,431-451,965-997` 查 `tracks[active].automation_lanes`，Tempo 在 `conductor.tempo`。
- 建议：复用 `automation_lane_mut/ensure_automation_lane_mut` 或统一按 `AutomationTarget::Tempo` 解析；补 Tempo 删除、选区删除/重复/缩放/翻转、批量处理与 undo 回归。

#### D10（P2）批量处理 Tick/Gate 溢出产生负 gate 音符

**状态：已复现（Release FFI 探针）。**

- 单音符 [100,200)：批量 Tick=4294967295 → `[4294967295, 99)`（`start+len` 回绕）；Gate=4294967295 → `[100, 99)`（`start+gate` 回绕）。debug 下可能直接 panic。
- 源码：`note_edit/field_edit.rs:84-92,190-198`；`scene/edit.rs:345-420`；`batch_edit_dialog.dart`/`shell_menus.dart:55-75` 不限制表达式。
- 建议：统一 saturating/clamp 并拒绝 `start+len > u32::MAX`；Gate 至少保证 end ≥ start+1；补最大输入/表达式/undo 回归，同时审计其它 `start + len` 直接相加路径。

#### D11（P2）跨轨粘贴可写入不存在轨道

**状态：已复现（核心探针 + 调用链确认）。**

- `paste_notes` 以 `min(track_selected)-src_min_track` 偏移，只 clamp `u16` 且跳过 conductor，不检查 `tracks.len()/can_hold(Notes)`；移动端 `track_selected` 除全选外不维护，容易残留旧值。
- 实测 17 轨模型、剪贴板含 track15/16、`track_selected={16}` 时粘贴写出 track17（不存在）。
- 源码：`editor-core/src/document/selection.rs:343-414`；`scene/edit.rs:973-1021,207-229,260-291`。
- 建议：粘贴目标用 `resolve_capable_track`/存在且可承载校验，越界/无效跳过或按规则回退到当前写轨；清理/明确 `track_selected` 生命周期；补多轨剪贴板、末轨、删除轨后粘贴测试。

#### D12（P2）手形/橡皮/刷子工具在 AM 力度栏拖 marker 仍改力度

**状态：静态确认（未 widget 实跑）。**

- `_startVelocityMarker` 仅在 `velocityDrawEnabled && pencilActive` 时拒绝；手形/橡皮/刷子（tool 1/3/4）两者皆 false，可直接进入 marker 拖动并 `onVelocityNoteCommit` 改力度。
- 手形在力度栏空白拖动又因无 marker/无 stroke 直接 return，既不 pan 也不编辑。源码：`automation_panel.dart:1015-1082,1376-1436`；`shell_build.dart:784-797`。
- 建议：建立 `toolAllowsVelocityMarkerDrag` 正向白名单；空白拖动按工具进入平移/框选；补 widget 测试。

## 四、Flutter Shell 技术债与状态一致性

### 4.1 新发现 P0

#### S1（P0）压缩包转圈弹窗永远关不掉

**状态：源码确认。**

- `shell_document.dart:245-270`：case 2/3/4 都先 `_archiveBusy = false;` 再调用 `_closeArchiveBusy()`；后者判断 `if (_archiveBusy && mounted)` 永远为 false，转圈 `showDialog(barrierDismissible:false)` 不被 pop，后续条目/密码/错误弹窗叠在它上面。
- 只有压缩包打开超过 200ms（已进入 case 1）后才会复现；取消/关闭后用户面对不可点的转圈层。
- 建议：`_closeArchiveBusy` 先用独立 `_archiveBusyDialogOpen` 判断并 pop，再清标志；`_pollArchive` 抽协调器，组件测试断言 `CircularProgressIndicator` 在状态 2/3/4 后从树上消失。

#### S2（P0）加密压缩包每 200ms 重复弹密码框，取消后无限循环

**状态：源码确认。**

- `_pollArchive` case 3 不置 `_archivePolling=false`，也无“密码框已打开”锁；`_statusTimer` 每 200ms 调 `_askArchivePassword()`，每次 `unawaited` 弹出新路由。取消时 `password==null` 仅 return，Rust 状态仍 3，下一秒继续弹。
- 建议：case 3 暂停轮询，使用 `_archivePasswordAsking` 单例门闩；取消后进入明确的可重试状态，不自动重弹；输密码成功后再恢复轮询；Dart `ArchiveCoordinator` 单测覆盖 1→3→取消→手动重试与 1→3→正确密码→2。

### 4.2 新发现 P1

#### S3（P1）打开压缩包取消/失败污染当前文档视图与平台身份

**状态：源码确认。**

- `_startOpenPath` 在真正选定/加载条目前就改 `_fileName`、`_viewMode=AR`、`_activeTrack=null`、`_displayTrack=-1`、`_showAllTracks=true`、`_grayOtherTracks=false`，并 `_rememberProject(archivePath)`；若取消条目/空包/失败，当前脏工程的 UI 和平台保存身份已被改（Android 清 newProjectUri、iOS 清 newProjectBookmark、OHOS 按 basename 删 projectUris）。
- 若条目 `archive#entry == currentPath` 直接返回工作区，也不恢复上述改动。
- 源码：`shell_document.dart:291-333,436-468,503-510,761-784`；三端 `rememberProject` 实现。
- 建议：压缩包路径只打开归档会话，不提前改文档状态/身份；仅 `archiveOpenEntry` 成功并 `apply_document` 后用统一 `onDocumentReplaced` 重置视图与身份；补取消/空包/失败/同条目回归。

#### S4（P1）最近列表重命名当前工程后保存身份分叉

**状态：源码确认 + 静态风险。**

- `scene/recent.rs:241-302` `recent_rename` 对当前工程只改 `doc.file_path/doc.file_name`，不改 `scene.source_path`；Dart 只把 `_fileName` 改成新名，不通知平台迁移保存目标/书签。
- 之后保存：`_saveProjectImpl` 取 `currentPath()` 旧路径 → 平台按旧 key 覆盖原目标，并 mirror 回旧私有副本（重新创建旧文件）→ `mark_saved_with_path` 又把 `source_path` 写回旧路径；最近列表出现旧路径新内容、新路径旧内容。
- 源码：`scene/recent.rs:241-302`、`scene/file.rs:517-523,760-823`、`shell_document.dart:655-752`、三端保存目标 key。
- 建议：最小安全方案先禁止重命名当前打开工程（只允许非当前项）；彻底方案移动文件后同步 `source_path` 并通过平台 `renameProject` 迁移 Android prefs / iOS bookmark+source / OHOS projectUris，同时刷新 autosave original；补 Rust `recent_rename` 身份测试和三端回归。

#### S5（P1）多条命令缺少 `_wake()`，空闲画布/AM 纹理/loop 音频不同步

**状态：源码确认。**

| 入口 | 表现 | 源码 |
|---|---|---|
| PR 顶栏选轨 / 彩色-黑白切换 | 空闲时当前轨高亮、显示过滤、去色不重绘；清选区后旧选框残留直到触摸 | `shell_build.dart:1024-1058`、`top_bar.dart:652-723`、`scene/view.rs` |
| 顶栏空白点取消选区 | overlay/画面不刷新 | `shell_build.dart:1013-1016` |
| 顶栏循环/EVENT 菜单 loop/EventRowsBar 拖 LOOP | `audio::sync_loop` 只在渲染帧执行；空闲改 loop 后音频仍是旧状态，事件行高度不同步 | `shell_core.dart:681-692,777-792`、`event_rows_bar.dart:180-188`、`scene/view.rs` |
| AM 切 lane | AM 纹理停留在旧 lane，Dart 网格/命中已是新 lane；target 变化不 bump generation，200ms 轮询也不补 | `automation_panel.dart:1783-1807,291-310` |
| 设置页改力度填充并返回 | 覆盖期间 ticker 不渲染；关闭设置无 wake，填充方式不更新 | `settings_view.dart:260-273`、`shell_build.dart:867` |
| 已在 PR 打开事件列表点跳转 | `_setView(PR)` 同视图直接 return，Rust 滚动不触发 render | `shell_menus.dart:346-350` |

- 建议：Rust 场景增加 `ui_revision` 或 Dart 统一 `ShellCommand` 执行入口，所有影响渲染/音频的场景状态变更都强制 `_wake()`；AM 提供 `onNeedsFrame`；设置页关闭/改变触发 wake。测试用 fake backend 断言“空闲时任何场景变更都请求至少一帧”。

#### S6（P1）加载进度框出现后失败，`_loadUiSettled` 永久 false，空闲 60fps

**状态：源码确认。**

- `_showLoadProgress` 设 `_loadUiSettled=false` 后等待 120ms；若此时 state==1 进入进度框，随后线程失败变 state==3，进度框关闭后只有 `if (_loadState()==2)` 分支，无 finally 复位 true。
- `_needsFrames` 因 `!_loadUiSettled` 永远请求帧，ticker 不停，持续 `renderFrame`。
- 源码：`shell_core.dart:231-279`、`studio_shell.dart:675-687,726-740`。
- 建议：把 `_loadUiSettled=true` 放到进度框 future 的 `finally/whenComplete`（保留成功路径 postFrame 时序）；测试可注入加载状态 1→3 后断言 ticker 停止。

#### S7（P1）OHOS 保存身份/回调协议落后，可能跨工程覆盖

**状态：源码确认，未 OHOS 实测。**

- `YinheSurfacePlugin.ets`：`projectUris` 以显示 `name` 为 key；新工程默认 `Untitled`，新建 B 调 `rememberProject` 传空 name 不删旧项，B 首次保存命中 A 的 uri 直接覆盖 A。`exportTempPath/saveProject` 固定 `export.yin`；成功/失败/取消回调只字符串，无 `requestId/newPath`；不调用 `mark_saved_with_path`，新工程身份/最近列表与 Android/iOS 不一致。
- 建议：按 `projectPath` 身份 key + requestId/newPath/独立 tempPath 补齐协议；在 OHOS 设备/模拟器验收前在报告中标未测；补纯插件状态单测或平台回归。

#### S8（P1）恢复前台/旋转/分屏不唤醒渲染（静态风险）

**状态：静态风险，需真机。**

- `resumed`、LayoutBuilder 尺寸上报只更新 surface/viewport，不调用 `_wake`；`SurfaceSlot` 重建/尺寸变化也不触发 render；旋转后标尺缓存 key 还不含宽度（见 P2-1）。可能回到旧帧/空白/单侧网格缺失，直到下一次触摸/播放。
- 建议：`resumed` 与尺寸/方向变化在 mounted 时 `_wake`；真机对比 Android/iOS 空闲切回/旋转/分屏；并把标尺缓存失效纳入。

### 4.3 P2/P3 摘要

- **P2-1 标尺/网格缓存 key 缺拍号/PPQ/画布宽度**：`_maybeRefreshRuler` key 只有 mode/ppu/scrollX/panelW（`studio_shell.dart:444-499`），插入拍号、改默认拍号、PPQ 缩放、旋转后不重算；建议纳入 doc/grid revision + logical width，或 Rust 输出 grid revision。
- **P2-2 AM `selected_ticks` 双份且不失效**：Rust `scene.automation_panel.selected_ticks` 与 Dart `_selectedTicks` 两份；AM 收起 `dispose` 不清 Rust，Conductor Tempo 重新展开 target 相同会恢复旧选区；撤销/文档替换后选区不按新锚点校正，shape 面板按旧选区计数/落点。
- **P2-3 Conductor Tempo AM 操作无分支**：同 D9；Dart 菜单亮但 Rust no-op。
- **P2-4 保存超时/生命周期状态机不完整**：20s `_savingTimer` 只清 `_saving`，不 `_finishSaveWait(false)` 也不 `saveProjectAbort`，会卡死 `_saveCompleter`；`resumed` 在 Android 复制回调前无条件清 `_saving` 允许重入保存；OHOS 旧字符串 fallback 可误认新请求。
- **P2-5 `doc_job` 丢闭包结果 + 归还文档不校验身份**：run 返回 `false` 仍置 state=2（Dart 视为成功）；worker 完成无条件 `scene.document = Some(doc)`，若期间加载/新建替换文档会被旧文档覆盖（静态竞态，需确定性 job barrier 测试）。
- **P2-6 新建工程 200ms 旧轨窗口**：`_newProjectAfterConfirm` 不立即 `_refreshDocumentMeta/_readDocState`，最长 200ms 仍显示旧 `_tracks/_eventRows/_loop`，可向新文档发旧行索引。
- **P2-7 picker 意图标志泄漏**：取消/拒绝选择器后 `_pickingForImport/_pickingCover` 可能保持 true；之后从音乐库打开 `.yin` 被误判为导入 MIDI/设封面。建议意图 token 化并统一消费重置；三端补 cancel 事件。
- **P2-8 AM 力度栏刷子/橡皮空白拖动失效 + AM 手势无外部 cancel**：见 D12/G9；AM 内部状态不在 shell reset/pause 范围。
- **P2-9 AM 拖动/命中每事件 O(E) 全 lane 扫描**：`_handlePanUpdate` 全量 `lane.points`；`_hitAnchor`/`_snapSelectionToGrid`/`_finishMarquee` 线性扫描；建议按 tick 二分/可见窗口/选中集合。
- **P2-10 覆盖层/设置页下 ticker 常转 + 每帧 FFI 堆分配 + 200ms 任务轮询**：空闲停帧判断在 `if (!coveredByRoute)` 内导致覆盖层下不停止；`_updateTimecode` 每帧无条件 `barBeatText` 堆分配；`_readTasks` 每 200ms 解析 5 份任务 JSON；`autosaveTick` 200ms 调用。
- **P2-11 设置页 pause 开关不读回**：`audioSettingsJson` 有 `pause_on_home/pause_on_exit`，`_loadAudioSettings` 没读，显示与持久化相反，需要点两次才关闭；设置变更也缺 wake 通道。
- **P3**：`MarkerLayer` 拖动取消缺 `onHorizontalDragCancel`，pill 残留在旧拖动位置；`recent_rename/remove` 失败无提示；`_arrLastTap` 切视图不清可跨视图命中双击；`_setDisplayTrack` 切回全轨会清当前单位选区（产品需确认）；AM `_handlePanCancel` 后 await 模态操作未校验目标是否仍存在；工具栏旧双槽链路仍可清理。

## 五、触控物理行为与操作成本汇总

- **缩放**：`PinchZoom` 每帧用半间距比值更新 `viewportGesture`；结果依赖事件采样次数（同总倍率不同 move 次数累计舍入不同，见既有 P1），且 `shell_input.dart:221-235` 每次 `hDelta/vDelta` 分别调用 FFI 并重复 `_wake`，采样次数直接影响视口/帧率。
- **自动滚动**：`tick_scroll` 每帧固定像素（横向上限 30，纵向无同限）不乘帧 dt；刷新率越高越快的风险（除 G2 零位移）；指针贴边静止即可持续消耗渲染帧。
- **惯性**：队列/速度依赖 Flutter 事件采样；G7 取消后仍启动 fling。
- **刷子去重**：`edit/preview.rs:987-1016` 每格 `Vec::contains` 且每次重建全部 ghost，O(C²) 行为；Release 实测 16000 格单次更新约 31ms（用户报告），值得在触控专项修复阶段改为 HashSet/有序索引 + 增量 ghost。
- **AM 热路径**：每指针事件 O(E) 全 lane 扫描（P2-9）；AM 全屏布局与顶栏标尺/工具坞布局问题仍需 UI 阶段处理（旧报告 P1）。
- **操作成本表（旧报告）**：AR 双击进 PR 2 次落指且无同轨检查；PR 切工具 2 次点按（往返 4 次）；切轨需顶栏 popup 并构造全 T 条目；预设量化/展开 AM/撤销成本各不同；AM 全屏工具坞被裁需先缩小 AM；这些是后续 UI/工作流专项的度量基线，不应在触控修复中顺手大改布局。

## 六、根因归纳与建议修复顺序

### 6.1 四个系统性根因

1. **手势生命周期不唯一**：Raw Listener、Tap、Scale、LongPress、DragGestureRecognizer 各自终结；accepted drag cancel 走 End；外部命令（顶栏/侧栏/AM/标尺/后台）没有统一取消广播；多个子表面各自保存预览/提交状态。
2. **对象身份仍依赖坐标/显示序号**：`(track, tick, key)`、显示 lane 下标、`track_selected` 空=全轨、AR 事件 tick 唯一不变量没有在所有写路径落实；异步物化只做几何比较。
3. **状态机缺少显式结果/身份**：归档轮询无session状态门闩；保存超时/恢复不推进请求；项目加载失败不清理 ticker 标志；doc_job 不校验文档身份；最近重命名不迁移身份。
4. **渲染/场景状态变更没有单一通知通道**：大量入口直接改 Rust/Flutter 状态但漏 `_wake`、漏标尺缓存失效、覆盖层不停帧。

### 6.2 建议批次（按用户“先数据误改，再统一手势，再架构和手感”）

1. **止血数据误改（P0，单独小提交）**：
   - 铅笔轻点单入口（D1 + 既有 P0）；事件列表按 id 改/删（D2）；
   - AM/已有拖拽取消不提交（G1）；MultiFinger `_starts` 清理（G3）；跨输入表面取消旧 DragState（G4）；
   - Master 橡皮无目标拒绝（既有 P0）；同起点重音按 id 命中（既有 P0）；AM 力度横线不退回整笔（既有 P0）；
   - 压缩包转圈/密码框死循环（S1/S2 先修局部 bug，避免用户卡死）。
2. **编辑身份统一（P0/P1）**：
   - 为移动端所有删除/移动/试听/力度/事件列表/网格切割/粘贴/人性化/AR 自动化建立稳定 id 与 lane 身份接口（D2/D3/D4/D6/D7/D11 等）；
   - 同 tick 自动化冲突统一合并函数；选区修订号/异步物化失效；`track_selected` 生命周期或废弃。
3. **统一手势会话状态机**：
   - 建立按 pointer 序列的 `GestureSession`（down/move/up/cancel/slop/pointerCount、编辑归属、提交/取消、外部 cancel token）；
   - 把 AM/标尺/Marker/EventRows/ToolDock/顶栏命令都接入统一 cancel/wake；修复 G1–G9 与既有 10 项；自动滚动/缩放按时间与真实位移计算；为 StudioShell 引入可注入 `ShellBackend` 做组合回归。
4. **Shell 状态机与技术债（P1）**：
   - 压缩包控制器化（S1/S2/S3），加载 finally（S6）；
   - 统一 `_wake`/scene revision + 标尺缓存 key（S5/P2-1/S8）；
   - 最近重命名身份方案（先禁当前项或全链路迁移 S4）；保存状态机/超时/resumed（P2-4）；doc_job 结果与文档身份校验（P2-5）；OHOS 协议（S7）；
   - 新工程同步刷新、picker token、设置回读。
5. **体验/性能（P2/P3，不先做大 UI 重构）**：
   - AM 锚点/力度命中按稳定目标与二分/窗口索引（P2-9）；AM 选区单一权威（P2-2）；Tempo 分支（D9/P2-3）；设置/覆盖层 ticker 停止、时间码缓存、任务轮询降频（P2-10）；
   - 刷子 O(C²) 去重/增量 ghost；AM 全屏布局与工具坞裁切留 UI 专项；
   - Marker 取消、`_arrLastTap`、recent 失败提示、旧双槽清理等 P3。

## 七、验证与测试缺口

必须补的回归能力：

1. **可注入 `ShellBackend`**：目前 `StudioShell` 与 6 个 mixin 直接引用 FFI final 绑定，无法稳定做 widget 测试；先抽出视图/场景命令、snapshot/overlay/lanes/eventRows/loop/tasks 读取与 `renderFrame/_wake` 计数，再用 fake backend 测顶栏/AM/归档/保存/生命周期。
2. **手势组合 test harness**：真实 `RawGestureDetector` + `GestureDetector` + `Listener` 嵌套；覆盖 down→up→tap、down→cancel、两指→一掌、长按→取消、越过 slop 后取消、第二指点顶栏、AM 各工具矩阵；每次断言编辑提交次数、undo 栈、音符 identity、试听 stop、轨道顺序、视图/惯性停止。
3. **Rust 确定性测试**：事件列表按 id 引用；同一 tick 自动化合并；网格切割成员范围；人性化后选区；物化修订号；批次表达式溢出；粘贴轨道校验；Tempo AM 分支；`doc_job` 结果与替换竞态；`recent_rename` 身份。
4. **真机/平台验收**：Android/iOS/OHOS 分别验证指针取消、切后台/来电、旋转/分屏恢复、系统返回手势、压缩包慢/加密、SAF 保存慢/超时、最近重命名。模拟器和组件测试只作为功能证据，不代替真机触觉/时序。

## 八、验证边界

- 所有探针在仓库外只读执行，未改产品代码、未加载用户工程；Rust 探针使用独立内存模型，Flutter 探针使用 `flutter_test` 组件/原样复制的面板与真实/隔离 FFI。
- 未验证：真实设备触控与指针取消时序、GPU/音频听感、Android/iOS/OHOS 完整平台文件选择器、真实 StudioShell 全量手势竞技场、长时间播放/性能。凡涉及“真机/平台回调”的结论已在各条标明，后续 commit 必须按实测结果更新状态。
- 既有测试通过不等于这些路径已覆盖：现有 `flutter/test` 仅有 `multi_finger_gesture_test.dart`（基础双/三指轻点、三指滑动）与 `pinch_zoom_test.dart`（纯算法），没有 StudioShell 级回调顺序、取消语义、跨表面失效、归档/保存状态机测试。

## 九、后续修复进展（2026-12-24）

上述 P0/P1 条目已按“先数据误改、再统一手势、再 Shell 状态机”的顺序提交修复（基线仍为 `5d0fd0c7`，最新提交见 `git log --oneline 5d0fd0c7..`）。代码层面的修复状态：

- **数据误改 P0**：铅笔轻点单入口、双指回单指不重入编辑、Master 轨橡皮不退化全轨、同起点重音点删/试听按 id、AM 力度横线按 id、事件列表按 id 改删、AR 自动化同 tick 合并、网格切割按选区成员、人性化选区跟随、异步物化不覆盖新选区、事件列表自动化值双向修改并保留形状、AM/标尺/LOOP/Marker 拖拽与长按取消不提交、停手不自动滚动、橡皮用内容锚点、捏合缩放按绝对总倍率。
- **Shell P0/P1**：压缩包转圈路由可关闭、密码框单例停止循环、取消/失败打开压缩包不改当前工程、当前工程禁止在最近列表重命名（完整平台身份迁移留待统一方案）、缺失 `_wake` 的入口补齐、加载失败复位 `_loadUiSettled`、恢复前台与尺寸变化唤醒、OHOS 保存按 `projectPath` 身份并回传 `requestId/newPath` 与独立临时路径。
- **仍需真机/平台确认**：取消事件时序（Android/iOS/OHOS 系统返回手势、来电、后台）、旋转分屏恢复、OHOS `DocumentViewPicker` URI 写回与事件时序、AM 全屏/横屏布局和真实触感。对应条目继续保持“未在真机验证”的边界，不将组件/单测结果等同于真机通过。
- **自动化验证**：`cargo test -p yinhe-types -p yinhe-core -p yinhe-editor-core -p yinhe-mobile-core -p yinhe-flutter --lib`、相关 `cargo clippy --all-targets -- -D warnings`、`cargo fmt --all -- --check`、`flutter test --no-pub`、`flutter analyze --no-pub` 与 `cargo xtask app`；新增回归覆盖以各条目提交记录中的测试名为准。

## 十、P2/P3 修复进展（2026-12-24）

P2/P3 已按“数据正确性/后台任务竞态 → Shell 状态与协议 → 性能与收尾清理”分批提交，基线仍为 `5d0fd0c7`，提交列表见 `git log --oneline 613c62f2..`。代码层面的处理结果：

- **P2 数据与任务正确性**：
  - D10：批量 Tick 保留原 gate 并夹到 `u32::MAX - len`，Gate 按剩余上限夹紧且保证 `end > start`；搬运/复制/排列/铅笔拖动等 `start + len` 路径统一防溢出，补极大值与 undo/redo 回归。
  - D11：跨轨粘贴校验目标轨存在且 `can_hold(Notes)`，越界或 Folder/Audio/Master 目标跳过。
  - D9/P2-3：Conductor Tempo 的选区删除/翻转/重复与批量处理统一落到 `conductor.tempo`，批量按 BPM 显示值域计算。
  - P2-5：`doc_job` 状态 JSON 增加 `applied`，闭包返回 false 不再被当成已应用；启动任务记录 `model_epoch`，归还文档前校验身份，任务期间打开/新建文档时丢弃旧文档与旧结果并报错。
  - G7/G8：PointerCancel 后的 ScaleEnd 不再启动惯性；AR 拖轨落到添加音轨占位行时夹到末轨并与高亮一致。
- **P2 AM/性能**：
  - P2-2：AM 收起 dispose 清空 Rust 选区；文档替换清 `selected_ticks`/ghost；lanes/轨道变化时按当前锚点校正 Dart 选区并同步 Rust；Rust `set_automation_selection` 过滤当前 lane 不存在的 tick。
  - G9/P2-8：Shell 增加 `_amCancelTick` 外部打断信号，顶栏/侧栏/切轨/切工具/撤销重做等取消 AM 活动手势；销毁时取消监听。
  - P2-9：AM 锚点命中先换算 24px tick 窗口再二分；拖动预览/提交只遍历选中锚点集合；框选只扫区间内锚点。
  - 自动滚动速度按帧 dt 计算（Rust 边缘自动滚动与标尺拖动）；刷子改用 HashSet 去重并增量追加 ghost/覆盖层，不再每次重建整份数组。
  - P2-1：标尺/网格缓存 key 纳入 PPQ、画布宽度、文档代次与默认拍号。
  - P2-10：路由/设置页覆盖时同样执行空闲停帧检查，并通过路由 `secondaryAnimation` dismissed 重新唤醒；时间码缓存 tick/秒/拍号/PPQ/文档代次；任务列表与 autosave 降至 500ms 轮询。播放中仍保留帧驱动以同步时间码与自动暂停。
  - P2-11：设置页加载设置时回读 `pause_on_home`/`pause_on_exit`。
- **P2 Shell 状态机**：
  - P2-4：`_armSaveTimeout` 超时只对当前 requestId 生效，abort 并释放 `_saveCompleter`/保存圆环并提示失败；保存复制进度事件延长计时；切后台暂停计时、resumed 按待确认请求重启而不是无条件清 `_saving`；移除缺 requestId 的旧字符串兜底。
  - P2-6：新建工程后立即 `_refreshDocumentMeta()`，不再等待 200ms generation 轮询。
  - P2-7：`_clearPickerIntent` 在取消/拒绝/异常/其他打开入口清理导入/封面意图；Android/iOS/OHOS 选择器取消回 `onFilePickCancelled`。
- **P3 收尾**：
  - MarkerLayer 的水平拖动取消与长按取消已在前一轮 `d0930305` 覆盖，本轮核对保留。
  - 最近列表移除/重命名失败显示提示；AR 双击缓存 `_arrLastTap` 在切视图/切轨/外部命令时清理；`set_display_track` 收窄到具体轨时清选区、切回全轨保留当前选区；AM 异步菜单/确认/形状/批量操作 await 后校验目标 epoch；清理 TopBar 未使用的双工具槽参数与 Shell 旧状态链路。

**本轮未覆盖/仍待验证**：

- Android/iOS/OHOS 原生改动（选择器取消事件）未在本机构建 APK/IPA/HAP，未真机验证；保存超时/后台切换、路由覆盖唤醒、AM 外部打断、标尺缓存刷新与刷子真实手感仍需真机验收。
- 时间码在播放期间仍随帧更新（按显示值变化触发 FFI 格式化）；覆盖层下播放时仍保留 ticker 以避免自动暂停/时间码落后。
- 自动化验证：`cargo fmt --all -- --check`、`cargo test -p yinhe-editor-core -p yinhe-mobile-core`、`cargo clippy -p yinhe-types -p yinhe-core -p yinhe-editor-core -p yinhe-mobile-core -p yinhe-flutter --all-targets -- -D warnings`、`flutter test --no-pub`（全部通过）、`flutter analyze --no-pub`；新增 Rust 集成测试文件 `automation_tempo.rs`、`display_track_selection.rs`、`doc_job_race.rs` 及 Flutter `automation_index_test.dart`。
