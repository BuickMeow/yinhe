import 'package:flutter_test/flutter_test.dart';
import 'package:yinhe_flutter/core/automation_index.dart';

void main() {
  final points = const [
    Offset(10, 0.5),
    Offset(40, 0.2),
    Offset(100, 0.9),
  ];

  test('lowerBoundTick / pointAtTick 命中与边界', () {
    expect(lowerBoundTick(points, 0), 0);
    expect(lowerBoundTick(points, 10), 0);
    expect(lowerBoundTick(points, 11), 1);
    expect(lowerBoundTick(points, 100), 2);
    expect(lowerBoundTick(points, 101), 3);
    expect(pointAtTick(points, 40)?.dy, 0.2);
    expect(pointAtTick(points, 41), isNull);
    expect(pointAtTick(const [], 10), isNull);
  });

  test('reconcileSelectedTicks 丢弃已不存在锚点并保留其余', () {
    expect(reconcileSelectedTicks({10, 41, 100}, points), {10, 100});
    expect(reconcileSelectedTicks({41}, points), isEmpty);
    expect(reconcileSelectedTicks(<int>{}, points), isEmpty);
  });
}
