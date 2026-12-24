part of 'studio_shell.dart';

mixin _ShellTransport on _ShellBase {
  /// 读取当前轨道的自动化 lane（仅 PB/CC/RPN）。
  @override
  void _loadAutomation() {
    final rows = _tracks.value;
    if (rows.isEmpty) {
      setState(() => _autoLanes = const []);
      return;
    }
    final track = (_activeTrack ?? 0).clamp(0, rows.length - 1);
    final ptr = rust.automationJson(track);
    var lanes = const <AutomationLaneData>[];
    if (ptr != ffi.nullptr) {
      try {
        final list = jsonDecode(ptr.toDartString()) as List<dynamic>;
        lanes = [
          for (final e in list)
            AutomationLaneData.fromJson(e as Map<String, dynamic>),
        ];
      } catch (_) {
        lanes = const [];
      } finally {
        rust.freeString(ptr);
      }
    }
    if (!mounted) {
      return;
    }
    setState(() => _autoLanes = lanes);
    _wake();
  }

  /// 可见窗口变化后延迟重载力度条，避免滚动时每帧扫音符。
  void _scheduleVelocityReload() {
    if (_viewMode != kViewPianoroll || _autoCollapsed) {
      return;
    }
    final s = _snap.value;
    if (s.length < 3) {
      return;
    }
    final ppu = s[SnapField.ppu];
    final scroll = s[SnapField.scrollX];
    if (_velocityViewPpu == ppu && _velocityViewScroll == scroll) {
      return;
    }
    _velocityViewPpu = ppu;
    _velocityViewScroll = scroll;
    // 节流而不是防抖：持续滚动时也保持力度条更新，但最多约 12Hz。
    if (_velocityReloadTimer != null) {
      return;
    }
    _velocityReloadTimer = Timer(const Duration(milliseconds: 80), () {
      _velocityReloadTimer = null;
      if (!mounted || _viewMode != kViewPianoroll || _autoCollapsed) {
        return;
      }
      _loadVelocity();
    });
  }

  /// 读取当前轨道的力度条数据（每音符一条）。
  @override
  void _loadVelocity() {
    final rows = _tracks.value;
    if (rows.isEmpty) {
      setState(() => _velocityBars = const []);
      return;
    }
    final lenPtr = calloc<ffi.Uint32>();
    var bars = const <(double, double, double, int)>[];
    try {
      final ptr = rust.velocityBars(lenPtr);
      final len = lenPtr.value;
      if (ptr != ffi.nullptr && len >= 4) {
        final data = ptr.asTypedList(len);
        bars = [
          for (var i = 0; i + 3 < len; i += 4)
            (data[i], data[i + 1], data[i + 2], data[i + 3].toInt()),
        ];
      }
    } finally {
      calloc.free(lenPtr);
    }
    // 低倍率数据来自渲染线程的后台摘要；还没追上当前文档时保留上一帧，
    // 稍后重试，避免闪空或不必要地退回 UI 线程全量扫描。
    if (rust.velocityReady() == 0) {
      _velocityRetryTimer?.cancel();
      _velocityRetryTimer = Timer(const Duration(milliseconds: 80), () {
        _velocityRetryTimer = null;
        if (mounted && _viewMode == kViewPianoroll && !_autoCollapsed) {
          _loadVelocity();
        }
      });
      return;
    }
    if (!mounted) {
      return;
    }
    final s = _snap.value;
    if (s.length > 2) {
      _velocityViewPpu = s[SnapField.ppu];
      _velocityViewScroll = s[SnapField.scrollX];
    }
    setState(() => _velocityBars = bars);
  }

  /// 提交 PR 力度笔划：Rust 侧按原音符重算并合成一个 undo。
  @override
  void _commitVelocityStroke(List<(double, double)> points) {
    if (points.isEmpty) {
      return;
    }
    final ptr = calloc<ffi.Double>(points.length * 2);
    var changed = 0;
    try {
      for (var i = 0; i < points.length; i++) {
        ptr[i * 2] = points[i].$1;
        ptr[i * 2 + 1] = points[i].$2;
      }
      // FFI 的 len 是扁平 f64 元素数（tick/velocity 各一个），不是点对数。
      changed = rust.velocityStroke(ptr, points.length * 2);
    } finally {
      calloc.free(ptr);
    }
    if (changed == 1) {
      _readDocState();
      _loadVelocity();
    }
  }

  /// 提交原始力度音符 marker 拖动（按 id 精确修改，不经过摘要/按 tick 合并）。
  @override
  void _commitVelocityNote(
    int noteId,
    int key,
    double startTick,
    int track,
    double velocity,
  ) {
    if (rust.setVelocityNote(noteId, key, startTick, track, velocity) == 1) {
      _readDocState();
      _loadVelocity();
    }
  }

  @override
  void _setAutoCollapsed(bool collapsed) {
    setState(() {
      _autoCollapsed = collapsed;
      // 收起直接移除手柄和面板，不做滑出再弹出的动画；重新打开走顶部按钮。
      if (collapsed) {
        _autoPanelHeight = 0;
      } else if (_autoPanelHeight != null &&
          _autoPanelHeight! < kAmAutoCollapseHeight) {
        // 之前被缩到很矮再自动收起的，重新打开时恢复默认（全屏）。
        _autoPanelHeight = null;
      }
    });
    if (!collapsed && _viewMode == kViewPianoroll) {
      // 等 surface resize 生效的前几帧先不画 Texture，避免旧尺寸层闪现。
      _amTextureWarmup = 3;
      // 面板展开才需要自动化/力度数据（收起时上面两处刷新会跳过）。
      _loadAutomation();
      _loadVelocity();
      // 空闲时 ticker 已停：必须唤醒才会递减预热帧，否则 AM 纹理永远不显示。
      _wake();
    }
  }

  /// 拖动 AM 顶部手柄调整高度（向上拖变大）。可以一路缩到 0。
  @override
  void _resizeAutoPanel(double dy) {
    final maxH = _amMaxDrawHeight;
    if (maxH <= 0 || _autoCollapsed) {
      return;
    }
    final current = (_autoPanelHeight ?? maxH).clamp(0.0, maxH);
    final next = (current - dy).clamp(0.0, maxH);
    if ((next - current).abs() < 0.5) {
      return;
    }
    setState(() => _autoPanelHeight = next);
  }

  /// 松手：面板太矮就带动画自动收起。
  @override
  void _finishAutoPanelResize() {
    final h = _autoPanelHeight ?? _amMaxDrawHeight;
    if (h < kAmAutoCollapseHeight) {
      _setAutoCollapsed(true);
    }
  }

  /// 双击手柄：全屏 ↔ 约半屏（再双击回全屏）。
  @override
  void _toggleAutoPanelFullscreen() {
    final maxH = _amMaxDrawHeight;
    if (maxH <= 0) {
      return;
    }
    final current = _autoPanelHeight ?? maxH;
    setState(() {
      _autoPanelHeight = current >= maxH - 1 ? maxH * 0.5 : maxH;
    });
    // 高度大跳变：等 surface 跟上再画纹理，避免旧尺寸层闪现。
    _amTextureWarmup = 3;
    // 空闲时 ticker 已停：唤醒后才能递减预热帧。
    _wake();
  }

  // ── 走带 ──

  @override
  void _togglePlay() {
    _wake();
    final next = !_playing;
    setState(() => _playing = next);
    rust.transport(next ? 0 : 1);
    _updateTimecode();
  }

  @override
  void _stopPlayback() {
    _wake();
    rust.transport(2);
    _updateTimecode();
    setState(() => _playing = false);
  }

  // 时间码缓存：只在显示值/拍号/PPQ/文档变化时调用 Rust 生成文本，
  // 静态编辑帧不再每帧分配 barBeatText 字符串。
  bool? _tcBarCache;
  double? _tcValueCache;
  int? _tcDocCache;
  double? _tcPpqCache;
  int? _tcSigNumCache;
  int? _tcSigDenCache;

  /// 每帧刷新时间码文本（只触发文本重建，不动整棵布局）。
  @override
  void _updateTimecode() {
    if (!mounted) {
      return;
    }
    // 长按微调时时间码临时显示手指位置（松手/取消后恢复播放光标）。
    final preview = _lpPreviewTick;
    final barMode = _timecodeBar;
    final ppq = _ppq;
    final docGeneration = _docGeneration;
    final String text;
    if (barMode) {
      final tick = preview ?? rust.playheadTick();
      if (_tcBarCache == true &&
          _tcValueCache == tick &&
          _tcDocCache == docGeneration &&
          _tcPpqCache == ppq &&
          _tcSigNumCache == _projectSigNum &&
          _tcSigDenCache == _projectSigDen) {
        text = _timecodeText.value;
      } else {
        text = _fmtBarBeat(tick, ppq);
        _tcBarCache = true;
        _tcValueCache = tick;
        _tcDocCache = docGeneration;
        _tcPpqCache = ppq;
        _tcSigNumCache = _projectSigNum;
        _tcSigDenCache = _projectSigDen;
      }
    } else {
      final seconds = preview != null
          ? rust.secondsAtTick(preview)
          : rust.playbackSeconds();
      if (_tcBarCache == false &&
          _tcValueCache == seconds &&
          _tcDocCache == docGeneration) {
        text = _timecodeText.value;
      } else {
        text = _fmtTime(seconds);
        _tcBarCache = false;
        _tcValueCache = seconds;
        _tcDocCache = docGeneration;
      }
    }
    if (_timecodeText.value != text) {
      _timecodeText.value = text;
    }
    // 顶栏 BPM / 拍号：跟随播放位置的实时值（快照 10/11/12）。
    final s = _snap.value;
    if (s.length > 12) {
      final bpmText = _fmtBpm(s[SnapField.bpm]);
      final sigNum = s[SnapField.sigNum] > 0 ? s[SnapField.sigNum].round() : 4;
      final sigDen =
          1 <<
          (s[SnapField.sigDen] >= 0
              ? s[SnapField.sigDen].round().clamp(0, 8)
              : 2);
      final sigText = '$sigNum/$sigDen';
      if (bpmText != _liveBpmText || sigText != _liveSigText) {
        setState(() {
          _liveBpmText = bpmText;
          _liveSigText = sigText;
        });
      }
    }
    final playing = rust.isPlaying() == 1;
    if (playing != _playing) {
      setState(() => _playing = playing);
    }
  }

  /// 秒数（`m:ss.mmm`）。
  String _fmtTime(double seconds) {
    final total = seconds.floor();
    final m = total ~/ 60;
    final s = total % 60;
    final ms = ((seconds - total) * 1000).floor();
    return '$m:${s.toString().padLeft(2, '0')}.${ms.toString().padLeft(3, '0')}';
  }

  /// 小节.拍.tick（1.0.000 风格：bar 1 起、beat 0 起）。
  ///
  /// 拍号分段换算统一由 Rust 完成（与桌面 `format_tick_bar_beat_with_time_sig`
  /// 同一实现），Dart 不再自算，避免两边 bar 号漂移。
  @override
  String _fmtBarBeat(double tick, double ppq) {
    final ptr = rust.barBeatText(tick);
    if (ptr == ffi.nullptr) {
      return '1.0.000';
    }
    try {
      final text = ptr.toDartString();
      return text.isEmpty ? '1.0.000' : text;
    } finally {
      rust.freeString(ptr);
    }
  }

  /// 顶部栏临时读数的位置文本：跟随时间码当前的小节/秒模式。
  @override
  String _formatEditTick(double tick) {
    if (_timecodeBar) {
      return _fmtBarBeat(tick, _ppq);
    }
    return _fmtTime(rust.secondsAtTick(tick));
  }

  @override
  double get _ppq {
    final v = _snap.value[8];
    return v > 0 ? v : 480;
  }
}
