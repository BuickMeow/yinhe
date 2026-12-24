part of 'studio_shell.dart';

mixin _ShellMenus on _ShellBase {
  bool _selectionMenuBusy = false;

  /// 长按完成但未移动：选区操作网格（PR/AR 音符）。
  ///
  /// 菜单常驻，执行一个操作后不自动关闭；点外侧/返回才退出，
  /// 方便连续做多次操作。
  @override
  void _showSelectionMenu() {
    _resetInteraction();
    unawaited(
      showSelectionActionMenu(
        context,
        automation: false,
        onAction: _runSelectionAction,
      ),
    );
  }

  /// 执行选区菜单里的一个音符操作；菜单位于其上方，不会自动关闭。
  Future<void> _runSelectionAction(int id) async {
    if (_selectionMenuBusy) {
      return;
    }
    _selectionMenuBusy = true;
    try {
      // 复制：写入应用内剪贴板，不产生 undo。
      if (id == 1) {
        if (rust.copySelection() == 1) {
          showSnack(context, l.copied, duration: const Duration(seconds: 1));
        }
        return;
      }
      // 剪切 = 复制 + 删除（删除本身一步 undo）。
      if (id == 2) {
        if (rust.copySelection() == 1 && rust.selectionAction(0, 11) == 1) {
          await _runDocJob(title: l.cut);
        }
        return;
      }
      // 人性化：幅度由对话框决定。
      if (id == 16) {
        final spec = await showHumanizeDialog(context);
        if (!mounted || spec == null) {
          return;
        }
        if (rust.humanize(spec.timing, spec.velocity, spec.gate) == 1) {
          await _runDocJob(title: l.batchProcess);
        }
        return;
      }
      // 批量处理：音符。
      if (id == 24) {
        final spec = await showBatchEditDialog(
          context,
          automation: false,
          selectionRange: rust.selectionRange(),
          ppq: _ppq.round(),
        );
        if (!mounted || spec == null) {
          return;
        }
        if (rust.batchEdit(
              spec.value,
              spec.gate,
              spec.key,
              spec.tick,
              spec.stretch,
            ) ==
            1) {
          await _runDocJob(title: l.batchProcess);
        }
        return;
      }
      if (rust.selectionAction(0, id) == 1) {
        await _runDocJob(title: l.batchProcess);
      }
    } finally {
      _selectionMenuBusy = false;
    }
  }

  /// 长按未拖动：在手指位置弹浮动菜单（粘贴/插入/全选/标签）。
  @override
  void _showPasteMenuAt(
    Offset local,
    Offset global,
    LongPressContext? ctx, {
    bool fromRuler = false,
  }) {
    _resetInteraction();
    final token = ++_lpToken;
    _lpIndicator.value = ctx == null
        ? null
        : LongPressIndicator(tick: ctx.tick, track: ctx.track, pr: ctx.pr);
    if (ctx != null) {
      _setInsertStatus(ctx.tick);
    }
    var inserting = false;
    showFloatingEmptyLongPressMenu(
      context,
      globalPosition: global,
      canPaste: rust.clipboardEmpty() == 0,
      onSelectAll: () {
        if (_viewMode == kViewPianoroll) {
          final track =
              ctx?.track ??
              (_displayTrack >= 0 ? _displayTrack : (_activeTrack ?? -1));
          _selectAll(0, track);
        } else {
          _selectAll(1, -1);
        }
      },
      onPaste: () {
        if (rust.pasteSelection(local.dx) == 1) {
          unawaited(_runDocJob(title: l.paste));
        }
      },
      onInsert: ctx == null
          ? null
          : () {
              inserting = true;
              _runInsertFlow(ctx, chooseTrack: fromRuler);
            },
      onAddMarker: fromRuler && ctx != null
          ? () => addMarkerAtTick(
              context,
              ctx.tick,
              onChanged: _refreshDocumentMeta,
            )
          : null,
    ).whenComplete(() {
      if (!inserting) {
        _clearInsertStatus();
      }
      if (token == _lpToken) {
        _lpIndicator.value = null;
      }
    });
  }

  /// 长按"插入"完整流程：选目标 →（自定义号）→ 值输入 → 插入。
  ///
  /// `chooseTrack`：从时间标尺进入时没有行坐标，先让用户选目标音轨；
  /// 主视口长按直接使用手指所在轨道。
  @override
  Future<void> _runInsertFlow(
    LongPressContext ctx, {
    bool chooseTrack = false,
  }) async {
    _lpToken++;
    try {
      var track = ctx.track;
      var conductor = ctx.conductor;
      if (chooseTrack && _tracks.value.isNotEmpty) {
        final initial = track >= 0 && track < _tracks.value.length ? track : 0;
        final picked = await showInsertTrackPicker(
          context,
          tracks: _tracks.value,
          initial: initial,
        );
        if (!mounted || picked == null) {
          return;
        }
        track = picked;
        conductor = _tracks.value[picked].master;
        _lpIndicator.value = LongPressIndicator(
          tick: ctx.tick,
          track: track,
          pr: ctx.pr,
        );
      }
      final choice = await showInsertMenu(context, conductor: conductor);
      if (!mounted || choice == null) {
        return;
      }
      // Conductor 全局事件：拍号 / 调号 / 标签。
      if (choice.kind == 4) {
        final sig = await showInsertTimeSigDialog(context);
        if (!mounted || sig == null) {
          return;
        }
        if (rust.insertTimeSig(ctx.tick, sig.$1, _denPow(sig.$2)) == 1) {
          _refreshDocumentMeta();
        }
        return;
      }
      if (choice.kind == 5) {
        final key = await showInsertKeySigDialog(context);
        if (!mounted || key == null) {
          return;
        }
        if (rust.insertKeySig(ctx.tick, key.$1, key.$2) == 1) {
          _refreshDocumentMeta();
        }
        return;
      }
      if (choice.kind == 6) {
        final text = await showInsertTextDialog(
          context,
          title: l.marker,
          initial: 'Marker',
        );
        if (!mounted || text == null) {
          return;
        }
        final t = text.trim().toNativeUtf8();
        try {
          if (rust.markerInsert(ctx.tick, t) == 1) {
            _refreshDocumentMeta();
          }
        } finally {
          calloc.free(t);
        }
        return;
      }
      var kind = choice.kind;
      var number = choice.number;
      if (choice.custom) {
        final n = await showInsertNumberDialog(
          context,
          title: kind == 2 ? l.customCcTitle : l.customRpnTitle,
          min: 0,
          max: kind == 2 ? 127 : 16383,
          initial: kind == 2 ? 1 : 3,
        );
        if (!mounted || n == null) {
          return;
        }
        number = n;
      }
      final maxValue = insertDisplayMax(kind, number);
      final minValue = kind == 0 ? 1 : 0;
      final current = rust.automationDisplayValue(
        kind,
        number,
        ctx.tick,
        track,
      );
      final initial = current.isNaN
          ? insertDefaultValue(kind, number).clamp(minValue, maxValue)
          : current.round().clamp(minValue, maxValue);
      final quick = kind == 2 && number == 64
          ? [(l.off, 0), (l.on, 127)]
          : const <(String, int)>[];
      final v = await showInsertValueDialog(
        context,
        title: insertValueTitle(l, kind, number),
        min: minValue,
        max: maxValue,
        initial: initial,
        quick: quick,
      );
      if (!mounted || v == null) {
        return;
      }
      if (rust.insertAutomation(kind, number, ctx.tick, track, v.toDouble()) ==
          1) {
        _refreshDocumentMeta();
      }
    } finally {
      _lpIndicator.value = null;
      // 插入流程（含目标/值/自定义号对话框）结束后才恢复普通时间显示。
      _clearInsertStatus();
    }
  }

  /// 列表末尾占位行：添加音轨。
  @override
  void _showAddTrackDialog() {
    final rows = _tracks.value;
    final last = rows.isNotEmpty ? rows.last : null;
    _resetInteraction();
    showDialog<void>(
      context: context,
      builder: (_) => AddTracksDialog(
        initialPort: last?.port ?? 0,
        initialChannel: last?.channel ?? 0,
        onConfirm: (count, port, channel, cycle) {
          if (rust.addTracks(count, port, channel, cycle ? 1 : 0) == 1) {
            _refreshDocumentMeta();
          }
        },
      ),
    );
  }

  /// AR 长按音轨（未拖动）：音轨信息菜单（含删除）。
  @override
  void _showTrackMenu(int track, Offset? global) {
    final rows = _tracks.value;
    final master = track < 0 || track >= rows.length || rows[track].master;
    _resetInteraction();
    showTrackMenu(
      context,
      globalPosition: global ?? Offset.zero,
      onSelectAll: () => _selectAll(1, track),
      onEdit: () => _editTrackInfo(track),
      onDelete: master ? null : () => _deleteTrack(track),
      onEvents: () => _showEventList(track),
    );
  }

  /// 全选：`scope` 0 = PR，1 = AR；`track < 0` = 全工程。
  void _selectAll(int scope, int track) {
    // 纯选区变化：Rust 只刷新覆盖层，不 bump documentGeneration，
    // 这里也不需要重读轨道 / 力度条 / 自动化。
    rust.selectAll(scope, track);
  }

  /// 打开事件列表（音符/自动化/全局事件穿插）。
  @override
  void _showEventList(int track) {
    _resetInteraction();
    showEventListDialog(
      context,
      tracks: _tracks.value,
      initialTrack: track,
      onJump: _jumpToEvent,
      onChanged: _refreshDocumentMeta,
    );
  }

  /// 读屏自定义动作：朗读播放头与选区。
  ///
  /// 画布不暴露逐音符节点；这是读屏用户确认「现在在哪、选了什么」的最低成本路径。
  @override
  void _announceCanvasState() {
    final pos = _fmtBarBeat(_playhead.value, _ppq);
    final range = rust.selectionRange();
    final text = range == null
        ? (L10n.isZh ? '位置 $pos，无选区' : 'Position $pos, no selection')
        : (L10n.isZh
              ? '位置 $pos，选区 ${_fmtBarBeat(range.$1, _ppq)} 到 ${_fmtBarBeat(range.$2, _ppq)}'
              : 'Position $pos, selection ${_fmtBarBeat(range.$1, _ppq)} to ${_fmtBarBeat(range.$2, _ppq)}');
    SemanticsService.sendAnnouncement(
      View.of(context),
      text,
      Directionality.of(context),
    );
  }

  /// 事件列表「跳转」：选中该轨、进入 PR、光标与视口中心落在事件起点。
  void _jumpToEvent(int track, double tick) {
    _selectEditTrack(track);
    _setView(kViewPianoroll);
    rust.jumpToEvent(tick);
    // 已在 PR 时 _setView 早退，跳转本身也需要唤醒渲染滚动后的视口。
    _wake();
  }

  /// 删除音轨（连同音符；一步一 undo）。已经过二次确认。
  Future<void> _deleteTrack(int track) async {
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text('${l.deleteTrack}?'),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(ctx).pop(false),
            child: Text(l.cancel),
          ),
          FilledButton(
            onPressed: () => Navigator.of(ctx).pop(true),
            child: Text(l.ok),
          ),
        ],
      ),
    );
    if (ok != true || !mounted) {
      return;
    }
    if (rust.deleteTrack(track) != 1) {
      return;
    }
    setState(() {
      final active = _activeTrack;
      if (active != null) {
        if (active == track) {
          _activeTrack = null;
        } else if (active > track) {
          _activeTrack = active - 1;
        }
      }
      if (_displayTrack == track) {
        _displayTrack = _showAllTracks ? -1 : _activeTrack ?? -1;
      } else if (_displayTrack > track) {
        _displayTrack -= 1;
      }
      _dragFrom.value = -1;
      _dragTo.value = -1;
    });
    rust.setActiveTrack(_activeTrack ?? -1);
    rust.setDisplayTrack(_displayTrack);
    _refreshDocumentMeta();
    _loadAutomation();
    _loadVelocity();
  }

  /// 编辑音轨信息（名称/端口/通道/本通道乐器）。
  void _editTrackInfo(int track) {
    final rows = _tracks.value;
    if (track < 0 || track >= rows.length) {
      return;
    }
    _resetInteraction();
    final row = rows[track];
    var instruments = const <ChannelInstrumentValue?>[];
    final instPtr = rust.channelInstrumentsJson();
    if (instPtr != ffi.nullptr) {
      try {
        final list = jsonDecode(instPtr.toDartString()) as List<dynamic>;
        instruments = [
          for (final e in list) ChannelInstrumentValue.fromJson(e),
        ];
      } catch (_) {
        instruments = const [];
      } finally {
        rust.freeString(instPtr);
      }
    }
    showDialog<void>(
      context: context,
      builder: (_) => TrackInfoDialog(
        initialName: row.name,
        initialPort: row.port,
        initialChannel: row.channel,
        isMaster: row.master,
        channelInstruments: instruments,
        onSave: (name, port, channel, instrument) {
          final p = name.toNativeUtf8();
          var ok = 0;
          try {
            ok = rust.setTrackInfo(
              track,
              p,
              port,
              channel,
              instrument?.bankMsb ?? 0,
              instrument?.bankLsb ?? 0,
              instrument?.program ?? 0,
              (instrument?.isDrum ?? false) ? 1 : 0,
              instrument != null ? 1 : 0,
            );
          } finally {
            calloc.free(p);
          }
          if (ok == 1) {
            _refreshDocumentMeta();
          }
        },
      ),
    );
  }
}
