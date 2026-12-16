import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:yinhe_flutter/core/edit_status.dart';
import 'package:yinhe_flutter/l10n/app_localizations.dart';
import 'package:yinhe_flutter/l10n/localization_delegates.dart';
import 'package:yinhe_flutter/widgets/top_bar.dart';

Widget _app({
  required ValueNotifier<EditStatus?> status,
  required ValueNotifier<String> timecode,
  required ValueNotifier<int> docState,
  double width = 800,
  double height = 42,
  bool compact = false,
  bool isPr = false,
  int keyCount = 128,
  ValueNotifier<String>? automationType,
}) {
  final automation = automationType ?? ValueNotifier<String>('Velocity');
  return MaterialApp(
    locale: const Locale('zh'),
    localizationsDelegates: appLocalizationsDelegates,
    supportedLocales: AppLocalizations.supportedLocales,
    home: Scaffold(
      body: Center(
        child: SizedBox(
          width: width,
          height: height,
          child: TopBar(
            height: height,
            compact: compact,
            isPr: isPr,
            playing: false,
            loopOn: false,
            timecodeText: timecode,
            editStatus: status,
            quantizeLabel: '自动',
            ppq: 480,
            mainTool: 0,
            quickTool: 2,
            quickSlotActive: false,
            tracks: const [],
            activeTrack: -1,
            showAllTracks: true,
            grayOtherTracks: false,
            songTitle: 'Center Title',
            fileName: 'song.mid',
            docState: docState,
            onMenu: () {},
            onBack: () {},
            onTogglePlay: () {},
            onStop: () {},
            onToggleLoop: () {},
            onToggleTimecode: () {},
            onQuantize: (_) {},
            automationOpen: false,
            automationType: automation,
            onToggleAutomation: () {},
            onTool: (_) {},
            onQuickTool: (_) {},
            onUndo: () {},
            onRedo: () {},
            onSelectTrack: (_) {},
            onToggleAllTracks: () {},
            onToggleGrayTracks: () {},
            onProjectSettings: () {},
            onSave: () {},
            saveDone: false,
            saving: false,
            noteCount: 0,
            bpmText: '120',
            sigText: '4/4',
            onEditBpm: () {},
            onEditSig: () {},
            onDeselect: () {},
            keyCount: keyCount,
            onKeyCount: (_) {},
          ),
        ),
      ),
    ),
  );
}

