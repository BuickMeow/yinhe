# 真实桌面 UI 手势 / 快捷键 Tracy 采集流程

本文件用于补齐 headless 生产调度基准无法覆盖的**真实前台桌面 UI**验收。
当前环境无法代替用户做真实触控板/鼠标/快捷键交互，因此以下步骤需要在本机
桌面会话中人工执行一次，并把 `.tracy`/CSV 与操作记录发回分析。

## 1. 构建普通 release 与 Tracy release

```sh
# 普通 release（无 Tracy，用于与历史版本交替测真实桌面手感）
cargo xtask app
cp -R target/release/bundle/osx/Yinhe.app /tmp/Yinhe-release.app

# Tracy release（本地测试用 .app，不签名/不打 dmg）
cargo xtask app --tracy
cp -R target/release/bundle/osx/Yinhe.app /tmp/Yinhe-tracy.app
```

Tracy 版启动时已由 `src/main.rs` 自动调用 `tracy_client::Client::start()`，
只监听本机 `127.0.0.1:8086`（`only-localhost` + `ondemand`）。确认版本：

```sh
/tmp/Yinhe-tracy.app/Contents/MacOS/yinhe-egui --version
```

## 2. 采集命令

建议每类场景单独起一次采集，尽量在启动应用**之前**启动 capture：

```sh
mkdir -p ~/yinhe-tracy
tracy-capture -o ~/yinhe-tracy/single_note.tracy -s 90
# 看到 capture 进入监听后，在另一个终端启动：
open -a /tmp/Yinhe-tracy.app
# 或用控制台观察日志：
# /tmp/Yinhe-tracy.app/Contents/MacOS/yinhe-egui
```

操作完成后按 Ctrl-C 停止 capture（或等 `-s` 秒自动结束）。若需要 Tracy GUI
交互查看，可用同版本 Tracy Profiler 连接 `127.0.0.1:8086`，但验收以
`tracy-capture` 生成的 `.tracy` 文件及 `tracy-csvexport` 导出为准。

导出 CSV：

```sh
tracy-csvexport ~/yinhe-tracy/single_note.tracy > ~/yinhe-tracy/single_note.csv
```

## 3. 统一工程与视口设置

使用同一个真实大工程（建议 `[LC] (Original) Broken World 44,444,444 Notes =).yin`
或同规模工程），保证每类场景开始前：

1. PR 视图为横向，**关闭 LOD**，Raw 原始层；固定窗口大小与显示缩放。
2. 视口停在同一个可复现位置（例如第 253 小节附近，`ppu ≈ 0.0694`，
   可见约 69 万音符）；不要改变主题/轨道颜色/音色库。
3. 关闭音频播放（或全程保持同一停止状态），避免音源差异。
4. 先等待画面停稳 2 秒再开始操作；每类场景操作序列保持一致。

## 4. 必测场景（每项独立采集）

对以下每项分别在**普通 release**和**Tracy release**执行，并记录操作时刻：

1. **Undo 前后完全相同滚动（严格 A/B）**：
   - 鼠标/触控板记录从视口 A 向右滚动 12 帧、再向左回 A 的相同轨迹；
   - 无编辑时执行一次并保存屏幕录制/帧时间；
   - 单音符改 gate → Undo → 立即重复**同一**滚动轨迹；
   - Undo 后等待停稳 → 重复同一轨迹；
   - Undo 后取消选区 → 重复同一轨迹；
   - Redo → 重复同一轨迹；
   - 连续 Undo/Redo 2 次后 → 重复同一轨迹。
2. **3000 音符选区**：框选约 3000 音符，改力度/移动，Undo/Redo 后按上面轨迹滚动。
3. **复杂显式成员选区**：先框选大矩形再排除部分成员（成员态），重复编辑/Undo/滚动。
4. **跨键移动**：拖动一个音符跨键，Undo/Redo 后滚动。
5. **删除/恢复**：删除单音符，Undo 恢复，滚动。
6. **缩放**：对同一选区缩放视图（只改 ppu），再 Undo 后重复相同缩放/滚动轨迹。
7. **单轨场景**：只显示一条有密集音符的轨道，打开该工程，记录首次可见/可编辑；
   改 gate、Undo/Redo、捏隐藏/恢复、隐藏该轨再显示、切到另一条轨；再与全轨对照。
8. **斜向/纵向滚动**：触控板同时横向+纵向移动，以及纯纵向移动，观察是否仍整帧重绘。
9. **隐藏音符手势**：框选数千音符拖动（隐藏/恢复），观察提交帧上传量和卡顿。
10. **Raw 高负载翻页**：Page Down/Up 跨越整屏，连续滚轮/播放跟随。

## 5. 需要记录的指标与日志

请同时保存：

- 普通 release：录屏或逐帧时间（至少记录操作到画面正确的肉眼延迟、卡顿次数）。
- Tracy release：`.tracy` 文件 + `tracy-csvexport` CSV；重点看：
  `PR::Frame`、`PR::Upload`、`PR::PartialRefresh`、`PR::PlanHorizontal`、
  `PR::DrawRects`、`PR::DrawDetail`、`PR::VisibleWork`、`PR::DevicePoll`、
  `GPU::Submit`、`Edit::PushUndo`、`Edit::Undo`、`Edit::Redo`。
- 应用内如有 `YIN_PERF=1` 输出可一并收集：
  `YIN_PERF=1 /tmp/Yinhe-tracy.app/Contents/MacOS/yinhe-egui 2> ~/yinhe-tracy/perf.log`。

> 说明：headless 基准中的 16ms 输入节拍/调度结果仅用于生产调度器回归，不能
> 当作真实桌面 FPS 或触控板手感验收；真实前台交互轨迹必须由上述桌面会话采集。
