part of '../ffi.dart';

typedef AddTracksNative = ffi.Int32 Function(
  ffi.Int32,
  ffi.Int32,
  ffi.Int32,
  ffi.Int32,
);
typedef AddTracksDart = int Function(int, int, int, int);

/// 新建 MIDI 轨（cycle=1：同 port 内循环通道）。
final AddTracksDart addTracks = bridge
    .lookupFunction<AddTracksNative, AddTracksDart>('yinhe_add_tracks');

/// 编辑音轨信息（名称/端口/通道 + 通道默认乐器）。
final SetTrackInfoDart setTrackInfo = bridge
    .lookupFunction<SetTrackInfoNative, SetTrackInfoDart>(
      'yinhe_set_track_info',
    );

typedef InsertAutomationNative = ffi.Int32 Function(
  ffi.Int32,
  ffi.Int32,
  ffi.Double,
  ffi.Int32,
  ffi.Double,
);
typedef InsertAutomationDart = int Function(int, int, double, int, double);

/// 长按"插入"自动化事件（value 为显示值：PB/CC/RPN 原始值域，Tempo 为 BPM）。
final InsertAutomationDart insertAutomation = bridge
    .lookupFunction<InsertAutomationNative, InsertAutomationDart>(
      'yinhe_insert_automation',
    );

typedef InsertAutomationPointNative = ffi.Int32 Function(
  ffi.Int32,
  ffi.Int32,
  ffi.Double,
  ffi.Int32,
  ffi.Double,
  ffi.Double,
);
typedef InsertAutomationPointDart = int Function(
  int,
  int,
  double,
  int,
  double,
  double,
);

/// 铅笔点按插入自动化锚点：值/容差均为显示值域；落在线段容差内按曲线
/// 分割/Step/线性规则保持形状并合成一笔 undo。
final InsertAutomationPointDart insertAutomationPoint = bridge
    .lookupFunction<InsertAutomationPointNative, InsertAutomationPointDart>(
      'yinhe_insert_automation_point',
    );

typedef SetVelocityNoteNative = ffi.Int32 Function(
  ffi.Uint32,
  ffi.Int32,
  ffi.Double,
  ffi.Int32,
  ffi.Double,
);
typedef SetVelocityNoteDart = int Function(int, int, double, int, double);

/// 按音符 id 精确设置力度（移动端力度 marker 拖动松手）。成功 1。
final SetVelocityNoteDart setVelocityNote = bridge
    .lookupFunction<SetVelocityNoteNative, SetVelocityNoteDart>(
      'yinhe_set_velocity_note',
    );

typedef AutomationCopyNative = ffi.Int32 Function();
typedef AutomationCopyDart = int Function();

/// 复制当前 AM lane 选中的锚点。
final AutomationCopyDart automationCopy = bridge
    .lookupFunction<AutomationCopyNative, AutomationCopyDart>(
      'yinhe_automation_copy',
    );

typedef AutomationShapeJsonNative = ffi.Pointer<Utf8> Function();
typedef AutomationShapeJsonDart = ffi.Pointer<Utf8> Function();

/// 当前 AM lane 的锚点插值状态 + 预设列表（JSON）。
final AutomationShapeJsonDart automationShapeJson = bridge
    .lookupFunction<AutomationShapeJsonNative, AutomationShapeJsonDart>(
      'yinhe_automation_shape_json',
    );

typedef AutomationApplyShapeNative = ffi.Int32 Function(ffi.Int32);
typedef AutomationApplyShapeDart = int Function(int);

/// 应用锚点插值形状（0=Step，1=线性，2..=25=缓动预设）。
final AutomationApplyShapeDart automationApplyShape = bridge
    .lookupFunction<AutomationApplyShapeNative, AutomationApplyShapeDart>(
      'yinhe_automation_apply_shape',
    );

typedef AutomationClipboardEmptyNative = ffi.Int32 Function();
typedef AutomationClipboardEmptyDart = int Function();

/// AM 锚点剪贴板是否为空（1 = 空）。
final AutomationClipboardEmptyDart automationClipboardEmpty = bridge
    .lookupFunction<
      AutomationClipboardEmptyNative,
      AutomationClipboardEmptyDart
    >('yinhe_automation_clipboard_empty');

typedef AutomationPasteNative = ffi.Int32 Function(ffi.Double);
typedef AutomationPasteDart = int Function(double);

/// 把 AM 锚点剪贴板粘贴到当前 lane（首个锚点对齐 tick）。
final AutomationPasteDart automationPaste = bridge
    .lookupFunction<AutomationPasteNative, AutomationPasteDart>(
      'yinhe_automation_paste',
    );