void main() {
  testWidgets('顶栏标题始终位于屏幕正中央，不受状态数字宽度影响', (tester) async {
    final status = ValueNotifier<EditStatus?>(null);
    final timecode = ValueNotifier<String>('1.0.000');
    final docState = ValueNotifier<int>(0);

    await tester.pumpWidget(
      _app(status: status, timecode: timecode, docState: docState),
    );
    final before = tester.getCenter(find.text('Center Title'));
    expect(before.dx, closeTo(400, 0.5), reason: '常规状态标题应在正中央');

    // 模拟 PR/AR 选框移动：左侧数字从短变长、时间码隐藏。
    status.value = const EditStatus(
      hidePosition: true,
      primary: '+10080 tick',
      secondary: '+19 key',
    );
    await tester.pump();
    final after = tester.getCenter(find.text('Center Title'));
    expect(after.dx, closeTo(400, 0.5), reason: '显示相对读数后标题仍应在正中央');
    expect(after.dy, closeTo(before.dy, 0.5));
  });

  testWidgets('竖屏 PR 顶栏 360 宽不溢出，音域按钮显示当前键数', (tester) async {
    final status = ValueNotifier<EditStatus?>(null);
    final timecode = ValueNotifier<String>('1.0.000');
    final docState = ValueNotifier<int>(4);

    await tester.pumpWidget(
      _app(
        status: status,
        timecode: timecode,
        docState: docState,
        width: 360,
        height: 84,
        compact: true,
        isPr: true,
        keyCount: 256,
      ),
    );

    expect(tester.takeException(), isNull, reason: 'PR 竖屏顶栏不应溢出');
    expect(find.text('256'), findsOneWidget);
    expect(find.byIcon(Icons.repeat), findsOneWidget);
    expect(find.byIcon(Icons.timeline), findsOneWidget);
  });

  testWidgets('竖屏量化按钮图标在上、文字在下，且不缩小字号', (tester) async {
    final status = ValueNotifier<EditStatus?>(null);
    final timecode = ValueNotifier<String>('1.0.000');
    final docState = ValueNotifier<int>(4);

    await tester.pumpWidget(
      _app(
        status: status,
        timecode: timecode,
        docState: docState,
        width: 360,
        height: 84,
        compact: true,
        isPr: true,
        keyCount: 256,
      ),
    );

    expect(tester.takeException(), isNull);
    final icon = tester.getCenter(find.byIcon(Icons.grid_3x3));
    final label = tester.getCenter(find.text('自动'));
    expect(icon.dy, lessThan(label.dy), reason: '量化按钮应上下排');
    final text = tester.widget<Text>(find.text('自动'));
    expect(text.style?.fontSize, 13, reason: '两行布局不能靠缩小字号换宽度');
  });

  testWidgets('横屏量化/音域按钮同样上下排，图标正确', (tester) async {
    final status = ValueNotifier<EditStatus?>(null);
    final timecode = ValueNotifier<String>('1.0.000');
    final docState = ValueNotifier<int>(4);

    await tester.pumpWidget(
      _app(
        status: status,
        timecode: timecode,
        docState: docState,
        width: 900,
        height: 42,
        compact: false,
        isPr: true,
        keyCount: 128,
      ),
    );

    expect(tester.takeException(), isNull);
    final quantizeIcon = tester.getCenter(find.byIcon(Icons.grid_3x3));
    final quantizeLabel = tester.getCenter(find.text('自动'));
    expect(quantizeIcon.dy, lessThan(quantizeLabel.dy), reason: '横屏量化也上下排');

    final piano = tester.getCenter(find.byIcon(Icons.piano));
    final keys = tester.getCenter(find.text('128'));
    expect(piano.dy, lessThan(keys.dy), reason: '音域按钮图标在上、数字在下');
  });

  testWidgets('状态按钮与撤销/重做/保存按钮同宽', (tester) async {
    final status = ValueNotifier<EditStatus?>(null);
    final timecode = ValueNotifier<String>('1.0.000');
    final docState = ValueNotifier<int>(4);

    await tester.pumpWidget(
      _app(
        status: status,
        timecode: timecode,
        docState: docState,
        width: 900,
        height: 42,
        compact: false,
        isPr: true,
        keyCount: 128,
      ),
    );

    for (final key in const [
      'topbar-keycount',
      'topbar-quantize',
      'topbar-automation',
    ]) {
      expect(tester.getSize(find.byKey(ValueKey(key))).width, 40);
    }
    final undo = find.ancestor(
      of: find.byIcon(Icons.undo),
      matching: find.byType(IconButton),
    );
    expect(tester.getSize(undo).width, 40);
  });

  testWidgets('音域 88/256 切换不改变量化/自动化按钮位置', (tester) async {
    final status = ValueNotifier<EditStatus?>(null);
    final timecode = ValueNotifier<String>('1.0.000');
    final docState = ValueNotifier<int>(4);

    await tester.pumpWidget(
      _app(
        status: status,
        timecode: timecode,
        docState: docState,
        width: 900,
        height: 42,
        compact: false,
        isPr: true,
        keyCount: 88,
      ),
    );
    final quantize88 = tester.getCenter(find.byIcon(Icons.grid_3x3)).dx;
    final automation88 = tester.getCenter(find.byIcon(Icons.timeline)).dx;

    await tester.pumpWidget(
      _app(
        status: status,
        timecode: timecode,
        docState: docState,
        width: 900,
        height: 42,
        compact: false,
        isPr: true,
        keyCount: 256,
      ),
    );
    final quantize256 = tester.getCenter(find.byIcon(Icons.grid_3x3)).dx;
    final automation256 = tester.getCenter(find.byIcon(Icons.timeline)).dx;

    expect(quantize256, closeTo(quantize88, 0.5));
    expect(automation256, closeTo(automation88, 0.5));
  });

  testWidgets('自动化按钮使用短标签且不撑宽顶栏', (tester) async {
    final status = ValueNotifier<EditStatus?>(null);
    final timecode = ValueNotifier<String>('1.0.000');
    final docState = ValueNotifier<int>(4);
    final automation = ValueNotifier<String>('Pitch Bend');

    await tester.pumpWidget(
      _app(
        status: status,
        timecode: timecode,
        docState: docState,
        width: 360,
        height: 84,
        compact: true,
        isPr: true,
        keyCount: 256,
        automationType: automation,
      ),
    );

    expect(tester.takeException(), isNull);
    expect(find.text('Pitch'), findsOneWidget);

    for (final (full, short) in const [
      ('Velocity', 'Vel'),
      ('Tempo', 'Tempo'),
      ('CC 74 Brightness', 'CC74'),
      ('RPN 0', 'RPN0'),
    ]) {
      automation.value = full;
      await tester.pump();
      expect(find.text(short), findsOneWidget, reason: '$full 应缩写为 $short');
      expect(tester.takeException(), isNull);
    }
  });

  testWidgets('竖屏双行顶栏不溢出，左右两组按钮都在', (tester) async {
    final status = ValueNotifier<EditStatus?>(null);
    final timecode = ValueNotifier<String>('1.0.000');
    final docState = ValueNotifier<int>(4);

    await tester.pumpWidget(
      _app(
        status: status,
        timecode: timecode,
        docState: docState,
        width: 400,
        height: 84,
        compact: true,
      ),
    );

    expect(tester.takeException(), isNull, reason: '竖屏顶栏不应 RenderFlex 溢出');
    expect(find.byIcon(Icons.grid_3x3), findsOneWidget);
    expect(find.byIcon(Icons.repeat), findsOneWidget);
    expect(find.byIcon(Icons.undo), findsOneWidget);
    expect(find.byIcon(Icons.save_outlined), findsOneWidget);
    final bar = tester.getRect(find.byType(TopBar));
    final title = tester.getCenter(find.textContaining('Center Title'));
    expect(title.dx - bar.left, closeTo(bar.width / 2, 1), reason: '竖屏第二行标题居中');
    final menu = tester.getCenter(find.byIcon(Icons.menu));
    expect(menu.dx - bar.left, lessThan(30), reason: '菜单按钮保持在左上角');
    final quantizeY = tester.getCenter(find.byIcon(Icons.grid_3x3)).dy;
    expect(menu.dy, lessThan(quantizeY), reason: '主运输在第一行，量化在第二行');
    final undoX = tester.getCenter(find.byIcon(Icons.undo)).dx;
    final redoX = tester.getCenter(find.byIcon(Icons.redo)).dx;
    final saveX = tester.getCenter(find.byIcon(Icons.save_outlined)).dx;
    expect(undoX, lessThan(redoX));
    expect(redoX, lessThan(saveX), reason: '右侧顺序应为 撤销/重做/保存');
  });
}
