import 'package:material_ui/material_ui.dart';

/// 工具定义（图标 + 名称；索引与 Rust 编号对齐：
/// 0 选框、1 手形、2 铅笔、3 橡皮、4 刷子、5 直线）。
const List<(IconData, String)> toolDefs = [
  (Icons.highlight_alt, '选择'),
  (Icons.pan_tool, '手形'),
  (Icons.edit, '铅笔'),
  (Icons.cleaning_services, '橡皮擦'),
  (Icons.brush, '刷子'),
  (Icons.show_chart, '直线'),
];

/// PR 浮动工具坞顺序：铅笔 → 画刷 → 橡皮 → 直线。
/// 文字工具在 Phase 2 接入后加到这个列表。
const List<int> toolDockPr = [2, 4, 3, 5];
