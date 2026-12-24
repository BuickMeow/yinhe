import '../core/snap_fields.dart';

import 'dart:convert';
import 'dart:ffi' as ffi;
import 'dart:math' as math;

import 'package:ffi/ffi.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/scheduler.dart';

import '../core/automation_index.dart';
import '../core/edit_status.dart';
import '../core/ffi.dart' as rust;
import '../core/gesture_cancel_tracker.dart';
import '../core/midi_names.dart';
import '../core/models.dart';
import '../core/snack.dart';
import '../dialogs/automation_anchor_dialog.dart';
import '../dialogs/batch_edit_dialog.dart';
import '../dialogs/sheet.dart';
import '../menus/canvas_menus.dart';
import '../painters/painters.dart';
import '../painters/time_grid.dart';
import '../l10n/app_localizations.dart';
import '../core/theme.dart';

/// PR 底部自动化栏：combo 列 + 自动化/力度绘制 + 锚点拖动。
///
/// 面板高度由壳层控制（[height] 是绘制区高度）；顶部拖拽手柄由
/// `shell_build.dart` 叠加，可把面板拖到任意高度或全屏。
class AutomationPanel extends StatefulWidget {
  const AutomationPanel({
    super.key,
    required this.height,
    required this.snap,
    required this.gridLines,
    required this.lanes,
    required this.velocity,
    required this.trackColors,
    required this.activeTrack,
    required this.isConductor,
    required this.status,
    required this.formatTick,
    required this.automationType,
    required this.onReload,
    this.onNeedsFrame,
    required this.textureId,
    required this.pencilActive,
    required this.deselectTick,
    required this.cancelSignal,
    required this.onVelocityCommit,
    required this.onVelocityNoteCommit,
    required this.velocityDrawEnabled,
    required this.lineTool,
    required this.marqueeEnabled,
    required this.onInsertAtTick,
    this.onDocJob,
    this.textureReady = true,
    this.markerDragEnabled = true,
  });

  final double height;
  final ValueNotifier<List<double>> snap;

  /// 时间网格线（Rust 算，与 PR/AR 共用同一份）。
  final ValueNotifier<List<GridLine>> gridLines;
  final List<AutomationLaneData> lanes;
  final List<(double, double, double, int)> velocity;
  final List<Color> trackColors;
  final int activeTrack;

  /// 当前活动轨是 Conductor：AM 只有 Tempo 一种自动化，没有力度模式。
  final bool isConductor;

  /// 顶部栏临时读数（力度 / 自动化 / 框选）。
  final ValueNotifier<EditStatus?> status;

  /// tick → 顶部栏位置文本（跟随时间码的小节/秒模式）。
  final String Function(double tick) formatTick;

  /// 当前自动化类型同步给顶部栏按钮。
  final ValueNotifier<String> automationType;
  final VoidCallback onReload;

  /// 面板状态（lane/尺寸/可见性）变化后请求壳层唤醒一帧。
  final VoidCallback? onNeedsFrame;

  /// 只有选框工具允许拖动力度 marker；手形/橡皮/刷子不得误改力度。
  final bool markerDragEnabled;

  /// AM wgpu 独立纹理 ID；null = 尚未创建（退回 Flutter 绘制）。
  final int? textureId;

  /// 铅笔工具：只有铅笔显示锚点并允许直接拖锚点。
  final bool pencilActive;

  /// 顶栏取消选区信号：变化时清空锚点选择。
  final int deselectTick;

  /// 外部命令打断信号（顶栏/侧栏/切轨/切工具/撤销重做等）：变化时立即中止
  /// 正在进行的 AM 拖动/长按/框选，避免松手后把旧目标写入新目标。
  final ValueListenable<int> cancelSignal;

  /// 提交一笔力度绘制点 `(tick, velocity 1..127)`。
  final void Function(List<(double, double)> points) onVelocityCommit;

  /// 按音符 id 提交原始力度 marker 拖动（不经过摘要/按 tick 合并）。
  final void Function(
    int noteId,
    int key,
    double startTick,
    int track,
    double velocity,
  )
  onVelocityNoteCommit;

  /// 铅笔工具下才允许在力度栏落笔，避免手形/刷子误改力度。
  final bool velocityDrawEnabled;

  /// 直线工具：拖动起止点后一次性写入力度/自动化。
  final bool lineTool;

  /// 仅选框工具允许在 AM 拖出选框；其它工具不误触框选。
  final bool marqueeEnabled;

  /// 长按"插入"：把插入流程交给壳层（复用 PR/AR 的插入菜单）。
  final void Function(double tick) onInsertAtTick;

  /// 选区批量操作走后台文档任务的入口（返回的 Future 在任务结束时完成）。
  final Future<void> Function()? onDocJob;

  /// AM surface 是否已跟上当前布局尺寸；false 时先不画 wgpu Texture。
  final bool textureReady;

  /// 全屏面板的绘制高度（面板没有拖拽手柄）。
  double get canvasHeight => height.clamp(1.0, double.infinity);

  @override
  State<AutomationPanel> createState() => _AutomationPanelState();
}

