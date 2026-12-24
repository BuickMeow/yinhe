part of 'studio_shell.dart';

mixin _ShellCore on _ShellBase {
  // ── 数据读取 ──

  List<double> _readSnapshot() {
    if (rust.viewSnapshot(_snapPtr) == 0) {
      return _snap.value;
    }
    // 先与当前快照逐项比较，相同就复用旧 List，避免每帧生成一个 15 项数组。
    final cur = _snap.value;
    if (cur.length == SnapField.length) {
      var same = true;
      for (var i = 0; i < SnapField.length; i++) {
        if (cur[i] != _snapPtr[i]) {
          same = false;
          break;
        }
      }
      if (same) {
        return cur;
      }
    }
    return List<double>.generate(SnapField.length, (i) => _snapPtr[i]);
  }

  /// 视图快照是否与当前一致（避免无变化时触发整层重绘）。
  bool _sameSnapshot(List<double> next) {
    final cur = _snap.value;
    if (identical(cur, next)) {
      return true;
    }
    for (var i = 0; i < next.length; i++) {
      if (i >= cur.length || cur[i] != next[i]) {
        return false;
      }
    }
    return true;
  }

  /// 覆盖层：仅在修订号变化时重取 JSON。
  ///
  /// `renderFrame` 已同步等到 present 完成，这里读到的就是刚画进纹理的那份
  /// 状态，直接显示即可，不需要再押一帧。
  void _readOverlay() {
    final rev = rust.overlayRevision();
    if (rev == _overlayRev) {
      return;
    }
    _overlayRev = rev;
    final ptr = rust.overlayJson();
    if (ptr == ffi.nullptr) {
      return;
    }
    try {
      final json = jsonDecode(ptr.toDartString()) as Map<String, dynamic>;
      _overlay.value = OverlayData.fromJson(json);
    } catch (_) {
      _overlay.value = OverlayData.empty;
    } finally {
      rust.freeString(ptr);
    }
  }

  /// 工程状态（撤销/重做可用性、未保存标记）。
  @override
  void _readDocState() {
    if (rust.docState(_statePtr) != 1) {
      return;
    }
    final bits =
        (_statePtr[0] & 1) |
        ((_statePtr[1] & 1) << 1) |
        ((_statePtr[2] & 1) << 2);
    if (_docState.value != bits) {
      _docState.value = bits;
    }
  }

  /// 当前视图允许的工具。
  @override
  int get _tool => _viewMode == kViewPianoroll ? _toolPr : _toolAr;

  /// 主工具按钮当前记住的工具。
  @override
  int get _mainTool => _viewMode == kViewPianoroll ? _mainToolPr : _mainToolAr;

  /// 快捷工具组当前记住的工具（与主工具按钮解耦）。
  @override
  int get _quickTool =>
      _viewMode == kViewPianoroll ? _quickToolPr : _quickToolAr;

  /// 最近一次操作的是否为快捷槽位；决定哪个按钮高亮。
  @override
  bool get _quickSlotActive =>
      _viewMode == kViewPianoroll ? _quickSlotActivePr : _quickSlotActiveAr;

  /// 把当前视图的工具同步给 Rust。
  @override
  void _pushTool() {
    rust.setTool(_tool);
  }

  @override
  void _selectTool(int tool) {
    _cancelActiveGesture();
    setState(() {
      if (_viewMode == kViewPianoroll) {
        _mainToolPr = tool;
        _toolPr = tool;
        _quickSlotActivePr = false;
      } else {
        _mainToolAr = tool;
        _toolAr = tool;
        _quickSlotActiveAr = false;
      }
    });
    _pushTool();
  }

  /// 快捷工具组只更新自己的槽位，同时把该工具设为当前工具；
  /// 主工具 popup 改工具时不会回写快捷槽位，两个按钮因此互相独立。
  @override
  void _selectQuickTool(int tool) {
    _cancelActiveGesture();
    setState(() {
      if (_viewMode == kViewPianoroll) {
        _quickToolPr = tool;
        _toolPr = tool;
        _quickSlotActivePr = true;
      } else {
        _quickToolAr = tool;
        _toolAr = tool;
        _quickSlotActiveAr = true;
      }
    });
    _pushTool();
  }

  /// 量化档位同步给 Rust（只作用于当前视图：解析与写入都在 Rust）。
  @override
  void _pushQuantize(String label) {
    _applyQuantize(_viewMode, label);
  }

  /// 两个视图的量化档位都同步给 Rust（启动/加载文档/新建工程后）。
  void _pushAllQuantizes() {
    _applyQuantize(kViewArrangement, _quantizeAr);
    _applyQuantize(kViewPianoroll, _quantizePr);
  }

  void _applyQuantize(int view, String label) {
    final p = label.toNativeUtf8();
    try {
      rust.setQuantizeLabel(view, p);
    } finally {
      calloc.free(p);
    }
  }

  /// 新建空工程并进入工作区（先确认未保存修改）。
  @override
  void _newProject() {
    unawaited(_newProjectAfterConfirm());
  }

  Future<void> _newProjectAfterConfirm() async {
    if (!await _confirmReplace()) {
      return;
    }
    if (!mounted) {
      return;
    }
    _cancelActiveGesture();
    rust.newProject();
    _rememberProject('');
    rust.setViewMode(kViewArrangement);
    rust.setDisplayTrack(-1);
    rust.setGrayOtherTracks(0);
    rust.setActiveTrack(-1);
    _syncArrPanelWidth();
    _pushAllQuantizes();
    setState(() {
      _fileName = 'Untitled';
      _viewMode = kViewArrangement;
      _activeTrack = null;
      _displayTrack = -1;
      _showAllTracks = true;
      _grayOtherTracks = false;
      _toolAr = 0;
      _mainToolAr = 0;
      _quickToolAr = quickToolsAr.last;
      _quickSlotActiveAr = false;
      _songTitle = '';
      _playing = false;
      _amDeselectTick++;
    });
    _pushTool();
    // 新工程同步完成：立刻刷新轨道/事件行/循环/曲名/默认值，
    // 不能等 200ms generation 轮询，否则这段时间仍显示旧工程且会发旧行索引。
    _refreshDocumentMeta();
    _updateTimecode();
    _ensureSurface();
  }

  /// 文档加载是后台线程：延迟刷新轨道/最近列表。
  @override
  void _refreshDocumentMeta() {
    if (!mounted) {
      return;
    }
    // 吃掉当前 generation：菜单等主动刷新之后，ticker 不再重复刷一次。
    _docGeneration = rust.documentGeneration();
    final eventRows = _readEventRows();
    setState(() {
      _recent = _readRecent();
      _tracks.value = _readTracks();
      _eventRowsData = eventRows;
      _markers = eventRows.markers;
      _loop.value = _readLoop();
      _syncKeyCount();
    });
    // PR 专属面板（力度条/自动化条）不参与 AR 绘制。AR 下每次音符编辑
    // 都重扫全曲力度会卡住主线程，这里只在 PR 视图加载；AM 面板收起时
    // 面板不渲染，也没必要解析整条 lane。
    if (_viewMode == kViewPianoroll && !_autoCollapsed) {
      _loadAutomation();
      _loadVelocity();
    }
    _loadSongTitle();
    _loadProjectDefaults();
    _syncWorkSeconds();
    _syncArrPanelWidth();
  }

  /// 加载 MIDI/工程：Rust 后台解析，Dart 延迟 120ms 再决定是否弹进度框，
  /// 避免小文件一闪而过。返回的 state：0=无 1=加载中 2=完成 3=失败。
  @override
  Future<void> _showLoadProgress() async {
    // 复制进度框可能还在关闭动画里：先等它彻底关掉，再开加载框。
    // 超时只是兜底（平台异常时进程已没有意义），避免永久等待。
    final copyClosed = _copyClosed;
    if (copyClosed != null) {
      await copyClosed.future.timeout(
        const Duration(minutes: 5),
        onTimeout: () {},
      );
    }
    if (!mounted) {
      return;
    }
    // 先占住“UI 未就绪”，避免加载恰好在 120ms 延迟内完成时，
    // generation 刷新已经跑过、标志却没置位，导致对话框永不关闭。
    _loadUiSettled = false;
    await Future<void>.delayed(const Duration(milliseconds: 120));
    if (!mounted) {
      return;
    }
    var state = _loadState();
    if (state != 1 && state != 3) {
      _loadUiSettled = true;
      if (state == 2) {
        // 新文档的量化默认值（AR 1/1 / PR 1/16）已由 Rust 建好；
        // 这里把 Flutter 侧记住的两套档位重新下发，避免 UI 与行为不一致。
        _pushAllQuantizes();
      }
      return;
    }
    if (state == 3) {
      // 失败直接显示错误，不需要再等 UI 刷新。
      _loadUiSettled = true;
    }
    await showTaskProgressDialog(
      context,
      poll: _loadProgressJson,
      determinate: true,
      title: l.loadingFile,
      failureTitle: l.loadFailed,
    );
    if (!mounted) {
      _loadUiSettled = true;
      return;
    }
    if (_loadState() == 2) {
      _pushAllQuantizes();
    } else {
      // 进度框出现后加载失败（或未进入成功态）没有 generation 变化回调，
      // 必须在这里复位，否则 _needsFrames 永久为真、空闲也 60fps 空转。
      _loadUiSettled = true;
    }
  }

  /// 当前加载状态：0=无 1=加载中 2=完成 3=失败。
  int _loadState() {
    try {
      final raw = rust.takeString(rust.loadStatusJson());
      return (jsonDecode(raw)['state'] as num?)?.toInt() ?? 0;
    } catch (_) {
      return 0;
    }
  }

  /// 加载状态轮询：Rust 已到 2（完成）但 Flutter 还没刷新完时，暂时伪装成
  /// 仍在加载，避免进度框先关、画布后出现。
  String _loadProgressJson() {
    final raw = rust.takeString(rust.loadStatusJson());
    if (_loadUiSettled) {
      return raw;
    }
    try {
      final map = jsonDecode(raw) as Map<String, dynamic>;
      if ((map['state'] as num?)?.toInt() == 2) {
        return '{"state":1,"progress":1,"error":""}';
      }
    } catch (_) {
      // 保持原始 JSON，让对话框按错误/完成处理。
    }
    return raw;
  }

  Future<void> _onNativeCall(MethodCall call) async {
    if (!mounted) {
      return;
    }
    _wake();
    // 大文件复制进度（Android/iOS/OHOS 统一协议）。
    if (call.method == 'onCopyStart') {
      final args = (call.arguments as Map?) ?? const {};
      final kind = args['kind'] as String? ?? 'open';
      _beginCopyProgress(
        kind: kind,
        total: (args['total'] as num?)?.toInt() ?? -1,
      );
      if (kind == 'saveProject' && _saving) {
        final id = rust.saveProjectRequestId();
        if (id != 0) {
          _armSaveTimeout(id);
        }
      }
      return;
    }
    if (call.method == 'onCopyProgress') {
      final args = (call.arguments as Map?) ?? const {};
      _copyDone = (args['done'] as num?)?.toInt() ?? 0;
      _copyTotal = (args['total'] as num?)?.toInt() ?? _copyTotal;
      if ((args['kind'] as String?) == 'saveProject' && _saving) {
        final id = rust.saveProjectRequestId();
        if (id != 0) {
          _armSaveTimeout(id);
        }
      }
      return;
    }
    // 以下都是复制/保存的终止事件：先收起复制进度框。
    // 保存成功/失败/取消全部携带请求 id：旧请求的迟到事件不能确认或取消新保存。
    if (call.method == 'onProjectSaved' ||
        call.method == 'onProjectSaveCancelled' ||
        call.method == 'onProjectSaveFailed') {
      await _handleProjectSaveEvent(call);
      return;
    }
    _endCopyProgress();
    if (call.method == 'onFilePickCancelled') {
      _clearPickerIntent();
      return;
    }
    if (call.method == 'onFileRejected' ||
        call.method == 'onSoundfontRejected') {
      _clearPickerIntent();
      final name = call.arguments as String? ?? '';
      showSnack(
        context,
        name.isEmpty ? l.loadFailed : '${l.loadFailed}: $name',
      );
      return;
    }
    final path = call.arguments as String?;
    if (path == null) {
      return;
    }
    switch (call.method) {
      case 'onFilePicked':
        await _handlePickedFile(path);
      case 'onSoundFontPicked':
        // 压缩包只打开会话列条目；裸 SF2/SFZ 才入表（含持久化）。
        if (isArchivePath(path)) {
          _openSoundfontArchive(path);
        } else {
          final p = path.toNativeUtf8();
          try {
            rust.addSoundfont(p);
          } finally {
            malloc.free(p);
          }
          _sfRevision.value++;
        }
      case 'onExportSaved':
        showSnack(context, '${l.exportDone}：$path');
    }
  }

  /// 平台保存结果：成功/失败/取消都必须携带/匹配同一次请求 id。
  Future<void> _handleProjectSaveEvent(MethodCall call) async {
    final args = call.arguments;
    final incomingId = args is Map
        ? ((args['requestId'] as num?)?.toInt() ?? 0)
        : 0;
    final newPath = args is Map ? (args['newPath'] as String? ?? '') : '';
    final currentId = rust.saveProjectRequestId();
    // 成功/失败/取消都必须携带匹配当前待确认请求的 requestId；
    // 旧请求迟到、无当前请求、或缺失 id 的字符串回调一律忽略。
    if (incomingId == 0 || currentId == 0 || incomingId != currentId) {
      return;
    }
    final requestId = incomingId;
    _endCopyProgress();
    switch (call.method) {
      case 'onProjectSaved':
        int confirmed;
        if (newPath.isNotEmpty) {
          final p = newPath.toNativeUtf8();
          try {
            confirmed = rust.markSavedWithPath(requestId, p);
          } finally {
            calloc.free(p);
          }
        } else {
          confirmed = rust.markSaved(requestId);
        }
        if (confirmed == 0) {
          _loadSongTitle();
          _readDocState();
          _savingTimer?.cancel();
          _savingTimer = null;
          if (_saving) {
            setState(() => _saving = false);
          }
          _finishSaveWait(false);
          return;
        }
        if (newPath.isNotEmpty) {
          // 另存为/首次保存后工程身份切到新位置的私有副本：平台后续按该身份
          // 查保存目标与最近列表；旧工程路径的映射保留给重新打开旧文件。
          _rememberProject(newPath);
          _refreshDocumentMeta();
        }
        _loadSongTitle();
        _readDocState();
        _flashSaved();
        // 只有“快照确认且当前文档仍干净”才允许保存并继续替换文档；
        // confirmed==2 表示保存期间又有修改，必须保留确认。
        _finishSaveWait(confirmed == 1);
      case 'onProjectSaveCancelled':
        rust.saveProjectAbort(requestId);
        _savingTimer?.cancel();
        _savingTimer = null;
        if (_saving) {
          setState(() => _saving = false);
        }
        _finishSaveWait(false);
      case 'onProjectSaveFailed':
        rust.saveProjectAbort(requestId);
        _savingTimer?.cancel();
        _savingTimer = null;
        if (_saving) {
          setState(() => _saving = false);
        }
        _finishSaveWait(false);
        showSnack(context, l.saveFailed);
    }
  }

  // ── 大文件复制进度（三端统一事件）──
  int _copyState = 0; // 0 = 无，1 = 进行中，2 = 已结束
  int _copyDone = 0;
  int _copyTotal = -1;
  int _copyToken = 0;

  /// 复制进度框真正关闭后完成；加载进度框要等它，避免两个路由叠在一起。
  Completer<void>? _copyClosed;

  void _beginCopyProgress({required String kind, required int total}) {
    _copyState = 1;
    _copyDone = 0;
    _copyTotal = total;
    final token = ++_copyToken;
    final closed = Completer<void>();
    _copyClosed = closed;
    final title = switch (kind) {
      'soundfont' => l.importingSoundfont,
      'saveProject' => l.savingProject,
      'saveExport' => l.exporting,
      _ => l.loadingFile,
    };
    // 小文件复制可能 100ms 内就完成：延迟弹框，避免闪一下。
    unawaited(
      Future<void>.delayed(const Duration(milliseconds: 150), () async {
        if (!mounted || token != _copyToken || _copyState != 1) {
          if (!closed.isCompleted) {
            closed.complete();
          }
          return;
        }
        await showTaskProgressDialog(
          context,
          poll: _copyProgressJson,
          determinate: _copyTotal > 0,
          title: title,
        );
        if (!closed.isCompleted) {
          closed.complete();
        }
      }),
    );
  }

  void _endCopyProgress() {
    if (_copyState == 0) {
      return;
    }
    _copyState = 2;
    _copyToken++;
  }

  String _copyProgressJson() {
    final ratio = _copyTotal > 0
        ? (_copyDone / _copyTotal).clamp(0.0, 1.0)
        : 0.0;
    return '{"state":${_copyState == 1 ? 1 : 2},"progress":$ratio,"status":""}';
  }

  /// 显示后台文档任务的进度框；完成/失败后刷新工程元数据。
  @override
  Future<bool> _runDocJob({
    required String title,
    bool determinate = false,
    bool cancelable = false,
  }) async {
    _wake();
    // 小操作通常 150ms 内完成：先等一下，已经结束就不弹框（撤销/重做不闪）。
    await Future<void>.delayed(const Duration(milliseconds: 150));
    if (!mounted) {
      return false;
    }
    final initial = _docJobStatus();
    if (initial.state == 0 || initial.state == 2) {
      _refreshDocumentMeta();
      return initial.state == 0 ? true : initial.applied;
    }
    final done = await showTaskProgressDialog(
      context,
      poll: () => rust.takeString(rust.docJobStatusJson()),
      determinate: determinate,
      title: title,
      failureTitle: l.loadFailed,
      onCancel: cancelable ? () => rust.docJobCancel() : null,
    );
    if (!mounted) {
      return false;
    }
    if (done == true) {
      _refreshDocumentMeta();
      return _docJobStatus().applied;
    }
    return false;
  }

  ({int state, bool applied}) _docJobStatus() {
    try {
      final raw = rust.takeString(rust.docJobStatusJson());
      final map = jsonDecode(raw) as Map<String, dynamic>;
      return (
        state: (map['state'] as num?)?.toInt() ?? 0,
        applied: map['applied'] as bool? ?? true,
      );
    } catch (_) {
      return (state: 0, applied: true);
    }
  }

  Future<void> _init() async {
    // 事件行偏好只读 FFI，不依赖纹理通道；先恢复，避免 getTextureId 失败时
    // 停在内置默认值（旧实现默认 METER，看起来像“每次都被重置”）。
    _loadEventRowPrefs();
    final id = await _channel.invokeMethod<int>('getTextureId');
    final amId = await _channel.invokeMethod<int>('getAutomationTextureId');
    if (!mounted) {
      return;
    }
    setState(() {
      _textureId = id;
      _amTextureId = amId;
    });
    _pushTool();
    await _ensureSurface();
    _syncArrPanelWidth();
    await _restoreAutosaveIfAny();
    // 启动时打开侧栏：替代旧主页，用户第一眼就能选文件/设置。
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) {
        _scaffoldKey.currentState?.openDrawer();
      }
    });
  }

  /// 确保 Rust 已拿到生产端 surface（部分引擎版本不触发 SurfaceProducer 回调）。
  @override
  Future<void> _ensureSurface() async {
    await _channel.invokeMethod<void>('ensureSurface');
  }

  @override
  Future<void> _pickMidi() async {
    _clearPickerIntent();
    // 扩展名策略在 Dart（`core/platform_files.dart`），壳只按它做校验。
    try {
      await _channel.invokeMethod<void>('openFilePicker', {
        'exts': projectExtensions,
      });
    } catch (_) {
      _clearPickerIntent();
    }
  }

  @override
  Future<void> _pickImportMidi() async {
    _pickingCover = false;
    _pickingForImport = true;
    if (_viewMode != kViewArrangement) {
      _setView(kViewArrangement);
    }
    try {
      await _channel.invokeMethod<void>('openFilePicker', {
        'exts': midiExtensions,
      });
    } catch (_) {
      _clearPickerIntent();
    }
  }

  @override
  Future<void> _pickSoundFont() async {
    await _channel.invokeMethod<void>('openSoundFontPicker', {
      'exts': soundfontExtensions,
    });
  }

  @override
  void _openSettings() {
    setState(() => _showSettings = true);
  }

  List<RecentItem> _readRecent() {
    final ptr = rust.recentJson();
    if (ptr == ffi.nullptr) {
      return const [];
    }
    try {
      final list = jsonDecode(ptr.toDartString()) as List<dynamic>;
      return [
        for (final e in list) RecentItem.fromJson(e as Map<String, dynamic>),
      ];
    } catch (_) {
      return const [];
    } finally {
      rust.freeString(ptr);
    }
  }

  List<TrackRow> _readTracks() {
    final ptr = rust.tracksJson();
    if (ptr == ffi.nullptr) {
      return const [];
    }
    try {
      final list = jsonDecode(ptr.toDartString()) as List<dynamic>;
      return [
        for (final e in list) TrackRow.fromJson(e as Map<String, dynamic>),
      ];
    } catch (_) {
      return const [];
    } finally {
      rust.freeString(ptr);
    }
  }

  /// 全局事件行数据（markers/meter/key/chord/lyrics）。
  EventRowsData _readEventRows() {
    final ptr = rust.eventRowsJson();
    if (ptr == ffi.nullptr) {
      return EventRowsData.empty;
    }
    try {
      final json = jsonDecode(ptr.toDartString()) as Map<String, dynamic>;
      return EventRowsData.fromJson(json);
    } catch (_) {
      return EventRowsData.empty;
    } finally {
      rust.freeString(ptr);
    }
  }

  /// 走带循环状态。
  LoopState _readLoop() {
    final ptr = rust.loopJson();
    if (ptr == ffi.nullptr) {
      return LoopState.off;
    }
    try {
      final json = jsonDecode(ptr.toDartString()) as Map<String, dynamic>;
      return LoopState.fromJson(json);
    } catch (_) {
      return LoopState.off;
    } finally {
      rust.freeString(ptr);
    }
  }

  /// 切换循环（顶栏按钮）。
  @override
  void _toggleLoop() {
    rust.loopToggle();
    setState(() => _loop.value = _readLoop());
    _wake();
  }

  /// EVENT 菜单直接设置循环开关。
  void _setLoopEnabled(bool enabled) {
    rust.loopSetEnabled(enabled ? 1 : 0);
    setState(() => _loop.value = _readLoop());
    _wake();
  }

  /// 从视图快照同步 PR 音域键数（88/128/256）；无效值保持当前。
  ///
  /// Rust 在 AR/PR 两种模式下都返回 PR 视口的真实键数，所以打开工程时
  /// 无论停在哪个视图都能拿到持久化的值。
  void _syncKeyCount() {
    final snap = _readSnapshot();
    if (snap.length > SnapField.keyCount) {
      final count = snap[SnapField.keyCount].round();
      if (count == 88 || count == 128 || count == 256) {
        _keyCount = count;
      }
    }
  }

  /// 选择 PR 音域键数。
  @override
  void _setKeyCount(int count) {
    // 不再拿 `_keyCount` 当“Rust 当前值”比较：它可能因为视图切换而滞后。
    // 重复选择同一档由 Rust 侧早退，这里只需确认写入成功。
    if (rust.setPrKeyCount(count) == 1) {
      setState(() => _keyCount = count);
    }
  }

  /// 事件行掩码位：与 Rust settings 的 `event_rows_ar/pr` 一致。
  static const Map<String, int> _eventRowBits = {
    'marker': 0,
    'meter': 1,
    'key': 2,
    // bit3 = chord：暂不在顶部快速预览提供，保留位以免旧设置丢含义。
    'chord': 3,
    'lyrics': 4,
    'tempo': 5,
  };

  Set<String> _decodeEventRows(int mask) => {
    for (final e in _eventRowBits.entries)
      if (mask & (1 << e.value) != 0) e.key,
  };

  int _encodeEventRows(Set<String> kinds) {
    var mask = 0;
    for (final e in _eventRowBits.entries) {
      if (kinds.contains(e.key)) {
        mask |= 1 << e.value;
      }
    }
    return mask;
  }

  /// 启动时恢复 AR/PR 各自的事件行设置（在首帧构建前调用，无需 setState）。
  void _loadEventRowPrefs() {
    final ar = _decodeEventRows(rust.eventRowsMask(kViewArrangement));
    final pr = _decodeEventRows(rust.eventRowsMask(kViewPianoroll));
    _eventRowKindsAr
      ..clear()
      ..addAll(ar);
    _eventRowKindsPr
      ..clear()
      ..addAll(pr);
  }

  /// 可见事件行（固定顺序；LOOP 跟随循环开关）。
  @override
  List<String> get _visibleEventRowKinds => _visibleEventRowKindsFor(_viewMode);

  /// 指定视图的可见事件行：切视图前预先算目标高度用。
  @override
  List<String> _visibleEventRowKindsFor(int mode) {
    final kinds = mode == kViewPianoroll ? _eventRowKindsPr : _eventRowKindsAr;
    return [
      if (_loop.value.enabled) 'loop',
      for (final kind in const ['marker', 'meter', 'key', 'tempo', 'lyrics'])
        if (kinds.contains(kind)) kind,
    ];
  }

  /// 事件区高度：PR/AR 都包含事件行；EVENT 按钮固定在左上角。
  @override
  double get _eventRowsHeight => _visibleEventRowKinds.length * kEventRowHeight;

  /// 事件行显示开关：只改当前视图的那一份，并立即持久化。
  @override
  void _setEventRowEnabled(String kind, bool enabled) {
    if (kind == 'loop') {
      _setLoopEnabled(enabled);
      return;
    }
    setState(() {
      if (enabled) {
        _eventRowKinds.add(kind);
      } else {
        _eventRowKinds.remove(kind);
      }
    });
    rust.setEventRowsMask(_viewMode, _encodeEventRows(_eventRowKinds));
    // 事件行高度改变会重排内容区；空闲时 ticker 已停，必须唤醒才能同时
    // 重画 wgpu 音符与自动化竖线，避免只更新其中一层。
    _wake();
  }

  @override
  void _setView(int mode) {
    _cancelActiveGesture();
    _clearArrLastTap();
    if (_viewMode == mode) {
      return;
    }
    _wake();
    _syncCanvasSizeForView(mode);
    rust.setViewMode(mode);
    _syncArrPanelWidth();
    setState(() {
      _viewMode = mode;
      // 视图切换不影响键数，但快照可能刚被文档加载刷新过，顺手对齐一次。
      _syncKeyCount();
    });
    _pushTool();
    _pushQuantize(_quantizeLabel);
    _velocityViewPpu = null;
    _velocityViewScroll = null;
    if (mode == kViewPianoroll && !_autoCollapsed) {
      _loadAutomation();
      _loadVelocity();
    }
  }
}
