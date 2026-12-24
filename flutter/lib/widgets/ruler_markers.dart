import '../core/snap_fields.dart';

import 'dart:ffi' as ffi;

import 'package:ffi/ffi.dart';
import 'package:material_ui/material_ui.dart';

import '../core/ffi.dart' as rust;
import '../core/gesture_cancel_tracker.dart';
import '../core/models.dart';
import '../painters/painters.dart';
import '../core/theme.dart';
import '../dialogs/inputs.dart';
import '../dialogs/sheet.dart';
import '../menus/canvas_menus.dart';
import '../l10n/app_localizations.dart';

/// 时间标尺上的标签（marker）层：pill 显示 + 点击跳转 / 长按菜单 / 拖动移动。
///
/// 与桌面 `time_ruler` 的标签行为对齐（桌面：点击跳转、双击改名、右键删除、
/// 拖动移动；移动端映射为点击跳转、长按菜单、水平拖动）。
class MarkerLayer extends StatefulWidget {
  const MarkerLayer({
    super.key,
    required this.snap,
    required this.markers,
    required this.onChanged,
    this.onInsertStart,
    this.onInsertMove,
    this.onInsertEnd,
    this.onInsertCancel,
    this.onScrub,
    this.onScrubEnd,
    this.showMarkers = true,
  });

  final ValueNotifier<List<double>> snap;
  final List<RulerMarker> markers;
  final VoidCallback onChanged;

  /// 标尺长按：起手插入/粘贴定位（local/global 都是标尺坐标）。
  final void Function(Offset local, Offset global)? onInsertStart;
  final ValueChanged<Offset>? onInsertMove;
  final void Function(Offset local, Offset global)? onInsertEnd;
  final VoidCallback? onInsertCancel;

  /// 未进入长按插入前，水平拖动标尺：切换播放位置（tick 由调用方换算）。
  final ValueChanged<Offset>? onScrub;
  final VoidCallback? onScrubEnd;

  /// 是否在标尺上绘制 marker pill；独立 Marker 事件行启用后置 false。
  final bool showMarkers;

  @override
  State<MarkerLayer> createState() => _MarkerLayerState();
}

class _MarkerLayerState extends State<MarkerLayer> {
  /// 拖动预览：原 tick + 当前 x（画布逻辑像素）。
  int? _dragTick;
  double? _dragX;
  final GestureCancelTracker _pillCancel = GestureCancelTracker();

  void _cancelPillDrag() {
    if (_dragTick == null && _dragX == null) {
      return;
    }
    if (mounted) {
      setState(() {
        _dragTick = null;
        _dragX = null;
      });
    }
  }

  /// 小节.拍.tick（1.0.000 风格；Rust 按拍号分段计算）。
  String _formatTick(double tick, double ppq) {
    final ptr = rust.barBeatText(tick);
    if (ptr == ffi.nullptr) {
      return '${tick.round()}';
    }
    try {
      final text = ptr.toDartString();
      return text.isEmpty ? '${tick.round()}' : text;
    } finally {
      rust.freeString(ptr);
    }
  }

  Future<void> _showMarkerMenu(RulerMarker m, Offset global) async {
    final l = AppLocalizations.of(context);
    final action = await showFloatingActionMenu(
      context,
      globalPosition: global,
      actions: [
        SheetAction(value: 'rename', label: l.markerRename, icon: Icons.edit),
        SheetAction(
          value: 'delete',
          label: l.markerDelete,
          icon: Icons.delete_outline,
          danger: true,
        ),
      ],
    );
    if (!mounted || action == null) {
      return;
    }
    if (action == 'delete') {
      if (rust.markerDelete(m.tick.toDouble()) == 1) {
        widget.onChanged();
      }
      return;
    }
    final text = await showTextInputDialog(
      context,
      title: l.markerRename,
      label: l.markerText,
      initial: m.text,
      confirmText: l.save,
    );
    if (!mounted || text == null) {
      return;
    }
    final p = text.toNativeUtf8();
    var ok = 0;
    try {
      ok = rust.markerRename(m.tick.toDouble(), p);
    } finally {
      calloc.free(p);
    }
    if (ok == 1) {
      widget.onChanged();
    }
  }

