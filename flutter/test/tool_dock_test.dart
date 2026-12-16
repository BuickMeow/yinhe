import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:yinhe_flutter/l10n/app_localizations.dart';
import 'package:yinhe_flutter/l10n/localization_delegates.dart';
import 'package:yinhe_flutter/widgets/tool_dock.dart';

Widget _app({required int activeTool, required ValueChanged<int> onSelected}) {
  return MaterialApp(
    locale: const Locale('zh'),
    localizationsDelegates: appLocalizationsDelegates,
    supportedLocales: AppLocalizations.supportedLocales,
    home: Scaffold(
      body: Center(
        child: ToolDock(
          activeTool: activeTool,
          tools: const [2, 4, 3, 5],
          onSelected: onSelected,
        ),
      ),
    ),
  );
}

void main() {
  testWidgets('工具坞显示当前工具并可切换', (tester) async {
    int? picked;
    await tester.pumpWidget(_app(activeTool: 2, onSelected: (v) => picked = v));

    expect(find.byIcon(Icons.edit), findsOneWidget);
    await tester.tap(find.byIcon(Icons.edit));
    await tester.pumpAndSettle();

    expect(find.text('铅笔'), findsOneWidget);
    expect(find.text('刷子'), findsOneWidget);
    expect(find.text('橡皮擦'), findsOneWidget);
    expect(find.text('直线'), findsOneWidget);

    await tester.tap(find.text('刷子'));
    await tester.pumpAndSettle();
    expect(picked, 4);
  });
}
