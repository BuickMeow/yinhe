import 'dart:async';
import 'dart:convert';
import 'dart:ffi' as ffi;

import 'package:ffi/ffi.dart';
import 'package:flutter/gestures.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/scheduler.dart';
import 'package:flutter/semantics.dart';
import 'package:flutter/services.dart';

import '../core/ffi.dart' as rust;
import '../core/snack.dart';
import '../core/edit_status.dart';
import '../core/multi_finger_gesture.dart';
import '../core/pinch_zoom.dart';
import '../core/platform_files.dart';
import '../core/pr_track_display.dart';
import '../dialogs/add_tracks_dialog.dart';
import '../dialogs/batch_edit_dialog.dart';
import '../dialogs/inputs.dart';
import '../widgets/automation_panel.dart';
import '../menus/canvas_menus.dart';
import '../widgets/sidebar.dart';
import '../widgets/tool_dock.dart';
import '../dialogs/insert_flow.dart';
import '../l10n.dart';
import '../l10n/app_localizations.dart';
import '../painters/long_press_indicator_painter.dart';
import '../painters/time_grid.dart';
import '../core/models.dart';
import '../core/snap_fields.dart';
import 'system_bars.dart';
import '../core/ui_settings.dart';
import '../widgets/event_rows_bar.dart';
import '../widgets/ruler_markers.dart';
import '../dialogs/archive_dialogs.dart';
import '../dialogs/autosave_recovery_dialog.dart';
import '../dialogs/event_list_dialog.dart';
import '../dialogs/export_dialogs.dart';
import '../dialogs/unsaved_dialog.dart';
import '../dialogs/progress_dialog.dart';
import '../dialogs/recent_files_dialog.dart';
import '../dialogs/project_defaults_dialog.dart';
import '../dialogs/project_dialog.dart';
import '../dialogs/midi_import_dialog.dart';
import '../dialogs/library_dialog.dart';
import '../dialogs/cover_dialog.dart';
import '../painters/painters.dart';
import '../widgets/ruler_play_button.dart';
import '../widgets/settings_view.dart';
import '../core/theme.dart';
import '../core/tools.dart';
import '../dialogs/track_info_dialog.dart';
import '../widgets/top_bar.dart';

part 'shell_core.dart';
part 'shell_document.dart';
part 'shell_transport.dart';
part 'shell_input.dart';
part 'shell_menus.dart';
part 'shell_build.dart';

const MethodChannel _channel = MethodChannel('yinhe/surface');

const int kViewArrangement = 0;
const int kViewPianoroll = 1;

/// 自动化面板顶部的拖拽手柄高度（逻辑像素，兼顾触屏命中）。
const double kAmHandleHeight = 26.0;

/// AR 轨道面板固定宽度（M/S 常驻）。
const double kArrPanelWidth = 134.0;

/// 自动化面板拖到低于此高度时，松手自动收起（带动画）。
const double kAmAutoCollapseHeight = 12.0;

/// 工作台壳：画布常驻，左侧抽屉菜单 + 顶部走带控制。
class StudioShell extends StatefulWidget {
  const StudioShell({super.key});

  @override
  State<StudioShell> createState() => _StudioShellState();
}

