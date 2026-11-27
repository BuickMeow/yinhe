import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';

import '../core/edit_status.dart';
import '../core/models.dart';
import '../core/quantize_presets.dart';
import '../core/theme.dart';
import '../l10n/app_localizations.dart';

/// 顶部栏：左侧视图入口 + 走带，右侧量化/工具/撤销重做；
/// 中央在 PR 显示"显示轨道"长按钮，在 AR 显示歌曲标题（只读）。
class TopBar extends StatelessWidget {
  const TopBar({
    super.key,
    required this.height,
    required this.compact,
    required this.isPr,
    required this.playing,
    required this.loopOn,
    required this.timecodeText,
    required this.editStatus,
    required this.quantizeLabel,
    required this.ppq,
    required this.mainTool,
    required this.quickTool,
    required this.quickSlotActive,
    required this.tracks,
    required this.activeTrack,
    required this.showAllTracks,
    required this.grayOtherTracks,
    required this.songTitle,
    required this.fileName,
    required this.docState,
    required this.onMenu,
    required this.onBack,
    required this.onTogglePlay,
    required this.onStop,
    required this.onToggleLoop,
    required this.onToggleTimecode,
    required this.onQuantize,
    required this.automationOpen,
    required this.automationType,
    required this.onToggleAutomation,
    required this.onTool,
    required this.onQuickTool,
    required this.onUndo,
    required this.onRedo,
    required this.onSelectTrack,
    required this.onToggleAllTracks,
    required this.onToggleGrayTracks,
    required this.onProjectSettings,
    required this.onSave,
    required this.saveDone,
    required this.saving,
    required this.noteCount,
    required this.bpmText,
    required this.sigText,
    required this.onEditBpm,
    required this.onEditSig,
    required this.onDeselect,
    required this.keyCount,
    required this.onKeyCount,
  });

  /// 顶栏高度：横屏单行 42，竖屏双行 84。
  final double height;

  /// 窄屏（竖屏）：拆成上下两行，避免工具栏横向溢出。
  final bool compact;

  final bool isPr;
  final bool playing;
  final bool loopOn;
  final ValueListenable<String> timecodeText;

  /// 拖动时的临时读数（力度/自动化/选框）；null = 常规显示。
  final ValueListenable<EditStatus?> editStatus;
  final String quantizeLabel;
  final double ppq;

  /// 主工具按钮自己记住的工具。
  final int mainTool;

  /// 快捷工具组自己记住的工具；不随主工具 popup 改变。
  final int quickTool;

  /// 最近一次操作的是否为快捷槽；决定哪个按钮高亮。
  final bool quickSlotActive;
  final List<TrackRow> tracks;

  /// 当前编辑音轨（PR 顶部显示它；-1 = 无）。
  final int activeTrack;

  /// PR「全部轨道」开关：开 = 不按当前编辑轨过滤。
  final bool showAllTracks;

  /// PR 其他轨道是否去色（仅当前编辑轨保留彩色）。
  final bool grayOtherTracks;
  final String songTitle;
  final String? fileName;
  final ValueListenable<int> docState;
  final VoidCallback onMenu;
  final VoidCallback onBack;
  final VoidCallback onTogglePlay;
  final VoidCallback onStop;
  final VoidCallback onToggleLoop;
  final VoidCallback onToggleTimecode;
  final ValueChanged<String> onQuantize;

  /// PR 自动化全屏面板是否打开（AR 隐藏该按钮）。
  final bool automationOpen;

  /// 当前要编辑的自动化类型标签（Velocity/Tempo/CC/RPN/Pitch Bend）。
  final ValueListenable<String> automationType;
  final VoidCallback onToggleAutomation;
  final ValueChanged<int> onTool;
  final ValueChanged<int> onQuickTool;
  final VoidCallback onUndo;
  final VoidCallback onRedo;
  final ValueChanged<int> onSelectTrack;
  final VoidCallback onToggleAllTracks;
  final VoidCallback onToggleGrayTracks;
  final VoidCallback onProjectSettings;