  @override
  Widget build(BuildContext context) {
    return ValueListenableBuilder<List<double>>(
      valueListenable: widget.snap,
      builder: (context, s, _) {
        if (s.length < 12) {
          return const SizedBox.shrink();
        }
        final ppu = s[SnapField.ppu];
        final scrollX = s[SnapField.scrollX];
        final origin = s[SnapField.leftPanelW];
        final ppq = s[SnapField.ppq] > 0 ? s[SnapField.ppq] : 480.0;
        if (ppu <= 0) {
          return const SizedBox.shrink();
        }
        final width = MediaQuery.sizeOf(context).width;
        double xOf(int tick) => tick * ppu - scrollX + origin;
        // conductor 事件在 Rust 侧始终按 tick 升序（event_rows_json 原序输出），
        // 这里不再复制/排序，滚动只重算 x 和可见性。
        final sorted = widget.markers;
        final insertStart = widget.onInsertStart;
        final scrub = widget.onScrub;
        final scrubEnd = widget.onScrubEnd;
        return GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTapUp: (d) => rust.jumpToTick(rust.tickAtX(d.localPosition.dx)),
          onHorizontalDragStart: scrub == null
              ? null
              : (d) => scrub(d.localPosition),
          onHorizontalDragUpdate: scrub == null
              ? null
              : (d) => scrub(d.localPosition),
          onHorizontalDragEnd: scrubEnd == null ? null : (_) => scrubEnd(),
          onHorizontalDragCancel: scrubEnd,
          onLongPressStart: insertStart == null
              ? null
              : (d) => insertStart(d.localPosition, d.globalPosition),
          onLongPressMoveUpdate: widget.onInsertMove == null
              ? null
              : (d) => widget.onInsertMove!(d.localPosition),
          onLongPressEnd: widget.onInsertEnd == null
              ? null
              : (d) => widget.onInsertEnd!(d.localPosition, d.globalPosition),
          onLongPressCancel: widget.onInsertCancel,
          child: Stack(
            children: [
              if (widget.showMarkers)
                for (final m in sorted)
                  if (_visible(xOf(m.tick), width))
                    _pill(
                      m,
                      _dragTick == m.tick && _dragX != null
                          ? _dragX!
                          : xOf(m.tick),
                      width,
                      ppq,
                    ),
              // AR：面板上方的占位矩形（与时间标尺夹着），盖住跨入面板区域的
              // 标签 pill。只画在 AR（快照 mode 0）。
              if (s[SnapField.mode] == 0.0 && origin > 0)
                Positioned(
                  left: 0,
                  top: 0,
                  child: Container(
                    width: origin,
                    height: RulerPainter.height,
                    decoration: BoxDecoration(
                      color: YinheTheme.trackBg,
                      border: Border(
                        bottom: BorderSide(color: YinheTheme.lineFg),
                      ),
                    ),
                  ),
                ),
            ],
          ),
        );
      },
    );
  }

  bool _visible(double x, double width) => x >= -60 && x <= width + 60;

  Widget _pill(RulerMarker m, double x, double width, double ppq) {
    final text = m.text.isNotEmpty
        ? m.text
        : _formatTick(m.tick.toDouble(), ppq);
    return Positioned(
      left: x + 1,
      top: 0,
      child: Listener(
        behavior: HitTestBehavior.opaque,
        onPointerDown: (e) => _pillCancel.pointerDown(e.pointer),
        onPointerUp: (e) => _pillCancel.pointerUp(e.pointer),
        onPointerCancel: (e) {
          _pillCancel.pointerCancel(e.pointer);
          _cancelPillDrag();
        },
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTap: () => rust.jumpToTick(m.tick.toDouble()),
          onLongPressStart: (d) => _showMarkerMenu(m, d.globalPosition),
          onHorizontalDragStart: (_) => setState(() {
            _dragTick = m.tick;
            _dragX = x;
          }),
          onHorizontalDragUpdate: (d) => setState(() {
            _dragX = (_dragX! + d.delta.dx).clamp(0.0, width);
          }),
          onHorizontalDragEnd: (_) {
            if (_pillCancel.consumeCancel()) {
              _cancelPillDrag();
              return;
            }
            final to = _dragX;
            setState(() {
              _dragTick = null;
              _dragX = null;
            });
            if (to != null && (to - x).abs() > 1.0) {
              if (rust.markerMove(m.tick.toDouble(), to) == 1) {
                widget.onChanged();
              }
            }
          },
          onHorizontalDragCancel: () {
            _pillCancel.reset();
            _cancelPillDrag();
          },
          child: Container(
            margin: const EdgeInsets.only(top: 1, bottom: 1),
            padding: const EdgeInsets.symmetric(horizontal: 4),
            decoration: BoxDecoration(
              color: YinheTheme.controlBg,
              borderRadius: BorderRadius.circular(3),
              border: Border.all(color: YinheTheme.lineFg),
            ),
            child: Text(
              text,
              maxLines: 1,
              style: TextStyle(color: YinheTheme.text, fontSize: 10),
            ),
          ),
        ),
      ),
    );
  }
}

/// 在 `tick` 处新增标签；文本可留空（显示小节位置）。
Future<void> addMarkerAtTick(
  BuildContext context,
  double tick, {
  required VoidCallback onChanged,
}) async {
  final l = AppLocalizations.of(context);
  final text = await showTextInputDialog(
    context,
    title: '${l.add} ${l.markerLabel}',
    label: l.markerTextOptional,
    confirmText: l.add,
  );
  if (!context.mounted || text == null) {
    return;
  }
  final p = text.toNativeUtf8();
  var ok = 0;
  try {
    ok = rust.markerInsert(tick, p);
  } finally {
    calloc.free(p);
  }
  if (ok == 1) {
    onChanged();
  }
}
