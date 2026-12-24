import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:yinhe_flutter/core/gesture_cancel_tracker.dart';

void main() {
  testWidgets('已接受水平拖拽被取消时 onEnd 可识别取消且不提交', (tester) async {
    final tracker = GestureCancelTracker();
    var commits = 0;
    await tester.pumpWidget(
      MaterialApp(
        home: Listener(
          behavior: HitTestBehavior.opaque,
          onPointerDown: (e) => tracker.pointerDown(e.pointer),
          onPointerUp: (e) => tracker.pointerUp(e.pointer),
          onPointerCancel: (e) {
            tracker.pointerCancel(e.pointer);
          },
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onHorizontalDragEnd: (_) {
              if (tracker.consumeCancel()) {
                return;
              }
              commits++;
            },
            child: const SizedBox.expand(),
          ),
        ),
      ),
    );
    final g = await tester.startGesture(const Offset(100, 100));
    await g.moveBy(const Offset(40, 0));
    await g.moveBy(const Offset(40, 0));
    await g.cancel();
    await tester.pump();
    expect(commits, 0, reason: 'PointerCancel 走 onEnd 时不得提交');

    final h = await tester.startGesture(const Offset(100, 100), pointer: 2);
    await h.moveBy(const Offset(40, 0));
    await h.moveBy(const Offset(40, 0));
    await h.up();
    await tester.pump();
    expect(commits, 1, reason: '正常抬起仍提交一次');
  });
}
