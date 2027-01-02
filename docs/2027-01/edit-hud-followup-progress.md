# 桌面编辑 HUD 第二轮（F1～F6）实施进度

本轮起点：`6db3c3f5ef5e0e6376c0c57463b6847963958b26`（分支 `master`，规格提交后的实际 HEAD）
规格：`docs/2027-01/edit-hud-followup.md`；前序：[首轮进度](edit-hud-progress.md)、[原计划](edit-hud-plan.md)

## 开工状态

- 并行未提交/未跟踪内容（其他会话，禁止覆盖/纳入）：`TODOS.md`、`docs/2026-12/spec-mirinae-vision.md`、`docs/2026-12/spec-mirinae-vision-2.md`、`查AM力度部分ghost的绘制引擎.miora`。
- 本轮仅桌面端与必要共享核心；不改移动端，不改类人化试听策略与范围，不推送。
- 4 个只读调查子任务已核对：PR/HUD/滚动条输入顺序与 seek 链、Riff/时间渐变与任务容器、量化/切分算法与菜单/i18n 触点。

## 编号进度

| 编号 | 状态 | 提交 | 摘要 |
|---|---|---|---|
| F1 输入归属 | 通过（自动帧序列/状态）；未测（真实前台分离窗/播放听感） | `0420ecfca` | 按下归属跨帧保持；HUD/两轴滚动条松手不穿透；seek 纯函数边界验证 |
| F2 收起与动画 | 待实施 | - | - |
| F3 Riff 任务 | 待实施 | - | - |
| F4 时间渐变任务 | 待实施 | - | - |
| F5 选中音符量化 | 待实施 | - | - |
| F6 参数化切分 | 待实施 | - | - |

## F1 输入归属

- 提交：`0420ecfca`（`fix(PR): 修正 HUD 与滚动条松手穿透定位播放头`）。
- 旧版根因（通过阅读当前帧顺序确认）：PR `interaction::dispatch` 先于滚动条/HUD 运行；egui 在 release 帧把 `press_origin` 清为 `None`，旧 `hud_blocks_pointer` 在释放帧返回 false；`drag/interact.rs` 释放分支只用 `hover_pos` 写 `cursor_tick`，调用 `cursor_tick_from_click`（选择工具），滚动条/HUD 松手都落入该分支；下一帧 `audio_transport::interpolate_playback_cursor` 检测 cursor 差并发 `Seek`。
- 修复：`view_interaction` 保存跨帧 `PointerGesture {viewport, doc_id, owner(Hud/Canvas/Other), press_pos}`；`begin_pr_pointer_frame` 在 PR 帧首从原始按下事件判定归属（同帧按下松开取事件位置；HUD 用上一帧登记可见矩形；弹层/画布外为 Other；切文档/失焦/指针丢失把当前手势标为 Other 直到松开）；`interaction::dispatch` 与 `handle_input` 点击分支拒绝非画布归属；`hud_blocks_pointer` 使用归属而非 release 帧 press_origin；抽取 `playback_user_seek_sample` 为 Seek 判定纯函数。
- 回归：`cargo test -p yinhe-egui --bin yinhe-egui followup_input_tests`（4 passed：`hud_press_and_release_never_leaks_to_canvas_click_or_next_click`、`scrollbar_drag_released_over_pr_scrolls_without_seek`、`vertical_scrollbar_drag_released_over_pr_scrolls_without_seek`、`canvas_drag_crosses_hud_and_focus_loss_or_doc_switch_blocks_stale_release`）；`user_seek_sample_only_when_playhead_actually_changed`（1 passed）。测试帧经过 `begin_pr_pointer_frame`、实际 `interaction::dispatch`、真实 HUD `show_panel` 与滚动条 widget；断言 cursor_tick 未变（经由 Seek 纯函数判定不发命令）。
- 未测：真实前台主窗/分离窗目检、播放中人工听感/悬挂音（自动断言事件/光标边界）。未覆盖 Android/iOS。
