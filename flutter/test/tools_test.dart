import 'package:flutter_test/flutter_test.dart';
import 'package:yinhe_flutter/core/tools.dart';

void main() {
  test('PR 浮动工具坞覆盖全部工具（含选择与手形）', () {
    expect(toolDockPr, [0, 1, 2, 4, 3, 5]);
    expect(toolDockPr.toSet(), {0, 1, 2, 3, 4, 5});
    for (final tool in toolDockPr) {
      expect(tool, inInclusiveRange(0, toolDefs.length - 1));
    }
  });
}