typedef DisplayValueNative = ffi.Double Function(
  ffi.Int32,
  ffi.Int32,
  ffi.Double,
  ffi.Int32,
);
typedef DisplayValueDart = double Function(int, int, double, int);

/// 该位置当前显示值（无历史值返回 NaN）。
final DisplayValueDart automationDisplayValue = bridge
    .lookupFunction<DisplayValueNative, DisplayValueDart>(
      'yinhe_automation_display_value',
    );

typedef MoveAutomationAnchorsNative = ffi.Int32 Function(
  ffi.Int32,
  ffi.Int32,
  ffi.Pointer<ffi.Double>,
  ffi.Uint32,
);
typedef MoveAutomationAnchorsDart = int Function(
  int,
  int,
  ffi.Pointer<ffi.Double>,
  int,
);

final MoveAutomationAnchorsDart _moveAutomationAnchors = bridge
    .lookupFunction<MoveAutomationAnchorsNative, MoveAutomationAnchorsDart>(
      'yinhe_move_automation_anchors',
    );

typedef AutomationLineNative = ffi.Int32 Function(
  ffi.Int32,
  ffi.Int32,
  ffi.Int32,
  ffi.Double,
  ffi.Double,
  ffi.Double,
  ffi.Double,
);
typedef AutomationLineDart = int Function(
  int,
  int,
  int,
  double,
  double,
  double,
  double,
);

/// AM 直线：按 PR 量化在起止点之间插入自动化锚点（值 0..1 归一化）。
final AutomationLineDart automationLine = bridge
    .lookupFunction<AutomationLineNative, AutomationLineDart>(
      'yinhe_automation_line',
    );

typedef EnsureAutomationLaneNative = ffi.Int32 Function(
  ffi.Int32,
  ffi.Int32,
  ffi.Int32,
);
typedef EnsureAutomationLaneDart = int Function(int, int, int);

/// 确保自动化 lane 存在（kind/number 与插入自动化一致）。
final EnsureAutomationLaneDart ensureAutomationLane = bridge
    .lookupFunction<EnsureAutomationLaneNative, EnsureAutomationLaneDart>(
      'yinhe_ensure_automation_lane',
    );

/// 批量移动自动化锚点：`moves = (oldTick, newTick, 归一化值)`，一笔一个 undo。
int moveAutomationAnchors(
  int track,
  int laneIndex,
  List<(int, int, double)> moves,
) {
  if (moves.isEmpty) {
    return 0;
  }
  final ptr = calloc<ffi.Double>(moves.length * 3);
  try {
    for (var i = 0; i < moves.length; i++) {
      ptr[i * 3] = moves[i].$1.toDouble();
      ptr[i * 3 + 1] = moves[i].$2.toDouble();
      ptr[i * 3 + 2] = moves[i].$3;
    }
    return _moveAutomationAnchors(track, laneIndex, ptr, moves.length * 3);
  } finally {
    calloc.free(ptr);
  }
}

typedef DeleteAutomationAnchorsNative = ffi.Int32 Function(
  ffi.Int32,
  ffi.Int32,
  ffi.Pointer<ffi.Uint32>,
  ffi.Uint32,
);
typedef DeleteAutomationAnchorsDart = int Function(
  int,
  int,
  ffi.Pointer<ffi.Uint32>,
  int,
);

final DeleteAutomationAnchorsDart _deleteAutomationAnchors = bridge
    .lookupFunction<DeleteAutomationAnchorsNative, DeleteAutomationAnchorsDart>(
      'yinhe_delete_automation_anchors',
    );

/// 删除指定 tick 的自动化锚点（单击删除），一笔一个 undo。
int deleteAutomationAnchors(int track, int laneIndex, List<int> ticks) {
  if (ticks.isEmpty) {
    return 0;
  }
  final ptr = calloc<ffi.Uint32>(ticks.length);
  try {
    for (var i = 0; i < ticks.length; i++) {
      ptr[i] = ticks[i];
    }
    return _deleteAutomationAnchors(track, laneIndex, ptr, ticks.length);
  } finally {
    calloc.free(ptr);
  }
}

/// 标尺标签（marker）JSON。
final CStrDart markersJson = bridge.lookupFunction<CStrNative, CStrDart>(
  'yinhe_markers_json',
);

typedef InsertSigNative = ffi.Int32 Function(ffi.Double, ffi.Int32, ffi.Int32);
typedef InsertSigDart = int Function(double, int, int);

/// 在 conductor 指定 tick 插入拍号（分子 + 分母 2 次幂）。
final InsertSigDart insertTimeSig = bridge
    .lookupFunction<InsertSigNative, InsertSigDart>('yinhe_insert_time_sig');

