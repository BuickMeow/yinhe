import '../core/snap_fields.dart';

import 'package:material_ui/material_ui.dart';

import '../core/models.dart';
import '../core/theme.dart';
import 'time_grid.dart';

/// PR 自动化栏绘制：力度条或离散（Step）自动化曲线，支持拖动锚点预览。
class AutomationPainter extends CustomPainter {
  AutomationPainter({
    required this.lane,
    required this.velocity,
    required this.trackColors,
    required this.color,
    required this.snap,
    required this.gridLines,
    required this.selectedTicks,
    required this.movePreview,
    required this.marquee,
    required this.velocityPreview,
    required this.paintBaseData,
    this.paintGrid = true,
    this.paintOverlay = true,
  }) : super(repaint: Listenable.merge([snap, gridLines, velocityPreview]));

  /// null = 力度模式。
  final AutomationLaneData? lane;

  /// 力度条（每音符/每摘要一条）：(tick, length, velocity01, track)。
  final List<(double, double, double, int)> velocity;

  /// 轨道颜色（力度条按音符所属轨道着色）。
  final List<Color> trackColors;
  final Color color;
  final ValueNotifier<List<double>> snap;

  /// 拍号分段（与 PR 共用，保证小节/拍网格对齐）。
  final ValueNotifier<List<GridLine>> gridLines;

  /// 已选锚点（tick）。
  final Set<int> selectedTicks;

  /// old tick → (new tick, new value)：拖动中的移动预览。
  final Map<int, (int, double)> movePreview;

  /// 框选矩形（绘制区局部坐标，全高）。
  final Rect? marquee;

  /// 力度笔划预览：(tick, length, velocity01, track)。
  final ValueNotifier<List<(double, double, double, int)>> velocityPreview;

  /// 基础力度条/曲线是否仍由 Flutter 绘制。
  /// false = 已由 wgpu 画进主纹理，Flutter 只补网格、选框和拖动预览。
  final bool paintBaseData;

  /// 是否绘制网格。网格可以单独放在 wgpu 纹理下方。
  final bool paintGrid;

  /// 是否绘制选框/锚点高亮/拖动预览等交互层。
  final bool paintOverlay;

  /// 左侧 combo 列宽（与 main.dart 的 SizedBox 保持一致）。
  static const double comboWidth = 60.0;

  @override
  void paint(Canvas canvas, Size size) {
    if (size.width <= 0 || size.height <= 0) {
      return;
    }
    final s = snap.value;
    if (s.length < 12) {
      return;
    }
    final ppu = s[SnapField.ppu];
    final scrollX = s[SnapField.scrollX];
    final kbW = s[SnapField.leftPanelW];
    if (ppu <= 0) {
      return;
    }
    double xOf(double tick) => tick * ppu - scrollX + (kbW - comboWidth);

    if (paintGrid) {
      _paintGrid(canvas, size, ppu, scrollX, kbW);
    }
    if (!paintOverlay) {
      return;
    }

    double yOf(double value) => size.height * (1.0 - value.clamp(0.0, 1.0));

    final l = lane;
    if (l == null) {
      // 力度 marker（与桌面一致）：圆点 + gate 横线；移动端圆点更大。
      const markerRadius = 6.0;
      const pad = markerRadius * 1.25;
      final usable = (size.height - pad * 2.0).clamp(0.0, double.infinity);
      double velocityY(double vel01) =>
          pad + (1.0 - vel01.clamp(0.0, 1.0)) * usable;
      if (paintBaseData) {
        final fill = Paint()..style = PaintingStyle.fill;
        final edge = Paint()
          ..style = PaintingStyle.stroke
          ..strokeWidth = 1.0;
        final line = Paint()
          ..style = PaintingStyle.stroke
          ..strokeWidth = 1.0;
        // 数据按 tick 升序：二分定位第一个进入视口的条，避免每帧全量扫描。
        var lo = 0;
        var hi = velocity.length;
        while (lo < hi) {
          final mid = (lo + hi) >> 1;
          final p = velocity[mid];
          if (xOf(p.$1 + p.$2) < -4) {
            lo = mid + 1;
          } else {
            hi = mid;
          }
        }
        for (var i = lo; i < velocity.length; i++) {
          final (tick, len, vel01, track) = velocity[i];
          final rawLeft = xOf(tick);
          final rawRight = xOf(tick + len);
          if (rawRight < -4) {
            continue;
          }
          if (rawLeft > size.width + 4) {
            break;
          }
          final c = (track >= 0 && track < trackColors.length)
              ? trackColors[track]
              : color;
          final top = velocityY(vel01);
          final center = Offset(rawLeft.clamp(markerRadius, size.width), top);
          // 横线用不透明、略暗的轨道色：重叠多少条都不会继续加深。
          line
            ..color = (Color.lerp(Colors.black, c, 0.4) ?? c).withValues(alpha: 1.0)
            ..strokeWidth = 1.0;
          canvas.drawLine(
            center,
            Offset(rawRight.clamp(center.dx, size.width), top),
            line,
          );
          fill.color = c;
          edge.color = c;
          canvas.drawCircle(center, markerRadius, fill);
          canvas.drawCircle(center, markerRadius, edge);
        }
      }
      // 笔划预览：圆点 + 横线，与原 marker 同形。
      for (final (tick, len, vel01, track) in velocityPreview.value) {
        final left = xOf(tick);
        final right = xOf(tick + len);
        if (right < -4 || left > size.width + 4) {
          continue;
        }
        final top = velocityY(vel01);
        final c = ((track >= 0 && track < trackColors.length)
                ? trackColors[track]
                : color)
            .withValues(alpha: 0.85);
        final center = Offset(left.clamp(markerRadius, size.width), top);
        final line = Paint()
          ..style = PaintingStyle.stroke
          ..strokeWidth = 1.5
          ..color = c;
        canvas.drawLine(
          center,
          Offset(right.clamp(center.dx, size.width), top),
          line,
        );
        final fill = Paint()..color = c;
        final edge = Paint()
          ..style = PaintingStyle.stroke
          ..strokeWidth = 1.5
          ..color = Colors.white.withValues(alpha: 0.85);
        canvas.drawCircle(center, markerRadius + 1.0, fill);
        canvas.drawCircle(center, markerRadius + 1.0, edge);
      }
      return;
    }

    final points = l.points;
    if (points.isEmpty) {
      _paintMarquee(canvas);
      return;
    }

    if (!paintBaseData) {
      // 曲线/锚点/拖动 ghost 全部由 wgpu 画，Flutter 只保留选框。
    } else if (movePreview.isEmpty) {
      _paintLane(canvas, size, points, color, 1.0, selectedTicks, xOf, yOf);
    } else {
      // 原曲线淡化作参照，移动后的曲线/锚点用原色。
      _paintLane(canvas, size, points, color, 0.22, const {}, xOf, yOf);
      final moved = <Offset>[
        for (final p in points)
          if (movePreview[p.dx.round()] case (final int tick, final double v))
            Offset(tick.toDouble(), v)
          else
            p,
      ]..sort((a, b) => a.dx.compareTo(b.dx));
      final movedSelected = <int>{
        for (final e in movePreview.entries)
          if (selectedTicks.contains(e.key)) e.value.$1,
      };
      _paintLane(canvas, size, moved, color, 1.0, movedSelected, xOf, yOf);
    }
    _paintMarquee(canvas);
  }

