import 'package:flutter_test/flutter_test.dart';
import 'package:yinhe_flutter/core/tools.dart';

void main() {
  test('PR 浮动工具坞包含铅笔/刷子/橡皮/L 直线', () {
    expect(toolDockPr, [2, 4, 3, 5]);
    for (final tool in toolDockPr) {
      expect(tool, inInclusiveRange(0, toolDefs.length - 1));
    }
  });
}
