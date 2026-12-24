import 'package:material_ui/material_ui.dart';

import '../core/theme.dart';
import '../core/tools.dart';
import '../l10n/app_localizations.dart';

/// 左下/右下浮动工具坞：当前工具一个按钮，点开选择。
///
/// 提供 PR 全部工具入口：选择、手形、铅笔、刷子、橡皮、直线；选择/手形
/// 不能被省略，否则选框控制点和 AM 力度 marker 拖动将无法触达。
class ToolDock extends StatelessWidget {
  const ToolDock({
    super.key,
    required this.activeTool,
    required this.tools,
    required this.onSelected,
  });

  final int activeTool;
  final List<int> tools;
  final ValueChanged<int> onSelected;

  String _label(AppLocalizations l, int tool) {
    return switch (tool) {
      0 => l.toolSelect,
      1 => l.toolHand,
      2 => l.toolPencil,
      3 => l.toolEraser,
      4 => l.toolBrush,
      5 => toolDefs[5].$2,
      _ => toolDefs[tool].$2,
    };
  }

  @override
  Widget build(BuildContext context) {
    final l = AppLocalizations.of(context);
    final shown = tools.contains(activeTool) ? activeTool : tools.first;
    return PopupMenuButton<int>(
      color: YinheTheme.bg,
      tooltip: _label(l, shown),
      position: PopupMenuPosition.over,
      padding: EdgeInsets.zero,
      onSelected: onSelected,
      itemBuilder: (_) => [
        for (final tool in tools)
          PopupMenuItem<int>(
            value: tool,
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                Icon(
                  toolDefs[tool].$1,
                  size: 18,
                  color: tool == shown
                      ? YinheTheme.accent
                      : YinheTheme.textSecondary,
                ),
                const SizedBox(width: 10),
                Text(
                  _label(l, tool),
                  style: TextStyle(
                    color: tool == shown ? YinheTheme.accent : YinheTheme.text,
                    fontSize: 13,
                  ),
                ),
              ],
            ),
          ),
      ],
      child: Container(
        width: 44,
        height: 44,
        decoration: BoxDecoration(
          color: YinheTheme.controlBg,
          borderRadius: BorderRadius.circular(10),
          boxShadow: [
            BoxShadow(
              color: Colors.black.withValues(alpha: 0.18),
              blurRadius: 8,
              offset: const Offset(0, 2),
            ),
          ],
        ),
        child: Icon(
          toolDefs[shown].$1,
          size: 22,
          color: YinheTheme.text,
          semanticLabel: _label(l, shown),
        ),
      ),
    );
  }
}
