part of 'studio_shell.dart';

mixin _ShellBuild on _ShellBase {
  // ── 纹理尺寸上报 ──

  /// 布局阶段只登记画布物理尺寸，MethodChannel 上报留到帧末。
  ///
  /// 不能直接在 [LayoutBuilder.builder] 里 invokeMethod：那是 layout 阶段的
  /// 副作用，且一帧内可能多次 layout；帧末只发最终值。
  void _queueCanvasSize(int w, int h, double lw, double lh) {
    final pixel = Size(w.toDouble(), h.toDouble());
    if (_reportedPixelSize == pixel) {
      // 本帧又变回已上报尺寸：取消可能存在的待发送值。
      _pendingCanvasSize = null;
      return;
    }
    final next = (w: w, h: h, lw: lw, lh: lh);
    if (_pendingCanvasSize == next) {
      return;
    }
    _pendingCanvasSize = next;
    _scheduleSurfaceSizeFlush();
  }

  /// AM 面板同理：只有物理尺寸，没有逻辑视口。
  void _queueAutomationSize(int w, int h) {
    final pixel = Size(w.toDouble(), h.toDouble());
    if (_reportedAmSize == pixel) {
      _pendingAmSize = null;
      return;
    }
    final next = (w: w, h: h);
    if (_pendingAmSize == next) {
      return;
    }
    _pendingAmSize = next;
    _scheduleSurfaceSizeFlush();
  }

  void _scheduleSurfaceSizeFlush() {
    if (_surfaceSizeFlushScheduled) {
      return;
    }
    _surfaceSizeFlushScheduled = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _surfaceSizeFlushScheduled = false;
      if (!mounted) {
        return;
      }
      final canvas = _pendingCanvasSize;
      _pendingCanvasSize = null;
      var surfaceChanged = false;
      if (canvas != null) {
        final pixel = Size(canvas.w.toDouble(), canvas.h.toDouble());
        if (_reportedPixelSize != pixel) {
          _reportedPixelSize = pixel;
          surfaceChanged = true;
          _channel.invokeMethod<void>('setSize', {
            'w': canvas.w,
            'h': canvas.h,
            'lw': canvas.lw,
            'lh': canvas.lh,
          });
        }
      }
      final am = _pendingAmSize;
      _pendingAmSize = null;
      if (am != null) {
        final pixel = Size(am.w.toDouble(), am.h.toDouble());
        if (_reportedAmSize != pixel) {
          _reportedAmSize = pixel;
          surfaceChanged = true;
          _channel.invokeMethod<void>('setAutomationSize', {
            'w': am.w,
            'h': am.h,
          });
        }
      }
      // 尺寸变化（旋转/分屏/键盘等）只重配了 surface；空闲时 ticker 已停，
      // 必须主动唤醒重画一帧，否则可能保留旧尺寸帧或空白。
      if (surfaceChanged) {
        _wake();
      }
    });
  }

  /// 切换视图前先按目标视图的底部栏高度刷新画布 surface 尺寸，避免
  /// surface 比布局晚一帧、出现旧尺寸纹理被拉伸/错位的抖动。
  @override
  void _syncCanvasSizeForView(int mode) {
    if (_canvasAreaW <= 0 || _canvasAreaH <= 0) {
      return;
    }
    // 自动化提手不参与布局：画布/卷帘/wgpu 始终铺到内容区底部。
    // 事件行夹在标尺与音轨/卷帘之间，PR/AR 都要从高度里扣掉。
    final eventH = _visibleEventRowKindsFor(mode).length * kEventRowHeight;
    final lh = (_canvasAreaH - RulerPainter.height - eventH).clamp(
      1.0,
      double.infinity,
    );
    final w = (_canvasAreaW * _canvasDpr).round();
    final h = (lh * _canvasDpr).round();
    final pixel = Size(w.toDouble(), h.toDouble());
    if (_reportedPixelSize == pixel) {
      return;
    }
    _reportedPixelSize = pixel;
    _pendingCanvasSize = null;
    _channel.invokeMethod<void>('setSize', {
      'w': w,
      'h': h,
      'lw': _canvasAreaW,
      'lh': lh,
    });
  }

  /// 打开侧栏：按设置决定是否暂停播放（沿用旧主页的行为）。
  void _openMenu() {
    _cancelActiveGesture();
    final pause = rust.pauseOnHome() == 1 && rust.isPlaying() == 1;
    if (pause) {
      rust.transport(1);
      setState(() => _playing = false);
      _updateTimecode();
    }
    _scaffoldKey.currentState?.openDrawer();
  }

  /// 从侧栏执行动作：先收起抽屉，再执行（避免抽屉盖住新弹窗）。
  void _runFromSidebar(VoidCallback action) {
    _scaffoldKey.currentState?.closeDrawer();
    action();
  }

  /// 从侧栏打开最近文件弹窗：先收起侧栏，避免两层浮层叠在一起。
  void _showRecentFiles() {
    _scaffoldKey.currentState?.closeDrawer();
    unawaited(
      showRecentFilesDialog(
        context,
        recent: _recent,
        onOpen: _openRecent,
        onChanged: _refreshDocumentMeta,
      ),
    );
  }

  // ── 布局 ──

  /// 当前视图量化档位的分子/分母（Rust 解析；非分数回退到默认 1/16 或 1/4）。
  (int, int) _quantizeFraction() {
    final fallback = (1, _viewMode == kViewPianoroll ? 16 : 4);
    final ptr = rust.quantizeFractionJson(_viewMode);
    if (ptr == ffi.nullptr) {
      return fallback;
    }
    try {
      final list = jsonDecode(ptr.toDartString()) as List<dynamic>;
      final numVal = (list[0] as num?)?.toInt() ?? 0;
      final denVal = (list[1] as num?)?.toInt() ?? 0;
      if (numVal <= 0 || denVal <= 0) {
        return fallback;
      }
      return (numVal, denVal);
    } catch (_) {
      return fallback;
    } finally {
      rust.freeString(ptr);
    }
  }

  /// 量化菜单：'自定义' 打开分子/分母输入，其余直接切换当前视图档位。
  Future<void> _selectQuantize(String value) async {
    var label = value;
    if (value == '自定义') {
      final parsed = _quantizeFraction();
      final picked = await showCustomQuantizeDialog(
        context,
        ppq: _ppq.round(),
        numerator: parsed.$1,
        denominator: parsed.$2,
      );
      if (picked == null || !mounted) {
        return;
      }
      label = '${picked.$1}/${picked.$2}';
    }
    if (!mounted) {
      return;
    }
    setState(() => _setQuantizeLabel(label));
    _pushQuantize(label);
  }

  @override
  Widget build(BuildContext context) {
    final id = _textureId;
    if (id == null) {
      return Scaffold(
        backgroundColor: YinheTheme.bg,
        body: const Center(child: CircularProgressIndicator()),
      );
    }
    // 竖屏顶栏拆两行（42 → 84），横屏保持单行。
    final compactTop = MediaQuery.sizeOf(context).width < 600;
    final topBarHeight = compactTop ? 84.0 : 42.0;
    // 竖屏显示系统栏时给状态栏/导航栏让位；必须用 viewPadding（不随键盘变化），
    // 否则键盘弹出时 padding.bottom 变成 0，会让画布逐帧改尺寸、重配交换链。
    final barsVisible = SystemBarsMode.visible(context);
    final viewPadding = MediaQuery.viewPaddingOf(context);
    // iOS 的 home indicator 是浮在内容上的系统指示条；若为它让出底部
    // padding，会在画布下方留下一条空白。去掉这段留白，让画布铺到屏幕
    // 底部，指示条直接覆盖在上面（Android 导航栏仍需避让）。
    final ios = Theme.of(context).platform == TargetPlatform.iOS;
    final bottomInset = barsVisible && !ios ? viewPadding.bottom : 0.0;
    return PopScope(
      // 拦截系统返回：设置页 → 关闭；PR → AR；AR 才真正退出（抽屉自行消费返回）。
      canPop: false,
      onPopInvokedWithResult: (didPop, _) {
        if (didPop) {
          return;
        }
        if (_showSettings) {
          setState(() => _showSettings = false);
          _wake();
        } else if (_viewMode == kViewPianoroll) {
          _setView(kViewArrangement);
        } else {
          // 侧栏打开时系统返回会先被 Scaffold 的 drawer local history 消费，
          // 不会走到这里。
          SystemNavigator.pop();
        }
      },
      child: Scaffold(
        key: _scaffoldKey,
        backgroundColor: YinheTheme.bg,
        drawer: Sidebar(
          onBack: () => _scaffoldKey.currentState?.closeDrawer(),
          onNewProject: () => _runFromSidebar(_newProject),
          onOpenFile: () => _runFromSidebar(() => unawaited(_pickMidi())),
          onImportMidi: () =>
              _runFromSidebar(() => unawaited(_pickImportMidi())),
          onEventList: () =>
              _runFromSidebar(() => _showEventList(_activeTrack ?? -1)),
          onSaveAs: () =>
              _runFromSidebar(() => unawaited(_saveProject(saveAs: true))),
          onProjectSettings: () => _runFromSidebar(_openProjectSettings),
          onExportAudio: () => _runFromSidebar(() => unawaited(_exportAudio())),
          onExportMidi: () => _runFromSidebar(() => unawaited(_exportMidi())),
          onExportMidiArchive: () =>
              _runFromSidebar(() => unawaited(_exportMidiArchive())),
          onCover: () => _runFromSidebar(() => unawaited(_showCover())),
          onLibrary: () => _runFromSidebar(() => unawaited(_showLibrary())),
          onRecentFiles: _showRecentFiles,
          onSettings: () => _runFromSidebar(_openSettings),
        ),
        // 画布边缘手势很常用，禁用侧滑开抽屉，只用左上角按钮。
        drawerEnableOpenDragGesture: false,
        // 键盘只移动对话框，不缩放画布/wgpu 纹理（adjustNothing）。
        resizeToAvoidBottomInset: false,
        // 画布不吃 top/bottom 安全区：键盘弹出/收起时 Android 会带着导航栏
        // 做 inset 动画，MediaQuery.padding.bottom 在过渡期间反复变化；
        // 若这里消费 padding，LayoutBuilder 会逐帧改尺寸并重配 wgpu 交换链。
        // 沉浸式全屏下画布本来就铺满窗口，左右仍保留刘海避让。
        body: Stack(
          children: [
            // 状态栏底色与顶部栏一致（iOS 不认 statusBarColor，只能自己铺一条）。
            if (barsVisible && viewPadding.top > 0)
              Positioned(
                top: 0,
                left: 0,
                right: 0,
                height: viewPadding.top,
                child: ColoredBox(color: YinheTheme.controlBg),
              ),
            SafeArea(
              top: false,
              bottom: false,
              child: Padding(
                padding: EdgeInsets.only(
                  top: barsVisible ? viewPadding.top : 0,
                  bottom: bottomInset,
                ),
                child: Stack(
                  children: [
                    Column(
                      children: [
                        // 顶部栏占位（栏本体在外层 Stack 顶层，保证绘制优先级最高）。
                        SizedBox(height: topBarHeight),
                        Expanded(
                          child: LayoutBuilder(
                            builder: (context, constraints) {
                              final size = constraints.biggest;
                              final canvasH = size.height;
                              final amVisible =
                                  _viewMode == kViewPianoroll &&
                                  !_autoCollapsed;
                              // 面板最大高度仍扣掉提手，避免全屏时越过标尺；画布本身不再避让。
                              final amMax =
                                  (size.height -
                                          RulerPainter.height -
                                          (amVisible ? kAmHandleHeight : 0))
                                      .clamp(1.0, double.infinity);
                              _amMaxDrawHeight = amMax;
                              final amH = amVisible
                                  ? (_autoPanelHeight ?? amMax).clamp(
                                      0.0,
                                      amMax,
                                    )
                                  : 0.0;
                              // 内容画布 = 画布区减去标尺条和事件行区；PR/AR 都显示事件行。
                              // AM 提手只是浮层，不再让 PR/卷帘/wgpu 为它让出高度。
                              final eventRowsH = _eventRowsHeight;
                              final contentTop =
                                  RulerPainter.height + eventRowsH;
                              final contentH = (canvasH - contentTop).clamp(
                                1.0,
                                double.infinity,
                              );
                              final dpr = MediaQuery.devicePixelRatioOf(
                                context,
                              );
                              _canvasAreaW = size.width;
                              _canvasAreaH = canvasH;
                              _canvasDpr = dpr;
                              final pixelW = (size.width * dpr).round();
                              final pixelH = (contentH * dpr).round();
                              _queueCanvasSize(
                                pixelW,
                                pixelH,
                                size.width,
                                contentH,
                              );
                              // AM 与 PR 一样在布局层确认视口：物理尺寸才决定
                              // SurfaceProducer 的交换链大小，不能等子组件回调。
                              var amTextureReady = false;
                              if (amVisible) {
                                final amW =
                                    (size.width - AutomationPainter.comboWidth)
                                        .clamp(1.0, double.infinity);
                                final amPw = (amW * dpr).round();
                                final amPh = (amH * dpr).round();
                                _queueAutomationSize(amPw, amPh);
                                // 只在展开预热期隐藏 Texture；拖动过程中必须持续
                                // 显示（否则向上拉时整段没有曲线）。
                                amTextureReady = _amTextureWarmup == 0;
                              }
                              return RawGestureDetector(
                                behavior: HitTestBehavior.translucent,
                                gestures: <Type, GestureRecognizerFactory>{
                                  MultiFingerGestureRecognizer:
                                      GestureRecognizerFactoryWithHandlers<
                                        MultiFingerGestureRecognizer
                                      >(
                                        () => MultiFingerGestureRecognizer(),
                                        (r) => r
                                          ..onTwoFingerTap = _undoFromGesture
                                          ..onThreeFingerTap = _redoFromGesture
                                          ..onSwipeLeft = _undoFromGesture
                                          ..onSwipeRight = _redoFromGesture,
                                      ),
                                },
                                child: Stack(
                                  children: [
                                    Positioned(
                                      left: 0,
                                      right: 0,
                                      top: 0,
                                      height: canvasH,
                                      child: Stack(
                                        children: [
                                          // PR 背景/网格由 Flutter 画（wgpu 只留音符/键盘）：
                                          // 与选框同一帧，缩放/平移不会错位。
                                          if (_viewMode == kViewArrangement)
                                            Positioned(
                                              left: 0,
                                              right: 0,
                                              top: contentTop,
                                              bottom: 0,
                                              child: IgnorePointer(
                                                child: CustomPaint(
                                                  painter:
                                                      ArrangementGridPainter(
                                                        _snap,
                                                        _gridLines,
                                                        _tracks,
                                                      ),
                                                ),
                                              ),
                                            ),
                                          if (_viewMode == kViewPianoroll)
                                            Positioned(
                                              left: 0,
                                              right: 0,
                                              top: contentTop,
                                              bottom: 0,
                                              child: IgnorePointer(
                                                child: CustomPaint(
                                                  painter: PianorollGridPainter(
                                                    _snap,
                                                    _gridLines,
                                                    showKeyboardLabels,
                                                  ),
                                                ),
                                              ),
                                            ),
                                          Positioned(
                                            left: 0,
                                            right: 0,
                                            top: contentTop,
                                            bottom: 0,
                                            child: Focus(
                                              focusNode: _canvasFocus,
                                              onKeyEvent: _handleCanvasKey,
                                              child: Semantics(
                                                container: true,
                                                label:
                                                    _viewMode == kViewPianoroll
                                                    ? (L10n.isZh
                                                          ? '钢琴卷帘画布'
                                                          : 'Piano roll canvas')
                                                    : (L10n.isZh
                                                          ? '编曲画布'
                                                          : 'Arrangement canvas'),
                                                // 画布是 GPU 纹理，逐音符语义不可行；给读屏
                                                // 提供几个安全动作，而不是让它双击画布中心
                                                // 误建音符。ExcludeSemantics 同时移除
                                                // GestureDetector 自动生成的 tap/longPress。
                                                customSemanticsActions:
                                                    <
                                                      CustomSemanticsAction,
                                                      VoidCallback
                                                    >{
                                                      CustomSemanticsAction(
                                                        label: L10n.isZh
                                                            ? '朗读位置与选区'
                                                            : 'Read position and selection',
                                                      ): _announceCanvasState,
                                                      CustomSemanticsAction(
                                                        label: l.eventList,
                                                      ): () => _showEventList(
                                                        _activeTrack ?? -1,
                                                      ),
                                                      CustomSemanticsAction(
                                                        label: L10n.isZh
                                                            ? '播放或暂停'
                                                            : 'Play or pause',
                                                      ): _togglePlay,
                                                    },
                                                child: ExcludeSemantics(
                                                  child: GestureDetector(
                                                    behavior:
                                                        HitTestBehavior.opaque,
                                                    onTapUp: _handleTapUp,
                                                    onLongPressStart:
                                                        _handleLongPressStart,
                                                    onLongPressMoveUpdate:
                                                        _handleLongPressMove,
                                                    onLongPressEnd:
                                                        _handleLongPressEnd,
                                                    onScaleStart:
                                                        _handleScaleStart,
                                                    onScaleUpdate:
                                                        _handleScaleUpdate,
                                                    onScaleEnd: _handleScaleEnd,
                                                    child: Listener(
                                                      behavior: HitTestBehavior
                                                          .opaque,
                                                      onPointerDown:
                                                          _handlePointerDown,
                                                      onPointerMove:
                                                          _handlePointerMove,
                                                      onPointerUp:
                                                          _handlePointerUp,
                                                      onPointerCancel:
                                                          _handlePointerCancel,
                                                      onPointerSignal:
                                                          _handlePointerSignal,
                                                      child: Texture(
                                                        textureId: id,
                                                      ),
                                                    ),
                                                  ),
                                                ),
                                              ),
                                            ),
                                          ),
                                          // 层级：音符（Texture）→ 演奏指示线 → 音轨面板 → 时间标尺 → 自动化栏。
                                          Positioned.fill(
                                            child: IgnorePointer(
                                              child: CustomPaint(
                                                painter: PlayheadPainter(
                                                  _playhead,
                                                  _snap,
                                                  _playing,
                                                  _activeTrack ?? -1,
                                                  contentTop,
                                                ),
                                              ),
                                            ),
                                          ),
                                          // 选框必须在音轨面板/键盘下方：面板不透明底会盖住越界部分。
                                          Positioned(
                                            left: 0,
                                            right: 0,
                                            top: contentTop,
                                            bottom: 0,
                                            child: IgnorePointer(
                                              child: CustomPaint(
                                                painter: OverlayPainter(
                                                  _overlay,
                                                  _moveDashed,
                                                  _snap,
                                                  _tool == 0,
                                                  _handlesScale,
                                                  rust
                                                      .quantizeTickInterval()
                                                      .toDouble(),
                                                ),
                                              ),
                                            ),
                                          ),
                                          Positioned(
                                            left: 0,
                                            right: 0,
                                            top: contentTop,
                                            bottom: 0,
                                            child: IgnorePointer(
                                              child: CustomPaint(
                                                painter: LabelsPainter(
                                                  snap: _snap,
                                                  tracks: _tracks,
                                                  dragFrom: _dragFrom,
                                                  dragTo: _dragTo,
                                                  selectedTrack:
                                                      _activeTrack ?? -1,
                                                ),
                                              ),
                                            ),
                                          ),
                                          // 固定事件行：标尺下方、音轨/卷帘上方；EVENT 入口在左上角。
                                          Positioned(
                                            left: 0,
                                            right: 0,
                                            top: RulerPainter.height,
                                            height: _eventRowsHeight,
                                            child: EventRowsBar(
                                              snap: _snap,
                                              loop: _loop,
                                              data: _eventRowsData,
                                              visibleKinds:
                                                  _visibleEventRowKinds,
                                              onLoopChanged: () {
                                                setState(() {});
                                                _wake();
                                              },
                                            ),
                                          ),
                                          Positioned(
                                            left: 0,
                                            right: 0,
                                            top: 0,
                                            height: RulerPainter.height,
                                            child: IgnorePointer(
                                              child: CustomPaint(
                                                painter: RulerPainter(
                                                  _rulerLabels,
                                                ),
                                              ),
                                            ),
                                          ),
                                          Positioned(
                                            left: 0,
                                            right: 0,
                                            top: 0,
                                            height: RulerPainter.height,
                                            child: IgnorePointer(
                                              child: CustomPaint(
                                                painter:
                                                    LongPressIndicatorPainter(
                                                      _snap,
                                                      _lpIndicator,
                                                      trackAware: false,
                                                    ),
                                              ),
                                            ),
                                          ),
                                          // 内容区落点竖线：AR 只覆盖目标轨道，
                                          // PR 覆盖整个卷帘高度。
                                          Positioned(
                                            left: 0,
                                            right: 0,
                                            top: contentTop,
                                            bottom: 0,
                                            child: IgnorePointer(
                                              child: CustomPaint(
                                                painter:
                                                    LongPressIndicatorPainter(
                                                      _snap,
                                                      _lpIndicator,
                                                    ),
                                              ),
                                            ),
                                          ),
                                          Positioned(
                                            left: 0,
                                            right: 0,
                                            top: 0,
                                            height: RulerPainter.height,
                                            child: MarkerLayer(
                                              snap: _snap,
                                              markers: _markers,
                                              onChanged: _refreshDocumentMeta,
                                              onInsertStart:
                                                  _handleRulerInsertStart,
                                              onInsertMove:
                                                  _handleRulerInsertMove,
                                              onInsertEnd:
                                                  _handleRulerInsertEnd,
                                              onInsertCancel:
                                                  _handleRulerInsertCancel,
                                              onScrub: _handleRulerScrub,
                                              onScrubEnd: _handleRulerScrubEnd,
                                              showMarkers: false,
                                            ),
                                          ),
                                          // 长按圆环/落点竖线最后画：盖在音轨面板与自动化栏之上。
                                          Positioned(
                                            left: 0,
                                            right: 0,
                                            top: contentTop,
                                            bottom: 0,
                                            child: IgnorePointer(
                                              child: CustomPaint(
                                                painter:
                                                    SelectionLongPressPainter(
                                                      _lpProgress,
                                                      _lpPosNotifier,
                                                      _moveDashed,
                                                      _overlay,
                                                      _snap,
                                                    ),
                                              ),
                                            ),
                                          ),
                                          Positioned(
                                            left: 0,
                                            right: 0,
                                            top: contentTop,
                                            bottom: 0,
                                            child: IgnorePointer(
                                              child: CustomPaint(
                                                painter: MarqueeHintPainter(
                                                  _marqueeHintPos,
                                                  _marqueeHint,
                                                ),
                                              ),
                                            ),
                                          ),
                                          // 迷你滚动条叠加在时间标尺顶部：只占内容主区域，
                                          // 不留边距；不可拖动，缩放/平移时短暂提亮。
                                          Positioned(
                                            left: 0,
                                            right: 0,
                                            top: 0,
                                            height: MiniScrollbarPainter.height,
                                            child: IgnorePointer(
                                              child: AnimatedOpacity(
                                                opacity: _miniScrollActive
                                                    ? 1.0
                                                    : 0.35,
                                                duration: const Duration(
                                                  milliseconds: 220,
                                                ),
                                                curve: Curves.easeOut,
                                                child: CustomPaint(
                                                  painter: MiniScrollbarPainter(
                                                    _snap,
                                                    _playhead,
                                                    hasDocument: _tracks
                                                        .value
                                                        .isNotEmpty,
                                                  ),
                                                ),
                                              ),
                                            ),
                                          ),
                                          // 浮动播放按钮：跟着播放头走，盖在标尺左侧
                                          // 空白区之上；播放头出视口时自己隐藏。
                                          Positioned(
                                            left: 0,
                                            right: 0,
                                            top: 0,
                                            height: RulerPainter.height,
                                            child: RulerPlayButton(
                                              snap: _snap,
                                              playhead: _playhead,
                                              playing: _playing,
                                              onToggle: _togglePlay,
                                              onSeek: (x) => _handleRulerScrub(
                                                Offset(x, 0),
                                              ),
                                              onSeekEnd: _handleRulerScrubEnd,
                                            ),
                                          ),
                                          // EVENT 入口固定在音轨面板/键盘与时间标尺的夹角。
                                          Positioned(
                                            left: 0,
                                            top: 0,
                                            height: RulerPainter.height,
                                            child:
                                                ValueListenableBuilder<
                                                  List<double>
                                                >(
                                                  valueListenable: _snap,
                                                  builder: (context, s, _) {
                                                    final w =
                                                        s.length >
                                                            SnapField.leftPanelW
                                                        ? s[SnapField
                                                              .leftPanelW]
                                                        : 0.0;
                                                    if (w <= 0) {
                                                      return const SizedBox.shrink();
                                                    }
                                                    return SizedBox(
                                                      width: w,
                                                      child: Center(
                                                        child: EventMenuButton(
                                                          loop: _loop,
                                                          enabledKinds:
                                                              _eventRowKinds,
                                                          onToggleRow:
                                                              _setEventRowEnabled,
                                                        ),
                                                      ),
                                                    );
                                                  },
                                                ),
                                          ),
                                        ],
                                      ),
                                    ),
                                    if (amVisible)
                                      Positioned(
                                        left: 0,
                                        right: 0,
                                        bottom: 0,
                                        height: kAmHandleHeight + amH,
                                        child: Column(
                                          // 手柄在面板上沿，随面板一起移动；
                                          // 收起时整块移除，画布不再让出高度。
                                          children: [
                                            SizedBox(
                                              height: kAmHandleHeight,
                                              child: _AutomationResizeHandle(
                                                onDrag: _resizeAutoPanel,
                                                onDragEnd:
                                                    _finishAutoPanelResize,
                                                onDoubleTap:
                                                    _toggleAutoPanelFullscreen,
                                              ),
                                            ),
                                            Expanded(
                                              child: amH > 1
                                                  ? AutomationPanel(
                                                      height: amH,
                                                      textureReady:
                                                          amTextureReady,
                                                      snap: _snap,
                                                      gridLines: _gridLines,
                                                      lanes: _autoLanes,
                                                      velocity: _velocityBars,
                                                      trackColors: [
                                                        for (final t
                                                            in _tracks.value)
                                                          t.color,
                                                      ],
                                                      activeTrack:
                                                          _activeTrack ?? 0,
                                                      isConductor:
                                                          _activeTrack !=
                                                              null &&
                                                          _activeTrack! >= 0 &&
                                                          _activeTrack! <
                                                              _tracks
                                                                  .value
                                                                  .length &&
                                                          _tracks
                                                              .value[_activeTrack!]
                                                              .master,
                                                      status: _editStatus,
                                                      formatTick:
                                                          _formatEditTick,
                                                      automationType:
                                                          _automationType,
                                                      onReload: _loadAutomation,
                                                      onNeedsFrame: _wake,
                                                      markerDragEnabled:
                                                          _tool == 0,
                                                      textureId: _amTextureId,
                                                      pencilActive:
                                                          _tool == 2 ||
                                                          _tool == 5,
                                                      deselectTick:
                                                          _amDeselectTick,
                                                      cancelSignal:
                                                          _amCancelTick,
                                                      onVelocityCommit:
                                                          _commitVelocityStroke,
                                                      onVelocityNoteCommit:
                                                          _commitVelocityNote,
                                                      velocityDrawEnabled:
                                                          _tool == 2 ||
                                                          _tool == 5,
                                                      lineTool: _tool == 5,
                                                      marqueeEnabled: true,
                                                      onInsertAtTick: (tick) {
                                                        final track =
                                                            _activeTrack ?? 0;
                                                        final conductor =
                                                            track >= 0 &&
                                                            track <
                                                                _tracks
                                                                    .value
                                                                    .length &&
                                                            _tracks
                                                                .value[track]
                                                                .master;
                                                        _runInsertFlow(
                                                          LongPressContext(
                                                            tick: tick,
                                                            track: track,
                                                            conductor:
                                                                conductor,
                                                            pr: true,
                                                          ),
                                                        );
                                                      },
                                                      onDocJob: () =>
                                                          _runDocJob(
                                                            title:
                                                                l.batchProcess,
                                                          ),
                                                    )
                                                  : const SizedBox.shrink(),
                                            ),
                                          ],
                                        ),
                                      ),
                                    if (_viewMode == kViewPianoroll)
                                      Positioned(
                                        right: 12,
                                        bottom:
                                            (12 +
                                                    (amVisible
                                                        ? kAmHandleHeight + amH
                                                        : 0))
                                                .clamp(
                                                  12.0,
                                                  (canvasH -
                                                          contentTop -
                                                          44.0 -
                                                          12.0)
                                                      .clamp(
                                                        12.0,
                                                        double.infinity,
                                                      ),
                                                )
                                                .toDouble(),
                                        child: ToolDock(
                                          activeTool: _tool,
                                          tools: toolDockPr,
                                          onSelected: _selectTool,
                                        ),
                                      ),
                                  ],
                                ),
                              );
                            },
                          ),
                        ),
                      ],
                    ),
                    Positioned(
                      left: 0,
                      right: 0,
                      top: 0,
                      height: topBarHeight,
                      child: _buildTopBar(
                        compact: compactTop,
                        height: topBarHeight,
                      ),
                    ),
                    if (_showSettings)
                      SettingsView(
                        revision: _sfRevision,
                        onPickSoundFont: _pickSoundFont,
                        onBack: () {
                          setState(() => _showSettings = false);
                          _wake();
                        },
                      ),
                    // 统一长任务进度：底部一条，IgnorePointer 不拦手势。
                    Positioned(
                      left: 0,
                      right: 0,
                      bottom: 18,
                      child: IgnorePointer(
                        child: Center(
                          child:
                              ValueListenableBuilder<
                                ({
                                  String title,
                                  String detail,
                                  double? progress,
                                })?
                              >(
                                valueListenable: _activeTask,
                                builder: (context, task, _) {
                                  final progress = task?.progress;
                                  final text = task == null
                                      ? ''
                                      : task.detail.isEmpty
                                      ? task.title
                                      : '${task.title} · ${task.detail}';
                                  return AnimatedOpacity(
                                    opacity: task == null ? 0 : 1,
                                    duration: const Duration(milliseconds: 150),
                                    child: Container(
                                      width: 230,
                                      padding: const EdgeInsets.symmetric(
                                        horizontal: 10,
                                        vertical: 6,
                                      ),
                                      decoration: BoxDecoration(
                                        color: YinheTheme.bg.withValues(
                                          alpha: 0.94,
                                        ),
                                        borderRadius: BorderRadius.circular(8),
                                        boxShadow: [
                                          BoxShadow(
                                            color: Colors.black.withValues(
                                              alpha: 0.18,
                                            ),
                                            blurRadius: 8,
                                            offset: const Offset(0, 2),
                                          ),
                                        ],
                                      ),
                                      child: Column(
                                        mainAxisSize: MainAxisSize.min,
                                        children: [
                                          Text(
                                            progress == null
                                                ? text
                                                : '$text ${(progress * 100).round()}%',
                                            maxLines: 1,
                                            overflow: TextOverflow.ellipsis,
                                            style: TextStyle(
                                              color: YinheTheme.text,
                                              fontSize: 11,
                                            ),
                                          ),
                                          const SizedBox(height: 4),
                                          ClipRRect(
                                            borderRadius: BorderRadius.circular(
                                              2,
                                            ),
                                            child: LinearProgressIndicator(
                                              value: progress?.clamp(0.0, 1.0),
                                              minHeight: 3,
                                              backgroundColor:
                                                  YinheTheme.lineFg,
                                              color: YinheTheme.accent,
                                            ),
                                          ),
                                        ],
                                      ),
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
            ),
          ],
        ),
      ),
    );
  }

  /// 上侧栏（实现见 top_bar.dart）。
  Widget _buildTopBar({required bool compact, required double height}) {
    return TopBar(
      height: height,
      compact: compact,
      isPr: _viewMode == kViewPianoroll,
      playing: _playing,
      loopOn: _loop.value.enabled,
      timecodeText: _timecodeText,
      editStatus: _editStatus,
      quantizeLabel: _quantizeLabel,
      ppq: _ppq,
      mainTool: _mainTool,
      quickTool: _quickTool,
      quickSlotActive: _quickSlotActive,
      tracks: _tracks.value,
      activeTrack: _activeTrack ?? -1,
      showAllTracks: _showAllTracks,
      grayOtherTracks: _grayOtherTracks,
      songTitle: _songTitle,
      fileName: _fileName,
      docState: _docState,
      onMenu: _openMenu,
      onBack: () => _setView(kViewArrangement),
      onTogglePlay: _togglePlay,
      onStop: _stopPlayback,
      onToggleLoop: _toggleLoop,
      onToggleTimecode: () {
        setState(() => _timecodeBar = !_timecodeBar);
        _updateTimecode();
      },
      onQuantize: (v) => unawaited(_selectQuantize(v)),
      automationOpen: !_autoCollapsed,
      automationType: _automationType,
      onToggleAutomation: () => _setAutoCollapsed(!_autoCollapsed),
      onTool: _selectTool,
      onQuickTool: _selectQuickTool,
      onUndo: _undo,
      onRedo: _redo,
      onSelectTrack: _selectEditTrack,
      onToggleAllTracks: _toggleAllTracks,
      onToggleGrayTracks: _toggleGrayTracks,
      onProjectSettings: _openProjectSettings,
      onSave: () => _saveProject(),
      saveDone: _saveDone,
      saving: _saving,
      noteCount: _noteCount,
      bpmText: _liveBpmText,
      sigText: _liveSigText,
      onEditBpm: _editDefaultBpm,
      onEditSig: _editDefaultTimeSig,
      onDeselect: () {
        rust.clearSelection();
        setState(() => _amDeselectTick++);
        _cancelActiveGesture();
        _wake();
      },
      keyCount: _keyCount,
      onKeyCount: _setKeyCount,
    );
  }

  /// 选择当前编辑音轨：PR 顶部显示它；「全部轨道」关闭时只绘制该轨。
  @override
  void _selectEditTrack(int track) {
    _cancelActiveGesture();
    _clearArrLastTap();
    setState(() {
      _activeTrack = track;
      if (!_showAllTracks) {
        _displayTrack = track;
      }
    });
    rust.setActiveTrack(track);
    if (!_showAllTracks) {
      rust.setDisplayTrack(track);
    }
    _automationType.value =
        track >= 0 &&
            track < _tracks.value.length &&
            _tracks.value[track].master
        ? 'Tempo'
        : 'Velocity';
    if (_viewMode == kViewPianoroll && !_autoCollapsed) {
      _loadAutomation();
      _loadVelocity();
    }
    // 空闲停帧时切轨也要重画当前轨高亮/过滤与 AM 目标。
    _wake();
  }

  /// 设置 PR 的“其他轨道”显示方式：彩色 / 黑白 / 只显示当前轨。
  ///
  /// 两个菜单项最多选中一个；重复点击已选项 = 关闭，回到只显示当前轨。
  void _setPrTrackDisplay({required bool showAll, required bool gray}) {
    setState(() {
      _showAllTracks = showAll;
      _grayOtherTracks = showAll && gray;
      _displayTrack = showAll ? -1 : (_activeTrack ?? -1);
    });
    rust.setDisplayTrack(_displayTrack);
    rust.setGrayOtherTracks(_grayOtherTracks ? 1 : 0);
    _wake();
  }

  /// 「显示其他轨道（彩色）」：已选中时关闭，否则切到彩色。
  void _toggleAllTracks() {
    final next = togglePrTrackDisplay(
      showAll: _showAllTracks,
      gray: _grayOtherTracks,
      pickGray: false,
    );
    _setPrTrackDisplay(showAll: next.showAll, gray: next.gray);
  }

  /// 「显示其他轨道（黑白）」：已选中时关闭，否则切到黑白。
  void _toggleGrayTracks() {
    final next = togglePrTrackDisplay(
      showAll: _showAllTracks,
      gray: _grayOtherTracks,
      pickGray: true,
    );
    _setPrTrackDisplay(showAll: next.showAll, gray: next.gray);
  }

  /// 撤销一步（含快照/音频刷新）。
  @override
  void _undo() {
    _cancelActiveGesture();
    if (rust.undo() == 1) {
      unawaited(_runDocJob(title: l.undo));
    }
  }

  /// 重做一步（含快照/音频刷新）。
  @override
  void _redo() {
    _cancelActiveGesture();
    if (rust.redo() == 1) {
      unawaited(_runDocJob(title: l.redo));
    }
  }
}

/// 自动化面板顶部的拖拽手柄：上下拖动任意改变高度，双击切换全屏/半屏。
class _AutomationResizeHandle extends StatelessWidget {
  const _AutomationResizeHandle({
    required this.onDrag,
    required this.onDragEnd,
    required this.onDoubleTap,
  });

  final ValueChanged<double> onDrag;
  final VoidCallback onDragEnd;
  final VoidCallback onDoubleTap;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onVerticalDragUpdate: (d) => onDrag(d.delta.dy),
      onVerticalDragEnd: (_) => onDragEnd(),
      onDoubleTap: onDoubleTap,
      child: Container(
        color: scheme.surface.withValues(alpha: 0.92),
        alignment: Alignment.center,
        child: Container(
          width: 44,
          height: 4,
          decoration: BoxDecoration(
            color: scheme.onSurfaceVariant.withValues(alpha: 0.5),
            borderRadius: BorderRadius.circular(2),
          ),
        ),
      ),
    );
  }
}