/// 在 conductor 指定 tick 插入调号（主音 0=C..11=B；scale 0=大调 1=小调）。
final InsertSigDart insertKeySig = bridge
    .lookupFunction<InsertSigNative, InsertSigDart>('yinhe_insert_key_sig');

/// 删除音轨（连同其音符；一步一 undo）。
final IntArgDart deleteTrack = bridge.lookupFunction<IntArgNative, IntArgDart>(
  'yinhe_delete_track',
);

typedef TickToSecondsNative = ffi.Double Function(ffi.Double);
typedef TickToSecondsDart = double Function(double);

typedef StrToIntNative = ffi.Int32 Function(ffi.Pointer<Utf8>);
typedef StrToIntDart = int Function(ffi.Pointer<Utf8>);

typedef IntCStrCStrNative = ffi.Int32 Function(
  ffi.Pointer<Utf8>,
  ffi.Pointer<Utf8>,
);
typedef IntCStrCStrDart = int Function(ffi.Pointer<Utf8>, ffi.Pointer<Utf8>);

typedef EventsJsonNative = ffi.Pointer<Utf8> Function(
  ffi.Double,
  ffi.Int32,
  ffi.Int32,
  ffi.Uint32,
);
typedef EventsJsonDart = ffi.Pointer<Utf8> Function(double, int, int, int);

/// 界面语言设置（system/zh/en）。
final CStrDart uiLanguage = bridge.lookupFunction<CStrNative, CStrDart>(
  'yinhe_ui_language',
);

/// 设置界面语言并持久化。
final CStrArgDart setUiLanguage = bridge
    .lookupFunction<CStrArgNative, CStrArgDart>('yinhe_set_ui_language');

/// 界面主题（light/dark）。
final CStrDart uiTheme = bridge.lookupFunction<CStrNative, CStrDart>(
  'yinhe_ui_theme',
);

/// 设置界面主题并持久化（会同步 wgpu 主题）。
final CStrArgDart setUiTheme = bridge
    .lookupFunction<CStrArgNative, CStrArgDart>('yinhe_set_ui_theme');

/// 只刷新 wgpu 主题（1=dark），启动时同步用。
final IntArgDart setTheme = bridge.lookupFunction<IntArgNative, IntArgDart>(
  'yinhe_set_theme',
);

/// 事件列表 JSON（从 from_tick 起，最多 limit 条；track -1 = 全部）。
/// 返回 `{"total":N,"rows":[...],"next":{tick,skip}|null}`。
final EventsJsonDart eventsJson = bridge
    .lookupFunction<EventsJsonNative, EventsJsonDart>('yinhe_events_json');

/// 删除事件行（JSON）。
final CStrArgDart eventDelete = bridge
    .lookupFunction<CStrArgNative, CStrArgDart>('yinhe_event_delete');

typedef EventUpdateNative = ffi.Int32 Function(
  ffi.Pointer<Utf8>,
  ffi.Double,
  ffi.Double,
);
typedef EventUpdateDart = int Function(ffi.Pointer<Utf8>, double, double);

/// 修改事件行：音符 = (力度, 结束 tick)；自动化 = 显示值。
final EventUpdateDart eventUpdate = bridge
    .lookupFunction<EventUpdateNative, EventUpdateDart>('yinhe_event_update');

/// 修改标签文本。
final IntCStrCStrDart eventSetText = bridge
    .lookupFunction<IntCStrCStrNative, IntCStrCStrDart>('yinhe_event_set_text');

/// 粘贴事件行（source → target 的时间位置/音轨）。
final IntCStrCStrDart eventPaste = bridge
    .lookupFunction<IntCStrCStrNative, IntCStrCStrDart>('yinhe_event_paste');

/// 压缩包状态：0=无 1=打开中 2=就绪 3=需要密码 4=失败。
final ActionDart archiveStatus = bridge
    .lookupFunction<ActionNative, ActionDart>('yinhe_archive_status');

/// 压缩包信息 JSON（条目列表）。
final CStrDart archiveJson = bridge.lookupFunction<CStrNative, CStrDart>(
  'yinhe_archive_json',
);

/// 打开压缩包（后台，轮询 archiveStatus）。
final StrToIntDart archiveOpen = bridge
    .lookupFunction<StrToIntNative, StrToIntDart>('yinhe_archive_open');

/// 带密码打开压缩包。
final IntCStrCStrDart archiveOpenPassword = bridge
    .lookupFunction<IntCStrCStrNative, IntCStrCStrDart>(
      'yinhe_archive_open_password',
    );

/// 打开压缩包内第 index 个 MIDI 条目。
final IntArgDart archiveOpenEntry = bridge
    .lookupFunction<IntArgNative, IntArgDart>('yinhe_archive_open_entry');