  /// 离散（Step）曲线 + 锚点；`alpha < 1` 时作为拖动参照层。
  void _paintLane(
    Canvas canvas,
    Size size,
    List<Offset> points,
    Color color,
    double alpha,
    Set<int> selected,
    double Function(double) xOf,
    double Function(double) yOf,
  ) {
    final line = Paint()
      ..color = color.withValues(alpha: 0.85 * alpha)
      ..style = PaintingStyle.stroke
      ..strokeWidth = 3.0;
    final path = Path();
    var started = false;
    var lastY = 0.0;
    for (final p in points) {
      final x = xOf(p.dx);
      final y = yOf(p.dy);
      if (x < -40) {
        lastY = y;
        continue;
      }
      if (x > size.width + 40) {
        break;
      }
      if (!started) {
        path.moveTo(x, y);
        started = true;
      } else {
        path.lineTo(x, lastY);
        path.lineTo(x, y);
      }
      lastY = y;
    }
    if (started) {
      path.lineTo(size.width, lastY);
      canvas.drawPath(path, line);
    }

    final anchor = Paint()..color = color.withValues(alpha: alpha);
    final selectedPaint = Paint()
      ..color = YinheTheme.accent.withValues(alpha: alpha);
    final selectedEdge = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1
      ..color = Colors.white.withValues(alpha: alpha);
    for (final p in points) {
      final x = xOf(p.dx);
      if (x < 0 || x > size.width) {
        continue;
      }
      final y = yOf(p.dy);
      final center = Offset(x, y);
      // 兜底绘制拿不到每个锚点的插值类型：统一画方块（与 Step 一致）。
      if (selected.contains(p.dx.round())) {
        final r = Rect.fromCenter(center: center, width: 12, height: 12);
        canvas.drawRect(r, selectedPaint);
        canvas.drawRect(r, selectedEdge);
      } else {
        canvas.drawRect(
          Rect.fromCenter(center: center, width: 10, height: 10),
          anchor,
        );
      }
    }
  }

  /// 框选：全高竖向色带。
  void _paintMarquee(Canvas canvas) {
    final m = marquee;
    if (m == null) {
      return;
    }
    // 与 PR/AR 选框同色：灰色填充 + 灰色描边，不用强调色。
    canvas.drawRect(
      m,
      Paint()..color = YinheTheme.text.withValues(alpha: 0.10),
    );
    canvas.drawRect(
      m,
      Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = 1
        ..color = YinheTheme.text.withValues(alpha: 0.45),
    );
  }

  /// 网格：横向 0/25/50/75/100% 值参考线 + 与 PR 同规则的小节/拍/细分线。
  void _paintGrid(
    Canvas canvas,
    Size size,
    double ppu,
    double scrollX,
    double kbW,
  ) {
    final line = YinheTheme.lineFg;
    final hPaint = Paint()..strokeWidth = 1.0;
    // 50% 是双极参数（PB/Fine Tune/Pan 等）的中心，略强。
    for (final f in const [0.0, 0.25, 0.5, 0.75, 1.0]) {
      final y = size.height * (1.0 - f);
      hPaint.color = line.withValues(alpha: f == 0.5 ? 0.55 : 0.34);
      canvas.drawLine(Offset(0, y), Offset(size.width, y), hPaint);
    }

    // AM 绘制区从 combo 列右侧开始，与 PR 共用同一 ppu/scroll。
    paintTimeGrid(
      canvas,
      size: size,
      ppu: ppu,
      scrollX: scrollX,
      leftInset: kbW - comboWidth,
      lines: gridLines.value,
    );
  }

  @override
  bool shouldRepaint(covariant AutomationPainter oldDelegate) => true;
}