class _AutomationPanelState extends State<AutomationPanel>
    with TickerProviderStateMixin {
  AppLocalizations get l => AppLocalizations.of(context);

  int? _selectedLane; // null = Velocity
  (int, int)? _pendingTarget; // ensureAutomationLane 后等待 lanes 刷新
  bool _amStateFlushScheduled = false;
  final ValueNotifier<List<(double, double, double, int)>> _velocityPreview =
      ValueNotifier(const []);
  bool _velocityStrokeActive = false;
  final List<(double, double)> _velocityPoints = [];
  final Map<(int, int), (double, double, double, int)> _velocityTouched = {};

  /// 移动端力度 marker 拖动（Select/选框工具；单点）。
  bool _velocityMarkerActive = false;
  double _velocityMarkerTick = 0;
  double _velocityMarkerLen = 0;
  int _velocityMarkerTrack = -1;
  int? _velocityMarkerNoteId;
  int? _velocityMarkerKey;
  double _velocityMarkerVelocity = 100;

  /// AM 锚点选择（按 tick）。
  final Set<int> _selectedTicks = {};

  /// 单个锚点点选：可同时改 tick + value；否则批量只改 tick。
  bool _singleSelection = false;

  /// 拖动/框选状态（绘制区局部坐标）。
  double? _dragAnchorTick;
  double? _dragStartSnapTick;
  double? _dragStartValue;
  bool _marqueeActive = false;
  Offset? _marqueeStart;
  Offset? _marqueeCurrent;

  /// 快速滑动平移共享时间轴（长按不出选框，和 PR/AR 一致）。
  bool _panActive = false;
  Offset? _panLast;

  /// 长按后进入选框，直到手指松开。
  bool _longPressMarquee = false;

  /// 已完成的选框 tick 区间 `[lo, hi)`（与 PR/AR 选框同语义）。
  /// 松手后保留，直到点空白/换轨/换 lane；绘制时按当前 tick→像素换算，
  /// 滚动/缩放后仍贴合网格。
  (double, double)? _marqueeTicks;

  /// 取消/中止拖拽时也从 PointerCancel 识别，避免已接受 pan 的 End 误提交。
  final GestureCancelTracker _dragCancel = GestureCancelTracker();
  final Set<int> _marqueeSelectedBefore = <int>{};
  (double, double)? _marqueeTicksBefore;

  /// 本次框选使用的量化间隔（框选起手时取一次，避免在 build 里调 FFI）。
  double _marqueeInterval = 1;

  /// 长按蓝色圆环（与主画布 200ms→500ms 的节奏一致）。
  late final Ticker _lpTicker;
  DateTime? _lpStart;
  final ValueNotifier<double> _lpProgress = ValueNotifier(0);
  final ValueNotifier<Offset?> _lpPos = ValueNotifier(null);

  /// 长按圆环走完后的“可框选”小方框提示。
  final ValueNotifier<Offset?> _hintPos = ValueNotifier(null);
  final ValueNotifier<double> _hintProgress = ValueNotifier(0);
  DateTime? _hintStart;

  /// 选框量化跳变的缓动显示（实际选区仍用 _marqueeTicks）。
  late final Ticker _marqueeTicker;
  Rect? _marqueeDisplay;
  Rect? _marqueeTo;
  Rect? _marqueeFrom;
  DateTime? _marqueeAnimStart;

  /// old tick -> (new tick, new value)，拖动中的预览。
  Map<int, (int, double)> _movePreview = {};

  /// 离网锚点第一次拖动只吸附到网格，不额外移动。
  bool _awaitSnapBreak = false;

  /// 拖动基准：old tick -> 本次拖动开始时的 tick（离网锚点已吸附）。
  /// 不能每帧用 _movePreview 当基准，否则会把上一帧位移重复叠加，越拖越快。
  final Map<int, int> _dragBaseTicks = <int, int>{};

  /// 本次拖动开始时选中锚点的原始位置（old tick -> point），拖动预览只遍历选中项。
  final Map<int, Offset> _dragAnchors = <int, Offset>{};

  /// 直线工具拖动状态（绘制区局部坐标）。
  bool _lineActive = false;
  Offset? _lineStartPos;
  Offset? _lineCurrentPos;
  double? _lineStartTick;
  double? _lineStartValue;

  /// 按下原始位置：DragGestureRecognizer 的 onPanStart 已越过 slop，
  /// 命中/起点必须用 Listener 记录的真实按下点，首帧位移也不能丢。
  Offset? _panDownPos;

  /// 当前绘图区逻辑尺寸（每次 layout 更新）。
  double _amW = 0;
  double _amH = 0;

  /// 上一次真正下发给 Rust 的尺寸/状态（用于去重）。
  /// 尺寸必须单独记录：不能拿“当前尺寸”和它自己比较，否则旋转后
  /// 布局变了也不会调用 setAutomationPanel，AM 纹理按旧宽高被拉伸。
  double _sentAmW = 0;
  double _sentAmH = 0;
  int _amTrack = -1;
  int _amLane = -2;
  bool _amVisible = false;

  @override
  void initState() {
    super.initState();
    widget.cancelSignal.addListener(_onExternalCancel);
    _lpTicker = createTicker(_onLpTick);
    _marqueeTicker = createTicker(_onMarqueeTick);
    _publishType();
  }

  void _onExternalCancel() {
    if (!mounted) {
      return;
    }
    _cancelActiveInteraction();
  }

  @override
  void didUpdateWidget(covariant AutomationPanel oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (!identical(oldWidget.cancelSignal, widget.cancelSignal)) {
      oldWidget.cancelSignal.removeListener(_onExternalCancel);
      widget.cancelSignal.addListener(_onExternalCancel);
    }
    // 顶栏切轨/取消选区/外部重载 lane 或撤销导致数据变化时，旧目标上的
    // 拖动/直线/框选必须取消，不能在新轨道/新 lane 松手后提交。
    final externalTargetChanged =
        oldWidget.activeTrack != widget.activeTrack ||
        oldWidget.deselectTick != widget.deselectTick ||
        !identical(oldWidget.lanes, widget.lanes);
    if (externalTargetChanged) {
      // didUpdateWidget 后框架必构建一次，不再额外 setState。
      _cancelActiveInteraction(notify: false);
    }
    // 顶栏点空白：清空 AM 锚点选择（音符选区由 Rust 同时清掉）。
    if (oldWidget.deselectTick != widget.deselectTick) {
      _clearSelection();
    }
    if (oldWidget.lineTool != widget.lineTool) {
      _resetLine();
    }
    if (oldWidget.activeTrack != widget.activeTrack) {
      _selectedLane = widget.isConductor ? 0 : null;
      _pendingTarget = null;
      _clearVelocityStroke();
      _clearSelection();
    } else if (widget.isConductor) {
      _selectedLane = 0;
      _pendingTarget = null;
    } else if (_selectedLane != null) {
      if (_selectedLane! >= widget.lanes.length) {
        _selectedLane = null;
        _clearSelection();
      } else if (_canonicalLabel(widget.lanes[_selectedLane!]) == null) {
        // 旧列表里不支持的 CC（如 CC1/CC91）不再出现在 AM 下拉中。
        _selectedLane = null;
        _clearSelection();
      }
    }
    final pending = _pendingTarget;
    if (pending != null) {
      final idx = _findLane(pending.$1, pending.$2);
      if (idx >= 0) {
        _selectedLane = idx;
        _pendingTarget = null;
      }
    }
    if (!identical(oldWidget.lanes, widget.lanes) ||
        oldWidget.activeTrack != widget.activeTrack ||
        oldWidget.isConductor != widget.isConductor) {
      _reconcileSelectionWithLane();
    }
    _publishType();
    _sendAmState();
  }

  /// 撤销/重载/文档替换后：选中锚点若已不存在则从 UI 与 Rust 选区一起移除。
  void _reconcileSelectionWithLane() {
    final laneIdx = _laneIdx;
    final points = laneIdx == null || laneIdx >= widget.lanes.length
        ? const <Offset>[]
        : widget.lanes[laneIdx].points;
    final valid = reconcileSelectedTicks(_selectedTicks, points);
    final changed = valid.length != _selectedTicks.length;
    _selectedTicks
      ..clear()
      ..addAll(valid);
    if (changed) {
      _singleSelection = _selectedTicks.length == 1;
      if (_selectedTicks.isEmpty) {
        _marqueeTicks = null;
      }
    }
    _syncSelection();
  }

  /// 把当前 lane 的显示名同步给顶栏自动化按钮。
  void _publishType() {
    final label = widget.isConductor
        ? 'Tempo'
        : _laneIdx == null
        ? 'Velocity'
        : () {
            final lane = widget.lanes[_laneIdx!];
            final text = _canonicalLabel(lane) ?? _laneLabel(lane);
            return text.isEmpty ? 'Velocity' : text;
          }();
    if (widget.automationType.value != label) {
      widget.automationType.value = label;
    }
  }

  /// 同步 AM wgpu 状态（独立纹理）。
  void _sendAmState({bool visible = true}) {
    final w = _amW;
    final h = _amH;
    final track = widget.activeTrack;
    final lane = _laneIdx ?? -1;
    if (_amVisible == visible &&
        _sentAmW == w &&
        _sentAmH == h &&
        _amTrack == track &&
        _amLane == lane) {
      return;
    }
    _amVisible = visible;
    _sentAmW = w;
    _sentAmH = h;
    _amTrack = track;
    _amLane = lane;
    // 移动端默认显示锚点圆点（不再只在铅笔工具下显示）。
    rust.setAutomationPanel(w, h, visible ? 1 : 0, track, lane, 1);
    // 空闲时切换 lane 不会自己出帧；面板目标/尺寸已写入 Rust，必须唤醒重绘。
    widget.onNeedsFrame?.call();
  }

  /// 把拖动预览推给 wgpu ghost 层；空 map 清除 ghost。
  void _syncGhost() {
    rust.pushAutomationGhost([
      for (final e in _movePreview.entries) (e.key, e.value.$1, e.value.$2),
    ]);
  }

  /// 绘制区布局：同步逻辑尺寸给 Rust；物理尺寸由外层 LayoutBuilder 上报。
  ///
  /// layout 阶段不直接跨 FFI：一帧内可能多次 layout（旋转、键盘、AM 高度拖动），
  /// 登记到帧末再发送，和主画布尺寸上报保持一致。
  void _onPlotLayout(Size size) {
    if (size.width < 1 || size.height < 1) {
      return;
    }
    _amW = size.width;
    _amH = size.height;
    if (_amStateFlushScheduled) {
      return;
    }
    _amStateFlushScheduled = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _amStateFlushScheduled = false;
      if (mounted) {
        _sendAmState();
      }
    });
  }

  /// 当前选中的 lane 下标（null = 力度）。
  int? get _laneIdx {
    if (widget.isConductor) {
      return widget.lanes.isEmpty ? null : 0;
    }
    return _selectedLane != null && _selectedLane! < widget.lanes.length
        ? _selectedLane
        : null;
  }

  /// 按插入自动化的 target 语义查找 lane（PB/RPN 兼容 MIDI 导入的 Param 映射）。
  int _findLane(int kind, int number) {
    for (var i = 0; i < widget.lanes.length; i++) {
      if (_matchesTarget(widget.lanes[i], kind, number)) {
        return i;
      }
    }
    return -1;
  }

  bool _matchesTarget(AutomationLaneData lane, int kind, int number) {
    if (lane.kind != kind) {
      return false;
    }
    // PB：Param{ChannelInstrument, PITCH_BEND} 也映射为 kind 0。
    if (kind == 1) {
      return true;
    }
    if (lane.number == number) {
      return true;
    }
    // 导入的 RPN 可能是 Param lane（number=-1），按名称兜底匹配。
    if (kind == 3 && lane.number < 0) {
      final name = MidiNames.instance.rpn[number];
      return name != null && name.isNotEmpty && lane.name.contains(name);
    }
    return false;
  }

  @override
  void dispose() {
    widget.cancelSignal.removeListener(_onExternalCancel);
    rust.setAutomationPanel(0, 0, 0, widget.activeTrack, _laneIdx ?? -1, 0);
    rust.setAutomationSelection(const []);
    rust.pushAutomationGhost(const []);
    _lpTicker.dispose();
    _marqueeTicker.dispose();
    _lpProgress.dispose();
    _lpPos.dispose();
    _hintPos.dispose();
    _hintProgress.dispose();
    _velocityPreview.dispose();
    super.dispose();
  }

  void _beginLpWatch(Offset p) {
    _lpStart = DateTime.now();
    _lpPos.value = p;
    _lpProgress.value = 0;
    if (!_lpTicker.isActive) {
      _lpTicker.start();
    }
  }

  void _onLpTick(Duration _) {
    final start = _lpStart;
    if (start != null) {
      final ms = DateTime.now().difference(start).inMilliseconds;
      _lpProgress.value = ms <= 200 ? 0 : ((ms - 200) / 300).clamp(0.0, 1.0);
    }
    final hint = _hintStart;
    if (hint != null) {
      final ms = DateTime.now().difference(hint).inMilliseconds;
      final t = (ms / 420).clamp(0.0, 1.0);
      _hintProgress.value = t;
      if (t >= 1) {
        _hintStart = null;
        _hintPos.value = null;
        _hintProgress.value = 0;
      }
    }
    if (_lpStart == null && _hintStart == null && _lpTicker.isActive) {
      _lpTicker.stop();
    }
  }

  void _startHint(Offset p) {
    _hintPos.value = p;
    _hintProgress.value = 0;
    _hintStart = DateTime.now();
    if (!_lpTicker.isActive) {
      _lpTicker.start();
    }
  }

  void _endLpWatch() {
    _lpStart = null;
    _lpPos.value = null;
    _lpProgress.value = 0;
    // 提示动画可以继续走完；只有没有提示时才停 ticker。
    if (_hintStart == null && _lpTicker.isActive) {
      _lpTicker.stop();
    }
  }

  void _setMarqueeTarget(Rect target) {
    final from = _marqueeDisplay ?? target;
    _marqueeFrom = from;
    _marqueeTo = target;
    _marqueeAnimStart = DateTime.now();
    if (!_marqueeTicker.isActive) {
      _marqueeTicker.start();
    }
  }

  void _onMarqueeTick(Duration _) {
    final start = _marqueeAnimStart;
    final from = _marqueeFrom;
    final to = _marqueeTo;
    if (start == null || from == null || to == null) {
      _marqueeTicker.stop();
      return;
    }
    final t = (DateTime.now().difference(start).inMilliseconds / 90).clamp(
      0.0,
      1.0,
    );
    final display = Rect.lerp(from, to, Curves.easeOutCubic.transform(t));
    _marqueeDisplay = display;
    if (t >= 1) {
      _marqueeDisplay = to;
      _marqueeAnimStart = null;
      _marqueeTicker.stop();
    }
    if (mounted) {
      setState(() {});
    }
  }

  void _clearVelocityStroke() {
    _velocityStrokeActive = false;
    _velocityPoints.clear();
    _velocityTouched.clear();
    _velocityMarkerActive = false;
    _velocityMarkerTrack = -1;
    _velocityMarkerNoteId = null;
    _velocityMarkerKey = null;
    _velocityPreview.value = const [];
  }

  void _syncSelection() {
    rust.setAutomationSelection(_selectedTicks);
  }

  bool _selectionMenuBusy = false;

  /// 异步菜单/弹窗打开期间若目标或选区被外部改动，epoch 递增使其结果作废。
  int _interactionEpoch = 0;

  bool _isInteractionCurrent(int epoch) =>
      mounted && epoch == _interactionEpoch;

  /// 选框菜单：只做针对整段选区的操作（复制 / 删除 / 批量处理）。
  Future<void> _showMarqueeMenu(Offset global) async {
    final epoch = _interactionEpoch;
    final action = await showFloatingActionMenu(
      context,
      globalPosition: global,
      actions: [
        SheetAction(
          value: 'copy',
          label: l.copy,
          icon: Icons.content_copy,
          enabled: _selectedTicks.isNotEmpty,
        ),
        SheetAction(
          value: 'delete',
          label: l.delete,
          icon: Icons.delete_outline,
          danger: true,
          enabled: _selectedTicks.isNotEmpty,
        ),
        SheetAction(
          value: 'batch',
          label: l.batchProcess,
          icon: Icons.tune,
          enabled: _selectedTicks.isNotEmpty,
        ),
      ],
    );
    if (!mounted || !_isInteractionCurrent(epoch) || action == null) {
      return;
    }
    switch (action) {
      case 'copy':
        if (rust.automationCopy() == 1) {
          showSnack(context, l.copied, duration: const Duration(seconds: 1));
        }
      case 'delete':
        await _confirmDeleteSelection();
      case 'batch':
        await _runSelectionAction(24);
    }
  }

  /// 单个锚点菜单：复制 / 粘贴 / 修改 / 插入 / 删除。
  Future<void> _showAnchorMenu({
    required Offset global,
    required int tick,
    int? modifyTick,
  }) async {
    final epoch = _interactionEpoch;
    final canPaste = rust.automationClipboardEmpty() == 0;
    final action = await showFloatingActionMenu(
      context,
      globalPosition: global,
      actions: [
        SheetAction(
          value: 'copy',
          label: l.copy,
          icon: Icons.content_copy,
          enabled: _selectedTicks.isNotEmpty,
        ),
        SheetAction(
          value: 'paste',
          label: l.paste,
          icon: Icons.content_paste,
          enabled: canPaste,
        ),
        SheetAction(
          value: 'modify',
          label: l.edit,
          icon: Icons.edit_outlined,
          enabled: modifyTick != null,
        ),
        SheetAction(
          value: 'insert',
          label: l.insert,
          icon: Icons.add_circle_outline,
        ),
        SheetAction(
          value: 'delete',
          label: l.delete,
          icon: Icons.delete_outline,
          danger: true,
          enabled: _selectedTicks.isNotEmpty,
        ),
      ],
    );
    if (!mounted || !_isInteractionCurrent(epoch) || action == null) {
      return;
    }
    switch (action) {
      case 'copy':
        if (rust.automationCopy() == 1) {
          showSnack(context, l.copied, duration: const Duration(seconds: 1));
        }
      case 'paste':
        _pasteAutomationAt(tick);
      case 'modify':
        if (modifyTick != null) {
          await _editAnchorAt(modifyTick);
        }
      case 'insert':
        widget.onInsertAtTick(tick.toDouble());
      case 'delete':
        await _confirmDeleteSelection();
    }
  }

  /// 没有按到锚点/选框：只给粘贴、插入。
  Future<void> _showAutomationEmptyMenu(int tick, Offset global) async {
    final epoch = _interactionEpoch;
    final canPaste = rust.automationClipboardEmpty() == 0;
    final action = await showFloatingActionMenu(
      context,
      globalPosition: global,
      actions: [
        SheetAction(
          value: 'paste',
          label: l.paste,
          icon: Icons.content_paste,
          enabled: canPaste,
        ),
        SheetAction(
          value: 'insert',
          label: l.insert,
          icon: Icons.add_circle_outline,
        ),
      ],
    );
    if (!mounted || !_isInteractionCurrent(epoch) || action == null) {
      return;
    }
    switch (action) {
      case 'paste':
        _pasteAutomationAt(tick);
      case 'insert':
        widget.onInsertAtTick(tick.toDouble());
    }
  }

  Future<void> _confirmDeleteSelection() async {
    final epoch = _interactionEpoch;
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text(l.deleteSelectionConfirm),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(ctx).pop(false),
            child: Text(l.cancel),
          ),
          FilledButton(
            onPressed: () => Navigator.of(ctx).pop(true),
            child: Text(l.delete),
          ),
        ],
      ),
    );
    if (ok == true && _isInteractionCurrent(epoch)) {
      await _runSelectionAction(11);
    }
  }

  void _pasteAutomationAt(int tick) {
    if (rust.automationPaste(tick.toDouble()) == 1) {
      _clearSelection();
      setState(() {});
      widget.onReload();
    }
  }

  /// 打开锚点插值选择器：先向 Rust 取当前 lane 的形状状态。
  Future<void> _showShapeSheet() async {
    final epoch = _interactionEpoch;
    final ptr = rust.automationShapeJson();
    if (ptr == ffi.nullptr) {
      return;
    }
    final Map<String, dynamic> data;
    try {
      final raw = jsonDecode(ptr.toDartString());
      if (raw is! Map<String, dynamic>) {
        return;
      }
      data = raw;
    } catch (_) {
      return;
    } finally {
      rust.freeString(ptr);
    }
    if (!mounted) {
      return;
    }
    final current = data['current'] as int? ?? -1;
    final count = data['count'] as int? ?? 0;
    final items = (data['items'] as List<dynamic>? ?? const [])
        .whereType<Map<String, dynamic>>()
        .toList();
    if (items.isEmpty || count <= 0) {
      return;
    }
    final picked = await showDialog<int>(
      context: context,
      builder: (_) =>
          _ShapePickerDialog(current: current, count: count, items: items),
    );
    if (picked == null || !_isInteractionCurrent(epoch)) {
      return;
    }
    if (rust.automationApplyShape(picked) <= 0) {
      return;
    }
    // 整条 lane 的插值改写可能很重：走后台文档任务。
    await widget.onDocJob?.call();
    if (!_isInteractionCurrent(epoch)) {
      return;
    }
    setState(() {});
    widget.onReload();
  }

  /// 起止点按当前量化档吸附成 tick 区间，与 PR/AR 框选完全一致：
  /// 两端都吸附；区间至少一个量化间隔；命中判定为 `[lo, hi)`。
  (double, double) _snapMarquee(Offset a, Offset b) {
    final ta = _snapTickAt(a.dx);
    final tb = _snapTickAt(b.dx);
    var lo = math.min(ta, tb);
    var hi = math.max(ta, tb);
    if (hi <= lo) {
      hi = lo + _marqueeInterval;
    }
    return (lo, hi);
  }

  Rect? _marqueeRectFromTicks((double, double) range) {
    return Rect.fromLTRB(
      _xOfTick(range.$1),
      0,
      _xOfTick(range.$2),
      widget.canvasHeight,
    );
  }

  Future<void> _runSelectionAction(int id) async {
    if (_selectionMenuBusy) {
      return;
    }
    _selectionMenuBusy = true;
    final epoch = _interactionEpoch;
    try {
      if (id == 24) {
        final spec = await showBatchEditDialog(context, automation: true);
        if (spec == null || !_isInteractionCurrent(epoch)) {
          return;
        }
        if (rust.automationBatchEdit(spec.value, spec.tick) == 1) {
          await widget.onDocJob?.call();
          if (!_isInteractionCurrent(epoch)) {
            return;
          }
          setState(() {});
          widget.onReload();
        }
        return;
      }
      if (!_isInteractionCurrent(epoch)) {
        return;
      }
      if (rust.selectionAction(1, id) == 1) {
        // 锚点批量操作在后台任务里跑；结束后再清选择/重载 lane。
        await widget.onDocJob?.call();
        if (!_isInteractionCurrent(epoch)) {
          return;
        }
        if (id == 11) {
          _clearSelection();
        }
        setState(() {});
        widget.onReload();
      }
    } finally {
      _selectionMenuBusy = false;
    }
  }

  void _clearSelection() {
    _selectedTicks.clear();
    _marqueeSelectedBefore.clear();
    _marqueeTicksBefore = null;
    _singleSelection = false;
    _dragAnchorTick = null;
    _movePreview = {};
    _marqueeActive = false;
    _marqueeStart = null;
    _marqueeCurrent = null;
    _marqueeTicks = null;
    _marqueeDisplay = null;
    _marqueeAnimStart = null;
    if (_marqueeTicker.isActive) {
      _marqueeTicker.stop();
    }
    _awaitSnapBreak = false;
    _dragBaseTicks.clear();
    _dragAnchors.clear();
    _syncGhost();
    _syncSelection();
  }

  double _tickAt(double x) {
    final s = widget.snap.value;
    final ppu = s[SnapField.ppu];
    final scrollX = s[SnapField.scrollX];
    final kbW = s[SnapField.leftPanelW];
    if (ppu <= 0) {
      return 0.0;
    }
    final px = x - (kbW - AutomationPainter.comboWidth);
    final tick = (px + scrollX) / ppu;
    return tick < 0.0 ? 0.0 : tick;
  }

  /// 与 PR 共用量化档位：`tickAtX` 需要画布内容坐标（AM 的 combo 列宽即键盘宽）。
  double _snapTickAt(double localX) =>
      rust.tickAtX(localX + AutomationPainter.comboWidth);

  double _xOfTick(double tick) {
    final s = widget.snap.value;
    return tick * s[SnapField.ppu] -
        s[SnapField.scrollX] +
        (s[SnapField.leftPanelW] - AutomationPainter.comboWidth);
  }

  double _yOfValue(double value) =>
      widget.canvasHeight * (1.0 - value.clamp(0.0, 1.0));

  double _valueAtY(double y) =>
      (1.0 - (y / widget.canvasHeight)).clamp(0.0, 1.0);

  /// 与 wgpu shader / 桌面共用的力度轴：上下按最大圆点半径留白，
  /// 1..=127 全量程可显示。
  double _velocityY(double vel01) {
    const baseRadius = 6.0;
    const pad = baseRadius * 1.25;
    final usable = (widget.canvasHeight - pad * 2.0).clamp(
      0.0,
      double.infinity,
    );
    return pad + (1.0 - vel01.clamp(0.0, 1.0)) * usable;
  }

  double _velocityAt(double y) {
    const baseRadius = 6.0;
    const pad = baseRadius * 1.25;
    final usable = (widget.canvasHeight - pad * 2.0).clamp(
      0.0,
      double.infinity,
    );
    if (usable <= 0) {
      return 1.0;
    }
    final t = 1.0 - (y - pad) / usable;
    return (1.0 + 126.0 * t).clamp(1.0, 127.0);
  }

  /// 命中锚点（屏幕欧氏距离 24px 内，触摸目标更大）。
  ///
  /// 先按横向 24px 把屏幕位置换算成 tick 区间，再二分定位候选锚点；
  /// 只检查窗口内锚点，避免每帧线性扫整条 lane。
  double? _hitAnchor(AutomationLaneData lane, Offset p) {
    final points = lane.points;
    if (points.isEmpty || widget.snap.value[SnapField.ppu] <= 0) {
      return null;
    }
    const radius = 24.0;
    final loTick = _tickAt(p.dx - radius - 1.0);
    final hiTick = _tickAt(p.dx + radius + 1.0);
    double? best;
    var bestDist = radius * radius;
    for (var i = lowerBoundTick(points, loTick); i < points.length; i++) {
      final q = points[i];
      if (q.dx > hiTick) {
        break;
      }
      final dx = _xOfTick(q.dx) - p.dx;
      final dy = _yOfValue(q.dy) - p.dy;
      final dist = dx * dx + dy * dy;
      if (dist < bestDist) {
        bestDist = dist;
        best = q.dx;
      }
    }
    return best;
  }

  int _velocityLowerBound(double tick) {
    var lo = 0;
    var hi = widget.velocity.length;
    while (lo < hi) {
      final mid = (lo + hi) >> 1;
      if (widget.velocity[mid].$1 < tick) {
        lo = mid + 1;
      } else {
        hi = mid;
      }
    }
    return lo;
  }

  /// 把一个线段扫过的力度条写入预览。正式修改由 Rust 在松手时按原音符重算。
  void _hitVelocitySegment((double, double) a, (double, double) b) {
    final s = widget.snap.value;
    final ppu = s[SnapField.ppu];
    if (ppu <= 0 || widget.activeTrack < 0) {
      return;
    }
    final hit = 2.0 / ppu;
    final lo = (a.$1 < b.$1 ? a.$1 : b.$1) - hit;
    final hi = (a.$1 > b.$1 ? a.$1 : b.$1) + hit;
    final denom = b.$1 - a.$1;
    for (var i = _velocityLowerBound(lo); i < widget.velocity.length; i++) {
      final (tick, len, _, track) = widget.velocity[i];
      if (tick > hi) {
        break;
      }
      if (tick < lo || track != widget.activeTrack) {
        continue;
      }
      final f = denom.abs() < 1e-9 ? 0.0 : (tick - a.$1) / denom;
      final velocity = (a.$2 + (b.$2 - a.$2) * f).clamp(1.0, 127.0);
      _velocityTouched[(tick.round(), track)] = (
        tick,
        len,
        (velocity - 1.0) / 126.0,
        track,
      );
    }
    _velocityPreview.value = _velocityTouched.values.toList(growable: false);
  }

  void _setVelocityStatus((double, double) p) {
    widget.status.value = EditStatus(
      position: widget.formatTick(p.$1),
      primary: p.$2.round().toString(),
    );
  }

  bool _startVelocityStroke(Offset p) {
    if (!widget.velocityDrawEnabled || _laneIdx != null) {
      return false;
    }
    final point = (_tickAt(p.dx), _velocityAt(p.dy));
    _velocityStrokeActive = true;
    _velocityPoints
      ..clear()
      ..add(point);
    _velocityTouched.clear();
    _hitVelocitySegment(point, point);
    _setVelocityStatus(point);
    return true;
  }

  void _handleVelocityTap(Offset p) {
    if (!widget.velocityDrawEnabled || _laneIdx != null) {
      return;
    }
    final point = (_tickAt(p.dx), _velocityAt(p.dy));
    _setVelocityStatus(point);
    widget.onVelocityCommit([point]);
    widget.status.value = null;
  }

  void _handleVelocityUpdate(Offset p) {
    if (!_velocityStrokeActive) {
      return;
    }
    final point = (_tickAt(p.dx), _velocityAt(p.dy));
    final last = _velocityPoints.last;
    _velocityPoints.add(point);
    _hitVelocitySegment(last, point);
    _setVelocityStatus(point);
  }

  void _finishVelocityStroke() {
    if (!_velocityStrokeActive) {
      return;
    }
    final points = List<(double, double)>.unmodifiable(_velocityPoints);
    _clearVelocityStroke();
    widget.status.value = null;
    if (points.isNotEmpty) {
      widget.onVelocityCommit(points);
    }
  }

  /// 命中移动端力度 marker：圆点优先，其次 gate 横线。返回
  /// `(tick, len, velocity01, track, noteId, key)`。
  ///
  /// 圆点先查 Rust 原始音符分桶（不受 LOD 摘要是否保留该音影响），未命中
  /// 再回退到摘要/可见条目的 gate 横线；摘要横线也必须回查原始音符 id，
  /// 解析不到身份就不进入编辑，松手按 id 精确提交。
  (double, double, double, int, int?, int?)? _hitVelocityMarker(Offset p) {
    if (_laneIdx != null || widget.isConductor) {
      return null;
    }
    final s = widget.snap.value;
    final ppu = s[SnapField.ppu];
    if (ppu <= 0) {
      return null;
    }
    const radius = 6.0;
    const slop = 6.0;
    final slopPx = radius + slop;
    final raw = rust.hitVelocityNote(
      widget.activeTrack,
      _tickAt(p.dx),
      _velocityAt(p.dy),
      ppu,
      widget.canvasHeight,
      slopPx,
    );
    if (raw != null) {
      return (
        raw.tick,
        raw.len,
        ((raw.velocity - 1.0) / 126.0).clamp(0.0, 1.0),
        raw.track,
        raw.id,
        raw.key,
      );
    }
    if (widget.velocity.isEmpty) {
      return null;
    }
    final circleHit = slopPx * slopPx;
    (double, double, double, int, int?, int?)? best;
    var bestDist = double.infinity;
    for (final bar in widget.velocity.reversed) {
      final (tick, len, vel01, track) = bar;
      // 当前 FFI 的 velocity_stroke 只改 activeTrack：先只允许命中它。
      if (track != widget.activeTrack) {
        continue;
      }
      final cx = _xOfTick(tick);
      final cy = _velocityY(vel01);
      final dx = p.dx - cx;
      final dy = p.dy - cy;
      final d2 = dx * dx + dy * dy;
      final gate = len * ppu;
      final lineHit = dy.abs() <= slop && p.dx >= cx && p.dx <= cx + gate;
      if (d2 <= circleHit || lineHit) {
        if (d2 < bestDist) {
          // 摘要横线只提供位置；编辑必须落到真实音符身份，不能退回按 tick
          // 整笔重算（那样同起点其它 key/重音会被一起改）。
          final resolved = rust.hitVelocityNote(
            widget.activeTrack,
            tick,
            1.0 + 126.0 * vel01,
            ppu,
            widget.canvasHeight,
            slopPx,
          );
          if (resolved == null) {
            continue;
          }
          bestDist = d2;
          best = (
            resolved.tick,
            resolved.len,
            ((resolved.velocity - 1.0) / 126.0).clamp(0.0, 1.0),
            resolved.track,
            resolved.id,
            resolved.key,
          );
        }
      }
    }
    return best;
  }

  bool _startVelocityMarker(Offset p) {
    if (_laneIdx != null || !widget.markerDragEnabled) {
      return false;
    }
    // 铅笔/直线仍画画线；选框等允许 marker 拖动的工具才进入力度编辑。
    if (widget.velocityDrawEnabled && widget.pencilActive) {
      return false;
    }
    final hit = _hitVelocityMarker(p);
    if (hit == null) {
      return false;
    }
    final (tick, len, _, track, noteId, key) = hit;
    _velocityMarkerActive = true;
    _velocityMarkerTick = tick;
    _velocityMarkerLen = len;
    _velocityMarkerTrack = track;
    _velocityMarkerNoteId = noteId;
    _velocityMarkerKey = key;
    _velocityMarkerVelocity = _velocityAt(p.dy);
    _velocityTouched.clear();
    _velocityPreview.value = [
      (tick, len, (_velocityMarkerVelocity - 1.0) / 126.0, track),
    ];
    _setVelocityStatus((tick, _velocityMarkerVelocity));
    setState(() {});
    return true;
  }

  void _updateVelocityMarker(Offset p) {
    if (!_velocityMarkerActive) {
      return;
    }
    _velocityMarkerVelocity = _velocityAt(p.dy);
    _velocityPreview.value = [
      (
        _velocityMarkerTick,
        _velocityMarkerLen,
        (_velocityMarkerVelocity - 1.0) / 126.0,
        _velocityMarkerTrack,
      ),
    ];
    _setVelocityStatus((_velocityMarkerTick, _velocityMarkerVelocity));
    setState(() {});
  }

  void _finishVelocityMarker() {
    if (!_velocityMarkerActive) {
      return;
    }
    final tick = _velocityMarkerTick;
    final velocity = _velocityMarkerVelocity;
    final noteId = _velocityMarkerNoteId;
    final key = _velocityMarkerKey;
    final track = _velocityMarkerTrack;
    _velocityMarkerActive = false;
    _velocityMarkerTrack = -1;
    _velocityMarkerNoteId = null;
    _velocityMarkerKey = null;
    _velocityPreview.value = const [];
    widget.status.value = null;
    if (noteId != null && key != null) {
      widget.onVelocityNoteCommit(noteId, key, tick, track, velocity);
    }
    setState(() {});
  }

  /// 选中集合里若有离网锚点，先把它们吸附到最近网格；第一次拖动不额外位移。
  /// 返回是否进入“等待跨过量化线”的状态。
  bool _snapSelectionToGrid(AutomationLaneData lane) {
    final preview = <int, (int, double)>{};
    _dragBaseTicks.clear();
    _dragAnchors.clear();
    for (final oldTick in _selectedTicks) {
      final p = pointAtTick(lane.points, oldTick);
      if (p == null) {
        continue;
      }
      _dragAnchors[oldTick] = p;
      final snapped = _snapTickAt(_xOfTick(p.dx)).round();
      _dragBaseTicks[oldTick] = snapped;
      if (snapped != oldTick) {
        preview[oldTick] = (snapped, p.dy);
      }
    }
    if (preview.isEmpty) {
      return false;
    }
    _movePreview = preview;
    return true;
  }

  void _resetLine() {
    _lineActive = false;
    _lineStartPos = null;
    _lineCurrentPos = null;
    _lineStartTick = null;
    _lineStartValue = null;
  }

  /// 直线起点：记住吸附 tick 与当前值（力度模式用 velocity01）。
  void _startLine(Offset pos) {
    _lineActive = true;
    _lineStartPos = pos;
    _lineCurrentPos = pos;
    _lineStartTick = _snapTickAt(pos.dx);
    _lineStartValue = _laneIdx == null
        ? _velocityAt(pos.dy) / 127.0
        : _valueAtY(pos.dy);
    _selectedTicks.clear();
    _movePreview = {};
    _syncGhost();
    setState(() {});
  }

  /// 直线松手：按当前工具写入力度/自动化（Rust 侧按 PR 量化补点、一笔 undo）。
  void _finishLine() {
    final startPos = _lineStartPos;
    final endPos = _lineCurrentPos;
    final t0 = _lineStartTick;
    final v0 = _lineStartValue;
    _resetLine();
    setState(() {});
    if (startPos == null || endPos == null || t0 == null || v0 == null) {
      return;
    }
    final t1 = _snapTickAt(endPos.dx);
    final v1 = _laneIdx == null
        ? _velocityAt(endPos.dy) / 127.0
        : _valueAtY(endPos.dy);
    final laneIdx = _laneIdx;
    final ok = laneIdx == null
        ? rust.velocityLine(t0, v0, t1, v1)
        : rust.automationLine(
            widget.lanes[laneIdx].kind,
            widget.lanes[laneIdx].number,
            widget.activeTrack,
            t0,
            v0,
            t1,
            v1,
          );
    if (ok == 1) {
      widget.onReload();
    }
  }

  /// 长按由手势竞技场赢过拖动，按住不动不会进入 [_handlePanStart]。
  ///
  /// 命中锚点（铅笔）→ 单锚点菜单；在已有选框内 → 选框菜单；
  /// 其余 → 插入/粘贴菜单。三种菜单职责不同，不混用。
  Future<void> _handleLongPressStart(LongPressStartDetails d) async {
    _endLpWatch();
    final laneIdx = _laneIdx;
    if (laneIdx == null || laneIdx >= widget.lanes.length) {
      // 力度栏没有锚点菜单，但拖动仍可拉框：长按完成也给可框选提示。
      if (widget.marqueeEnabled) {
        _startHint(d.localPosition);
      }
      return;
    }
    final lane = widget.lanes[laneIdx];
    final tick = _snapTickAt(d.localPosition.dx).round();
    final canDragAnchor = widget.pencilActive || widget.marqueeEnabled;
    final hit = canDragAnchor ? _hitAnchor(lane, d.localPosition) : null;
    final hitTick = hit?.round();
    final inMarquee =
        _marqueeTicks != null &&
        (_marqueeRectFromTicks(_marqueeTicks!)?.contains(d.localPosition) ??
            false);
    if (hitTick != null) {
      if (!_selectedTicks.contains(hitTick)) {
        _selectedTicks
          ..clear()
          ..add(hitTick);
        _marqueeTicks = null;
      }
      _singleSelection = _selectedTicks.length == 1;
      _movePreview = {};
      _syncGhost();
      _syncSelection();
      setState(() {});
      await _showAnchorMenu(
        global: d.globalPosition,
        tick: tick,
        modifyTick: hitTick,
      );
      return;
    }
    if (inMarquee) {
      await _showMarqueeMenu(d.globalPosition);
      return;
    }
    if (widget.marqueeEnabled) {
      // 长按空白进入选框；松手前不弹菜单（拖动即框选）。
      _startMarquee(d.localPosition);
      _longPressMarquee = true;
      return;
    }
    _startHint(d.localPosition);
    await _showAutomationEmptyMenu(tick, d.globalPosition);
  }

  /// 长按后拖动：更新选框范围。
  void _handleLongPressMove(LongPressMoveUpdateDetails d) {
    if (!_longPressMarquee || !_marqueeActive) {
      return;
    }
    _marqueeCurrent = d.localPosition;
    final start = _marqueeStart;
    if (start != null) {
      final target = _marqueeRectFromTicks(
        _snapMarquee(start, d.localPosition),
      );
      if (target != null && target != _marqueeTo) {
        _setMarqueeTarget(target);
      }
    }
    setState(() {});
  }

  /// 长按松手：拖动过就提交选框；没拖动则还原为空白的插入/粘贴菜单。
  Future<void> _handleLongPressEnd(LongPressEndDetails d) async {
    if (!_longPressMarquee) {
      return;
    }
    _longPressMarquee = false;
    final start = _marqueeStart;
    final cur = _marqueeCurrent;
    final hadDrag =
        start != null && cur != null && (cur.dx - start.dx).abs() >= 3;
    _finishMarquee();
    if (!hadDrag) {
      await _showAutomationEmptyMenu(
        _snapTickAt(d.localPosition.dx).round(),
        d.globalPosition,
      );
    }
  }

  /// 修改单个锚点：tick + value 弹窗。
  Future<void> _editAnchorAt(int tick) async {
    final epoch = _interactionEpoch;
    final laneIdx = _laneIdx;
    if (laneIdx == null || laneIdx >= widget.lanes.length) {
      return;
    }
    final lane = widget.lanes[laneIdx];
    final point = pointAtTick(lane.points, tick) ?? Offset(tick.toDouble(), 0);
    final isTempo = lane.kind == 0;
    final max = lane.max > 0 ? lane.max : 1.0;
    final result = await showAutomationAnchorDialog(
      context,
      laneName: _canonicalLabel(lane) ?? _laneLabel(lane),
      tick: tick,
      value: (point.dy.clamp(0.0, 1.0) * max),
      max: max,
      isTempo: isTempo,
    );
    if (result == null || !_isInteractionCurrent(epoch)) {
      return;
    }
    final (newTick, rawValue) = result;
    final normalized = (rawValue / max).clamp(0.0, 1.0);
    final ok = rust.moveAutomationAnchors(widget.activeTrack, laneIdx, [
      (tick, newTick, normalized),
    ]);
    if (ok != 1) {
      return;
    }
    _selectedTicks
      ..clear()
      ..add(newTick);
    _singleSelection = true;
    _syncSelection();
    widget.onReload();
    setState(() {});
  }

  /// 开始长按选框（由 LongPress 手势调用，和 PR/AR 一样不是随手拖动）。
  void _startMarquee(Offset p) {
    _marqueeSelectedBefore
      ..clear()
      ..addAll(_selectedTicks);
    _marqueeTicksBefore = _marqueeTicks;
    _selectedTicks.clear();
    _singleSelection = false;
    _dragAnchorTick = null;
    _dragBaseTicks.clear();
    _dragAnchors.clear();
    _movePreview = {};
    _marqueeTicks = null;
    _marqueeActive = true;
    _marqueeStart = p;
    _marqueeCurrent = p;
    _marqueeInterval = rust.quantizeTickInterval().toDouble().clamp(
      1.0,
      double.infinity,
    );
    final target = _marqueeRectFromTicks(_snapMarquee(p, p));
    _marqueeDisplay = target;
    _marqueeTo = target;
    _marqueeAnimStart = null;
    _syncSelection();
    setState(() {});
  }

  /// 单击落一个自动化锚点（铅笔/选框工具）。
  void _createAnchorAt(Offset p) {
    final laneIdx = _laneIdx;
    if (laneIdx == null || laneIdx >= widget.lanes.length) {
      return;
    }
    final lane = widget.lanes[laneIdx];
    final tick = _snapTickAt(p.dx).round();
    final max = lane.max > 0 ? lane.max : 1.0;
    final value = _valueAtY(p.dy) * max;
    // 8px 线段命中容差换算到显示值域；命中已有线段时由 Rust 按曲线分割/
    // Step/线性规则插点，保持原形状。
    final tolerance = 8.0 / widget.canvasHeight * max;
    if (rust.insertAutomationPoint(
          lane.kind,
          lane.number,
          tick.toDouble(),
          widget.activeTrack,
          value,
          tolerance,
        ) !=
        1) {
      return;
    }
    _selectedTicks
      ..clear()
      ..add(tick);
    _singleSelection = true;
    _marqueeTicks = null;
    _syncSelection();
    widget.onReload();
    setState(() {});
  }

  /// 单击锚点直接删除（一步 undo），不需要先进框选再删。
  void _deleteAnchorAt(int tick) {
    final laneIdx = _laneIdx;
    if (laneIdx == null || laneIdx >= widget.lanes.length) {
      return;
    }
    if (rust.deleteAutomationAnchors(widget.activeTrack, laneIdx, [tick]) !=
        1) {
      return;
    }
    _selectedTicks.remove(tick);
    if (_selectedTicks.isEmpty) {
      _marqueeTicks = null;
    }
    _singleSelection = _selectedTicks.length == 1;
    setState(() {});
    _syncSelection();
    widget.onReload();
  }

  /// 单点锚点编辑 / 框选：
  /// - 按在锚点上：选中（未选中则替换选择），拖动可改 tick+value；
  /// - 快速滑动空白：平移时间轴；
  /// - 长按空白后拖动：框选。
  void _handlePanStart(DragStartDetails d) {
    _endLpWatch();
    final startPos = _panDownPos ?? d.localPosition;
    final currentPos = d.localPosition;
    if (widget.lineTool) {
      _startLine(startPos);
      _lineCurrentPos = currentPos;
      setState(() {});
      return;
    }
    if (_laneIdx == null) {
      if (_startVelocityMarker(startPos)) {
        if (currentPos != startPos) {
          _updateVelocityMarker(currentPos);
        }
        return;
      }
      if (_startVelocityStroke(startPos)) {
        if (currentPos != startPos) {
          _handleVelocityUpdate(currentPos);
        }
        return;
      }
      // 手形/橡皮/刷子或力度栏空白：落到下方平移分支。
    }
    final laneIdx = _laneIdx;
    if (laneIdx != null && laneIdx >= widget.lanes.length) {
      return;
    }
    if (laneIdx != null) {
      final s = widget.snap.value;
      if (s[SnapField.ppu] <= 0) {
        return;
      }
      final lane = widget.lanes[laneIdx];
      widget.status.value = null;
      // 铅笔和选框工具都可以直接按住锚点拖动位置；空白处仍按各自逻辑处理。
      final canDragAnchor = widget.pencilActive || widget.marqueeEnabled;
      final hit = canDragAnchor ? _hitAnchor(lane, startPos) : null;
      if (hit != null) {
        final hitTick = hit.round();
        if (!_selectedTicks.contains(hitTick)) {
          _selectedTicks
            ..clear()
            ..add(hitTick);
          _marqueeTicks = null;
        }
        _singleSelection = _selectedTicks.length == 1;
        _dragAnchorTick = hit;
        // 以真实按下点为位移基准，首帧越过 slop 的位移完整回放。
        _dragStartSnapTick = _snapTickAt(startPos.dx);
        _dragStartValue = _valueAtY(startPos.dy);
        _movePreview = {};
        _awaitSnapBreak = _snapSelectionToGrid(lane);
        if (_awaitSnapBreak) {
          // 第一次按下就吸附：193 -> 240；在指针跨过下一条量化线前不再移动。
          final moved = _movePreview[_dragAnchorTick!.round()];
          if (moved != null) {
            widget.status.value = EditStatus(
              position: widget.formatTick(moved.$1.toDouble()),
              primary: lane.formatValue(moved.$2),
            );
          }
        }
        _syncGhost();
        _syncSelection();
        if (currentPos != startPos) {
          _updateAnchorDrag(currentPos, lane);
        } else {
          setState(() {});
        }
        return;
      }
    }
    // 空白处快速滑动 = 平移共享时间轴；选框改为长按后拖动（与 PR/AR 一致）。
    if (widget.marqueeEnabled || !widget.pencilActive) {
      _panActive = true;
      _panLast = currentPos;
      final dx = currentPos.dx - startPos.dx;
      if (dx != 0) {
        rust.panBy(dx, 0);
      }
    }
  }

  /// 锚点拖动统一更新（首帧补回 slop 位移与后续 Update 共用）。
  void _updateAnchorDrag(Offset local, AutomationLaneData lane) {
    if (_dragAnchorTick == null ||
        _dragStartSnapTick == null ||
        _dragStartValue == null) {
      return;
    }
    if (_awaitSnapBreak) {
      final now = _snapTickAt(local.dx);
      if (now == _dragStartSnapTick) {
        return;
      }
      // 第一次跨过量化线：保持“只吸附”的结果，把位移基准重置到当前位置。
      _dragStartSnapTick = now;
      _dragStartValue = _valueAtY(local.dy);
      _awaitSnapBreak = false;
      return;
    }
    final dt = _snapTickAt(local.dx) - _dragStartSnapTick!;
    final dv = _valueAtY(local.dy) - _dragStartValue!;
    // 批量移动保持统一位移：最左锚点碰到 0 就整体停住，读数与实际落点一致。
    final minSel = _selectedTicks.isEmpty ? 0 : _selectedTicks.reduce(math.min);
    final effectiveDt = math.max(dt, -minSel.toDouble());
    final preview = <int, (int, double)>{};
    for (final entry in _dragAnchors.entries) {
      final oldTick = entry.key;
      final p = entry.value;
      final baseTick = _dragBaseTicks[oldTick] ?? p.dx.round();
      final newTick = math.max(0, (baseTick + effectiveDt).round());
      final newValue = _singleSelection ? (p.dy + dv).clamp(0.0, 1.0) : p.dy;
      preview[oldTick] = (newTick, newValue);
    }
    setState(() => _movePreview = preview);
    _syncGhost();
    if (_singleSelection) {
      final moved = preview[_dragAnchorTick!.round()];
      if (moved != null) {
        widget.status.value = EditStatus(
          position: widget.formatTick(moved.$1.toDouble()),
          primary: lane.formatValue(moved.$2),
        );
      }
    } else {
      final dti = effectiveDt.round();
      widget.status.value = EditStatus(
        hidePosition: true,
        primary: '${dti >= 0 ? '+' : ''}$dti tick',
        secondary: '×${_selectedTicks.length}',
      );
    }
  }

  void _handlePanUpdate(DragUpdateDetails d) {
    if (_lineActive) {
      setState(() => _lineCurrentPos = d.localPosition);
      return;
    }
    if (_velocityMarkerActive) {
      _updateVelocityMarker(d.localPosition);
      return;
    }
    if (_velocityStrokeActive) {
      _handleVelocityUpdate(d.localPosition);
      return;
    }
    if (_panActive) {
      final last = _panLast;
      _panLast = d.localPosition;
      if (last != null) {
        rust.panBy(d.localPosition.dx - last.dx, 0);
      }
      return;
    }
    if (_marqueeActive) {
      _marqueeCurrent = d.localPosition;
      final start = _marqueeStart;
      if (start != null) {
        final target = _marqueeRectFromTicks(
          _snapMarquee(start, _marqueeCurrent!),
        );
        if (target != null && target != _marqueeTo) {
          _setMarqueeTarget(target);
        }
      }
      setState(() {});
      return;
    }
    final laneIdx = _laneIdx;
    if (laneIdx == null || laneIdx >= widget.lanes.length) {
      return;
    }
    _updateAnchorDrag(d.localPosition, widget.lanes[laneIdx]);
  }

  void _handlePanEnd() {
    if (_lineActive) {
      _finishLine();
      return;
    }
    if (_velocityMarkerActive) {
      _finishVelocityMarker();
      return;
    }
    if (_velocityStrokeActive) {
      _finishVelocityStroke();
      return;
    }
    if (_panActive) {
      _panActive = false;
      _panLast = null;
      return;
    }
    if (_marqueeActive) {
      _finishMarquee();
      return;
    }
    final laneIdx = _laneIdx;
    final moves = <(int, int, double)>[];
    for (final entry in _movePreview.entries) {
      final oldTick = entry.key;
      final moved = entry.value;
      final original = _dragAnchors[oldTick];
      if (original == null) {
        continue;
      }
      if (moved.$1 == oldTick && (moved.$2 - original.dy).abs() < 1e-6) {
        continue;
      }
      moves.add((oldTick, moved.$1, moved.$2));
    }
    final oldSelected = Set<int>.from(_selectedTicks);
    final wasSingle = _singleSelection;
    _dragAnchorTick = null;
    _dragStartSnapTick = null;
    _dragStartValue = null;
    _movePreview = {};
    _awaitSnapBreak = false;
    _dragBaseTicks.clear();
    _dragAnchors.clear();
    _syncGhost();
    widget.status.value = null;
    setState(() {});
    if (moves.isEmpty) {
      return;
    }
    final ok = rust.moveAutomationAnchors(widget.activeTrack, laneIdx!, moves);
    if (ok != 1) {
      _selectedTicks
        ..clear()
        ..addAll(oldSelected);
      _singleSelection = wasSingle;
      _syncSelection();
      setState(() {});
      return;
    }
    _selectedTicks
      ..clear()
      ..addAll(moves.map((m) => m.$2));
    _singleSelection = wasSingle;
    _syncSelection();
    // 立即回读：旧实现延迟 250ms 会让锚点先弹回旧位置再跳回。
    widget.onReload();
    setState(() {});
  }

  void _finishMarquee() {
    final start = _marqueeStart;
    final end = _marqueeCurrent;
    final laneIdx = _laneIdx;
    _marqueeActive = false;
    _marqueeStart = null;
    _marqueeCurrent = null;
    _marqueeDisplay = null;
    _marqueeAnimStart = null;
    _marqueeSelectedBefore.clear();
    _marqueeTicksBefore = null;
    if (_marqueeTicker.isActive) {
      _marqueeTicker.stop();
    }
    _selectedTicks.clear();
    _singleSelection = false;
    if (start != null &&
        end != null &&
        (end.dx - start.dx).abs() >= 3 &&
        laneIdx != null) {
      // 与 PR/AR 一致：起止点都吸附到当前量化档，选区为 [lo, hi)。
      final range = _snapMarquee(start, end);
      final points = widget.lanes[laneIdx].points;
      for (var i = lowerBoundTick(points, range.$1); i < points.length; i++) {
        final p = points[i];
        if (p.dx >= range.$2) {
          break;
        }
        _selectedTicks.add(p.dx.round());
      }
      // 松手后选框保留（即使没框到锚点），直到点空白/换轨/换 lane。
      // PR/AR 的选框也不会因为没有命中音符而消失。
      _marqueeTicks = range;
    }
    _syncSelection();
    setState(() {});
  }

  void _handlePanCancel({bool notify = true}) {
    _interactionEpoch++;
    _endLpWatch();
    _hintStart = null;
    _hintPos.value = null;
    _hintProgress.value = 0;
    _clearVelocityStroke();
    _resetLine();
    _panActive = false;
    _panLast = null;
    final wasMarquee = _marqueeActive || _longPressMarquee;
    _longPressMarquee = false;
    _marqueeActive = false;
    _marqueeStart = null;
    _marqueeCurrent = null;
    _marqueeDisplay = null;
    _marqueeAnimStart = null;
    if (_marqueeTicker.isActive) {
      _marqueeTicker.stop();
    }
    if (wasMarquee) {
      _selectedTicks
        ..clear()
        ..addAll(_marqueeSelectedBefore);
      _singleSelection = _selectedTicks.length == 1;
      _marqueeTicks = _marqueeTicksBefore;
    }
    _marqueeSelectedBefore.clear();
    _marqueeTicksBefore = null;
    _dragAnchorTick = null;
    _dragStartSnapTick = null;
    _dragStartValue = null;
    _movePreview = {};
    _awaitSnapBreak = false;
    _dragBaseTicks.clear();
    _dragAnchors.clear();
    _syncGhost();
    _syncSelection();
    widget.status.value = null;
    if (notify) {
      setState(() {});
    }
  }

  void _cancelActiveInteraction({bool notify = true}) {
    _dragCancel.reset();
    _panDownPos = null;
    _handlePanCancel(notify: notify);
  }

  void _handleLongPressCancel() {
    _interactionEpoch++;
    _endLpWatch();
    _hintStart = null;
    _hintPos.value = null;
    _hintProgress.value = 0;
    if (_longPressMarquee || _marqueeActive) {
      _dragCancel.reset();
      _handlePanCancel();
      return;
    }
    if (mounted) {
      setState(() {});
    }
  }

  Color get _trackColor {
    if (widget.trackColors.isEmpty) {
      return YinheTheme.accent;
    }
    final i = widget.activeTrack.clamp(0, widget.trackColors.length - 1);
    return widget.trackColors[i];
  }

  /// 与「插入自动化」菜单一致的候选 target（kind, number）。
  static const List<(int, int)> _amTargets = <(int, int)>[
    (1, 0), // Pitch Bend
    (2, 7),
    (2, 10),
    (2, 11),
    (2, 64),
    (2, 71),
    (2, 72),
    (2, 73),
    (2, 74),
    (3, 0),
    (3, 1),
    (3, 2),
  ];

  String _laneLabel(AutomationLaneData lane) {
    if (lane.kind == 2 && lane.number >= 0) {
      return MidiNames.instance.ccLabel(lane.number);
    }
    if (lane.kind == 3 && lane.number >= 0) {
      return MidiNames.instance.rpnLabel(lane.number);
    }
    return lane.name;
  }

  /// 规范化 lane 对应的插入菜单文案；非 AM 支持项返回 null。
  String? _canonicalLabel(AutomationLaneData lane) {
    for (final (kind, number) in _amTargets) {
      if (_matchesTarget(lane, kind, number)) {
        return _targetLabel(kind, number);
      }
    }
    return null;
  }

  String _targetLabel(int kind, int number) {
    if (kind == 1) {
      return 'Pitch Bend';
    }
    if (kind == 2) {
      return MidiNames.instance.ccLabel(number);
    }
    return MidiNames.instance.rpnLabel(number);
  }

  @override
  Widget build(BuildContext context) {
    final lane = _laneIdx == null ? null : widget.lanes[_laneIdx!];
    // 只列「插入自动化」支持的标准目标；旧的任意 CC（CC1/CC91…）不再展示。
    // Conductor 没有音符力度，AM 只有 Tempo 一项。
    final entries = <(String, int)>[];
    if (widget.isConductor) {
      final idx = widget.lanes.indexWhere((ln) => ln.kind == 0);
      entries.add(('Tempo', idx >= 0 ? idx + 1 : 0));
    } else {
      entries.add(('Velocity', 0));
    }
    for (final (kind, number) in _amTargets) {
      if (widget.isConductor) {
        break;
      }
      final idx = widget.lanes.indexWhere(
        (ln) => _matchesTarget(ln, kind, number),
      );
      final label = _targetLabel(kind, number);
      if (idx >= 0) {
        entries.add((label, idx + 1));
      } else {
        entries.add((label, -(kind * 100000 + number + 1)));
      }
    }
    Rect? marquee;
    if (_marqueeActive && _marqueeStart != null && _marqueeCurrent != null) {
      marquee =
          _marqueeDisplay ??
          _marqueeRectFromTicks(_snapMarquee(_marqueeStart!, _marqueeCurrent!));
    } else if (_marqueeTicks != null) {
      // 松手后的选框常驻；每次按当前 tick→像素重建，滚动/缩放后仍贴合网格。
      marquee = _marqueeRectFromTicks(_marqueeTicks!);
    }
    return Container(
      height: widget.height,
      decoration: BoxDecoration(
        border: Border(top: BorderSide(color: YinheTheme.lineFg)),
      ),
      child: Column(
        children: [
          Expanded(
            child: Row(
              children: [
                ColoredBox(
                  color: YinheTheme.bg.withValues(alpha: 0.72),
                  child: SizedBox(
                    width: AutomationPainter.comboWidth,
                    child: Column(
                      children: [
                        Expanded(
                          child: PopupMenuButton<int>(
                            tooltip: l.automationType,
                            padding: EdgeInsets.zero,
                            itemBuilder: (_) => [
                              for (final (label, value) in entries)
                                PopupMenuItem(value: value, child: Text(label)),
                            ],
                            onSelected: (v) {
                              _cancelActiveInteraction();
                              _clearVelocityStroke();
                              _clearSelection();
                              widget.status.value = null;
                              if (v >= 0) {
                                setState(
                                  () => _selectedLane = v == 0 ? null : v - 1,
                                );
                                _publishType();
                                _sendAmState();
                                return;
                              }
                              final code = -v - 1;
                              final kind = code ~/ 100000;
                              final number = code % 100000;
                              if (rust.ensureAutomationLane(
                                    widget.activeTrack,
                                    kind,
                                    number,
                                  ) ==
                                  1) {
                                _pendingTarget = (kind, number);
                                widget.onReload();
                              }
                            },
                            child: Center(
                              child: Text(
                                lane == null
                                    ? 'Velocity'
                                    : _canonicalLabel(lane) ?? _laneLabel(lane),
                                textAlign: TextAlign.center,
                                maxLines: 2,
                                overflow: TextOverflow.ellipsis,
                                style: TextStyle(
                                  color: YinheTheme.textLabel,
                                  fontSize: 10,
                                ),
                              ),
                            ),
                          ),
                        ),
                        if (lane != null) ...[
                          Container(height: 1, color: YinheTheme.lineFg),
                          Expanded(
                            child: GestureDetector(
                              behavior: HitTestBehavior.opaque,
                              onTap: _showShapeSheet,
                              child: Center(
                                child: Icon(
                                  Icons.show_chart,
                                  size: 16,
                                  color: YinheTheme.textLabel,
                                ),
                              ),
                            ),
                          ),
                        ],
                      ],
                    ),
                  ),
                ),
                Expanded(
                  child: Listener(
                    behavior: HitTestBehavior.opaque,
                    onPointerDown: (e) {
                      _dragCancel.pointerDown(e.pointer);
                      _panDownPos = e.localPosition;
                      _beginLpWatch(e.localPosition);
                    },
                    onPointerUp: (e) {
                      _dragCancel.pointerUp(e.pointer);
                      if (_dragCancel.activeCount == 0) {
                        _panDownPos = null;
                      }
                      _endLpWatch();
                    },
                    onPointerCancel: (e) {
                      _dragCancel.pointerCancel(e.pointer);
                      _panDownPos = null;
                      _endLpWatch();
                      _handlePanCancel();
                    },
                    child: GestureDetector(
                      behavior: HitTestBehavior.opaque,
                      // 锚点单击不选中；只有拖动才进入编辑，避免误触。
                      onTapUp: (d) {
                        _endLpWatch();
                        if (_laneIdx == null) {
                          if (widget.velocityDrawEnabled && !widget.lineTool) {
                            _handleVelocityTap(d.localPosition);
                          }
                          return;
                        }
                        final laneIdx = _laneIdx;
                        if (laneIdx != null &&
                            laneIdx < widget.lanes.length &&
                            (widget.pencilActive || widget.marqueeEnabled)) {
                          // 单击已有锚点 = 删除；点空白才继续原来的选题/落点逻辑。
                          final hit = _hitAnchor(
                            widget.lanes[laneIdx],
                            d.localPosition,
                          );
                          if (hit != null) {
                            _deleteAnchorAt(hit.round());
                            return;
                          }
                          // 有常驻选框时，点空白先取消选框；否则落一个锚点。
                          if (widget.marqueeEnabled && _marqueeTicks != null) {
                            _clearSelection();
                            setState(() {});
                          } else {
                            _createAnchorAt(d.localPosition);
                          }
                        }
                      },
                      onLongPressStart: _handleLongPressStart,
                      onLongPressMoveUpdate: _handleLongPressMove,
                      onLongPressEnd: _handleLongPressEnd,
                      onLongPressCancel: _handleLongPressCancel,
                      onPanStart: _handlePanStart,
                      onPanUpdate: _handlePanUpdate,
                      onPanEnd: (_) {
                        if (_dragCancel.consumeCancel()) {
                          _handlePanCancel();
                          return;
                        }
                        _handlePanEnd();
                      },
                      onPanCancel: () {
                        _dragCancel.reset();
                        _handlePanCancel();
                      },
                      child: LayoutBuilder(
                        builder: (context, constraints) {
                          _onPlotLayout(constraints.biggest);
                          final gpu = widget.textureId != null;
                          AutomationPainter painter({
                            required bool grid,
                            required bool overlay,
                            required bool base,
                          }) => AutomationPainter(
                            lane: lane,
                            velocity: widget.velocity,
                            trackColors: widget.trackColors,
                            color: _trackColor,
                            snap: widget.snap,
                            gridLines: widget.gridLines,
                            selectedTicks: _selectedTicks,
                            movePreview: _movePreview,
                            marquee: marquee,
                            velocityPreview: _velocityPreview,
                            paintBaseData: base,
                            paintGrid: grid,
                            paintOverlay: overlay,
                          );
                          return ClipRect(
                            child: Stack(
                              fit: StackFit.expand,
                              children: [
                                // 模糊由壳层对整个面板（含左侧 combo 列）统一做，
                                // 这里只叠一层淡底色（否则钢琴键盘在 combo 列下不会被模糊）。
                                ColoredBox(
                                  color: YinheTheme.bg.withValues(alpha: 0.45),
                                ),
                                if (gpu) ...[
                                  CustomPaint(
                                    painter: painter(
                                      grid: true,
                                      overlay: false,
                                      base: false,
                                    ),
                                  ),
                                  if (widget.textureReady)
                                    Texture(textureId: widget.textureId!),
                                  CustomPaint(
                                    painter: painter(
                                      grid: false,
                                      overlay: true,
                                      base: false,
                                    ),
                                  ),
                                ] else
                                  CustomPaint(
                                    painter: painter(
                                      grid: true,
                                      overlay: true,
                                      base: true,
                                    ),
                                  ),
                                if (_lineActive &&
                                    _lineStartPos != null &&
                                    _lineCurrentPos != null)
                                  IgnorePointer(
                                    child: CustomPaint(
                                      painter: _LinePreviewPainter(
                                        start: _lineStartPos!,
                                        end: _lineCurrentPos!,
                                      ),
                                    ),
                                  ),
                                // 长按蓝色圆环：AM 也要有与主画布一致的按住反馈。
                                IgnorePointer(
                                  child: CustomPaint(
                                    painter: _LongPressRingPainter(
                                      _lpProgress,
                                      _lpPos,
                                    ),
                                  ),
                                ),
                                IgnorePointer(
                                  child: CustomPaint(
                                    painter: MarqueeHintPainter(
                                      _hintPos,
                                      _hintProgress,
                                    ),
                                  ),
                                ),
                              ],
                            ),
                          );
                        },
                      ),
                    ),
                  ),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}

/// AM 长按进度圆环（与主画布 SelectionLongPressPainter 同节奏/同配色）。
class _LongPressRingPainter extends CustomPainter {
  _LongPressRingPainter(this.progress, this.pos)
    : super(repaint: Listenable.merge([progress, pos]));

  final ValueNotifier<double> progress;
  final ValueNotifier<Offset?> pos;

  @override
  void paint(Canvas canvas, Size size) {
    final p = pos.value;
    final v = progress.value;
    if (p == null || v <= 0 || v >= 1) {
      return;
    }
    const r = 28.0;
    canvas.drawCircle(
      p,
      r,
      Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = 3
        ..color = YinheTheme.accent.withValues(alpha: 0.22),
    );
    canvas.drawArc(
      Rect.fromCircle(center: p, radius: r),
      -math.pi / 2,
      2 * math.pi * v,
      false,
      Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = 4
        ..strokeCap = StrokeCap.round
        ..color = YinheTheme.accent,
    );
  }

  @override
  bool shouldRepaint(covariant _LongPressRingPainter oldDelegate) => false;
}

/// 直线工具的拖动预览：一条线 + 两端圆点。
class _LinePreviewPainter extends CustomPainter {
  const _LinePreviewPainter({required this.start, required this.end});

  final Offset start;
  final Offset end;

  @override
  void paint(Canvas canvas, Size size) {
    final stroke = Paint()
      ..color = YinheTheme.accent
      ..strokeWidth = 1.5
      ..style = PaintingStyle.stroke;
    canvas.drawLine(start, end, stroke);
    final dot = Paint()..color = YinheTheme.accent;
    canvas.drawCircle(start, 4, dot);
    canvas.drawCircle(end, 4, dot);
  }

  @override
  bool shouldRepaint(_LinePreviewPainter old) =>
      old.start != start || old.end != end;
}

/// 家族英文键 → 本地化文案。
String _familyLabel(AppLocalizations l, String family) => switch (family) {
  'Sine' => l.easingSine,
  'Quad' => l.easingQuad,
  'Cubic' => l.easingCubic,
  'Quart' => l.easingQuart,
  'Quint' => l.easingQuint,
  'Expo' => l.easingExpo,
  'Circ' => l.easingCirc,
  'Back' => l.easingBack,
  _ => family,
};

/// 方向英文键 → 本地化文案。
String _directionLabel(AppLocalizations l, String direction) =>
    switch (direction) {
      'In' => l.easingIn,
      'Out' => l.easingOut,
      'InOut' => l.easingInOut,
      _ => direction,
    };

/// 锚点插值选择器：基础形状 + 8 族 × 3 方向，右侧实时预览曲线。
///
/// 先选种类和方向，再点「确定」应用；不直接在点击时提交，避免误触。
class _ShapePickerDialog extends StatefulWidget {
  const _ShapePickerDialog({
    required this.current,
    required this.count,
    required this.items,
  });

  /// 当前形状编号（-1 = 混合或无）。
  final int current;

  /// 这次应用会改多少个锚点。
  final int count;

  /// Rust 给出的预设列表：`{"i": 编号, "f": 族, "d": 方向, "x1".."y2": CSS 控制点}`。
  final List<Map<String, dynamic>> items;

  @override
  State<_ShapePickerDialog> createState() => _ShapePickerDialogState();
}

class _ShapePickerDialogState extends State<_ShapePickerDialog> {
  /// 0 = Step，1 = 线性；非 null 时不看种类/方向。
  int? _base;
  String? _family;
  String? _direction;

  @override
  void initState() {
    super.initState();
    final current = widget.current;
    if (current == 0 || current == 1) {
      _base = current;
      return;
    }
    for (final item in widget.items) {
      if ((item['i'] as int?) == current) {
        _family = item['f'] as String?;
        _direction = item['d'] as String?;
        return;
      }
    }
    // 混合/自定义曲线：默认第一族 + In。
    for (final item in widget.items) {
      if ((item['f'] as String? ?? '').isNotEmpty) {
        _family = item['f'] as String?;
        _direction = item['d'] as String?;
        return;
      }
    }
  }

  int? get _selectedIndex {
    if (_base != null) {
      return _base;
    }
    for (final item in widget.items) {
      if (item['f'] == _family && item['d'] == _direction) {
        return item['i'] as int?;
      }
    }
    return null;
  }

  Map<String, dynamic>? get _previewItem {
    final index = _selectedIndex;
    if (index == null) {
      return null;
    }
    for (final item in widget.items) {
      if ((item['i'] as int?) == index) {
        return item;
      }
    }
    return null;
  }

  @override
  Widget build(BuildContext context) {
    final l = AppLocalizations.of(context);
    final base = <Map<String, dynamic>>[];
    final families = <String>[];
    final directions = <String>[];
    for (final item in widget.items) {
      final family = item['f'] as String? ?? '';
      final direction = item['d'] as String? ?? '';
      if (family.isEmpty) {
        base.add(item);
        continue;
      }
      if (!families.contains(family)) {
        families.add(family);
      }
      if (!directions.contains(direction)) {
        directions.add(direction);
      }
    }

    final sectionStyle = TextStyle(
      fontSize: 11,
      color: YinheTheme.textLabel.withValues(alpha: 0.7),
    );

    Widget chip(String label, bool selected, VoidCallback onTap) {
      return ChoiceChip(
        label: Text(label),
        selected: selected,
        onSelected: (_) => onTap(),
        visualDensity: VisualDensity.compact,
        materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
        padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 2),
        labelPadding: EdgeInsets.zero,
      );
    }

    return AlertDialog(
      // 去掉大标题；加宽到接近屏宽，让 8 个种类排成一行。
      insetPadding: const EdgeInsets.symmetric(horizontal: 8, vertical: 24),
      contentPadding: const EdgeInsets.fromLTRB(16, 16, 16, 0),
      content: SizedBox(
        width: 330,
        child: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  for (final item in base) ...[
                    chip(
                      item['i'] == 0 ? l.anchorShapeStep : l.anchorShapeLinear,
                      _base == item['i'],
                      () => setState(() {
                        _base = item['i'] as int;
                        _family = null;
                        _direction = null;
                      }),
                    ),
                    const SizedBox(width: 6),
                  ],
                ],
              ),
              const SizedBox(height: 12),
              Text(l.anchorShapeFamily, style: sectionStyle),
              const SizedBox(height: 6),
              // 8 个种类强制一行；窄屏或长语种时横向滚动。
              SingleChildScrollView(
                scrollDirection: Axis.horizontal,
                child: Row(
                  children: [
                    for (final family in families) ...[
                      chip(
                        _familyLabel(l, family),
                        _base == null && _family == family,
                        () => setState(() {
                          _base = null;
                          _family = family;
                          // 从 Step/线性切过来时还没方向，自动补一个，
                          // 保证右侧预览始终有图像。
                          _direction ??= directions.isEmpty
                              ? null
                              : directions.first;
                        }),
                      ),
                      const SizedBox(width: 6),
                    ],
                  ],
                ),
              ),
              const SizedBox(height: 12),
              Text(l.anchorShapeDirection, style: sectionStyle),
              const SizedBox(height: 6),
              Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Column(
                    children: [
                      for (final direction in directions)
                        Padding(
                          padding: const EdgeInsets.only(bottom: 6),
                          child: chip(
                            _directionLabel(l, direction),
                            _base == null && _direction == direction,
                            () => setState(() {
                              _base = null;
                              _direction = direction;
                              _family ??= families.isEmpty
                                  ? null
                                  : families.first;
                            }),
                          ),
                        ),
                    ],
                  ),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Center(
                      child: _CurvePreview(item: _previewItem, size: 96),
                    ),
                  ),
                ],
              ),
            ],
          ),
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: Text(l.cancel),
        ),
        FilledButton(
          onPressed: _selectedIndex == null
              ? null
              : () => Navigator.of(context).pop(_selectedIndex),
          child: Text(l.ok),
        ),
      ],
    );
  }
}