  /// 保存工程（无改动时按钮置灰不可点）。
  final VoidCallback onSave;

  /// 刚保存成功：2 秒内把保存按钮显示为对勾。
  final bool saveDone;

  /// 保存进行中：保存按钮位置显示加载圆环。
  final bool saving;

  /// 全曲音符数（AR 歌名弹窗内显示）。
  final int noteCount;

  /// 本工程默认 BPM / 拍号文本（点击可改；原生事件优先于它们）。
  final String bpmText;
  final String sigText;
  final VoidCallback onEditBpm;
  final VoidCallback onEditSig;

  /// 点击顶部栏空白区域：取消当前选区。
  final VoidCallback onDeselect;

  /// PR 当前音域键数（88/128/256）。
  final int keyCount;
  final ValueChanged<int> onKeyCount;

  @override
  Widget build(BuildContext context) {
    final l = AppLocalizations.of(context);
    // 顶栏是密集工具栏：限制系统字体放大，避免长歌名/大字号把按钮挤出屏幕。
    return MediaQuery.withClampedTextScaling(
      maxScaleFactor: 1.2,
      // 空白处点击 = 取消选区；按钮/时间码等子节点优先，不会误触。
      child: GestureDetector(
        behavior: HitTestBehavior.translucent,
        onTap: onDeselect,
        child: Container(
          height: height,
          padding: const EdgeInsets.symmetric(horizontal: 6),
          decoration: BoxDecoration(
            // 主题 token（与桌面 app_bg/line_fg 同色系）。
            color: YinheTheme.controlBg,
            border: Border(bottom: BorderSide(color: YinheTheme.lineFg)),
          ),
          child: compact
              ? _buildCompact(context, l)
              : LayoutBuilder(
                  builder: (context, constraints) {
                    final showCenter = constraints.maxWidth >= 600;
                    return CustomMultiChildLayout(
                      delegate: _TopBarLayoutDelegate(
                        centerMax: isPr ? 220.0 : 260.0,
                        gap: 8.0,
                      ),
                      children: [
                        LayoutId(
                          id: _TopBarSlot.left,
                          child: _buildLeftGroup(l),
                        ),
                        LayoutId(
                          id: _TopBarSlot.center,
                          child: showCenter
                              ? (isPr ? _buildSongBox(l) : _titleButton(l))
                              : const SizedBox.shrink(),
                        ),
                        LayoutId(
                          id: _TopBarSlot.right,
                          child: _buildRightGroup(context, l),
                        ),
                      ],
                    );
                  },
                ),
        ),
      ),
    );
  }

