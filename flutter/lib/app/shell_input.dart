part of 'studio_shell.dart';

// 视口手势模式（Rust `yinhe_viewport_gesture` 的 mode）。
const int _gesturePan = 0;
const int _gesturePrTime = 1;
const int _gesturePrPitch = 2;
const int _gestureArTime = 3;
const int _gestureArLane = 4;

mixin _ShellInput on _ShellBase {
  // ── 触摸 / 手势 ──

  final Set<int> _activePointers = <int>{};
  final Map<int, Offset> _pointerPositions = <int, Offset>{};

  /// 本手势序列出现过的最大手指数（sticky 到下一次第一根手指按下）。
  /// 用于在多指轻点/长按时压掉单指 Tap/LongPress 的副作用。
  int _maxActivePointers = 0;
  Offset? _gestureStart;
  Offset _lastFocal = Offset.zero;

  /// 双指分轴缩放：绝对间距起手 + 逐帧跟手。
  final PinchZoom _pinchZoom = PinchZoom();

  /// 指针数量变化后跳过一帧缩放，避免基准跳变。
  bool _pinchRebase = false;
  bool _gestureEditing = false;
  bool _gestureWasEditing = false;
  bool _gestureZoomed = false;
  bool _gestureMoved = false;

  /// PointerUp 已完成过一次编辑提交，紧随其后的 TapUp 不得再调用 tapTool。
  bool _tapConsumedByEdit = false;

  /// 外部命令打断了当前触摸序列：余下指针只等抬起，禁止再进入编辑/提交/点击。
  bool _gestureInterrupted = false;

  /// 本序列收到系统 PointerCancel：随后可能到达的 ScaleEnd 只清理不启动惯性。
  bool _gestureCancelled = false;

  /// 标尺拖动定位（playhead scrub）状态：手指离开标尺也不断，靠 ticker
  /// 在视口边缘继续平移并重算时间。
  bool _rulerScrubbing = false;
  double _rulerScrubX = 0;

  /// 标尺自动滚动触发区（逻辑像素）：比选框更宽，避免拖到边缘还进不去。
  static const double _rulerScrubZone = 48.0;

  /// 本帧帧间隔（秒），标尺自动滚动按时间换算像素，不随刷新率漂移。
  double _pendingFrameDt = 1.0 / 60.0;

  /// 第一根手指按下时立即 begin，保证铅笔/选框没有 100ms 点击延迟。
  /// 后续的 tap / long press / scale 全部交给 Flutter gesture arena。
  @override
  void _handlePointerDown(PointerDownEvent e) {
    _wake();
    // 点击/触摸画布时把键盘焦点交给画布，外接键盘才能用 Space/撤销/保存。
    _canvasFocus.requestFocus();
    final emptyBefore = _activePointers.isEmpty;
    _activePointers.add(e.pointer);
    _pointerPositions[e.pointer] = e.localPosition;
    if (emptyBefore) {
      _maxActivePointers = 1;
    } else if (_activePointers.length > _maxActivePointers) {
      _maxActivePointers = _activePointers.length;
    }
    if (!emptyBefore) {
      // 第二根手指：取消编辑，交给 Flutter 双指手势；下一帧只平移不缩放。
      rust.editCancel();
      _gestureEditing = false;
      _gestureZoomed = false;
      _pinchRebase = true;
      rust.beginViewportGesture();
      _clearLongPressUi();
      return;
    }

    _gestureStart = e.localPosition;
    _lastFocal = e.localPosition;
    _pinchRebase = false;
    _pinchZoom.rebase(_pointerPositions.values.toList(growable: false));
    _gestureEditing = false;
    _gestureWasEditing = false;
    _gestureZoomed = false;
    _gestureMoved = false;
    if (emptyBefore) {
      _tapConsumedByEdit = false;
      _gestureInterrupted = false;
      _gestureCancelled = false;
    }
    rust.stopFling();
    _gestureEditing =
        rust.editBegin(e.localPosition.dx, e.localPosition.dy) == 1;
    _gestureWasEditing = _gestureEditing;
    // 单一交互：任何单指按下都开始长按计时（圆环 200ms 后才显示）。
    _beginLongPressWatch(e.localPosition);
  }

  @override
  void _handlePointerMove(PointerMoveEvent e) {
    _wake();
    if (_pointerPositions.containsKey(e.pointer)) {
      _pointerPositions[e.pointer] = e.localPosition;
    }
  }

  @override
  void _handlePointerUp(PointerUpEvent e) {
    _wake();
    _activePointers.remove(e.pointer);
    _pointerPositions.remove(e.pointer);
    if (_activePointers.isNotEmpty) {
      // 指针数量变化：下一帧只平移不缩放，重新取基准。
      _pinchRebase = true;
      return;
    }
    _lastFocal = e.localPosition;
    _pinchRebase = false;
    _pinchZoom.rebase(_pointerPositions.values.toList(growable: false));
    if (_gestureInterrupted) {
      _tapConsumedByEdit = true;
      _gestureEditing = false;
      _gestureWasEditing = false;
      _gestureZoomed = false;
      _gestureMoved = false;
      _clearLongPressUi();
      return;
    }
    // PointerUp 带精确落点；编辑在最后一根手指离开时立即提交，避免只靠
    // ScaleEnd 的“最后一次 move”导致笔尖/音符结束位置偏几像素。
    if (_gestureEditing) {
      _finishEditGesture(e.localPosition, moved: _gestureMoved || _lpMoved);
      // 原始指针 Up 先于 GestureDetector 的 TapUp 到达：本次点击的落音/
      // 删除/框选已经在此终结，不能再让 tapTool 对同一序列二次编辑。
      _tapConsumedByEdit = true;
    }
  }

  @override
  void _handlePointerCancel(PointerCancelEvent e) {
    _wake();
    _gestureCancelled = true;
    _activePointers.remove(e.pointer);
    _pointerPositions.remove(e.pointer);
    if (_activePointers.isNotEmpty) {
      _pinchRebase = true;
      return;
    }
    rust.editCancel();
    _gestureEditing = false;
    _gestureWasEditing = false;
    _gestureZoomed = false;
    _gestureMoved = false;
    _tapConsumedByEdit = false;
    _pinchRebase = false;
    _pinchZoom.rebase(_pointerPositions.values.toList(growable: false));
    _clearLongPressUi();
  }

  @override
  void _handleTapUp(TapUpDetails d) {
    _wake();
    if (_gestureCancelled) {
      _tapConsumedByEdit = false;
      _gestureEditing = false;
      _gestureWasEditing = false;
      _clearLongPressUi();
      return;
    }
    if (_gestureInterrupted) {
      _tapConsumedByEdit = false;
      _gestureWasEditing = false;
      _clearLongPressUi();
      return;
    }
    if (_tapConsumedByEdit) {
      _tapConsumedByEdit = false;
      _gestureWasEditing = false;
      _clearLongPressUi();
      return;
    }
    // 多指轻点由 MultiFingerGestureRecognizer 处理，不能再走单指画布点击
    // （双指 Tap 会在第一根手指抬起时触发一次 onTapUp）。
    if (_maxActivePointers >= 2) {
      _gestureWasEditing = false;
      _clearLongPressUi();
      return;
    }
    final p = d.localPosition;
    if (_gestureEditing) {
      _finishEditGesture(p, moved: _gestureMoved);
    } else if (rust.clearSelection() == 1) {
      // 有选框：这一次点击只负责清除选框，不落音/删除/切轨。
    } else if (_viewMode == kViewPianoroll) {
      // 没有选框才允许写音符：点空白落音、点音符删除。
      if (rust.tapTool(p.dx, p.dy) == 1) {
        _refreshDocumentMeta();
      }
    } else {
      _handleCanvasTap(p);
    }
    _gestureWasEditing = false;
    _clearLongPressUi();
  }

  // ── 双指 / 单指平移缩放 ──

  @override
  void _handleScaleStart(ScaleStartDetails d) {
    _wake();
    if (_gestureInterrupted) {
      _gestureEditing = false;
      _gestureWasEditing = false;
      return;
    }
    rust.stopFling();
    _clearLongPressUi();
    _lastFocal = d.localFocalPoint;
    _gestureZoomed = false;
    _gestureMoved = false;
    final downPos = _gestureStart;
    _gestureStart = d.localFocalPoint;
    _pinchRebase = false;
    if (d.pointerCount >= 2) {
      rust.beginViewportGesture();
    }
    _pinchZoom.rebase(_pointerPositions.values.toList(growable: false));
    _gestureEditing = false;
    // 本序列已经出现过多指：一指先抬起后，Scale 会以剩余单指重新 Start。
    // 这条剩余手指只能继续平移视口，不能重新进入铅笔/刷子/选框编辑。
    if (d.pointerCount == 1 && _maxActivePointers < 2) {
      // 用按下点判定（scale 起手点已经被第一次移动带偏）。
      // 按当前工具白名单显式分派，避免橡皮/刷子/直线起手被选框或音符
      // 移动劫持成另一类数据修改；手形始终只平移视口。
      final hit = downPos ?? d.localFocalPoint;
      final editing = switch (_tool) {
        // 选框工具：控制点 → 选框内移动 → 音符边缘/中部。
        0 =>
          rust.beginSelectionHandle(hit.dx, hit.dy) == 1 ||
              rust.beginSelectionMove(hit.dx, hit.dy) == 1 ||
              rust.beginNoteResize(hit.dx, hit.dy) == 1 ||
              rust.beginNoteMove(hit.dx, hit.dy) == 1,
        // 铅笔压在音符上可改长度/移动；空白处保持按下时 PENCIL，拖动转平移。
        2 =>
          rust.beginNoteResize(hit.dx, hit.dy) == 1 ||
              rust.beginNoteMove(hit.dx, hit.dy) == 1,
        // 橡皮/刷子/直线只进入各自工具语义，不抢选框或既有音符。
        3 ||
        4 ||
        5 => _viewMode == kViewPianoroll && rust.editBegin(hit.dx, hit.dy) == 1,
        _ => false,
      };
      _gestureEditing = editing;
      _gestureWasEditing = _gestureEditing;
      if (!editing) {
        // 铅笔空白/手形等不进入编辑的起手可能残留 PointerDown 创建的临时
        // 预览/试听；转为平移前必须取消，避免残留 ghost 与旧命中状态。
        rust.editCancel();
      }
    }
  }

  @override
  void _handleScaleUpdate(ScaleUpdateDetails d) {
    _wake();
    if (_gestureInterrupted) {
      return;
    }
    final focal = d.localFocalPoint;
    if (d.pointerCount >= 2) {
      if (_gestureEditing) {
        rust.editCancel();
        _gestureEditing = false;
      }
      final pan = focal - _lastFocal;
      _lastFocal = focal;
      if (_pinchRebase) {
        _pinchRebase = false;
        rust.beginViewportGesture();
        _pinchZoom.rebase(_pointerPositions.values.toList(growable: false));
        return;
      }
      final (hScale, vScale) = _pinchZoom.update(
        _pointerPositions.values.toList(growable: false),
      );
      final timeMode = _viewMode == kViewPianoroll
          ? _gesturePrTime
          : _gestureArTime;
      final crossMode = _viewMode == kViewPianoroll
          ? _gesturePrPitch
          : _gestureArLane;
      // 平移 + 左右缩放；纵向/斜向再叠加副轴缩放。scale 是相对手势起点的
      // 绝对总倍率（不是逐帧增量），同一捏合幅度不依赖事件采样帧数。
      rust.viewportGesture(
        timeMode,
        pan.dx,
        pan.dy,
        hScale,
        focal.dx,
        focal.dy,
      );
      if ((vScale - 1.0).abs() > 1e-6) {
        rust.viewportGesture(crossMode, 0.0, 0.0, vScale, focal.dx, focal.dy);
      }
      if ((hScale - 1.0).abs() > 1e-6 || (vScale - 1.0).abs() > 1e-6) {
        _gestureZoomed = true;
      }
      _pokeMiniScrollbar();
      return;
    }

    final pan = focal - _lastFocal;
    if (_gestureEditing) {
      final active = rust.editUpdate(focal.dx, focal.dy) == 1;
      if (!active) {
        // 已选框长按待定被拖动取消：从这次位移开始转为平移。
        _gestureEditing = false;
        rust.viewportGesture(
          _gesturePan,
          pan.dx,
          pan.dy,
          1.0,
          focal.dx,
          focal.dy,
        );
      }
    } else {
      rust.viewportGesture(
        _gesturePan,
        pan.dx,
        pan.dy,
        1.0,
        focal.dx,
        focal.dy,
      );
      _pokeMiniScrollbar();
    }
    if (_gestureStart != null && (focal - _gestureStart!).distance > 3.0) {
      _gestureMoved = true;
    }
    _lastFocal = focal;
  }

  @override
  void _handleScaleEnd(ScaleEndDetails d) {
    _wake();
    if (_gestureCancelled) {
      _gestureCancelled = false;
      _gestureEditing = false;
      _gestureWasEditing = false;
      _gestureZoomed = false;
      _gestureMoved = false;
      _pinchRebase = false;
      _pinchZoom.rebase(_pointerPositions.values.toList(growable: false));
      _clearLongPressUi();
      return;
    }
    if (_gestureInterrupted) {
      _gestureEditing = false;
      _gestureWasEditing = false;
      _gestureZoomed = false;
      _gestureMoved = false;
      _pinchRebase = false;
      return;
    }
    // 两指→一指时 Flutter 会先发一次 ScaleEnd 再用余指重新 Start。
    // 这不是整个手势结束：不能提交编辑，也不能按中途速度启动惯性。
    if (_activePointers.isNotEmpty) {
      _pinchRebase = true;
      _pinchZoom.rebase(_pointerPositions.values.toList(growable: false));
      return;
    }
    final wasEditing = _gestureEditing || _gestureWasEditing;
    if (_gestureEditing) {
      _finishEditGesture(_lastFocal, moved: _gestureMoved || _lpMoved);
    } else if (!_gestureZoomed && !wasEditing) {
      final v = d.velocity.pixelsPerSecond;
      if (v.distance > 0) {
        rust.startFling(v.dx, v.dy);
      }
    }
    _gestureEditing = false;
    _gestureWasEditing = false;
    _gestureZoomed = false;
    _gestureMoved = false;
    _pinchRebase = false;
    _pinchZoom.rebase(_pointerPositions.values.toList(growable: false));
    _clearLongPressUi();
  }

  /// 缩放/平移时把底部迷你滚动条调亮，停手 2 秒后降回常驻暗度。
  void _pokeMiniScrollbar() {
    if (!mounted) {
      return;
    }
    _miniScrollTimer?.cancel();
    if (!_miniScrollActive) {
      setState(() => _miniScrollActive = true);
    }
    _miniScrollTimer = Timer(const Duration(seconds: 2), () {
      if (mounted) {
        setState(() => _miniScrollActive = false);
      }
    });
  }

  // ── 长按（Flutter LongPressGestureRecognizer）──

  @override
  void _handleLongPressStart(LongPressStartDetails d) {
    _wake();
    if (_gestureInterrupted) {
      _clearLongPressUi();
      return;
    }
    // 多指按住不应触发 AR 拖轨/选区菜单等单指长按行为。
    if (_maxActivePointers >= 2) {
      _clearLongPressUi();
      return;
    }
    final p = d.localPosition;
    if (_viewMode == kViewArrangement) {
      final idx = _rowAt(p);
      if (idx != null && idx < _tracks.value.length) {
        // AR 音轨面板：长按拖动排序。
        _clearLongPressUi();
        _trackMenuGlobal = d.globalPosition;
        _trackDragMoved = false;
        setState(() {
          _dragFrom.value = idx;
          _dragTo.value = idx;
          _dragging = true;
        });
        return;
      }
      if (idx != null && idx >= _tracks.value.length) {
        // 列表末尾是“添加音轨”占位行，由普通 tap 处理。
        _clearLongPressUi();
        return;
      }
    }
    // 长按已有选框：优先进入选框编辑（拖 = 移动、松手 = 选区菜单）。
    if (rust.selectionBoxAt(p.dx, p.dy) == 1) {
      _gestureEditing = rust.beginMarquee(p.dx, p.dy) == 1;
      if (_gestureEditing) {
        rust.editLongPress();
        _markLongPressRecognized();
        _lpMoved = false;
      }
      return;
    }
    // PR/AR 内容：长按后拖动 = 新建选框；不拖 = 松开时弹浮动菜单。
    // 按下时 editBegin 可能已建立铅笔/直线预览；长按空白菜单前必须取消，
    // 否则 PointerUp 会先提交旧预览并清掉长按状态，菜单无法弹出。
    rust.editCancel();
    _gestureEditing = false;
    _gestureWasEditing = false;
    _lpGlobalPos = d.globalPosition;
    _lpMarqueeArmed = true;
    _markLongPressRecognized();
    _lpMoved = false;
    _startMarqueeHint(p);
  }

  void _startMarqueeHint(Offset p) {
    _marqueeHintPos.value = p;
    _marqueeHint.value = 0;
    _marqueeHintStart = DateTime.now();
    _marqueeHintFading = false;
    _marqueeHintFadeStart = null;
  }

  void _tickMarqueeHint() {
    if (_marqueeHintFading) {
      final start = _marqueeHintFadeStart;
      if (start == null) {
        return;
      }
      final ms = DateTime.now().difference(start).inMilliseconds;
      final t = 1.0 + (ms / 120).clamp(0.0, 1.0);
      _marqueeHint.value = t;
      if (t >= 2) {
        _stopMarqueeHint();
      }
      return;
    }
    final start = _marqueeHintStart;
    if (start == null) {
      return;
    }
    final ms = DateTime.now().difference(start).inMilliseconds;
    // 先放大，随后保持到松手；开始拖框时才淡出。
    _marqueeHint.value = (ms / 180).clamp(0.0, 1.0);
  }

  /// 开始拖框：小方框淡出，真实选框接手。
  void _fadeOutMarqueeHint() {
    if (_marqueeHintPos.value == null) {
      return;
    }
    _marqueeHintFading = true;
    _marqueeHintFadeStart = DateTime.now();
  }

  void _stopMarqueeHint() {
    _marqueeHintStart = null;
    _marqueeHintFading = false;
    _marqueeHintFadeStart = null;
    _marqueeHintPos.value = null;
    _marqueeHint.value = 0;
  }

  /// 读取 Rust 长按上下文（插入/粘贴菜单用）。
  LongPressContext? _readLongPressCtx() {
    final ptr = rust.longPressContextJson();
    if (ptr == ffi.nullptr) {
      return null;
    }
    try {
      final decoded = jsonDecode(ptr.toDartString());
      if (decoded is Map<String, dynamic>) {
        return LongPressContext.fromJson(decoded);
      }
    } catch (_) {
      return null;
    } finally {
      rust.freeString(ptr);
    }
    return null;
  }

  // ── 时间标尺长按：插入落点微调 ──

  /// 选框锚点出现：新选区从 0 放大到正式大小。
  void _tickHandlesAppear() {
    final o = _overlay.value;
    // 移动选框时锚点不显示，但让缩放动画继续跑完；松手后不再重新弹一次。
    final show = _tool == 0 && o.box == null && o.sel.length == 1;
    if (!show) {
      if (_handlesShown) {
        _handlesShown = false;
        _handlesStart = null;
        _handlesScale.value = 0;
      }
      return;
    }
    if (!_handlesShown) {
      _handlesShown = true;
      _handlesStart = DateTime.now();
      _handlesScale.value = 0;
    }
    final start = _handlesStart;
    if (start == null) {
      return;
    }
    final t = (DateTime.now().difference(start).inMilliseconds / 180).clamp(
      0.0,
      1.0,
    );
    _handlesScale.value = t >= 1 ? 1.0 : Curves.easeOutBack.transform(t);
    if (t >= 1) {
      _handlesStart = null;
    }
  }

  /// 未进入长按插入：水平拖动时间标尺切换播放位置，顶部栏蓝字显示目标时间。
  @override
  void _handleRulerScrub(Offset local) {
    _rulerScrubbing = true;
    _rulerScrubX = local.dx;
    _applyRulerScrub();
  }

  @override
  void _handleRulerScrubEnd() {
    _rulerScrubbing = false;
    _clearInsertStatus();
  }

  void _applyRulerScrub() {
    final tick = rust.tickAtX(_rulerScrubX);
    rust.jumpToTick(tick);
    _setInsertStatus(tick);
  }

  /// 每帧推进：手指进入视口左右边缘区时继续平移，并持续更新播放位置。
  void _tickRulerScrub() {
    if (!_rulerScrubbing) {
      return;
    }
    final width = MediaQuery.sizeOf(context).width;
    final s = _snap.value;
    final panel = s.length > SnapField.leftPanelW
        ? s[SnapField.leftPanelW]
        : 0.0;
    final left = panel + _rulerScrubZone;
    var vx = 0.0;
    if (_rulerScrubX < left) {
      vx = ((left - _rulerScrubX) * 0.9).clamp(0.0, 30.0);
    } else if (_rulerScrubX > width - _rulerScrubZone) {
      vx = -((_rulerScrubX - (width - _rulerScrubZone)) * 0.9).clamp(0.0, 30.0);
    }
    if (vx == 0.0) {
      return;
    }
    rust.panBy(vx * (_pendingFrameDt * 60.0), 0);
    _applyRulerScrub();
  }

  @override
  void _handleRulerInsertStart(Offset local, Offset global) {
    rust.editCancel();
    _lpToken++;
    _clearLongPressUi();
    if (rust.beginRulerInsert(local.dx, local.dy) != 1) {
      return;
    }
    rust.editLongPress();
    _lpPos = local;
    _lpGlobalPos = global;
  }

  @override
  void _handleRulerInsertMove(Offset local) {
    rust.editUpdate(local.dx, local.dy);
    _lpPos = local;
  }

  @override
  void _handleRulerInsertEnd(Offset local, Offset global) {
    final ctx = _readLongPressCtx();
    rust.editEnd(local.dx, local.dy);
    _readDocState();
    _clearLongPressUi();
    _showPasteMenuAt(local, global, ctx, fromRuler: true);
  }

  @override
  void _handleRulerInsertCancel() {
    _lpToken++;
    rust.editCancel();
    _clearLongPressUi();
    _clearInsertStatus();
    _wake();
  }

  void _markLongPressRecognized() {
    _lpStartTime = null;
    _lpProgress.value = 0;
    // 保留 _lpPos：空白处长按松手时用它定位粘贴菜单。
  }

  @override
  void _handleLongPressMove(LongPressMoveUpdateDetails d) {
    _wake();
    if (_gestureInterrupted) {
      return;
    }
    final p = d.localPosition;
    if (_dragging) {
      // Master（Conductor）固定在 0 号位，拖动不改目标。
      if (_dragFrom.value <= 0) {
        return;
      }
      final idx = _rowAt(p);
      if (idx == null) {
        return;
      }
      // 列表末尾的“添加音轨”只是占位行，拖轨落点夹到最后一轨，与高亮一致。
      final lastRow = _tracks.value.length - 1;
      final target = lastRow >= 0 ? idx.clamp(0, lastRow) : idx;
      if (target != _dragFrom.value) {
        _trackDragMoved = true;
      }
      if (target != _dragTo.value) {
        setState(() => _dragTo.value = target);
      }
      return;
    }
    if (_lpMarqueeArmed) {
      if (_lpPos != null && (p - _lpPos!).distance > 12.0) {
        _lpMarqueeArmed = false;
        _startMarquee(_lpPos!);
        rust.editUpdate(p.dx, p.dy);
      }
      return;
    }
    if (!_gestureEditing) {
      return;
    }
    final active = rust.editUpdate(p.dx, p.dy) == 1;
    if (!active) {
      _gestureEditing = false;
      return;
    }
    if (_lpPos != null && (p - _lpPos!).distance > 12.0) {
      _lpMoved = true;
    }
    if (_gestureStart != null && (p - _gestureStart!).distance > 3.0) {
      _gestureMoved = true;
    }
  }

  @override
  void _handleLongPressEnd(LongPressEndDetails d) {
    _wake();
    if (_gestureInterrupted) {
      _clearLongPressUi();
      return;
    }
    if (_dragging) {
      _finishTrackDrag();
      return;
    }
    if (_gestureEditing) {
      // 选框提交；选框编辑未移动时由 _finishEditGesture 弹选区菜单。
      _finishEditGesture(d.localPosition, moved: _lpMoved);
      return;
    }
    if (_lpMarqueeArmed) {
      _lpMarqueeArmed = false;
      final pos = _lpPos;
      final global = _lpGlobalPos;
      _clearLongPressUi();
      if (pos != null && global != null) {
        _showFloatingLongPressMenu(pos, global);
      }
      return;
    }
    _clearLongPressUi();
  }

  /// 长按拖动开始：临时切到选框工具，从按下点拉框。
  void _startMarquee(Offset press) {
    _fadeOutMarqueeHint();
    rust.clearSelection();
    _gestureEditing = rust.beginMarquee(press.dx, press.dy) == 1;
  }

  /// 长按未拖动：在手指位置弹浮动菜单（粘贴/全选）。
  void _showFloatingLongPressMenu(Offset local, Offset global) {
    final ptr = rust.longPressContextAt(local.dx, local.dy);
    LongPressContext? ctx;
    if (ptr != ffi.nullptr) {
      try {
        final decoded = jsonDecode(ptr.toDartString());
        if (decoded is Map<String, dynamic>) {
          ctx = LongPressContext.fromJson(decoded);
        }
      } catch (_) {
        ctx = null;
      } finally {
        rust.freeString(ptr);
      }
    }
    _showPasteMenuAt(local, global, ctx);
  }

  void _finishTrackDrag() {
    final from = _dragFrom.value;
    final rawTo = _dragTo.value;
    final lastRow = _tracks.value.length - 1;
    final to = lastRow >= 0 ? rawTo.clamp(0, lastRow) : rawTo;
    setState(() {
      _dragFrom.value = -1;
      _dragTo.value = -1;
      _dragging = false;
    });
    if (from < 0) {
      return;
    }
    final global = _trackMenuGlobal;
    _trackMenuGlobal = null;
    if (from == 0) {
      // Master 轨只弹信息菜单，不参与排序。
      _showTrackMenu(0, global);
      return;
    }
    if (to < 0 || (from == to && !_trackDragMoved)) {
      // 长按未拖动：弹出音轨信息菜单。
      _showTrackMenu(from, global);
      return;
    }
    if (from == to) {
      // 移动过又放回原位：不排序、不弹菜单。
      return;
    }
    if (rust.moveTrack(from, to) == 1) {
      _refreshDocumentMeta();
    }
  }

  /// 统一的编辑收尾：提交 Rust 编辑，再按长按时的状态弹选区菜单。
  void _finishEditGesture(Offset p, {required bool moved}) {
    final state = rust.selectionState();
    rust.editEnd(p.dx, p.dy);
    _gestureEditing = false;
    // 编辑提交后立刻刷新撤销/重做图标，不等下一次 66ms 状态轮询。
    _readDocState();
    _clearLongPressUi();
    if (state == 2 && !moved) {
      _showSelectionMenu();
    }
  }

  /// 按下：开始长按计时（圆环转满后由 Flutter long press 接手）。
  void _beginLongPressWatch(Offset p) {
    _lpPos = p;
    _lpPosNotifier.value = p;
    _lpStartTime = DateTime.now();
    _lpMoved = false;
    _lpProgress.value = 0;
    _moveDashed.value = false;
  }

  /// 清理长按 UI 状态（不改 Rust 拖拽状态）。
  void _clearLongPressUi() {
    _stopMarqueeHint();
    _lpStartTime = null;
    _lpPos = null;
    _lpGlobalPos = null;
    _lpPosNotifier.value = null;
    _lpProgress.value = 0;
    _lpMoved = false;
    _lpMarqueeArmed = false;
    _lpPreviewTick = null;
  }

  void _dropLongPressDragState() {
    _dragFrom.value = -1;
    _dragTo.value = -1;
    _dragging = false;
    _trackDragMoved = false;
    _trackMenuGlobal = null;
  }

  /// 全量清空 Flutter 手势状态，并让 Rust 取消编辑/惯性。
  @override
  void _resetInteraction() {
    rust.resetInteraction();
    _activePointers.clear();
    _pointerPositions.clear();
    _pinchRebase = false;
    _pinchZoom.rebase(_pointerPositions.values.toList(growable: false));
    _gestureEditing = false;
    _gestureWasEditing = false;
    _gestureZoomed = false;
    _gestureMoved = false;
    _gestureInterrupted = true;
    _tapConsumedByEdit = true;
    _rulerScrubbing = false;
    _dropLongPressDragState();
    _clearLongPressUi();
    _clearInsertStatus();
    _clearArrLastTap();
    _amCancelTick.value++;
  }

  /// 外部命令（顶栏/侧栏/切轨/切工具/撤销/新建等）打断当前触摸序列。
  ///
  /// 只取消当前编辑与惯性，不清理活跃指针记录：余下手指仍由 Raw Listener
  /// 跟踪到抬起，但会被 _gestureInterrupted 拦住，不能再拖拽/提交/点击。
  @override
  void _cancelActiveGesture() {
    rust.editCancel();
    rust.stopFling();
    _gestureEditing = false;
    _gestureWasEditing = false;
    _gestureZoomed = false;
    _gestureMoved = false;
    _pinchRebase = false;
    _gestureInterrupted = true;
    _tapConsumedByEdit = true;
    _rulerScrubbing = false;
    _dropLongPressDragState();
    _clearLongPressUi();
    _clearInsertStatus();
    _clearArrLastTap();
    _pinchZoom.rebase(_pointerPositions.values.toList(growable: false));
    _amCancelTick.value++;
  }

  /// 多指手势：双指轻点撤销。
  @override
  void _undoFromGesture() => _runHistoryGesture(_undo);

  /// 多指手势：三指轻点/右滑重做。
  @override
  void _redoFromGesture() => _runHistoryGesture(_redo);

  /// 手势触发撤销/重做前先丢弃未提交编辑与惯性，避免和 Rust 拖拽状态打架。
  /// 不清 `_activePointers`：动作在最后一根手指抬起后触发，指针集合由 up 自己维护。
  void _runHistoryGesture(void Function() action) {
    if (!mounted) {
      return;
    }
    rust.editCancel();
    rust.stopFling();
    _gestureEditing = false;
    _gestureWasEditing = false;
    _gestureZoomed = false;
    _gestureMoved = false;
    _tapConsumedByEdit = false;
    _pinchRebase = false;
    _pinchZoom.rebase(_pointerPositions.values.toList(growable: false));
    _clearLongPressUi();
    _amCancelTick.value++;
    action();
    _readDocState();
  }

  /// 鼠标滚轮 / 触控板滚动：Ctrl（或 Cmd）+ 滚轮缩放（键盘区缩放音高轴，
  /// 其余缩放时间轴），普通滚轮平移时间轴。
  @override
  void _handlePointerSignal(PointerSignalEvent e) {
    _wake();
    if (e is! PointerScrollEvent) {
      return;
    }
    final ctrl =
        HardwareKeyboard.instance.isControlPressed ||
        HardwareKeyboard.instance.isMetaPressed;
    rust.scrollAt(
      e.localPosition.dx,
      e.localPosition.dy,
      e.scrollDelta.dx,
      e.scrollDelta.dy,
      ctrl ? 1 : 0,
    );
    _pokeMiniScrollbar();
  }

  int? _rowAt(Offset p) {
    final s = _snap.value;
    final panel = s[SnapField.leftPanelW];
    final laneH = s[SnapField.laneHeight];
    final scrollY = s[SnapField.scrollY];
    if (laneH <= 0 || p.dx >= panel) {
      return null;
    }
    final idx = ((p.dy + scrollY) / laneH).floor();
    final rows = _tracks.value;
    // idx == rows.length 是列表末尾的"添加音轨"占位行。
    if (idx < 0 || idx > rows.length) {
      return null;
    }
    return idx;
  }

  bool _inMsZone(Offset p) {
    final s = _snap.value;
    final panel = s[SnapField.leftPanelW];
    final laneH = s[SnapField.laneHeight];
    if (laneH < 34) {
      return false;
    }
    final btn = (laneH * 0.44).clamp(18.0, 26.0).toDouble();
    final zoneLeft = panel - 6.0 - btn * 2 - 4.0 - 4.0;
    return p.dx >= zoneLeft;
  }

  /// AR：点击轨道面板。M/S 按钮切换；末行 + 打开添加音轨；其余切换卡片展开。
  void _handleCanvasTap(Offset p) {
    if (_viewMode != kViewArrangement) {
      return;
    }
    final rows = _tracks.value;
    final s = _snap.value;
    final panel = s[SnapField.leftPanelW];
    final laneH = s[SnapField.laneHeight];
    final scrollY = s[SnapField.scrollY];
    // AR 内容区：双击按 y 找行并进入对应轨道（单击不动，避免误进）。
    if (laneH > 0 && p.dx >= panel) {
      final idx = ((p.dy + scrollY) / laneH).floor();
      if (idx < 0 || idx >= rows.length) {
        return;
      }
      final now = DateTime.now();
      final last = _arrLastTap;
      final lastPos = _arrLastTapPos;
      if (last != null &&
          lastPos != null &&
          now.difference(last).inMilliseconds <= 300 &&
          (lastPos - p).distance <= 30) {
        _clearArrLastTap();
        _selectEditTrack(idx);
        _setView(kViewPianoroll);
      } else {
        _arrLastTap = now;
        _arrLastTapPos = p;
        // 单击（不拖动）把播放头跳到对应时间；拖动仍由视口手势处理。
        rust.jumpToTick(rust.tickAtX(p.dx));
      }
      return;
    }
    _clearArrLastTap();
    final idx = _rowAt(p);
    if (idx == null) {
      return;
    }
    if (idx == rows.length) {
      _showAddTrackDialog();
      return;
    }
    // M/S 常驻；点 M/S 切换状态，点行内其它位置选中该音轨。
    if (!rows[idx].master && _inMsZone(p)) {
      _toggleMs(p, idx);
      return;
    }
    _selectEditTrack(idx);
  }

  @override
  void _syncArrPanelWidth() {
    rust.setArrPanelWidth(kArrPanelWidth);
  }

  /// 命中 M/S 按钮：M 在左（警告色），S 在右（危险色）。
  void _toggleMs(Offset p, int idx) {
    final s = _snap.value;
    final laneH = s[SnapField.laneHeight];
    final panelW = s[SnapField.leftPanelW];
    final btn = (laneH * 0.44).clamp(18.0, 26.0).toDouble();
    const gap = 4.0;
    final right = panelW - 6.0;
    final mLeft = right - btn * 2 - gap;
    final sLeft = right - btn;
    if (p.dx >= mLeft && p.dx <= mLeft + btn) {
      if (rust.toggleTrackMute(idx) == 1) {
        _refreshDocumentMeta();
      }
    } else if (p.dx >= sLeft && p.dx <= sLeft + btn) {
      if (rust.toggleTrackSolo(idx) == 1) {
        _refreshDocumentMeta();
      }
    }
  }
}