/// 小曲线预览：Step 画台阶，线性画对角线，预设按参数曲线采样。
class _CurvePreview extends StatelessWidget {
  const _CurvePreview({required this.item, required this.size});

  final Map<String, dynamic>? item;
  final double size;

  @override
  Widget build(BuildContext context) {
    return Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
        color: YinheTheme.bg.withValues(alpha: 0.5),
        border: Border.all(color: YinheTheme.lineFg),
        borderRadius: BorderRadius.circular(6),
      ),
      child: CustomPaint(painter: _CurvePainter(item: item)),
    );
  }
}

class _CurvePainter extends CustomPainter {
  _CurvePainter({required this.item});

  final Map<String, dynamic>? item;

  @override
  void paint(Canvas canvas, Size size) {
    final index = item?['i'] as int? ?? -1;
    if (index < 0) {
      return;
    }
    const pad = 8.0;
    final w = size.width - pad * 2;
    final h = size.height - pad * 2;

    final points = <Offset>[];
    if (index == 0) {
      // Step：水平到右端再垂直跳变。
      points.addAll(const [Offset(0, 0), Offset(1, 0), Offset(1, 1)]);
    } else if (index == 1) {
      points.addAll(const [Offset(0, 0), Offset(1, 1)]);
    } else {
      final x1 = (item?['x1'] as num?)?.toDouble() ?? 0.0;
      final y1 = (item?['y1'] as num?)?.toDouble() ?? 0.0;
      final x2 = (item?['x2'] as num?)?.toDouble() ?? 1.0;
      final y2 = (item?['y2'] as num?)?.toDouble() ?? 1.0;
      // CSS 控制点在 0..1 空间；x 单调，直接按参数 u 采样即可。
      const steps = 64;
      for (var i = 0; i <= steps; i++) {
        final u = i / steps;
        final mu = 1 - u;
        final x = 3 * mu * mu * u * x1 + 3 * mu * u * u * x2 + u * u * u;
        final y = 3 * mu * mu * u * y1 + 3 * mu * u * u * y2 + u * u * u;
        points.add(Offset(x, y));
      }
    }

    // 回弹（Back）的 y 会冲出 0..1；按实际范围映射，保证整条曲线在框内。
    var minY = 0.0;
    var maxY = 1.0;
    for (final point in points) {
      minY = math.min(minY, point.dy);
      maxY = math.max(maxY, point.dy);
    }
    final span = (maxY - minY).clamp(1e-6, double.infinity);
    double xOf(double x) => pad + x * w;
    double yOf(double y) => pad + (1 - (y - minY) / span) * h;

    final path = Path()..moveTo(xOf(points.first.dx), yOf(points.first.dy));
    for (final point in points.skip(1)) {
      path.lineTo(xOf(point.dx), yOf(point.dy));
    }
    canvas.drawPath(
      path,
      Paint()
        ..color = YinheTheme.accent
        ..strokeWidth = 2
        ..style = PaintingStyle.stroke,
    );
    final dot = Paint()..color = YinheTheme.accent;
    canvas.drawCircle(Offset(xOf(0), yOf(0)), 2.5, dot);
    canvas.drawCircle(Offset(xOf(1), yOf(1)), 2.5, dot);
  }

  @override
  bool shouldRepaint(_CurvePainter old) => old.item != item;
}