abstract class _ShellBase extends State<StudioShell>
    with SingleTickerProviderStateMixin, WidgetsBindingObserver {
  AppLocalizations get l => AppLocalizations.of(context);

  int? _textureId;

  /// AM 面板独立 wgpu 纹理。
  int? _amTextureId;
  Size? _reportedPixelSize;

  /// 最近一帧画布区（标尺上方、系统栏内）的逻辑宽高与 DPR：切换视图前用它
  /// 预先下发目标画布尺寸，保证 surface 尺寸和视图模式在同一帧生效。
  double _canvasAreaW = 0;
  double _canvasAreaH = 0;
  double _canvasDpr = 1;

  /// AM 独立纹理的物理尺寸（布局层上报，和 PR 的 setSize 同一策略）。
  Size? _reportedAmSize;

  /// 本帧待上报的纹理尺寸：布局阶段只登记，帧末统一发送。
  ({int w, int h, double lw, double lh})? _pendingCanvasSize;
  ({int w, int h})? _pendingAmSize;
  bool _surfaceSizeFlushScheduled = false;

  /// 侧栏（Scaffold drawer）的开关入口：顶栏菜单按钮与启动时打开。
  final GlobalKey<ScaffoldState> _scaffoldKey = GlobalKey<ScaffoldState>();

  int _viewMode = kViewArrangement;
  String? _fileName;

  /// 本次系统文件选择器是否用于「导入 MIDI」（onFilePicked 分流用）。
  bool _pickingForImport = false;

  /// 本次系统文件选择器是否用于「设置封面」。
  bool _pickingCover = false;

  void _clearPickerIntent() {
    _pickingForImport = false;
    _pickingCover = false;
  }

  /// 顶栏取消选区信号：AM 面板据此清空锚点选择。
  int _amDeselectTick = 0;

  /// 外部命令打断信号：AM 面板监听并中止当前拖动/长按。
  final ValueNotifier<int> _amCancelTick = ValueNotifier(0);

  /// AR 中点击进入 PR 的轨道（自动化栏/聚焦用）。
  int? _activeTrack;

  bool _playing = false;

  /// 时间码显示模式：false=秒数，true=小节.拍.tick（默认小节格式）。
  bool _timecodeBar = true;

  /// 音色库表修订号（设置页监听：选择/增删后重读列表）。
  final ValueNotifier<int> _sfRevision = ValueNotifier(0);

  /// 全曲音符数（顶栏标题展示）。
  int _noteCount = 0;

  /// 顶栏实时 BPM / 拍号文本（跟随播放位置，原生事件优先）。
  String _liveBpmText = '120';
  String _liveSigText = '4/4';

  /// 本工程默认 BPM / 拍号（无原生事件时的回退）。
  double _projectBpm = 120;
  int _projectSigNum = 4;
  int _projectSigDen = 4;

  /// 时间码文本（每帧刷新，只重建文本本身）。
  final ValueNotifier<String> _timecodeText = ValueNotifier('0:00.000');

  /// 顶部栏临时读数（力度/自动化/选框拖动）；null = 常规显示。
  final ValueNotifier<EditStatus?> _editStatus = ValueNotifier(null);

  /// 当前是否显示“插入位置”读数（长按/插入菜单期间保持蓝色）。
  bool _insertStatusActive = false;

  /// 长按插入点/菜单打开期间：顶部栏位置显示插入 tick，强调色。
  void _setInsertStatus(double tick) {
    final pos = _formatEditTick(tick);
    if (_insertStatusActive && _editStatus.value?.position == pos) {
      return;
    }
    _insertStatusActive = true;
    _editStatus.value = EditStatus(position: pos);
  }

  void _clearInsertStatus() {
    if (!_insertStatusActive) {
      return;
    }
    _insertStatusActive = false;
    final cur = _editStatus.value;
    if (cur != null && cur.primary == null && cur.secondary == null) {
      _editStatus.value = null;
      // 立即恢复普通时间码，避免状态清掉后还残留插入位置文字。
      _updateTimecode();
    }
  }

  /// 目前顶部栏读数是否由 PR/AR 选框移动驱动。
  bool _selectionStatusActive = false;

  /// 设置页浮层（从侧栏进入）。
  bool _showSettings = false;

  List<RecentItem> _recent = const [];

  /// 自动化栏数据（当前轨道，仅 PB/CC/RPN）。
  List<AutomationLaneData> _autoLanes = const [];

  /// 力度条数据：(tick, length, velocity01, track)。
  List<(double, double, double, int)> _velocityBars = const [];

  /// 收起自动化栏（最大化画布）。手机默认收起，进入 PR 先看音符。
  bool _autoCollapsed = true;

  /// 自动化面板绘制区高度（逻辑像素）；null = 默认占满可用高度。
  double? _autoPanelHeight;

  /// 最近一次布局可用的 AM 最大绘制高度（拖动时用来 clamp）。
  double _amMaxDrawHeight = 0;

  /// AM 纹理预热帧数：展开后头几帧先不画 Texture，避免旧的小尺寸层闪现。
  int _amTextureWarmup = 0;

  /// 当前工具（PR 默认铅笔；AR 默认选框；索引对应 `toolDefs`）。
  int _toolPr = 2;
  int _toolAr = 0;

  /// 两个工具按钮各自记住的槽位工具。点击某个槽位会把它设为当前工具，
  /// 但不会改写另一个槽位，因此两个工具按钮互相独立。
  int _mainToolPr = 2;
  int _mainToolAr = 0;

  /// 初始备用工具：PR 铅笔、AR 手型；主槽位都是选框。
  int _quickToolPr = defaultQuickToolPr;
  int _quickToolAr = quickToolsAr.last;

  /// 当前高亮的是快捷槽还是主槽。仅最近一次操作的槽位高亮；
  /// 即使两个槽位工具相同，也只有一个按钮是强调色。
  bool _quickSlotActivePr = false;
  bool _quickSlotActiveAr = false;

  /// PR/AR 各自的量化档位（'关闭'/'自动'/'1/4'/'1 tick'…）。
  ///
  /// 默认 AR = 1/1、PR = 1/16；切换视图/加载文档后各自恢复。
  String _quantizeAr = '1/1';
  String _quantizePr = '1/16';

  String get _quantizeLabel =>
      _viewMode == kViewPianoroll ? _quantizePr : _quantizeAr;

  void _setQuantizeLabel(String label) {
    if (_viewMode == kViewPianoroll) {
      _quantizePr = label;
    } else {
      _quantizeAr = label;
    }
  }

  /// “显示轨道”过滤（-1 = 全部轨道）。
  int _displayTrack = -1;

  /// PR 顶部「全部轨道」开关：开 = 不按当前编辑轨过滤（只影响 PR）。
  bool _showAllTracks = true;

  /// PR 其他轨道去色：仅当前编辑轨保留彩色（只影响 PR）。
  bool _grayOtherTracks = false;

  /// 歌曲标题（meta.name；空 = 未设置）。
  String _songTitle = '';

  /// AR 折叠态自动化竖线。

  /// 覆盖层（选框/预览）与修订号。
  final ValueNotifier<OverlayData> _overlay = ValueNotifier(OverlayData.empty);
  int _overlayRev = 0;

  /// 文档/选区世代号：变化时重新读取轨道/自动化/力度数据。
  int _docGeneration = 0;

  /// 标尺标签（marker）。
  List<RulerMarker> _markers = const [];

  /// 走带循环（循环行随开关自动显隐）。
  final ValueNotifier<LoopState> _loop = ValueNotifier(LoopState.off);

  /// 全局事件行数据（AR 固定行）。
  EventRowsData _eventRowsData = EventRowsData.empty;

  /// 当前自动化类型标签（顶栏按钮显示；面板关闭后保留）。
  final ValueNotifier<String> _automationType = ValueNotifier('Velocity');

  /// 用户显示的事件行：loop 由循环开关驱动，其余按需开启。
  /// AR/PR 各记一份，互不影响；启动时从 Rust settings 恢复。
  /// 默认全关（与桌面 `EventRowsState::default` 一致），不再强制显示 METER。
  final Set<String> _eventRowKindsAr = {};
  final Set<String> _eventRowKindsPr = {};

  Set<String> get _eventRowKinds =>
      _viewMode == kViewPianoroll ? _eventRowKindsPr : _eventRowKindsAr;

  /// PR 音域键数（88/128/256）。
  int _keyCount = 128;

  /// 长按落点竖线（插入/粘贴位置）。
  final ValueNotifier<LongPressIndicator?> _lpIndicator = ValueNotifier(null);
  int _lpToken = 0;

  /// 工程状态位：bit0=可撤销，bit1=可重做，bit2=未保存。
  final ValueNotifier<int> _docState = ValueNotifier(0);
  late final ffi.Pointer<ffi.Int32> _statePtr;

  final ValueNotifier<double> _playhead = ValueNotifier<double>(-1);

  /// 画布键盘焦点：只有画布获得焦点时才接管 Space/撤销/保存，
  /// 不干扰对话框里的文本输入。
  final FocusNode _canvasFocus = FocusNode(debugLabel: 'yinhe_canvas');
  final ValueNotifier<List<double>> _snap = ValueNotifier<List<double>>(
    List<double>.filled(SnapField.length, 0.0),
  );

  /// 标尺标签（Rust 算，Dart 只画）。
  final ValueNotifier<List<RulerLabel>> _rulerLabels = ValueNotifier(const []);

  /// 时间网格线（Rust 算，Dart 只画）。
  final ValueNotifier<List<GridLine>> _gridLines = ValueNotifier(const []);

  /// 底部统一任务条：当前正在跑的长任务（导入/导出/保存/音色库/文档任务）。
  final ValueNotifier<({String title, String detail, double? progress})?>
  _activeTask =
      ValueNotifier<({String title, String detail, double? progress})?>(null);
  List<double>? _lastRulerKey;
  final ValueNotifier<List<TrackRow>> _tracks = ValueNotifier<List<TrackRow>>(
    const [],
  );
  final ValueNotifier<int> _dragFrom = ValueNotifier<int>(-1);
  final ValueNotifier<int> _dragTo = ValueNotifier<int>(-1);

  late final Ticker _ticker;
  late final ffi.Pointer<ffi.Float> _snapPtr;
  late final ffi.Pointer<ffi.Int64> _dragDtPtr;
  late final ffi.Pointer<ffi.Int32> _dragDkPtr;
  late final ffi.Pointer<ffi.Int32> _dragDtrPtr;

  bool _dragging = false;

  /// AR 长按音轨期间手指是否离开过起始行（移动过又放回原位时不弹菜单）。
  bool _trackDragMoved = false;

  /// AR 长按音轨的全局落点：松手后浮动菜单贴着这里弹出。
  Offset? _trackMenuGlobal;

  /// AR 内容区双击进入轨道（不用 GestureDetector 双指识别，避免普通 tap 延迟）。
  DateTime? _arrLastTap;
  Offset? _arrLastTapPos;

  void _clearArrLastTap() {
    _arrLastTap = null;
    _arrLastTapPos = null;
  }

  /// PR 选框长按：圆环进度（500ms）；完成后进入移动态，未移动则弹菜单。
  Offset? _lpPos;
  Offset? _lpGlobalPos;
  DateTime? _lpStartTime;
  bool _lpMoved = false;

  /// 长按后还没拖动：一拖就转成选框。
  bool _lpMarqueeArmed = false;

  /// 长按微调中的落点 tick（顶部时间码临时跟随手指）。
  double? _lpPreviewTick;

  /// 长按圆环走完后的“可框选”小方框提示。
  final ValueNotifier<Offset?> _marqueeHintPos = ValueNotifier(null);
  final ValueNotifier<double> _marqueeHint = ValueNotifier(0);
  DateTime? _marqueeHintStart;
  bool _marqueeHintFading = false;
  DateTime? _marqueeHintFadeStart;

  /// 选框锚点出现动画（0=隐藏，1=正常大小，允许轻微回弹）。
  final ValueNotifier<double> _handlesScale = ValueNotifier(0);
  bool _handlesShown = false;
  DateTime? _handlesStart;

  /// 刚保存成功：顶栏保存按钮临时显示对勾（2 秒）。
  bool _saveDone = false;
  Timer? _saveDoneTimer;

  /// PR 力度条可见窗口重载：滚动/缩放后延迟一次，避免逐帧扫音符。
  Timer? _velocityReloadTimer;

  /// 力度摘要尚未就绪时的重试计时器（等渲染线程后台算完）。
  Timer? _velocityRetryTimer;
  double? _velocityViewPpu;
  double? _velocityViewScroll;

  /// 保存进行中：顶栏保存按钮显示加载圆环。
  bool _saving = false;
  Timer? _savingTimer;

  /// 底部迷你滚动条：缩放/平移时提高不透明度，停手几秒后降回。
  bool _miniScrollActive = false;
  Timer? _miniScrollTimer;

  /// 工程前台工作时间：每秒累加一次；切后台/失焦时暂停。
  final ValueNotifier<int> _workSeconds = ValueNotifier<int>(0);
  Timer? _workTimer;

  /// “保存并继续”等待 SAF/复制完成；普通保存为 null。
  Completer<bool>? _saveCompleter;

  /// 正在等待压缩包打开结果（轮询 Rust 状态）。
  bool _archivePolling = false;
  bool _archiveBusy = false;

  /// 压缩包转圈路由是否仍在栈顶（与 loading 状态分开，避免先清标志导致
  /// _closeArchiveBusy 永远不 pop）。
  bool _archiveBusyDialogOpen = false;

  /// 密码框单例门闩：取消后停在可重试状态，不再被 200ms 轮询反复弹出。
  bool _archivePasswordAsking = false;
  int _archiveBusyToken = 0;

  /// 加载进度框是否已等到 Flutter 首次刷新/首帧渲染；未完成时先不关闭，
  /// 避免“进度条消失后画布还空白、轨道/自动化逐个出现”。
  bool _loadUiSettled = true;
  final ValueNotifier<double> _lpProgress = ValueNotifier(0);
  final ValueNotifier<Offset?> _lpPosNotifier = ValueNotifier(null);
  final ValueNotifier<bool> _moveDashed = ValueNotifier(false);

  /// 空闲停帧后由输入/程序性动作置 true，保证至少再渲染一帧。
  bool _frameRequested = true;
  DateTime? _lastFrameAt;
  Timer? _statusTimer;
  Timer? _taskTimer;
  Timer? _audioRecoverTimer;
  Animation<double>? _routeSecondary;

  /// 统一任务列表（低频轮询，驱动底部小进度条）。
  ///
  /// 只显示第一条运行中的任务；文件/音色库/文档任务不会再各自叠一条。
  void _readTasks() {
    final ptr = rust.tasksJson();
    if (ptr == ffi.nullptr) {
      return;
    }
    try {
      final m = jsonDecode(ptr.toDartString()) as Map<String, dynamic>;
      final list = (m['tasks'] as List?) ?? const [];
      Map<String, dynamic>? running;
      for (final raw in list) {
        if (raw is Map<String, dynamic> &&
            (raw['state'] as num?)?.toInt() == 1) {
          running = raw;
          break;
        }
      }
      final next = running == null
          ? null
          : (
              title: running['title'] as String? ?? '',
              detail: running['detail'] as String? ?? '',
              progress: (running['progress'] as num?)?.toDouble(),
            );
      if (_activeTask.value != next) {
        _activeTask.value = next;
      }
    } catch (_) {
      // 解析失败保持旧值。
    } finally {
      rust.freeString(ptr);
    }
  }

  /// 标尺标签：视图参数、拍号/PPQ、文档代次或画布宽度变化时重算。
  /// 播放时标尺本身不动，不重复请求。
  void _maybeRefreshRuler(List<double> snap) {
    if (snap.length < 9) {
      return;
    }
    final key = <double>[
      snap[0], // mode
      snap[1], // ppu
      snap[2], // scrollX
      snap[5], // leftPanelW / keyboard width
      snap[8], // ppq
      _canvasAreaW,
      _docGeneration.toDouble(),
      _projectSigNum.toDouble(),
      _projectSigDen.toDouble(),
    ];
    final last = _lastRulerKey;
    if (last != null && last.length == key.length) {
      var same = true;
      for (var i = 0; i < key.length; i++) {
        if (last[i] != key[i]) {
          same = false;
          break;
        }
      }
      if (same) {
        return;
      }
    }
    _lastRulerKey = key;
    final ptr = rust.rulerLabelsJson();
    if (ptr == ffi.nullptr) {
      return;
    }
    try {
      final list = jsonDecode(ptr.toDartString()) as List<dynamic>;
      _rulerLabels.value = [
        for (final it in list)
          if (it is Map<String, dynamic>)
            RulerLabel(
              (it['x'] as num?)?.toDouble() ?? 0,
              it['text'] as String? ?? '',
              (it['level'] as num?)?.toInt() ?? 0,
            ),
      ];
    } catch (_) {
      // 解析失败保持旧标签。
    } finally {
      rust.freeString(ptr);
    }

    // 网格线与标尺同一套视图参数，一起刷新。
    final gridPtr = rust.timeGridJson();
    if (gridPtr == ffi.nullptr) {
      return;
    }
    try {
      final list = jsonDecode(gridPtr.toDartString()) as List<dynamic>;
      _gridLines.value = [
        for (final it in list)
          if (it is Map<String, dynamic>)
            GridLine(
              (it['tick'] as num?)?.toInt() ?? 0,
              (it['level'] as num?)?.toInt() ?? 3,
            ),
      ];
    } catch (_) {
      // 解析失败保持旧网格。
    } finally {
      rust.freeString(gridPtr);
    }
  }

  /// 平台保存等待超时：只对当前待确认请求生效，超时即取消并释放保存状态。
  void _armSaveTimeout(int requestId) {
    _savingTimer?.cancel();
    _savingTimer = Timer(const Duration(seconds: 20), () {
      _savingTimer = null;
      if (!mounted) {
        return;
      }
      if (rust.saveProjectRequestId() != requestId) {
        return;
      }
      rust.saveProjectAbort(requestId);
      if (_saving) {
        setState(() => _saving = false);
      }
      _finishSaveWait(false);
      showSnack(context, l.saveFailed);
    });
  }

  /// 完成/取消正在等待的保存（“保存并继续”流程）。
  void _finishSaveWait(bool ok) {
    final c = _saveCompleter;
    _saveCompleter = null;
    if (c != null && !c.isCompleted) {
      c.complete(ok);
    }
  }

  // ── 跨模块方法（由各 mixin 实现） ──
  int _denPow(int den);
  Future<void> _editDefaultBpm();
  Future<void> _editDefaultTimeSig();
  Future<void> _ensureSurface();
  Future<void> _exportAudio();
  Future<void> _exportMidi();
  void _flashSaved();
  String _fmtBpm(double v);
  String _fmtBarBeat(double tick, double ppq);
  void _announceCanvasState();
  void _showEventList(int track);
  String _formatEditTick(double tick);
  void _handlePointerDown(PointerDownEvent e);
  void _handlePointerMove(PointerMoveEvent e);
  void _handlePointerUp(PointerUpEvent e);
  void _handlePointerCancel(PointerCancelEvent e);
  void _handlePointerSignal(PointerSignalEvent e);
  void _handleTapUp(TapUpDetails d);
  void _handleScaleStart(ScaleStartDetails d);
  void _handleScaleUpdate(ScaleUpdateDetails d);
  void _handleScaleEnd(ScaleEndDetails d);
  void _handleLongPressStart(LongPressStartDetails d);
  void _handleLongPressMove(LongPressMoveUpdateDetails d);
  void _handleLongPressEnd(LongPressEndDetails d);
  void _loadAutomation();
  void _loadProjectDefaults();
  void _loadSongTitle();
  void _loadVelocity();
  void _commitVelocityStroke(List<(double, double)> points);
  void _commitVelocityNote(
    int noteId,
    int key,
    double startTick,
    int track,
    double velocity,
  );
  void _newProject();
  void _openProjectSettings();
  void _openRecent(RecentItem item);
  void _openSettings();
  Future<void> _pickMidi();
  Future<void> _exportMidiArchive();
  Future<void> _showLibrary();
  Future<void> _showCover();
  Future<void> _pickImportMidi();
  Future<void> _pickSoundFont();
  Future<void> _openSoundfontArchive(String path);
  double get _ppq;
  void _pushQuantize(String label);
  void _readDocState();
  void _refreshDocumentMeta();

  /// 请求下一帧并确保 ticker 在跑；空闲停帧后所有输入/程序性动作都要调它。
  void _wake();

  /// 显示后台文档任务（批量编辑/撤销重做/PPQ 等）的进度框。
  Future<bool> _runDocJob({
    required String title,
    bool determinate = false,
    bool cancelable = false,
  });
  void _resetInteraction();
  void _cancelActiveGesture();
  void _undo();
  void _redo();
  void _undoFromGesture();
  void _redoFromGesture();
  Future<bool> _saveProject({bool saveAs});
  Future<void> _showLoadProgress();
  Future<bool> _confirmReplace();
  Future<void> _restoreAutosaveIfAny();
  Future<void> _handlePickedFile(String path);
  void _rememberProject(String path);
  void _selectEditTrack(int track);
  void _selectTool(int tool);
  void _selectQuickTool(int tool);
  int get _mainTool;
  int get _quickTool;
  bool get _quickSlotActive;
  void _setAutoCollapsed(bool collapsed);
  void _resizeAutoPanel(double dy);
  void _toggleAutoPanelFullscreen();
  void _syncArrPanelWidth();
  void _syncWorkSeconds();
  void _syncCanvasSizeForView(int mode);
  void _toggleLoop();
  void _setKeyCount(int count);
  void _setEventRowEnabled(String kind, bool enabled);
  void _pushTool();
  List<String> get _visibleEventRowKinds;
  List<String> _visibleEventRowKindsFor(int mode);
  double get _eventRowsHeight;
  void _finishAutoPanelResize();
  void _setView(int mode);
  void _showAddTrackDialog();
  void _handleRulerScrub(Offset local);
  void _handleRulerScrubEnd();
  void _handleRulerInsertStart(Offset local, Offset global);
  void _handleRulerInsertMove(Offset local);
  void _handleRulerInsertEnd(Offset local, Offset global);
  void _handleRulerInsertCancel();
  void _showPasteMenuAt(
    Offset local,
    Offset global,
    LongPressContext? ctx, {
    bool fromRuler = false,
  });
  void _showSelectionMenu();
  Future<void> _runInsertFlow(LongPressContext ctx);
  void _showTrackMenu(int track, Offset? global);
  void _stopPlayback();
  void _togglePlay();
  int get _tool;
  void _updateTimecode();

  /// 画布键盘快捷键：只在画布拥有焦点时生效，避免和文本输入/对话框抢键。
  KeyEventResult _handleCanvasKey(FocusNode node, KeyEvent event) {
    if (event is! KeyDownEvent) {
      return KeyEventResult.ignored;
    }
    _wake();
    final key = event.logicalKey;
    final primary =
        HardwareKeyboard.instance.isControlPressed ||
        HardwareKeyboard.instance.isMetaPressed;
    if (key == LogicalKeyboardKey.space) {
      _togglePlay();
      return KeyEventResult.handled;
    }
    if (primary && key == LogicalKeyboardKey.keyZ) {
      if (HardwareKeyboard.instance.isShiftPressed) {
        _redoFromGesture();
      } else {
        _undoFromGesture();
      }
      return KeyEventResult.handled;
    }
    if (primary && key == LogicalKeyboardKey.keyS) {
      unawaited(_saveProject(saveAs: false));
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.escape && _viewMode == kViewPianoroll) {
      _setView(kViewArrangement);
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }
}

class _StudioShellState extends _ShellBase
    with
        _ShellCore,
        _ShellDocument,
        _ShellTransport,
        _ShellInput,
        _ShellMenus,
        _ShellBuild {
  @override
  void _wake() {
    _frameRequested = true;
    if (mounted && !_ticker.isActive) {
      _lastFrameAt = DateTime.now();
      _ticker.start();
    }
  }

  bool _needsFrames() {
    if (_frameRequested) return true;
    if (_playing) return true;
    if (_pointerPositions.isNotEmpty) return true;
    if (_gestureEditing) return true;
    if (_rulerScrubbing) return true;
    if (_lpStartTime != null) return true;
    if (_marqueeHintPos.value != null) return true;
    if (_amTextureWarmup > 0) return true;
    if (!_loadUiSettled) return true;
    if (_saving || _archiveBusy || _archivePolling) return true;
    if (_handlesStart != null) return true;
    return false;
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final secondary = ModalRoute.of(context)?.secondaryAnimation;
    if (!identical(secondary, _routeSecondary)) {
      _routeSecondary?.removeListener(_onRouteCoverChanged);
      _routeSecondary = secondary;
      _routeSecondary?.addListener(_onRouteCoverChanged);
    }
  }

  void _onRouteCoverChanged() {
    if (_routeSecondary?.status == AnimationStatus.dismissed) {
      _wake();
    }
  }

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _snapPtr = calloc<ffi.Float>(SnapField.length);
    _statePtr = calloc<ffi.Int32>(3);
    _dragDtPtr = calloc<ffi.Int64>();
    _dragDkPtr = calloc<ffi.Int32>();
    _dragDtrPtr = calloc<ffi.Int32>();
    _channel.setMethodCallHandler(_onNativeCall);
    YinheTheme.transition.addListener(_onThemeTransition);
    _startWorkTimer();
    showKeyboardLabels.value = rust.showKeyboardLabels() == 1;
    _init().then((_) {
      if (mounted) {
        showKeyboardLabels.value = rust.showKeyboardLabels() == 1;
      }
    });
    _ticker = createTicker((_) {
      // 帧间隔看门狗：现场只会在超过 1s 时打一条，用来确认卡顿发生在哪个
      // 视图/是否播放/是否正在拖拽；正常帧不产生任何日志。
      final now = DateTime.now();
      final last = _lastFrameAt;
      _lastFrameAt = now;
      var frameDt = 1.0 / 60.0;
      if (last != null) {
        final gapUs = now.difference(last).inMicroseconds;
        final gap = gapUs ~/ 1000;
        frameDt = gapUs.clamp(0, 100000) / 1000000.0;
        if (gap > 1000) {
          debugPrint(
            '[yinhe] frame gap ${gap}ms mode=$_viewMode playing=$_playing '
            'editing=$_gestureEditing pointers=${_pointerPositions.length}',
          );
        }
      }
      _pendingFrameDt = frameDt;
      // 模态路由（各类对话框）或全屏设置页在上层时编辑器被完全遮住：跳过
      // wgpu 帧提交与视图同步。`renderFrame` 会同步等待渲染线程 present，
      // 被遮住还每帧提交会白烧 GPU/UI 线程。帧循环仍保持，关闭后自动恢复。
      final coveredByRoute =
          !(ModalRoute.of(context)?.isCurrent ?? true) || _showSettings;
      if (coveredByRoute) {
        // 模态/设置页盖住编辑器：不提交 wgpu 帧；空闲时同样停掉 vsync，
        // 路由关闭（secondaryAnimation dismissed）或设置页返回时再 _wake。
        _frameRequested = false;
        if (!_needsFrames()) {
          _ticker.stop();
          return;
        }
      } else {
        // 帧驱动同步：`renderFrame` 同步等到 present 完成，之后读取的浮层数据
        // 与纹理来自同一份 Rust 状态，不需要再按帧数延迟。
        // 拖拽边缘自动滚动/惯性先推进；它返回 1 时继续出帧。
        final scrolling = rust.dragTick() == 1;
        if (!scrolling && !_frameRequested && !_needsFrames()) {
          // 空闲：停止 vsync 请求。下次输入/后台任务完成时 _wake() 重启。
          _ticker.stop();
          return;
        }
        _frameRequested = false;
        _tickRulerScrub();
        rust.renderFrame();
        // 到工程末尾：等 release 尾音自然结束后暂停在末尾，不回开头。
        rust.autoPauseAtEnd();
        _playhead.value = rust.playheadX();
        final snap = _readSnapshot();
        if (!_sameSnapshot(snap)) {
          _snap.value = snap;
        }
        _maybeRefreshRuler(snap);
        _scheduleVelocityReload();
        _readOverlay();
        // 选框状态驱动：移动态画虚线；长按中更新圆环进度（Flutter long press 推进状态）。
        final selState = rust.selectionState();
        if (_moveDashed.value != (selState == 2)) {
          _moveDashed.value = selState == 2;
        }
        if (selState == 3) {
          // 长按完成：指示线出现并跟随手指微调（松手前可移动位置）。
          if (_lpProgress.value != 0) {
            _lpProgress.value = 0;
          }
          final tick = rust.longPressTick();
          final track = rust.longPressTrack();
          _lpPreviewTick = tick;
          _setInsertStatus(tick);
          // 插入竖线只在时间标尺上显示；主视口长按不再画线。
          if (rust.insertFromRuler() == 1) {
            final cur = _lpIndicator.value;
            if (cur == null || cur.tick != tick || cur.track != track) {
              _lpIndicator.value = LongPressIndicator(
                tick: tick,
                track: track,
                pr: _viewMode == kViewPianoroll,
              );
            }
          } else if (_lpIndicator.value != null) {
            _lpIndicator.value = null;
          }
        } else if (selState == 2) {
          // 已转移动态：清掉圆环（虚线由 moving 分支绘制），顶部栏显示相对增量。
          _lpPreviewTick = null;
          if (_lpProgress.value != 0) {
            _lpProgress.value = 0;
          }
          _updateSelectionStatus();
        } else if (_lpStartTime != null) {
          // 前 200ms 不显示圆环（防普通点击遮挡内容），总时长仍为 500ms。
          final ms = DateTime.now().difference(_lpStartTime!).inMilliseconds;
          _lpProgress.value = ms <= 200
              ? 0
              : ((ms - 200) / 300).clamp(0.0, 1.0);
        }
        _tickMarqueeHint();
        _tickHandlesAppear();
        if (selState != 2 && _selectionStatusActive) {
          _selectionStatusActive = false;
          _editStatus.value = null;
        }
      }
      // 时间码每帧更新（60Hz），避免毫秒位按 4 帧（~67ms）跳动。
      _updateTimecode();
      if (_amTextureWarmup > 0) {
        _amTextureWarmup--;
        if (_amTextureWarmup == 0 && mounted) {
          setState(() {});
        }
      }
      // 后台状态不再搭渲染帧的便车：空闲停帧后仍由 Timer 轮询，
      // 发现文档代次变化时再唤醒 ticker 重绘。
      // （Ticker 本身会持续请求 vsync，不需要再 scheduleFrame。）
    })..start();
    _statusTimer = Timer.periodic(const Duration(milliseconds: 200), (_) {
      if (!mounted) {
        return;
      }
      _readDocState();
      _pollArchive();
      final generation = rust.documentGeneration();
      if (generation != _docGeneration) {
        _docGeneration = generation;
        _refreshDocumentMeta();
        if (!_loadUiSettled) {
          // 先让这一帧把轨道/自动化/纹理画出来，再放进度框关闭。
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (mounted) {
              _loadUiSettled = true;
            }
          });
        }
        _wake();
      }
    });
    // 统一任务列表/自动保存低频轮询：500ms 一次，避免 200ms 频繁解析
    // 5 份任务 JSON；进度框自己仍以 200ms 轮询各自任务状态。
    _taskTimer = Timer.periodic(const Duration(milliseconds: 500), (_) {
      if (!mounted) {
        return;
      }
      _readTasks();
      rust.autosaveTick();
    });
    // 移动端没有桌面那种音频设备切换对话框：每秒检查一次 cpal 流是否
    // 已失效（AAudio 长时间后台/模拟器音频后端重启），失效则自动重建。
    _audioRecoverTimer = Timer.periodic(const Duration(seconds: 1), (_) {
      if (mounted) {
        rust.recoverAudio();
      }
    });
    _recent = _readRecent();
    _loadLanguage();
    // 默认 AR 1/1、PR 1/16（文档可能是空白占位，先显式下发一次）。
    _pushAllQuantizes();
  }

  void _startWorkTimer() {
    _workTimer?.cancel();
    _workTimer = Timer.periodic(const Duration(seconds: 1), (_) {
      final secs = rust.addWorkTime(1);
      if (mounted && secs != _workSeconds.value) {
        _workSeconds.value = secs;
      }
    });
  }

  void _stopWorkTimer() {
    _workTimer?.cancel();
    _workTimer = null;
  }

  @override
  void _syncWorkSeconds() {
    final secs = rust.workTimeSecs();
    if (mounted && secs != _workSeconds.value) {
      _workSeconds.value = secs;
    }
  }

  void _onThemeTransition() {
    if (mounted) {
      _wake();
      setState(() {});
    }
  }

  @override
  void dispose() {
    YinheTheme.transition.removeListener(_onThemeTransition);
    _workTimer?.cancel();
    _statusTimer?.cancel();
    _taskTimer?.cancel();
    _audioRecoverTimer?.cancel();
    _routeSecondary?.removeListener(_onRouteCoverChanged);
    _routeSecondary = null;
    _workSeconds.dispose();
    WidgetsBinding.instance.removeObserver(this);
    _ticker.dispose();
    _timecodeText.dispose();
    _playhead.dispose();
    _canvasFocus.dispose();
    _snap.dispose();
    _tracks.dispose();
    _dragFrom.dispose();
    _dragTo.dispose();
    _lpProgress.dispose();
    _marqueeHintPos.dispose();
    _marqueeHint.dispose();
    _handlesScale.dispose();
    _lpPosNotifier.dispose();
    _moveDashed.dispose();
    _lpIndicator.dispose();
    _overlay.dispose();
    _amCancelTick.dispose();
    _sfRevision.dispose();
    _rulerLabels.dispose();
    _gridLines.dispose();
    _activeTask.dispose();
    _saveDoneTimer?.cancel();
    _savingTimer?.cancel();
    _miniScrollTimer?.cancel();
    _velocityReloadTimer?.cancel();
    _velocityRetryTimer?.cancel();
    _docState.dispose();
    _editStatus.dispose();
    _automationType.dispose();
    calloc.free(_snapPtr);
    calloc.free(_statePtr);
    calloc.free(_dragDtPtr);
    calloc.free(_dragDkPtr);
    calloc.free(_dragDtrPtr);
    super.dispose();
  }

  /// PR/AR 选框移动态：顶部栏显示相对 tick / key 或轨道差。
  void _updateSelectionStatus() {
    if (rust.dragDelta(_dragDtPtr, _dragDkPtr, _dragDtrPtr) != 1) {
      if (_selectionStatusActive) {
        _selectionStatusActive = false;
        _editStatus.value = null;
      }
      return;
    }
    final dt = _dragDtPtr.value;
    final dk = _dragDkPtr.value;
    final dtr = _dragDtrPtr.value;
    _editStatus.value = EditStatus(
      hidePosition: true,
      primary: '${dt >= 0 ? '+' : ''}$dt tick',
      secondary: _viewMode == kViewPianoroll
          ? '${dk >= 0 ? '+' : ''}$dk key'
          : '${dtr >= 0 ? '+' : ''}$dtr track',
    );
    _selectionStatusActive = true;
  }

  /// 从桌面/后台返回：保存状态复位（系统栏由 [SystemBarsMode] 负责恢复）。
  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed) {
      // 回前台先检查音频流；后台期间 AAudio 可能已被系统回收。
      rust.recoverAudio();
      _syncWorkSeconds();
      _startWorkTimer();
      // 恢复前台/旋转分屏后 surface 可能重建，空闲时也要唤醒重画一帧。
      _wake();
      // 从 SAF 选择器返回：保存请求仍在等待时不要提前清 _saving（否则可重入
      // 保存），重新计时等待平台回调；只有请求已不存在才清掉残留圆环。
      if (_saving) {
        final pendingId = rust.saveProjectRequestId();
        if (pendingId != 0) {
          _armSaveTimeout(pendingId);
        } else {
          _savingTimer?.cancel();
          _savingTimer = null;
          setState(() => _saving = false);
          _finishSaveWait(false);
        }
      }
    } else {
      // 切后台/被系统中断：进行中的编辑手势必须取消，不能提交半个手势
      //（PointerCancel 收不到时，仅清触点会让下一帧把残缺落点当成提交）。
      if (_gestureEditing) {
        rust.editCancel();
        _gestureEditing = false;
        _gestureWasEditing = false;
        _gestureZoomed = false;
        _gestureMoved = false;
        _clearLongPressUi();
      }
      // 退出应用（切后台）按设置暂停播放。
      if (state == AppLifecycleState.paused &&
          rust.pauseOnExit() == 1 &&
          rust.isPlaying() == 1) {
        rust.transport(1);
        if (mounted) {
          setState(() => _playing = false);
        }
      }
      // 切后台时暂停工作时间计时；保存选择器/复制可能暂停，暂停计时器，
      // 回前台后按仍待确认的请求重新计时。
      _stopWorkTimer();
      if (_saving) {
        _savingTimer?.cancel();
        _savingTimer = null;
      }
      // 切后台/失去焦点时触点 up 可能收不到：清空，避免残留成“幽灵手指”。
      _resetInteraction();
    }
  }
}