  Widget _buildTransport(AppLocalizations l) {
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        IconButton(
          onPressed: isPr ? onBack : onMenu,
          icon: Icon(isPr ? Icons.arrow_back : Icons.menu),
          color: YinheTheme.text,
          tooltip: isPr ? l.backToArrangement : l.menu,
          visualDensity: VisualDensity.compact,
          padding: EdgeInsets.zero,
          constraints: const BoxConstraints(minWidth: 40, minHeight: 40),
        ),
        IconButton(
          onPressed: onTogglePlay,
          icon: Icon(playing ? Icons.pause : Icons.play_arrow),
          color: YinheTheme.text,
          tooltip: playing ? l.pause : l.play,
          visualDensity: VisualDensity.compact,
          padding: EdgeInsets.zero,
          constraints: const BoxConstraints(minWidth: 40, minHeight: 40),
        ),
        IconButton(
          onPressed: onStop,
          icon: const Icon(Icons.stop),
          color: YinheTheme.textSecondary,
          tooltip: l.stop,
          visualDensity: VisualDensity.compact,
          padding: EdgeInsets.zero,
          constraints: const BoxConstraints(minWidth: 40, minHeight: 40),
        ),
        if (!compact) _buildLoopButton(),
      ],
    );
  }

  Widget _buildLoopButton() {
    return IconButton(
      onPressed: onToggleLoop,
      icon: const Icon(Icons.repeat),
      color: loopOn ? YinheTheme.accent : YinheTheme.textSecondary,
      tooltip: 'Loop',
      visualDensity: VisualDensity.compact,
      padding: EdgeInsets.zero,
      constraints: const BoxConstraints(minWidth: 36, minHeight: 40),
    );
  }

  Widget _buildMeta(AppLocalizations l) {
    return ValueListenableBuilder<EditStatus?>(
      valueListenable: editStatus,
      builder: (context, status, _) {
        final active = status != null;
        final hasMeta =
            status != null &&
            (status.primary != null || status.secondary != null);
        final showPosition = !(status?.hidePosition ?? false);
        return Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            if (showPosition)
              InkWell(
                borderRadius: BorderRadius.circular(4),
                onTap: active ? null : onToggleTimecode,
                child: Padding(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 8,
                    vertical: 6,
                  ),
                  child: ValueListenableBuilder<String>(
                    valueListenable: timecodeText,
                    builder: (context, text, _) => Text(
                      status?.position ?? text,
                      style: TextStyle(
                        color: active
                            ? YinheTheme.accent
                            : YinheTheme.textLabel,
                        fontSize: 14,
                      ),
                    ),
                  ),
                ),
              ),
            if (!hasMeta) ...[
              _metaText(bpmText, l.defaultBpm, onEditBpm),
              _metaText(sigText, l.defaultTimeSig, onEditSig),
            ] else ...[
              if (status.primary != null)
                _metaText(status.primary!, '', null, active: true),
              if (status.secondary != null)
                _metaText(status.secondary!, '', null, active: true),
            ],
          ],
        );
      },
    );
  }

  Widget _buildLeftGroup(AppLocalizations l) {
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [_buildTransport(l), const SizedBox(width: 4), _buildMeta(l)],
    );
  }

  Widget _buildHistory(AppLocalizations l) {
    return ValueListenableBuilder<int>(
      valueListenable: docState,
      builder: (context, st, _) => Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          _iconAction(Icons.undo, l.undo, (st & 1) != 0 ? onUndo : null),
          _iconAction(Icons.redo, l.redo, (st & 2) != 0 ? onRedo : null),
          // 保存：从右向左第一个；无改动时置灰不可点；
          // 保存中显示圆环；保存成功后 2 秒显示对勾（普通字体色）。
          if (saving)
            const SizedBox(
              width: 40,
              height: 40,
              child: Center(
                child: SizedBox(
                  width: 16,
                  height: 16,
                  child: CircularProgressIndicator(strokeWidth: 2),
                ),
              ),
            )
          else if (saveDone)
            _iconAction(Icons.check, l.saved, null, color: YinheTheme.text)
          else
            _iconAction(
              Icons.save_outlined,
              l.saveProject,
              (st & 4) != 0 ? onSave : null,
            ),
        ],
      ),
    );
  }

  Widget _buildRightGroup(BuildContext context, AppLocalizations l) {
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        if (isPr) ...[_buildKeyCountButton(), const SizedBox(width: _toolGap)],
        _buildQuantizeButton(context, l),
        if (isPr) ...[
          const SizedBox(width: _toolGap),
          _buildAutomationButton(l),
        ],
        const SizedBox(width: _toolGap),
        _buildHistory(l),
      ],
    );
  }

  /// 顶栏三个状态按钮的固定槽宽：不随 88/128/256、量化档位、自动化类型变宽。
  static const double _keyCountSlotWidth = 44;
  static const double _quantizeSlotWidth = 72;
  static const double _automationSlotWidth = 64;
  static const double _toolGap = 4;

  /// PR 音域：单按钮下拉（88/128/256），图标+数字上下排，避免挤占顶栏宽度。
  Widget _buildKeyCountButton() {
    return SizedBox(
      width: _keyCountSlotWidth,
      child: PopupMenuButton<int>(
        color: YinheTheme.bg,
        tooltip: '88 / 128 / 256',
        padding: EdgeInsets.zero,
        onSelected: onKeyCount,
        itemBuilder: (_) => [
          for (final count in const [88, 128, 256])
            PopupMenuItem(value: count, child: Text('$count')),
        ],
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 2),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            mainAxisAlignment: MainAxisAlignment.center,
            children: [
              Icon(Icons.piano, size: 16, color: YinheTheme.textSecondary),
              Text(
                '$keyCount',
                maxLines: 1,
                style: TextStyle(
                  color: YinheTheme.textLabel,
                  fontSize: 13,
                  height: 1.0,
                  fontFeatures: const [FontFeature.tabularFigures()],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _buildCompact(BuildContext context, AppLocalizations l) {
    return Column(
      children: [
        // 第一行：左 菜单/播放/停止；中 时间码/BPM/拍号；右 撤销/重做/保存。
        Expanded(
          child: Stack(
            fit: StackFit.expand,
            children: [
              Align(alignment: Alignment.centerLeft, child: _buildTransport(l)),
              Align(
                alignment: Alignment.center,
                child: FittedBox(fit: BoxFit.scaleDown, child: _buildMeta(l)),
              ),
              Align(alignment: Alignment.centerRight, child: _buildHistory(l)),
            ],
          ),
        ),
        // 第二行：左 量化；中 歌曲标题；右 快捷工具 + 主工具。
        Expanded(
          child: DecoratedBox(
            decoration: BoxDecoration(
              border: Border(top: BorderSide(color: YinheTheme.lineFg)),
            ),
            child: Stack(
              fit: StackFit.expand,
              children: [
                Align(
                  alignment: Alignment.centerLeft,
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      _buildLoopButton(),
                      const SizedBox(width: _toolGap),
                      if (isPr) ...[
                        _buildKeyCountButton(),
                        const SizedBox(width: _toolGap),
                      ],
                      _buildQuantizeButton(context, l),
                      if (isPr) ...[
                        const SizedBox(width: _toolGap),
                        _buildAutomationButton(l),
                      ],
                    ],
                  ),
                ),
                Align(
                  alignment: Alignment.center,
                  // 与宽屏一致：PR 中央显示当前音轨（含全部轨道开关），AR 显示歌名。
                  child: isPr ? _buildSongBox(l) : _titleButton(l),
                ),
              ],
            ),
          ),
        ),
      ],
    );
  }

  /// 顶栏信息文本：BPM / 拍号可点击编辑；拖动读数（active）用强调色且不可点。
  Widget _metaText(
    String text,
    String tooltip,
    VoidCallback? onTap, {
    bool active = false,
  }) {
    final content = Padding(
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 6),
      child: Text(
        text,
        style: TextStyle(
          color: active ? YinheTheme.accent : YinheTheme.textLabel,
          fontSize: 14,
        ),
      ),
    );
    if (onTap == null) {
      return Tooltip(message: tooltip, child: content);
    }
    return InkWell(
      borderRadius: BorderRadius.circular(4),
      onTap: onTap,
      child: Tooltip(message: tooltip, child: content),
    );
  }

  /// 歌曲标题（音符数在 AR 歌名弹窗内部）。
  String _titled(AppLocalizations l) {
    return songTitle.isNotEmpty ? songTitle : (fileName ?? l.untitled);
  }

  Widget _iconAction(
    IconData icon,
    String tooltip,
    VoidCallback? onTap, {
    Color? color,
  }) {
    // 颜色显式给到 Icon：IconButton 在禁用态会用主题 disabledColor 覆盖 color。
    final c =
        color ??
        (onTap == null ? YinheTheme.textDisabled : YinheTheme.textSecondary);
    return IconButton(
      onPressed: onTap,
      icon: Icon(icon, color: c),
      color: c,
      tooltip: tooltip,
      visualDensity: VisualDensity.compact,
      padding: EdgeInsets.zero,
      constraints: const BoxConstraints(minWidth: 40, minHeight: 40),
    );
  }

  /// 自动化按钮的短标签：控制顶栏宽度，完整名称留给 tooltip。
  String _shortAutomationLabel(String type) {
    final t = type.trim();
    if (t == 'Velocity') {
      return 'Vel';
    }
    if (t == 'Pitch Bend') {
      return 'Pitch';
    }
    if (t.startsWith('CC')) {
      final digits = RegExp(r'\d+').firstMatch(t)?.group(0);
      return digits == null ? t : 'CC$digits';
    }
    if (t.startsWith('RPN')) {
      final digits = RegExp(r'\d+').firstMatch(t)?.group(0);
      return digits == null ? t : 'RPN$digits';
    }
    return t;
  }

  Widget _buildAutomationButton(AppLocalizations l) {
    return SizedBox(
      width: _automationSlotWidth,
      child: ValueListenableBuilder<String>(
        valueListenable: automationType,
        builder: (context, type, _) => Tooltip(
          message: type.isEmpty ? l.automation : '${l.automation} · $type',
          child: InkWell(
            onTap: onToggleAutomation,
            borderRadius: BorderRadius.circular(4),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 2),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                mainAxisAlignment: MainAxisAlignment.center,
                children: [
                  Icon(
                    Icons.timeline,
                    size: 16,
                    color: automationOpen
                        ? YinheTheme.accent
                        : YinheTheme.textSecondary,
                  ),
                  Text(
                    _shortAutomationLabel(type),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: automationOpen
                          ? YinheTheme.accent
                          : YinheTheme.textLabel,
                      fontSize: 13,
                      height: 1.0,
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildQuantizeButton(BuildContext context, AppLocalizations l) {
    return SizedBox(
      width: _quantizeSlotWidth,
      child: PopupMenuButton<String>(
        color: YinheTheme.bg,
        // 保留原展开动画，但裁剪内容：否则背景还在放大时文字会先画到背景外。
        clipBehavior: Clip.antiAlias,
        tooltip: l.quantize,
        padding: EdgeInsets.zero,
        onSelected: onQuantize,
        itemBuilder: (_) => [
          PopupMenuItem(value: '关闭', child: Text(l.quantizeOff)),
          PopupMenuItem(value: '自动', child: Text(l.quantizeAuto)),
          PopupMenuItem(value: '自定义', child: Text(l.quantizeCustom)),
          for (final (label, ticks) in quantizePresetsForPpq(ppq))
            PopupMenuItem(
              value: label,
              child: Text(
                label == '1 tick'
                    ? '1 tick（1/${(ppq * 4).round()} 音符）'
                    : '$label（$ticks tick）',
              ),
            ),
        ],
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 2),
          // 图标与量化文字上下排：竖屏省横向空间，横屏也保持同一套按钮形态。
          child: Column(
            mainAxisSize: MainAxisSize.min,
            mainAxisAlignment: MainAxisAlignment.center,
            children: [
              Icon(Icons.grid_3x3, size: 16, color: YinheTheme.textSecondary),
              Text(
                switch (quantizeLabel) {
                  '关闭' => l.quantizeOff,
                  '自动' => l.quantizeAuto,
                  _ => quantizeLabel,
                },
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  color: YinheTheme.textLabel,
                  fontSize: 13,
                  height: 1.0,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  /// AR：歌名按钮（点击直接打开工程设置大窗口；音符数在窗口内部）。
  ///
  /// 与 PR 的音轨选择器同一套“带外框”样式，但稍短一点，避免和顶部工具抢宽。
  Widget _titleButton(AppLocalizations l) {
    return InkWell(
      borderRadius: BorderRadius.circular(6),
      onTap: onProjectSettings,
      child: Container(
        margin: const EdgeInsets.symmetric(vertical: 7),
        padding: const EdgeInsets.symmetric(horizontal: 10),
        constraints: const BoxConstraints(maxWidth: 180),
        alignment: Alignment.center,
        decoration: BoxDecoration(
          color: YinheTheme.btnBg,
          borderRadius: BorderRadius.circular(6),
          border: Border.all(color: YinheTheme.lineFg),
        ),
        child: ValueListenableBuilder<int>(
          valueListenable: docState,
          builder: (context, st, _) => Text(
            (st & 4) != 0 ? '• ${_titled(l)}' : _titled(l),
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(color: YinheTheme.textLabel, fontSize: 13),
          ),
        ),
      ),
    );
  }

  /// PR：当前编辑音轨长按钮（顶部正中央）+「全部轨道」开关。
  Widget _buildSongBox(AppLocalizations l) {
    final active = activeTrack >= 0 && activeTrack < tracks.length;
    final base = active ? tracks[activeTrack].name : _titled(l);
    return PopupMenuButton<int>(
      color: YinheTheme.bg,
      clipBehavior: Clip.antiAlias,
      tooltip: l.currentTrack,
      padding: EdgeInsets.zero,
      onSelected: (v) {
        if (v == tracks.length) {
          onToggleAllTracks();
        } else if (v == tracks.length + 1) {
          onToggleGrayTracks();
        } else {
          // 选轨只切换当前编辑轨，不隐式改「全部轨道」开关。
          onSelectTrack(v);
        }
      },
      itemBuilder: (_) => [
        PopupMenuItem<int>(
          enabled: false,
          height: 30,
          child: Text(
            l.currentTrack,
            style: TextStyle(color: YinheTheme.textLabel, fontSize: 11),
          ),
        ),
        CheckedPopupMenuItem<int>(
          value: tracks.length,
          checked: showAllTracks && !grayOtherTracks,
          child: Text(l.showAllTracksColored),
        ),
        CheckedPopupMenuItem<int>(
          value: tracks.length + 1,
          checked: showAllTracks && grayOtherTracks,
          child: Text(l.showOtherTracksGray),
        ),
        const PopupMenuDivider(height: 1),
        for (var i = 0; i < tracks.length; i++)
          CheckedPopupMenuItem<int>(
            value: i,
            checked: i == activeTrack,
            child: Text('${i.toString().padLeft(3, '0')}  ${tracks[i].name}'),
          ),
      ],
      child: Container(
        margin: const EdgeInsets.symmetric(vertical: 7),
        padding: const EdgeInsets.symmetric(horizontal: 10),
        constraints: const BoxConstraints(maxWidth: 220),
        alignment: Alignment.center,
        decoration: BoxDecoration(
          // 比顶栏底（controlBg）稍深一档，长按钮才可见。
          color: YinheTheme.btnBg,
          borderRadius: BorderRadius.circular(6),
          border: Border.all(color: YinheTheme.lineFg),
        ),
        child: ValueListenableBuilder<int>(
          valueListenable: docState,
          builder: (context, st, _) => Text(
            (st & 4) != 0 ? '• $base' : base,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              color: showAllTracks ? YinheTheme.text : YinheTheme.accent,
              fontSize: 12,
            ),
          ),
        ),
      ),
    );
  }
}

enum _TopBarSlot { left, center, right }

/// 左/中/右三段布局：中央永远位于顶栏几何中心，宽度只受两侧剩余空间限制。
class _TopBarLayoutDelegate extends MultiChildLayoutDelegate {
  _TopBarLayoutDelegate({required this.centerMax, required this.gap});

  final double centerMax;
  final double gap;

  @override
  void performLayout(Size size) {
    final left = layoutChild(_TopBarSlot.left, BoxConstraints.loose(size));
    final right = layoutChild(_TopBarSlot.right, BoxConstraints.loose(size));
    positionChild(_TopBarSlot.left, Offset(0, (size.height - left.height) / 2));
    positionChild(
      _TopBarSlot.right,
      Offset(size.width - right.width, (size.height - right.height) / 2),
    );
    final freeWidth = size.width - left.width - right.width - 2 * gap;
    final centerWidth = freeWidth.clamp(0.0, centerMax).toDouble();
    final center = layoutChild(
      _TopBarSlot.center,
      BoxConstraints(maxWidth: centerWidth, maxHeight: size.height),
    );
    positionChild(
      _TopBarSlot.center,
      Offset(
        (size.width - center.width) / 2,
        (size.height - center.height) / 2,
      ),
    );
  }

  @override
  bool shouldRelayout(_TopBarLayoutDelegate oldDelegate) =>
      oldDelegate.centerMax != centerMax || oldDelegate.gap != gap;
}
