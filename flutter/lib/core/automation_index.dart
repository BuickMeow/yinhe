import 'dart:ui' show Offset;

/// AM 锚点按 tick 升序时的二分查找工具：命中/框选/拖动只访问相关锚点，
/// 不再对整条 lane 线性扫描。调用方保证 `points` 按 `dx`（tick）升序。
int lowerBoundTick(List<Offset> points, double tick) {
  var lo = 0;
  var hi = points.length;
  while (lo < hi) {
    final mid = (lo + hi) >> 1;
    if (points[mid].dx < tick) {
      lo = mid + 1;
    } else {
      hi = mid;
    }
  }
  return lo;
}

/// 精确命中指定 tick 的锚点；不存在返回 null。
Offset? pointAtTick(List<Offset> points, int tick) {
  final i = lowerBoundTick(points, tick.toDouble());
  if (i >= points.length || points[i].dx.round() != tick) {
    return null;
  }
  return points[i];
}

/// 只保留仍存在于当前 lane 的选中 tick（撤销/重载/文档替换后校正选区）。
Set<int> reconcileSelectedTicks(Set<int> selected, List<Offset> points) {
  if (selected.isEmpty) {
    return <int>{};
  }
  final kept = <int>{};
  for (final tick in selected) {
    if (pointAtTick(points, tick) != null) {
      kept.add(tick);
    }
  }
  return kept;
}
