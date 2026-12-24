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

/// PR 浮动工具坞顺序：选择 → 手形 → 铅笔 → 画刷 → 橡皮 → 直线。
///
/// 选择/手形必须保留入口：选框控制点、力度 marker 拖动依赖选择工具，
/// 手形用于在已有音符/选区上直接平移而不触发编辑。
/// 文字工具在 Phase 2 接入后加到这个列表。
const List<int> toolDockPr = [0, 1, 2, 4, 3, 5];