typedef SelectionActionNative = ffi.Int32 Function(ffi.Int32, ffi.Int32);
typedef SelectionActionDart = int Function(int, int);

/// 框选批量操作（编号与桌面「操作」菜单一致）。
///
/// `scope`: 0 = 音符（PR/AR），1 = AM 当前 lane 的锚点。
final SelectionActionDart selectionAction = bridge
    .lookupFunction<SelectionActionNative, SelectionActionDart>(
      'yinhe_selection_action',
    );

typedef SelectAllNative = ffi.Int32 Function(ffi.Int32, ffi.Int32);
typedef SelectAllDart = int Function(int, int);

/// 全选：`scope` 0 = PR，1 = AR；`track < 0` = 全工程。
final SelectAllDart selectAll = bridge
    .lookupFunction<SelectAllNative, SelectAllDart>('yinhe_select_all');

typedef ClearSelectionNative = ffi.Int32 Function();
typedef ClearSelectionDart = int Function();

/// 清空音符/AR 选区；返回 1 = 原本有选区。
final ClearSelectionDart clearSelection = bridge
    .lookupFunction<ClearSelectionNative, ClearSelectionDart>(
      'yinhe_clear_selection',
    );

typedef SelectionRangeNative = ffi.Int32 Function(
  ffi.Pointer<ffi.Double>,
  ffi.Pointer<ffi.Double>,
);
typedef SelectionRangeDart = int Function(
  ffi.Pointer<ffi.Double>,
  ffi.Pointer<ffi.Double>,
);

final SelectionRangeDart _selectionRange = bridge
    .lookupFunction<SelectionRangeNative, SelectionRangeDart>(
      'yinhe_selection_range',
    );

/// 当前音符选区 tick 范围；无选区返回 null。
(double, double)? selectionRange() {
  final out = calloc<ffi.Double>(2);
  try {
    if (_selectionRange(out, out + 1) != 1) {
      return null;
    }
    return (out[0], out[1]);
  } finally {
    calloc.free(out);
  }
}

typedef HumanizeNative = ffi.Int32 Function(ffi.Uint32, ffi.Uint32, ffi.Uint32);
typedef HumanizeDart = int Function(int, int, int);

/// 人性化：时间/力度/时值三路随机偏差幅度。
final HumanizeDart humanize = bridge
    .lookupFunction<HumanizeNative, HumanizeDart>('yinhe_humanize');

typedef BatchEditNative = ffi.Int32 Function(
  ffi.Pointer<Utf8>,
  ffi.Pointer<Utf8>,
  ffi.Pointer<Utf8>,
  ffi.Pointer<Utf8>,
  ffi.Pointer<Utf8>,
);
typedef BatchEditDart = int Function(
  ffi.Pointer<Utf8>,
  ffi.Pointer<Utf8>,
  ffi.Pointer<Utf8>,
  ffi.Pointer<Utf8>,
  ffi.Pointer<Utf8>,
);

final BatchEditDart _batchEdit = bridge
    .lookupFunction<BatchEditNative, BatchEditDart>('yinhe_batch_edit');

/// 批量处理（音符）：每个字段一个表达式（`100` / `+2` / `x1.5` / `3/7`）。
int batchEdit(
  String velocity,
  String gate,
  String key,
  String tick,
  String stretch,
) {
  final v = velocity.toNativeUtf8();
  final g = gate.toNativeUtf8();
  final k = key.toNativeUtf8();
  final t = tick.toNativeUtf8();
  final s = stretch.toNativeUtf8();
  try {
    return _batchEdit(v, g, k, t, s);
  } finally {
    calloc.free(v);
    calloc.free(g);
    calloc.free(k);
    calloc.free(t);
    calloc.free(s);
  }
}

typedef AutomationBatchEditNative = ffi.Int32 Function(
  ffi.Pointer<Utf8>,
  ffi.Pointer<Utf8>,
);
typedef AutomationBatchEditDart = int Function(
  ffi.Pointer<Utf8>,
  ffi.Pointer<Utf8>,
);

final AutomationBatchEditDart _automationBatchEdit = bridge
    .lookupFunction<AutomationBatchEditNative, AutomationBatchEditDart>(
      'yinhe_automation_batch_edit',
    );

/// 批量处理（AM 当前 lane）：值与位置各一个表达式。
int automationBatchEdit(String value, String tick) {
  final v = value.toNativeUtf8();
  final t = tick.toNativeUtf8();
  try {
    return _automationBatchEdit(v, t);
  } finally {
    calloc.free(v);
    calloc.free(t);
  }
}
